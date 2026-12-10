//! Music tab: search, the segments, and the artist and album pages.

use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::covers::CoverAlbum;
use tonearm_proto::library::{
    ArtistImage, CoverFlag, IndexAlbum, IndexArtist, LibItem, LibTrack, THUMB_LARGE, THUMB_SMALL,
    TrackHit, fold,
};
use tonearm_proto::playlist::AddSource;
use tonearm_proto::{Command, Rating, setting};
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{HtmlElement, PointerEvent};

use super::playlists::Playlists;
use super::rate::{IN_MUSIC, rate_button};
use crate::http;
use crate::lazy::{Screen, on_demand};
use crate::library::{self, Catalog, RAIL, cover_url, fmt_ms, fmt_total, lib};
use crate::live::plural;
use crate::preview::CoverState;
use crate::route::Route;
use crate::ui::{AddTarget, Avatar, CoverArt, Ic, Store, store};
use crate::ws::Conn;

/// Artist rows drawn at once; the rest follow a moment later, so the tab shows at once.
const FIRST_ROWS: usize = 40;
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
            Route::Requests => on_demand(Screen::Requests),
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

fn cover_state(flag: CoverFlag) -> CoverState {
    match flag {
        CoverFlag::Missing => CoverState::Missing,
        CoverFlag::LowRes => CoverState::LowRes,
        CoverFlag::Ok | CoverFlag::Unchecked => CoverState::Ok,
    }
}

pub(super) fn album_cover(al: &IndexAlbum, small: bool, badge: bool) -> impl IntoView + use<> {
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

pub fn ib(icon: &'static str, label: String, on: impl Fn() + 'static) -> AnyView {
    ib_off(icon, label, false, Box::new(on))
}

/// [`ib`] that may be disabled. Not generic, so every icon button shares one copy.
pub fn ib_off(icon: &'static str, label: String, off: bool, on: Box<dyn Fn()>) -> AnyView {
    view! {
        <button class="ib" type="button" aria-label=label.clone() title=label disabled=off on:click=move |_| on()>
            <Ic n=icon/>
        </button>
    }
    .into_any()
}

fn track_actions(conn: Conn, st: Store, t: &LibTrack) -> impl IntoView + use<> {
    let (uri, u2, title) = (t.uri.clone(), t.uri.clone(), t.title.clone());
    view! {
        <div class="tact">
            {rate_button::<IN_MUSIC>(conn, LibItem::Track { uri: t.uri.clone() }, &t.title, Rating::Like, "ib")}
            {rate_button::<IN_MUSIC>(conn, LibItem::Track { uri: t.uri.clone() }, &t.title, Rating::Dislike, "ib")}
            {ib("plus", format!("Add {} to queue", t.title), move || {
                enqueue(conn, st, LibItem::Track { uri: uri.clone() }, false)
            })}
            {ib("list-plus", format!("Add {} to a playlist", t.title), move || {
                st.add_to_playlist(AddTarget {
                    label: title.clone(),
                    add: AddSource::Library { item: LibItem::Track { uri: u2.clone() } },
                })
            })}
        </div>
    }
}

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
                                <ul class="list">{artists.iter().map(|a| artist_row(&c, a)).collect_view()}</ul>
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

fn artist_row(c: &Catalog, a: &IndexArtist) -> impl IntoView + use<> {
    let n = a.albums.len();
    let (id, playing) = (a.id, lib().playing);
    let on = move || playing.get().is_some_and(|p| p.1 == id);
    view! {
        <li>
            <a class="row" class:now=on aria-current=move || on().then_some("true") id=format!("ar-{id}") href=Route::Artist(id).href()>
                <Avatar name=a.name.clone() src=c.artist_pic(a, THUMB_SMALL)/>
                <span class="rt">
                    {a.name.clone()}
                    <small>{n} {if n == 1 { " album" } else { " albums" }}</small>
                </span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

fn album_on(id: u32) -> impl Fn() -> bool + Copy {
    let playing = lib().playing;
    move || playing.get().is_some_and(|p| p.0 == id)
}

fn album_row(c: &Catalog, al: &IndexAlbum) -> impl IntoView + use<> {
    let on = album_on(al.id);
    view! {
        <li>
            <a class="row" class:now=on aria-current=move || on().then_some("true") href=Route::Album(al.id).href()>
                {album_cover(al, true, false)}
                <span class="rt">{al.title.clone()}<small>{c.artist_name(al.artist).to_owned()}</small></span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

#[component]
fn Artists() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let lib = lib();
    let shown = RwSignal::new(FIRST_ROWS);
    set_timeout(move || shown.set(usize::MAX), Duration::from_millis(80));
    let bubble = RwSignal::new(None::<char>);
    // The rail letters of the first and last rows on screen.
    let range = RwSignal::new(None::<(usize, usize)>);
    let queued = StoredValue::new(false);
    let rail = NodeRef::<leptos::html::Div>::new();
    // Returns whether a row was found; a miss (rows not laid out yet) keeps the last range.
    let measure = move || -> bool {
        let Some(el) = rail.get_untracked() else {
            return false;
        };
        let r = el.get_bounding_client_rect();
        let x = (r.left() - 40.0) as f32;
        let letter = |y: f64| {
            document()
                .element_from_point(x, y as f32)
                .and_then(|e| e.closest("a[id^='ar-']").ok().flatten())
                .and_then(|e| e.id().strip_prefix("ar-")?.parse::<u32>().ok())
                .and_then(|id| lib.catalog.with_untracked(|c| c.as_ref()?.letter_of(id)))
        };
        let bottom = window()
            .inner_height()
            .ok()
            .and_then(|h| h.as_f64())
            .unwrap_or(r.bottom());
        let first = (0..8).find_map(|i| letter(r.top() + 4.0 + f64::from(i) * 40.0));
        let last = (0..8).find_map(|i| letter(bottom - 8.0 - f64::from(i) * 40.0));
        let now = match (first, last) {
            (Some(a), Some(b)) => (a.min(b), a.max(b)),
            (a, b) => match a.or(b) {
                Some(l) => (l, l),
                None => return false,
            },
        };
        if range.get_untracked() != Some(now) {
            range.set(Some(now));
        }
        true
    };
    // The list scrolls inside `.shell`; scroll does not bubble, so listen in the capture phase.
    let scrolled = Closure::<dyn FnMut()>::new(move || {
        if queued.get_value() {
            return;
        }
        queued.set_value(true);
        // Once per frame, and after that frame's paint, so a tab switch never waits on it.
        request_animation_frame(move || {
            set_timeout(
                move || {
                    if queued.try_update_value(|q| *q = false).is_some() {
                        let _ = measure();
                    }
                },
                Duration::ZERO,
            );
        });
    });
    let _ = document().add_event_listener_with_callback_and_bool(
        "scroll",
        scrolled.as_ref().unchecked_ref(),
        true,
    );
    let scrolled = StoredValue::new_local(Some(scrolled));
    on_cleanup(move || {
        if let Some(f) = scrolled.try_update_value(Option::take).flatten() {
            let _ = document().remove_event_listener_with_callback_and_bool(
                "scroll",
                f.as_ref().unchecked_ref(),
                true,
            );
        }
    });
    // Measure once the rows are drawn, after the tab has shown (not on the tap-to-view path).
    fn settle(measure: impl Fn() -> bool + Copy + 'static, alive: StoredValue<bool>, tries: u8) {
        request_animation_frame(move || {
            if alive.try_get_value().is_some() && !measure() && tries > 1 {
                settle(measure, alive, tries - 1);
            }
        });
    }
    Effect::new(move |_| {
        shown.track();
        if rail.get().is_some() && lib.catalog.with(Option::is_some) {
            set_timeout(
                move || settle(measure, queued, 30),
                Duration::from_millis(150),
            );
        }
    });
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
    let fixes = conn.fixes;
    let n = |n: u32, one: &str, many: &str| {
        (n > 0).then(|| {
            let unit = if n == 1 { one } else { many };
            format!(" \u{b7} {} {unit}", tonearm_proto::tidy::grouped(n))
        })
    };
    view! {
        <a class="chip" href=Route::Tidy.href()>
            <Ic n="list"/>
            "Tags & names"
            {move || n(fixes.get().tags, "album", "albums")}
            {move || n(fixes.get().names, "file", "files")}
        </a>
        <a class="chip" href=Route::Duplicates.href()>
            <Ic n="copy"/>
            "Duplicates"
            {move || n(fixes.get().duplicates, "song", "songs")}
        </a>
        <a class="chip" href=Route::Rated.href()>
            <Ic n="heart"/>
            "Liked & disliked"
        </a>
        {move || {
            let covers = fixes.get().covers;
            (covers > 0)
                .then(|| {
                    view! {
                        <a class="chip" href=Route::Covers.href()>
                            <Ic n="image"/>
                            {tonearm_proto::tidy::grouped(covers)}
                            {if covers == 1 { " cover to fix" } else { " covers to fix" }}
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
                    // Several lists, so the browser skips the ones off screen (app.css).
                    <div class="grow">
                        {move || {
                            let n = shown.get().min(c.idx.artists.len());
                            c.idx
                                .artists[..n]
                                .chunks(FIRST_ROWS)
                                .map(|rows| {
                                    view! {
                                        <ul class="list">
                                            {rows.iter().map(|a| artist_row(&c, a)).collect_view()}
                                        </ul>
                                    }
                                })
                                .collect_view()
                        }}
                    </div>
                    <div
                        class="rail"
                        node_ref=rail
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
                            .enumerate()
                            .map(|(i, (l, p))| {
                                let on = move || range.get().is_some_and(|(lo, hi)| (lo..=hi).contains(&i));
                                view! { <span class:dim=!p class:on=on>{l.to_string()}</span> }
                            })
                            .collect_view()}
                    </div>
                    {move || bubble.get().map(|c| view! { <div class="bubble" aria-hidden="true">{c.to_string()}</div> })}
                </div>
            }
            .into_any()
        }}
    }
}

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
        let has_photo = !artist.photo.is_empty();
        let photos_on = conn
            .settings
            .with(|s| s.get(setting::ARTIST_PHOTOS).is_none_or(|v| v != "off"));
        view! {
            <section class="head" aria-labelledby="h-art">
                <Avatar name=artist.name.clone() big=true src=c.artist_pic(artist, THUMB_LARGE)/>
                <div class="htxt">
                    <h2 id="h-art">{artist.name.clone()}</h2>
                    <p class="muted">
                        {plural(n, "album")} " · " {plural(tracks as usize, "track")}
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
                        {ib("list-plus", "Add artist to a playlist".into(), {
                            let label = artist.name.clone();
                            move || st.add_to_playlist(AddTarget {
                                label: label.clone(),
                                add: AddSource::Library { item: LibItem::Artist { id } },
                            })
                        })}
                    </div>
                    {if has_photo {
                        Some((ArtistImage::Album, "Use album cover instead", "Using an album cover"))
                    } else if photos_on {
                        Some((ArtistImage::Photo, "Find photo again", "Looking for a photo"))
                    } else {
                        None
                    }
                        .map(|(image, label, done)| {
                            view! {
                                <button
                                    class="link-row alt"
                                    type="button"
                                    on:click=move |_| {
                                        let image = image.clone();
                                        run(conn, st, Command::LibraryArtistImage { id, image }, done)
                                    }
                                >
                                    {label}
                                </button>
                            }
                        })}
                </div>
            </section>
            <h2 class="gh">"Albums"</h2>
            <ul class="grid">
                {albums
                    .into_iter()
                    .map(|al| {
                        let on = album_on(al.id);
                        view! {
                            <li class="tilebox">
                                <a class="tile" class:now=on aria-current=move || on().then_some("true") href=Route::Album(al.id).href()>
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

#[component]
pub fn AlbumPage(id: u32) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let lib = lib();
    let finding = RwSignal::new(None::<CoverAlbum>);
    let more = RwSignal::new(false);
    let removing = RwSignal::new(None::<u32>);
    let remove_wanted = Memo::new(move |prev: Option<&bool>| {
        prev.copied().unwrap_or(false) || removing.with(Option::is_some)
    });
    // The finder's chunk is fetched on first use; the sheet then stays, to close like any other.
    let wanted = Memo::new(move |prev: Option<&bool>| {
        prev.copied().unwrap_or(false) || finding.with(Option::is_some)
    });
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
    let editing = RwSignal::new(None::<Vec<String>>);
    let editor = Memo::new(move |_| editing.with(Option::is_some));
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
        facts.push(plural(album.tracks as usize, "track"));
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
                    {
                        let title = album.title.clone();
                        move || {
                        let partial = tracks.with(|t| match t {
                            Some((_, Ok(list))) => partial(list, &title),
                            _ => None,
                        })?;
                        conn.lidarr.with(|l| l.configured).then(|| {
                            view! {
                                <p class="muted al-rest">
                                    {partial}
                                    " \u{b7} "
                                    <a class="link" href=Route::RequestComplete(id).href()>"Find the rest"</a>
                                </p>
                            }
                        })
                    }}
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
                        {ib("list-plus", "Add album to a playlist".into(), {
                            let label = album.title.clone();
                            move || st.add_to_playlist(AddTarget {
                                label: label.clone(),
                                add: AddSource::Library { item: LibItem::Album { id } },
                            })
                        })}
                        {ib("pencil", "Edit tags".into(), move || {
                            tracks.with_untracked(|t| {
                                if let Some((_, Ok(list))) = t {
                                    editing.set(Some(list.iter().map(|t| t.uri.clone()).collect()));
                                }
                            })
                        })}
                    </div>
                    <div class="hbtns">
                        {rate_button::<IN_MUSIC>(conn, LibItem::Album { id }, "album", Rating::Like, "ib")}
                        {rate_button::<IN_MUSIC>(conn, LibItem::Album { id }, "album", Rating::Dislike, "ib")}
                        {ib("more", "More album actions".into(), move || more.update(|m| *m = !*m))}
                    </div>
                    {move || {
                        more.get()
                            .then(|| {
                                view! {
                                    {conn.lidarr.with(|l| l.configured).then(|| view! {
                                        <a class="link-row alt" href=Route::RequestComplete(id).href()>
                                            "Find the rest of this album\u{2026}"
                                        </a>
                                    })}
                                    <button class="link-row alt danger-ghost" type="button" on:click=move |_| removing.set(Some(id))>
                                        "Remove album from disk\u{2026}"
                                    </button>
                                }
                            })
                    }}
                </div>
            </section>
            {move || match tracks.get().map(|(_, r)| r) {
                _ if editor.get() => ().into_any(),
                None => view! { <p class="muted pad" role="status">"Loading tracks\u{2026}"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="muted pad" role="status">{format!("Could not load the tracks: {e}")}</p> }.into_any(),
                Some(Ok(list)) => track_list(conn, st, id, &list).into_any(),
            }}
        }
        .into_any()
    };
    view! {
        {page}
        {move || editor.get().then(|| on_demand(Screen::TagEditor(id, editing)))}
        {move || wanted.get().then(|| on_demand(Screen::CoverFinder(finding)))}
        {move || remove_wanted.get().then(|| on_demand(Screen::RemoveAlbum(removing)))}
    }
}

/// What says an album lacks tracks: gaps in the track numbers of a disc, or a single track
/// whose tags say there is more (a track number above 1, or an album title of its own).
fn partial(list: &[LibTrack], album: &str) -> Option<&'static str> {
    if let [one] = list {
        let same = |a: &str, b: &str| {
            let k = |s: &str| {
                fold(s)
                    .chars()
                    .filter(|c| c.is_alphanumeric())
                    .collect::<String>()
            };
            k(a) == k(b)
        };
        return (one.no > 1 || !same(&one.title, album)).then_some("Only 1 track here");
    }
    let mut discs: Vec<(u16, u16, u16)> = Vec::new();
    for t in list {
        if t.no == 0 {
            return None;
        }
        match discs.iter_mut().find(|d| d.0 == t.disc) {
            Some(d) => {
                d.1 += 1;
                d.2 = d.2.max(t.no);
            }
            None => discs.push((t.disc, 1, t.no)),
        }
    }
    discs
        .iter()
        .any(|&(_, count, last)| last > count)
        .then_some("Some tracks are missing")
}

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

#[cfg(test)]
mod tests {
    use super::*;

    fn t(disc: u16, no: u16) -> LibTrack {
        LibTrack {
            uri: format!("{disc}-{no}.flac"),
            title: "Song".into(),
            disc,
            no,
            ms: 0,
            artist: String::new(),
        }
    }

    #[test]
    fn single_tracks_and_gaps_say_the_album_is_partial() {
        assert_eq!(partial(&[t(1, 4)], "Song"), Some("Only 1 track here"));
        assert_eq!(partial(&[t(1, 1)], "Record"), Some("Only 1 track here"));
        assert_eq!(partial(&[t(1, 1)], "SONG!"), None, "a single");
        assert_eq!(partial(&[t(1, 0)], "Song"), None, "a single");
        assert_eq!(
            partial(&[t(1, 3), t(1, 7)], "Record"),
            Some("Some tracks are missing")
        );
        assert_eq!(
            partial(&[t(1, 1), t(1, 2), t(2, 1), t(2, 3)], "Record"),
            Some("Some tracks are missing")
        );
        assert_eq!(
            partial(&[t(1, 1), t(1, 2), t(2, 1), t(2, 2)], "Record"),
            None
        );
        assert_eq!(partial(&[t(1, 0), t(1, 9)], "Record"), None);
        assert_eq!(partial(&[], "Record"), None);
    }
}
