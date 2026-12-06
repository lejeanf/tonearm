//! Music tab: search, the Artists / Playlists / Requests segments, and the artist,
//! album and playlist pages. Everything reads the sample data in `preview`.

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, PointerEvent};

use super::covers::FinderSheet;
use super::requests::Requests;
use crate::preview::{self, CoverState, library};
use crate::route::Route;
use crate::ui::{Avatar, CoverArt, Ic, Playlist, Sheet, cover_fix, go, store};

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
            _ if searching.get() => view! { <SearchResults/> }.into_any(),
            _ => view! { <Artists/> }.into_any(),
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

// ---------------------------------------------------------------- search

#[component]
fn SearchResults() -> impl IntoView {
    let st = store();
    let lib = library();
    let picker = RwSignal::new(false);
    view! {
        <PlaylistPicker open=picker/>
        {move || {
            let q = st.search.get();
            let hits = preview::search(lib, &q);
            let pl: Vec<Playlist> = st
                .playlists
                .with(|v| {
                    v.iter().filter(|p| p.name.to_lowercase().contains(&q.trim().to_lowercase())).cloned().collect()
                });
            let none = hits.artists.is_empty() && hits.albums.is_empty() && hits.tracks.is_empty() && pl.is_empty();
            view! {
                {(!hits.artists.is_empty())
                    .then(move || {
                        view! {
                            <section aria-labelledby="h-sa">
                                <h2 class="gh" id="h-sa">"Artists"</h2>
                                <ul class="list">
                                    {hits
                                        .artists
                                        .iter()
                                        .map(|a| artist_row(a.id, a.name))
                                        .collect_view()}
                                </ul>
                            </section>
                        }
                    })}
                {(!hits.albums.is_empty())
                    .then(move || {
                        view! {
                            <section aria-labelledby="h-sb">
                                <h2 class="gh" id="h-sb">"Albums"</h2>
                                <ul class="list">
                                    {hits
                                        .albums
                                        .iter()
                                        .map(|al| album_row(al.id, &al.title, al.artist, al.cover))
                                        .collect_view()}
                                </ul>
                            </section>
                        }
                    })}
                {(!hits.tracks.is_empty())
                    .then(move || {
                        view! {
                            <section aria-labelledby="h-st">
                                <h2 class="gh" id="h-st">"Tracks"</h2>
                                <ul class="list">
                                    {hits
                                        .tracks
                                        .iter()
                                        .map(|(al, t)| {
                                            view! {
                                                <li class="split">
                                                    <a class="row" href=Route::Album(al.id).href()>
                                                        <CoverArt title=al.title.clone() state=al.cover small=true/>
                                                        <span class="rt">
                                                            {t.title.clone()}
                                                            <small>
                                                                {lib.artist_name(al.artist)} " · " {al.title.clone()}
                                                            </small>
                                                        </span>
                                                    </a>
                                                    {track_actions(&t.title, picker, false)}
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                            </section>
                        }
                    })}
                {(!pl.is_empty())
                    .then(move || {
                        view! {
                            <section aria-labelledby="h-sp">
                                <h2 class="gh" id="h-sp">"Playlists"</h2>
                                <ul class="list">
                                    {pl.iter().map(playlist_row).collect_view()}
                                </ul>
                            </section>
                        }
                    })}
                {none.then(|| view! { <p class="muted pad">"Nothing in your library matches."</p> })}
            }
        }}
        <ul class="list gap">
            <li>
                <a
                    class="row"
                    href=Route::Requests.href()
                >
                    <span class="ico"><Ic n="download"/></span>
                    <span class="rt">"Not in your library? Request it →"</span>
                    <Ic n="chevron-right"/>
                </a>
            </li>
        </ul>
    }
}

fn artist_row(id: u32, name: &'static str) -> impl IntoView {
    let albums = library().albums_of(id).len();
    view! {
        <li>
            <a class="row" id=format!("ar-{id}") href=Route::Artist(id).href()>
                <Avatar name=name/>
                <span class="rt">
                    {name}
                    <small>{albums} {if albums == 1 { " album" } else { " albums" }}</small>
                </span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

fn album_row(id: u32, title: &str, artist: u32, cover: CoverState) -> impl IntoView + use<> {
    view! {
        <li>
            <a class="row" href=Route::Album(id).href()>
                <CoverArt title=title.to_owned() state=cover small=true/>
                <span class="rt">{title.to_owned()}<small>{library().artist_name(artist)}</small></span>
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
    let lib = library();
    let missing = lib
        .albums
        .iter()
        .filter(|a| a.cover == CoverState::Missing)
        .count();
    let present: Vec<bool> = preview::LETTERS
        .iter()
        .map(|&l| lib.artists.iter().any(|a| preview::letter(a.name) == l))
        .collect();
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
        let idx = (f * preview::LETTERS.len() as f64) as usize;
        bubble.set(Some(preview::LETTERS[idx]));
        if let Some(id) = preview::first_artist_from(lib, idx)
            && let Some(row) = document().get_element_by_id(&format!("ar-{id}"))
        {
            row.scroll_into_view();
        }
    };
    view! {
        <a class="chip" href=Route::Covers.href()>
            <Ic n="image"/>
            {missing} " missing covers"
        </a>
        <div class="al">
            <ul class="list grow">
                {lib.artists.iter().map(|a| artist_row(a.id, a.name)).collect_view()}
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
                {preview::LETTERS
                    .iter()
                    .zip(present)
                    .map(|(l, p)| view! { <span class:dim=!p>{l.to_string()}</span> })
                    .collect_view()}
            </div>
            {move || bubble.get().map(|c| view! { <div class="bubble" aria-hidden="true">{c.to_string()}</div> })}
        </div>
    }
}

// ---------------------------------------------------------------- shared pieces

/// Add-to-playlist is a real choice, so it is the one sheet the track rows keep.
#[component]
pub fn PlaylistPicker(open: RwSignal<bool>) -> impl IntoView {
    let st = store();
    view! {
        <Sheet open=open title="Add to playlist">
            <ul class="actions">
                {move || {
                    st.playlists
                        .get()
                        .into_iter()
                        .map(|p| {
                            let name = p.name.clone();
                            view! {
                                <li>
                                    <button
                                        class="act"
                                        type="button"
                                        on:click=move |_| {
                                            open.set(false);
                                            st.say(&format!("Added to {name}"));
                                        }
                                    >
                                        <Ic n="list-music"/>
                                        {p.name.clone()}
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </Sheet>
    }
}

/// A small icon button: 34 x 44 px hit area, tooltip and accessible name.
pub fn ib(icon: &'static str, label: String, on: impl Fn() + 'static) -> impl IntoView {
    view! {
        <button class="ib" type="button" aria-label=label.clone() title=label on:click=move |_| on()>
            <Ic n=icon/>
        </button>
    }
}

/// Play next / Add to queue / Add to playlist, inline on a track row.
pub fn track_actions(
    title: &str,
    picker: RwSignal<bool>,
    with_next: bool,
) -> impl IntoView + use<> {
    let st = store();
    view! {
        <div class="tact">
            {with_next.then(|| ib("next", format!("Play {title} next"), move || st.say("Plays next")))}
            {ib("plus", format!("Add {title} to queue"), move || st.say("Added to queue"))}
            {ib("list-music", format!("Add {title} to a playlist"), move || picker.set(true))}
        </div>
    }
}

// ---------------------------------------------------------------- artist page

#[component]
pub fn ArtistPage(id: u32) -> impl IntoView {
    let st = store();
    let lib = library();
    let Some(artist) = lib.artist(id) else {
        return view! { <p class="muted pad">"Artist not found."</p> }.into_any();
    };
    let albums = lib.albums_of(id);
    let finder = RwSignal::new(None::<u32>);
    let tracks: u32 = albums.iter().map(|a| u32::from(a.tracks)).sum();
    view! {
        <section class="head" aria-labelledby="h-art">
            <Avatar name=artist.name big=true/>
            <div class="htxt">
                <h2 id="h-art">{artist.name}</h2>
                <p class="muted">{albums.len()} " albums · " {tracks} " tracks"</p>
                <div class="hbtns">
                    <button class="btn" type="button" on:click=move |_| st.say("Playing all")>
                        <Ic n="play"/>"Play all"
                    </button>
                    <button class="btn ghost" type="button" on:click=move |_| st.say("Shuffling")>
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
                    let (aid, base) = (al.id, al.cover);
                    view! {
                        <li class="tilebox">
                            <a class="tile" href=Route::Album(al.id).href()>
                                {move || view! { <CoverArt title=al.title.clone() state=st.cover_of(aid, base) badge=true/> }}
                                <span class="tt">{al.title.clone()}</span>
                                <span class="muted">{al.year}</span>
                            </a>
                            {move || cover_fix(aid, &al.title, st.cover_of(aid, base), finder, false)}
                        </li>
                    }
                })
                .collect_view()}
        </ul>
        <FinderSheet sel=finder/>
    }
    .into_any()
}

// ---------------------------------------------------------------- album page

#[component]
pub fn AlbumPage(id: u32) -> impl IntoView {
    let st = store();
    let lib = library();
    let Some(album) = lib.album(id) else {
        return view! { <p class="muted pad">"Album not found."</p> }.into_any();
    };
    let tracks = preview::tracks(album);
    let total: u32 = tracks.iter().map(|t| u32::from(t.secs)).sum();
    let picker = RwSignal::new(false);
    let finder = RwSignal::new(None::<u32>);
    let artist_name = lib.artist_name(album.artist);
    view! {
        <section class="head" aria-labelledby="h-alb">
            <div class="hcv">
                {move || {
                    let cs = st.cover_of(id, album.cover);
                    view! {
                        <CoverArt title=album.title.clone() state=cs badge=true/>
                        {cover_fix(id, &album.title, cs, finder, true)}
                    }
                }}
            </div>
            <div class="htxt">
                <h2 id="h-alb">{album.title.clone()}</h2>
                <p>
                    <a class="link" href=Route::Artist(album.artist).href()>{artist_name}</a>
                    " · " {album.year}
                </p>
                <p class="muted">
                    {album.format} " · " {album.tracks} " tracks · " {preview::fmt_total(total)}
                </p>
                <div class="hbtns">
                    <button class="btn" type="button" on:click=move |_| st.say("Playing album")>
                        <Ic n="play"/>"Play"
                    </button>
                    <button class="btn ghost" type="button" on:click=move |_| st.say("Shuffling album")>
                        <Ic n="shuffle"/>"Shuffle"
                    </button>
                    {ib("plus", "Add album to queue".into(), move || st.say("Album added to queue"))}
                    {ib("list-music", "Add album to playlist".into(), move || picker.set(true))}
                </div>
            </div>
        </section>
        <ol class="list tracks">
            {tracks
                .iter()
                .map(|t| {
                    let title = t.title.clone();
                    view! {
                        <li class="split">
                            <button class="row" type="button" on:click=move |_| st.say("Playing from here")>
                                <span class="no">{t.no}</span>
                                <span class="rt">{t.title.clone()}</span>
                                <span class="val">{preview::fmt_secs(t.secs)}</span>
                            </button>
                            {track_actions(&title, picker, true)}
                        </li>
                    }
                })
                .collect_view()}
        </ol>
        <PlaylistPicker open=picker/>
        <FinderSheet sel=finder/>
    }
    .into_any()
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
    let lib = library();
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
