//! Music tab: search, the Artists / Playlists / Requests segments, and the artist, album and
//! playlist pages. Artists, albums, tracks and search read the real library ([`crate::library`]);
//! playlists and requests still show sample data (`preview`) until their milestones.

use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::Command;
use tonearm_proto::covers::CoverAlbum;
use tonearm_proto::library::{
    CoverFlag, IndexAlbum, IndexArtist, LibItem, LibTrack, THUMB_LARGE, THUMB_SMALL, TrackHit,
};
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, PointerEvent};

use super::covers::CoverFinder;
use super::requests::Requests;
use crate::http;
use crate::library::{self, Catalog, RAIL, cover_url, fmt_ms, fmt_total, lib};
use crate::preview::{self, CoverState};
use crate::route::Route;
use crate::ui::{Avatar, CoverArt, Ic, Playlist, Sheet, Store, go, store};
use crate::ws::Conn;

/// Artist rows drawn at once; the rest follow a moment later, so the tab shows at once.
const FIRST_ROWS: usize = 40;
/// Artists and albums shown per group in search results.
const HITS: usize = 5;

/// The three pages behind the segmented control share this frame: one search field
/// (first, so it never moves) and the segments. The field's meaning follows the segment.
#[component]
pub fn Home(route: RwSignal<Route>) -> impl IntoView {
    let st = store();
    let idx = move || match route.get() {
        Route::Playlists => 1,
        Route::Requests => 2,
        _ => 0,
    };
    let ph = move || match idx() {
        0 => "Search your library",
        1 => "Search playlists",
        _ => "Search to request an artist or album",
    };
    let searching = Memo::new(move |_| !st.search.get().trim().is_empty());
    view! {
        <div class="msticky">
            <div class="search">
                <Ic n="search"/>
                <input
                    type="search"
                    aria-label=ph
                    placeholder=ph
                    autocomplete="off"
                    spellcheck="false"
                    prop:value=move || st.search.get()
                    on:input=move |e| st.search.set(event_target_value(&e))
                />
            </div>
            <nav class="seg" aria-label="Music sections" style:--n="3" style:--i=move || idx().to_string()>
                {[(Route::Artists, "Artists"), (Route::Playlists, "Playlists"), (Route::Requests, "Requests")]
                    .into_iter()
                    .map(|(r, name)| {
                        view! {
                            <a
                                href=r.href()
                                aria-current=move || (idx() == seg_index(r)).then_some("page")
                            >
                                {name}
                            </a>
                        }
                    })
                    .collect_view()}
            </nav>
        </div>
        {move || match route.get() {
            Route::Playlists => view! { <Playlists/> }.into_any(),
            Route::Requests => view! { <Requests/> }.into_any(),
            // The artist list stays mounted (hidden) while searching: tearing down and
            // redrawing a thousand rows would cost more than the search itself.
            _ => {
                view! {
                    <div hidden=move || searching.get()>
                        <Artists/>
                    </div>
                    {move || searching.get().then(|| view! { <SearchResults/> })}
                }
                    .into_any()
            }
        }}
    }
}

fn seg_index(r: Route) -> usize {
    match r {
        Route::Playlists => 1,
        Route::Requests => 2,
        _ => 0,
    }
}

// ---------------------------------------------------------------- shared pieces

/// How a cover flag is drawn: an unchecked or missing cover shows the initials.
fn cover_state(flag: CoverFlag) -> CoverState {
    match flag {
        CoverFlag::Missing => CoverState::Missing,
        CoverFlag::LowRes => CoverState::LowRes,
        CoverFlag::Ok | CoverFlag::Unchecked => CoverState::Ok,
    }
}

/// An album's cover: the server's thumbnail over its initials.
fn album_cover(al: &IndexAlbum, small: bool, badge: bool) -> impl IntoView + use<> {
    let size = if small { THUMB_SMALL } else { THUMB_LARGE };
    view! {
        <CoverArt
            title=al.title.clone()
            state=cover_state(al.cover)
            logo=cover_url(al, size)
            small=small
            badge=badge
            fill=true
            initials=true
        />
    }
}

/// Send a library command; `ok` is said when it worked (empty: nothing to say).
fn run(conn: Conn, st: Store, cmd: Command, ok: &'static str) {
    conn.send(cmd, move |r| match r {
        Ok(()) if !ok.is_empty() => st.flash(ok),
        Ok(()) => {}
        Err(e) => st.tell(&e),
    });
}

fn play(conn: Conn, st: Store, item: LibItem, shuffle: bool, from: Option<String>) {
    run(
        conn,
        st,
        Command::LibraryPlay {
            item,
            shuffle,
            from,
        },
        "",
    );
}

fn enqueue(conn: Conn, st: Store, item: LibItem, next: bool) {
    let ok = if next { "Plays next" } else { "Added to queue" };
    run(conn, st, Command::LibraryQueue { item, next }, ok);
}

/// A small icon button: 34 x 44 px hit area, tooltip and accessible name.
pub fn ib(icon: &'static str, label: String, on: impl Fn() + 'static) -> impl IntoView {
    view! {
        <button class="ib" type="button" aria-label=label.clone() title=label on:click=move |_| on()>
            <Ic n=icon/>
        </button>
    }
}

/// Play next / Add to queue, inline on a track row.
fn track_actions(conn: Conn, st: Store, t: &LibTrack) -> impl IntoView + use<> {
    let uri = t.uri.clone();
    view! {
        <div class="tact">
            {ib("plus", format!("Add {} to queue", t.title), move || {
                enqueue(conn, st, LibItem::Track { uri: uri.clone() }, false)
            })}
        </div>
    }
}

/// While the library is not there yet (or is empty, or could not be read).
fn waiting(conn: Conn) -> impl IntoView {
    move || {
        let text = conn.library.with(|l| match l {
            Some(l) if l.error.is_some() && l.hash.is_empty() => {
                l.error.clone().unwrap_or_default()
            }
            Some(l) if !l.hash.is_empty() && l.albums == 0 => {
                "Your library is empty. Add music to the music folder, then rescan it in Settings \u{203a} Library.".to_owned()
            }
            Some(l) if l.hash.is_empty() && l.scanning => "Reading your library\u{2026}".to_owned(),
            _ => "Loading your library\u{2026}".to_owned(),
        });
        view! { <p class="muted pad" role="status">{text}</p> }
    }
}

// ---------------------------------------------------------------- search

#[component]
fn SearchResults() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let lib = lib();
    // Track hits come from the server, a moment after typing stops: (query, hits).
    let tracks = RwSignal::new((String::new(), Vec::<TrackHit>::new()));
    Effect::new(move |_| {
        let q = st.search.get().trim().to_owned();
        if q.chars().count() < 2 {
            tracks.set((q, Vec::new()));
            return;
        }
        set_timeout(
            move || {
                if st.search.get_untracked().trim() != q {
                    return;
                }
                leptos::task::spawn_local(async move {
                    let hits = library::search_tracks(&q)
                        .await
                        .map(|h| h.hits)
                        .unwrap_or_default();
                    if st.search.get_untracked().trim() == q {
                        tracks.set((q, hits));
                    }
                });
            },
            Duration::from_millis(150),
        );
    });
    view! {
        {move || {
            let Some(c) = lib.catalog.get() else {
                return waiting(conn).into_any();
            };
            let q = st.search.get();
            let (artists, albums) = c.search(&q, HITS);
            let artists: Vec<IndexArtist> = artists.into_iter().cloned().collect();
            let albums: Vec<IndexAlbum> = albums.into_iter().cloned().collect();
            let c2 = c.clone();
            view! {
                {(!artists.is_empty())
                    .then(|| {
                        view! {
                            <section aria-labelledby="h-sa">
                                <h2 class="gh" id="h-sa">"Artists"</h2>
                                <ul class="list">{artists.iter().map(artist_row).collect_view()}</ul>
                            </section>
                        }
                    })}
                {(!albums.is_empty())
                    .then(|| {
                        view! {
                            <section aria-labelledby="h-sb">
                                <h2 class="gh" id="h-sb">"Albums"</h2>
                                <ul class="list">
                                    {albums.iter().map(|al| album_row(&c, al)).collect_view()}
                                </ul>
                            </section>
                        }
                    })}
                {move || {
                    let (tq, hits) = tracks.get();
                    let current = tq == st.search.get().trim();
                    let none = artists.is_empty() && albums.is_empty() && current && hits.is_empty();
                    let rows = hits
                        .iter()
                        .filter_map(|h| {
                            let al = c2.album(h.album)?;
                            Some(track_hit_row(conn, st, &c2, al, &h.track))
                        })
                        .collect_view();
                    view! {
                        {(!hits.is_empty())
                            .then(|| {
                                view! {
                                    <section aria-labelledby="h-st">
                                        <h2 class="gh" id="h-st">"Tracks"</h2>
                                        <ul class="list">{rows}</ul>
                                    </section>
                                }
                            })}
                        {none.then(|| view! { <p class="muted pad">"Nothing in your library matches."</p> })}
                    }
                }}
            }
            .into_any()
        }}
        <ul class="list gap">
            <li>
                <a class="row" href=Route::Requests.href()>
                    <span class="ico"><Ic n="download"/></span>
                    <span class="rt">"Not in your library? Request it \u{2192}"</span>
                    <Ic n="chevron-right"/>
                </a>
            </li>
        </ul>
    }
}

fn track_hit_row(
    conn: Conn,
    st: Store,
    c: &Catalog,
    al: &IndexAlbum,
    t: &LibTrack,
) -> impl IntoView + use<> {
    let (album, uri) = (al.id, t.uri.clone());
    let by = if t.artist.is_empty() {
        c.artist_name(al.artist).to_owned()
    } else {
        t.artist.clone()
    };
    view! {
        <li class="split">
            <button
                class="row"
                type="button"
                on:click=move |_| play(conn, st, LibItem::Album { id: album }, false, Some(uri.clone()))
            >
                {album_cover(al, true, false)}
                <span class="rt">{t.title.clone()}<small>{by} " \u{b7} " {al.title.clone()}</small></span>
            </button>
            {track_actions(conn, st, t)}
        </li>
    }
}

fn artist_row(a: &IndexArtist) -> impl IntoView + use<> {
    let n = a.albums.len();
    view! {
        <li>
            <a class="row" id=format!("ar-{}", a.id) href=Route::Artist(a.id).href()>
                <Avatar name=a.name.clone()/>
                <span class="rt">
                    {a.name.clone()}
                    <small>{n} {if n == 1 { " album" } else { " albums" }}</small>
                </span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

fn album_row(c: &Catalog, al: &IndexAlbum) -> impl IntoView + use<> {
    view! {
        <li>
            <a class="row" href=Route::Album(al.id).href()>
                {album_cover(al, true, false)}
                <span class="rt">{al.title.clone()}<small>{c.artist_name(al.artist).to_owned()}</small></span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

fn playlist_row(p: &Playlist) -> impl IntoView + use<> {
    let secs = preview::playlist_secs(&p.items);
    view! {
        <li>
            <a class="row" href=Route::Playlist(p.id).href()>
                <span class="ico"><Ic n="list-music"/></span>
                <span class="rt">
                    {p.name.clone()}
                    <small>{p.items.len()} " tracks · " {preview::fmt_total(secs)}</small>
                </span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

// ---------------------------------------------------------------- artists

#[component]
fn Artists() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let lib = lib();
    let shown = RwSignal::new(FIRST_ROWS);
    set_timeout(move || shown.set(usize::MAX), Duration::from_millis(80));
    let bubble = RwSignal::new(None::<char>);
    // Tap or drag on the rail: map the pointer to a letter and scroll its first artist in.
    let jump = move |e: &PointerEvent| {
        let Some(el) = e
            .current_target()
            .and_then(|t| t.dyn_into::<HtmlElement>().ok())
        else {
            return;
        };
        let r = el.get_bounding_client_rect();
        let f = ((f64::from(e.client_y()) - r.top()) / r.height()).clamp(0.0, 0.999);
        let idx = (f * RAIL.len() as f64) as usize;
        bubble.set(Some(RAIL[idx]));
        shown.set(usize::MAX);
        let catalog = lib.catalog;
        let scroll = move || {
            catalog
                .with_untracked(|c| c.as_ref().and_then(|c| c.first_from(idx)))
                .and_then(|id| document().get_element_by_id(&format!("ar-{id}")))
                .map(|row| row.scroll_into_view())
                .is_some()
        };
        if !scroll() {
            request_animation_frame(move || {
                scroll();
            });
        }
    };
    let missing = move || {
        conn.library
            .with(|l| l.as_ref().map_or(0, |l| l.covers.missing))
    };
    view! {
        {move || {
            (missing() > 0)
                .then(|| {
                    view! {
                        <a class="chip" href=Route::Covers.href()>
                            <Ic n="image"/>
                            {missing()} " missing covers"
                        </a>
                    }
                })
        }}
        {move || {
            let Some(c) = lib.catalog.get().filter(|c| !c.idx.artists.is_empty()) else {
                return waiting(conn).into_any();
            };
            let present = c.letters();
            view! {
                <div class="al">
                    <ul class="list grow">
                        {move || {
                            c.idx.artists.iter().take(shown.get()).map(artist_row).collect_view()
                        }}
                    </ul>
                    <div
                        class="rail"
                        aria-hidden="true"
                        on:pointerdown=move |e| {
                            if let Some(el) = e.current_target().and_then(|t| t.dyn_into::<HtmlElement>().ok()) {
                                let _ = el.set_pointer_capture(e.pointer_id());
                            }
                            jump(&e);
                        }
                        on:pointermove=move |e| {
                            if e.buttons() > 0 {
                                jump(&e);
                            }
                        }
                        on:pointerup=move |_| bubble.set(None)
                        on:pointercancel=move |_| bubble.set(None)
                    >
                        {RAIL
                            .iter()
                            .zip(present)
                            .map(|(l, p)| view! { <span class:dim=!p>{l.to_string()}</span> })
                            .collect_view()}
                    </div>
                    {move || bubble.get().map(|c| view! { <div class="bubble" aria-hidden="true">{c.to_string()}</div> })}
                </div>
            }
            .into_any()
        }}
    }
}

// ---------------------------------------------------------------- artist page

#[component]
pub fn ArtistPage(id: u32) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let lib = lib();
    move || {
        let Some(c) = lib.catalog.get() else {
            return waiting(conn).into_any();
        };
        let Some(artist) = c.artist(id) else {
            return view! { <p class="muted pad">"Artist not found."</p> }.into_any();
        };
        let albums = c.albums_of(id);
        let tracks: u32 = albums.iter().map(|a| u32::from(a.tracks)).sum();
        let n = albums.len();
        view! {
            <section class="head" aria-labelledby="h-art">
                <Avatar name=artist.name.clone() big=true/>
                <div class="htxt">
                    <h2 id="h-art">{artist.name.clone()}</h2>
                    <p class="muted">
                        {n} {if n == 1 { " album · " } else { " albums · " }} {tracks} " tracks"
                    </p>
                    <div class="hbtns">
                        <button
                            class="btn"
                            type="button"
                            on:click=move |_| play(conn, st, LibItem::Artist { id }, false, None)
                        >
                            <Ic n="play"/>"Play all"
                        </button>
                        <button
                            class="btn ghost"
                            type="button"
                            on:click=move |_| play(conn, st, LibItem::Artist { id }, true, None)
                        >
                            <Ic n="shuffle"/>"Shuffle"
                        </button>
                    </div>
                </div>
            </section>
            <h2 class="gh">"Albums"</h2>
            <ul class="grid">
                {albums
                    .into_iter()
                    .map(|al| {
                        view! {
                            <li class="tilebox">
                                <a class="tile" href=Route::Album(al.id).href()>
                                    {album_cover(al, false, true)}
                                    <span class="tt">{al.title.clone()}</span>
                                    <span class="muted">{al.year.map(|y| y.to_string()).unwrap_or_default()}</span>
                                </a>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        }
        .into_any()
    }
}

// ---------------------------------------------------------------- album page

#[component]
pub fn AlbumPage(id: u32) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let lib = lib();
    let finding = RwSignal::new(None::<CoverAlbum>);
    let find_cover = move || {
        leptos::task::spawn_local(async move {
            match http::get::<CoverAlbum>(&format!("/api/covers/album/{id}")).await {
                Ok(a) => {
                    finding.try_set(Some(a));
                }
                Err(e) => st.tell(&e.text),
            }
        });
    };
    // The tracks of this album for the index in hand: (hash, result).
    let tracks = RwSignal::new(None::<(String, Result<Vec<LibTrack>, String>)>);
    Effect::new(move |_| {
        let Some(hash) = lib.catalog.with(|c| {
            c.as_ref()
                .filter(|c| c.album(id).is_some())
                .map(|c| c.idx.hash.clone())
        }) else {
            return;
        };
        if tracks.with_untracked(|t| t.as_ref().is_some_and(|(h, _)| *h == hash)) {
            return;
        }
        leptos::task::spawn_local(async move {
            let r = library::album_tracks(id, &hash).await.map(|t| t.tracks);
            tracks.set(Some((hash, r)));
        });
    });
    let page = move || {
        let Some(c) = lib.catalog.get() else {
            return waiting(conn).into_any();
        };
        let Some(album) = c.album(id) else {
            return view! { <p class="muted pad">"Album not found."</p> }.into_any();
        };
        let artist = album.artist;
        let year = album
            .year
            .map(|y| format!(" \u{b7} {y}"))
            .unwrap_or_default();
        let mut facts: Vec<String> = Vec::new();
        if !album.format.is_empty() {
            facts.push(album.format.clone());
        }
        facts.push(format!(
            "{} {}",
            album.tracks,
            if album.tracks == 1 { "track" } else { "tracks" }
        ));
        facts.push(fmt_total(album.secs));
        view! {
            <section class="head" aria-labelledby="h-alb">
                <div class="hcv">
                    {album_cover(album, false, true)}
                    {matches!(album.cover, CoverFlag::Missing | CoverFlag::LowRes)
                        .then(|| {
                            view! {
                                <button class="findcv" type="button" on:click=move |_| find_cover()>
                                    <Ic n="search"/>
                                    "Find cover"
                                </button>
                            }
                        })}
                </div>
                <div class="htxt">
                    <h2 id="h-alb">{album.title.clone()}</h2>
                    <p>
                        <a class="link" href=Route::Artist(artist).href()>{c.artist_name(artist).to_owned()}</a>
                        {year}
                    </p>
                    <p class="muted">{facts.join(" \u{b7} ")}</p>
                    <div class="hbtns">
                        <button
                            class="btn"
                            type="button"
                            on:click=move |_| play(conn, st, LibItem::Album { id }, false, None)
                        >
                            <Ic n="play"/>"Play"
                        </button>
                        <button
                            class="btn ghost"
                            type="button"
                            on:click=move |_| play(conn, st, LibItem::Album { id }, true, None)
                        >
                            <Ic n="shuffle"/>"Shuffle"
                        </button>
                        {ib("next", "Play album next".into(), move || enqueue(conn, st, LibItem::Album { id }, true))}
                        {ib("plus", "Add album to queue".into(), move || enqueue(conn, st, LibItem::Album { id }, false))}
                    </div>
                </div>
            </section>
            {move || match tracks.get().map(|(_, r)| r) {
                None => view! { <p class="muted pad" role="status">"Loading tracks\u{2026}"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="muted pad" role="status">{format!("Could not load the tracks: {e}")}</p> }.into_any(),
                Some(Ok(list)) => track_list(conn, st, id, &list).into_any(),
            }}
        }
        .into_any()
    };
    view! {
        {page}
        <CoverFinder sel=finding/>
    }
}

/// The tracks, one list per disc (with a heading when there are several).
fn track_list(conn: Conn, st: Store, album: u32, list: &[LibTrack]) -> impl IntoView + use<> {
    let mut discs: Vec<(u16, Vec<&LibTrack>)> = Vec::new();
    for t in list {
        match discs.last_mut() {
            Some((d, v)) if *d == t.disc => v.push(t),
            _ => discs.push((t.disc, vec![t])),
        }
    }
    let several = discs.len() > 1;
    let live = crate::live::live();
    discs
        .into_iter()
        .map(|(disc, ts)| {
            view! {
                {several.then(|| view! { <h3 class="gh">{format!("Disc {disc}")}</h3> })}
                <ol class="list tracks">
                    {ts
                        .into_iter()
                        .map(|t| {
                            let uri = t.uri.clone();
                            let mine = t.uri.clone();
                            let now = Memo::new(move |_| {
                                live
                                    .player
                                    .with(|p| p.current.as_ref().is_some_and(|c| c.uri == mine))
                            });
                            view! {
                                <li class="split">
                                    <button
                                        class="row"
                                        class:now=move || now.get()
                                        aria-current=move || now.get().then_some("true")
                                        type="button"
                                        on:click=move |_| play(conn, st, LibItem::Album { id: album }, false, Some(uri.clone()))
                                    >
                                        <span class="no">{if t.no > 0 { t.no.to_string() } else { String::new() }}</span>
                                        <span class="rt">
                                            {t.title.clone()}
                                            {(!t.artist.is_empty()).then(|| view! { <small>{t.artist.clone()}</small> })}
                                        </span>
                                        <span class="val">{if t.ms > 0 { fmt_ms(t.ms) } else { String::new() }}</span>
                                    </button>
                                    {track_actions(conn, st, t)}
                                </li>
                            }
                        })
                        .collect_view()}
                </ol>
            }
        })
        .collect_view()
}

// ---------------------------------------------------------------- playlists

#[component]
fn Playlists() -> impl IntoView {
    let st = store();
    let creating = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let create = move || {
        let n = name.get_untracked().trim().to_owned();
        if n.is_empty() {
            return;
        }
        st.playlists.update(|v| {
            let id = v.iter().map(|p| p.id + 1).max().unwrap_or(0);
            v.push(Playlist {
                id,
                name: n,
                items: vec![],
            });
        });
        name.set(String::new());
        creating.set(false);
        st.say("Playlist created");
    };
    view! {
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| creating.set(true)>
                <Ic n="plus"/>"New playlist"
            </button>
        </div>
        <ul class="list">
            {move || {
                let q = st.search.get().trim().to_lowercase();
                st.playlists
                    .get()
                    .iter()
                    .filter(|p| p.name.to_lowercase().contains(&q))
                    .map(playlist_row)
                    .collect_view()
            }}
        </ul>
        <Sheet open=creating title="New playlist">
            <form
                class="stack"
                on:submit=move |e| {
                    e.prevent_default();
                    create();
                }
            >
                <label class="setrow col">
                    <span>"Name"</span>
                    <input
                        class="inp"
                        autocomplete="off"
                        prop:value=move || name.get()
                        on:input=move |e| name.set(event_target_value(&e))
                    />
                </label>
                <p class="muted">"Saved on this device only until playlists are synced."</p>
                <button class="btn" type="submit">"Create"</button>
            </form>
        </Sheet>
    }
}

#[component]
pub fn PlaylistPage(id: u32) -> impl IntoView {
    let st = store();
    let lib = preview::library();
    let menu = RwSignal::new(false);
    let rename = RwSignal::new(String::new());
    let confirm = RwSignal::new(false);
    let Some(pl) = st.playlist(id) else {
        return view! { <p class="muted pad">"Playlist not found."</p> }.into_any();
    };
    rename.set(pl.name);
    let update = move |f: &dyn Fn(&mut Playlist)| {
        st.playlists.update(|v| {
            if let Some(p) = v.iter_mut().find(|p| p.id == id) {
                f(p);
            }
        });
    };
    let swap = move |i: usize, j: usize| {
        update(&|p: &mut Playlist| {
            if j < p.items.len() {
                p.items.swap(i, j);
            }
        });
    };
    view! {
        {move || {
            let p = st.playlist(id)?;
            let n = p.items.len();
            Some(
                view! {
                    <section class="head" aria-labelledby="h-pl">
                        <span class="av big sq" aria-hidden="true"><Ic n="list-music"/></span>
                        <div class="htxt">
                            <h2 id="h-pl">{p.name.clone()}</h2>
                            <p class="muted">
                                {n} " tracks · " {preview::fmt_total(preview::playlist_secs(&p.items))}
                            </p>
                            <div class="hbtns">
                                <button class="btn" type="button" on:click=move |_| st.say("Playing playlist")>
                                    <Ic n="play"/>"Play"
                                </button>
                                <button class="btn ghost" type="button" on:click=move |_| st.say("Shuffling playlist")>
                                    <Ic n="shuffle"/>"Shuffle"
                                </button>
                                {ib(
                                    "more",
                                    "Rename or delete playlist".into(),
                                    move || {
                                        confirm.set(false);
                                        menu.set(true);
                                    },
                                )}
                            </div>
                        </div>
                    </section>
                    {(n == 0).then(|| view! { <p class="muted pad">"No tracks yet. Add some from an album."</p> })}
                    <ol class="list tracks">
                        {p
                            .items
                            .iter()
                            .enumerate()
                            .filter_map(|(i, &(al, no))| {
                                let a = lib.album(al)?;
                                let t = preview::track(a, no);
                                let title = t.title.clone();
                                Some(
                                    view! {
                                        <li class="split">
                                            <button class="row" type="button" on:click=move |_| st.say("Playing from here")>
                                                <span class="rt">
                                                    {t.title.clone()}
                                                    <small>{lib.artist_name(a.artist)} " · " {a.title.clone()}</small>
                                                </span>
                                            </button>
                                            <div class="tact">
                                                <button
                                                    class="ib"
                                                    type="button"
                                                    aria-label=format!("Move {title} up")
                                                    disabled=i == 0
                                                    on:click=move |_| swap(i, i.wrapping_sub(1))
                                                >
                                                    <Ic n="up"/>
                                                </button>
                                                <button
                                                    class="ib"
                                                    type="button"
                                                    aria-label=format!("Move {title} down")
                                                    disabled=i + 1 == n
                                                    on:click=move |_| swap(i, i + 1)
                                                >
                                                    <Ic n="down"/>
                                                </button>
                                                <button
                                                    class="ib"
                                                    type="button"
                                                    aria-label=format!("Remove {title} from playlist")
                                                    on:click=move |_| update(&|p: &mut Playlist| {
                                                        if i < p.items.len() {
                                                            p.items.remove(i);
                                                        }
                                                    })
                                                >
                                                    <Ic n="x"/>
                                                </button>
                                            </div>
                                        </li>
                                    },
                                )
                            })
                            .collect_view()}
                    </ol>
                },
            )
        }}
        <Sheet open=menu title="Playlist options">
            <form
                class="stack"
                on:submit=move |e| {
                    e.prevent_default();
                    let n = rename.get_untracked().trim().to_owned();
                    if !n.is_empty() {
                        update(&|p: &mut Playlist| p.name = n.clone());
                        menu.set(false);
                        st.say("Renamed");
                    }
                }
            >
                <label class="setrow col">
                    <span>"Name"</span>
                    <input
                        class="inp"
                        autocomplete="off"
                        prop:value=move || rename.get()
                        on:input=move |e| rename.set(event_target_value(&e))
                    />
                </label>
                <button class="btn ghost" type="submit">"Rename"</button>
            </form>
            <button
                class="btn danger"
                type="button"
                on:click=move |_| {
                    if confirm.get_untracked() {
                        st.playlists.update(|v| v.retain(|p| p.id != id));
                        menu.set(false);
                        go(Route::Playlists);
                    } else {
                        confirm.set(true);
                    }
                }
            >
                <Ic n="trash"/>
                {move || if confirm.get() { "Tap again to delete" } else { "Delete playlist" }}
            </button>
        </Sheet>
    }
    .into_any()
}
