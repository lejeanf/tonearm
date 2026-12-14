//! Music tab: search, the segments, and the artist and album pages.

use std::sync::Arc;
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
use crate::preview::{self, CoverState};
use crate::route::Route;
use crate::ui::{AddTarget, Avatar, CoverArt, Ic, Store, store};
use crate::ws::Conn;

/// Artist rows per chunk of the A-Z list: each is one `ul`, added in one animation frame and
/// skipped by layout while off screen.
const CHUNK_ROWS: usize = 40;
/// Rows in the Artists list's first frame: enough to fill a tall screen.
const FIRST_PAINT: usize = 20;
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

/// Pictures preloaded ahead of a fling: the rows it covers in this many frames.
const PRELOAD_FRAMES: f64 = 30.0;
const UNDRAWN_TRIES: u8 = 8;
const MAX_PRELOAD: usize = 48;
/// Pictures preloaded for each rail letter ahead of the finger.
const PER_LETTER: usize = 8;

fn shell() -> Option<HtmlElement> {
    document()
        .query_selector(".shell")
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into().ok())
}

fn thumb_of(c: &Catalog, row: usize) -> Option<String> {
    c.idx.artists.get(row).map(|a| c.artist_pic(a, THUMB_SMALL))
}

/// What the artist page opens with: its album covers.
fn warm_artist(c: &Catalog, id: u32) {
    crate::preload::predict(
        c.albums_of(id)
            .iter()
            .rev()
            .take(8)
            .map(|al| cover_url(al, THUMB_LARGE)),
    );
}

fn escape(text: &str, out: &mut String) {
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
}

/// Rows of the A-Z list as HTML, with nothing that reacts: the playing artist and loaded
/// pictures are marked by the list itself, so a thousand rows are quick to build and to drop.
fn artist_rows(c: &Catalog, artists: &[IndexArtist]) -> String {
    use std::fmt::Write;
    let mut out = String::with_capacity(artists.len() * 420);
    for a in artists {
        let pic = c.artist_pic(a, THUMB_SMALL);
        let _ = write!(
            out,
            r#"<li><a class="row" id="ar-{}" href="{}" draggable="false"><span class="av h{}" aria-hidden="true">"#,
            a.id,
            Route::Artist(a.id).href(),
            preview::hue(&a.name) / 15,
        );
        escape(&preview::initials(&a.name), &mut out);
        if !pic.is_empty() {
            out.push_str(r#"<img class="logo" alt="" loading="lazy" decoding="async" draggable="false" src=""#);
            escape(&pic, &mut out);
            out.push_str(r#"">"#);
        }
        out.push_str(r#"</span><span class="rt">"#);
        escape(&a.name, &mut out);
        let _ = write!(
            out,
            r##"<small>{}</small></span><svg class="ic" aria-hidden="true"><use href="#i-chevron-right"></use></svg></a></li>"##,
            plural(a.albums.len(), "album"),
        );
    }
    out
}

/// The artist id of the A-Z row `el` is in.
fn artist_id(el: &web_sys::Element) -> Option<u32> {
    el.closest("a[id^='ar-']")
        .ok()
        .flatten()?
        .id()
        .strip_prefix("ar-")?
        .parse()
        .ok()
}

/// Marks the playing artist's row, or unmarks a row that no longer is.
fn mark(id: u32, on: bool) {
    if let Some(el) = row_el(id) {
        let _ = el.class_list().toggle_with_force("now", on);
        if on {
            let _ = el.set_attribute("aria-current", "true");
        } else {
            let _ = el.remove_attribute("aria-current");
        }
    }
}

fn row_el(id: u32) -> Option<web_sys::Element> {
    document().get_element_by_id(&format!("ar-{id}"))
}

/// Where a jumped-to row's top goes: just under the sticky search and tabs.
fn under_header() -> f64 {
    document()
        .query_selector(".msticky")
        .ok()
        .flatten()
        .map_or(0.0, |e| e.get_bounding_client_rect().bottom())
        + 8.0
}

/// Scrolls an artist's row under the header, then corrects for a few frames while the
/// chunks it passed are drawn at their real height.
fn land(id: u32, st: StoredValue<Pane>, tries: u8) {
    if st.try_get_value().and_then(|s| s.target).is_some() {
        return;
    }
    let (Some(row), Some(shell)) = (row_el(id), shell()) else {
        return;
    };
    let off = row.get_bounding_client_rect().top() - under_header();
    if off.abs() >= 1.0 {
        shell.set_scroll_top(shell.scroll_top() + off.round() as i32);
    }
    if tries > 0 {
        request_animation_frame(move || land(id, st, tries - 1));
    }
}

const RAIL_MIN: f64 = 140.0;
const RAIL_GAP: f64 = 12.0;
const RAIL_LETTER: f64 = 13.0;

#[derive(Clone, Copy, Default)]
struct RailBox {
    head: f64,
    list: f64,
    floor: f64,
    tail: f64,
}

fn fit_rail(rail: &HtmlElement, st: StoredValue<Pane>) {
    let (Some(al), Some(shell)) = (rail.parent_element(), shell()) else {
        return;
    };
    let origin = shell.get_bounding_client_rect().top();
    let scrolled = f64::from(shell.scroll_top());
    let head = document()
        .query_selector(".msticky")
        .ok()
        .flatten()
        .map_or(0.0, |e| e.get_bounding_client_rect().bottom() - origin);
    let bounds = al.get_bounding_client_rect();
    let list = bounds.top() - origin + scrolled;
    let extent = f64::from(shell.scroll_height());
    let tail = extent - (bounds.bottom() - origin + scrolled);
    let floor = document()
        .query_selector(".np")
        .ok()
        .flatten()
        .map(|n| n.get_bounding_client_rect().top())
        .filter(|&b| b > 0.0)
        .or_else(|| window().inner_height().ok().and_then(|h| h.as_f64()))
        .unwrap_or(0.0)
        - origin;
    let fit = RailBox {
        head,
        list,
        floor,
        tail,
    };
    st.update_value(|s| s.rail = fit);
    if st.get_value().at.is_none() {
        place_rail(rail, fit, scrolled, extent);
    }
    if let Some(first) = al.query_selector(".list").ok().flatten() {
        let row = first
            .first_element_child()
            .map_or(0.0, |r| r.get_bounding_client_rect().height());
        if row > 0.0
            && let Some(grow) = first
                .parent_element()
                .and_then(|g| g.dyn_into::<HtmlElement>().ok())
        {
            let chunk = row * CHUNK_ROWS as f64;
            let _ = grow.style().set_property("--chunk", &format!("{chunk}px"));
        }
    }
}

fn place_rail(rail: &HtmlElement, fit: RailBox, scrolled: f64, extent: f64) {
    let top = fit.head.max(fit.list - scrolled);
    let bottom = (fit.floor - RAIL_GAP).min(extent - fit.tail - scrolled);
    let height = (bottom - top).max(RAIL_MIN);
    let style = rail.style();
    let _ = style.set_property("top", &format!("{}px", fit.head));
    let _ = style.set_property("height", &format!("{height}px"));
    let _ = rail
        .class_list()
        .toggle_with_force("short", height < RAIL.len() as f64 * RAIL_LETTER);
}

/// A mouse press on the artist list, which becomes a drag once it moves a few pixels.
#[derive(Clone, Copy, Default)]
struct Grab {
    id: i32,
    y: f64,
    t: f64,
    speed: f64,
    moved: bool,
}

/// What the Artists list remembers between events.
#[derive(Clone, Copy, Default)]
struct Pane {
    last: (f64, f64),
    at: Option<usize>,
    range: Option<(usize, usize)>,
    target: Option<usize>,
    warmed: Option<u32>,
    marked: Option<u32>,
    grab: Option<Grab>,
    run: u32,
    built: usize,
    rail: RailBox,
}

fn part_chunk(rows: usize) -> String {
    if rows < CHUNK_ROWS {
        format!("auto calc(var(--chunk,2080px) * {rows} / {CHUNK_ROWS})")
    } else {
        String::new()
    }
}

/// Appends the list's rows up to row `upto` as plain HTML, one `ul` per 40-row chunk (the
/// first chunk is drawn in two parts).
fn add_rows(st: StoredValue<Pane>, c: &Catalog, list: &web_sys::Element, upto: usize) {
    let Some(mut from) = st.try_get_value().map(|s| s.built) else {
        return;
    };
    let upto = upto.min(c.idx.artists.len());
    let start = from;
    while from < upto {
        let end = ((from / CHUNK_ROWS + 1) * CHUNK_ROWS).min(upto);
        if let Ok(ul) = document().create_element("ul") {
            ul.set_class_name("list");
            if let Some(ul) = ul.dyn_ref::<HtmlElement>() {
                let _ = ul
                    .style()
                    .set_property("contain-intrinsic-size", &part_chunk(end - from));
            }
            ul.set_inner_html(&artist_rows(c, &c.idx.artists[from..end]));
            let _ = list.append_child(&ul);
        }
        from = end;
    }
    if upto > start {
        st.update_value(|s| s.built = upto);
        if let Some(id) = st.get_value().marked {
            mark(id, true);
        }
    }
}

/// How far a press moves before it scrolls instead of clicking.
const GRAB_SLOP: f64 = 6.0;
/// The share of the glide's speed kept after each millisecond.
const GLIDE_KEEP: f64 = 0.997;

fn now_ms() -> f64 {
    window().performance().map_or(0.0, |p| p.now())
}

/// Keeps scrolling after a mouse drag, slowing down, until another press or a wheel turn.
fn glide(shell: HtmlElement, speed: f64, t: f64, st: StoredValue<Pane>, mine: u32) {
    request_animation_frame(move || {
        if st.try_get_value().map(|s| s.run) != Some(mine) {
            return;
        }
        let now = now_ms();
        let dt = (now - t).clamp(1.0, 50.0);
        let speed = speed * GLIDE_KEEP.powf(dt);
        if speed.abs() < 0.02 {
            return;
        }
        let before = shell.scroll_top();
        shell.set_scroll_top(before + (speed * dt).round() as i32);
        if shell.scroll_top() != before {
            glide(shell, speed, now, st, mine);
        }
    });
}

#[component]
fn Artists() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let lib = lib();
    let bubble = NodeRef::<leptos::html::Div>::new();
    let rail = NodeRef::<leptos::html::Div>::new();
    let list = NodeRef::<leptos::html::Div>::new();
    let queued = StoredValue::new(false);
    let st = StoredValue::new(Pane::default());

    fn grow(
        st: StoredValue<Pane>,
        catalog: RwSignal<Option<Arc<Catalog>>>,
        list: NodeRef<leptos::html::Div>,
    ) {
        request_animation_frame(move || {
            let (Some(pane), Some(el)) = (st.try_get_value(), list.try_get_untracked().flatten())
            else {
                return;
            };
            let more = catalog.with_untracked(|c| {
                c.as_ref().is_some_and(|c| {
                    let next = (pane.built / CHUNK_ROWS + 1) * CHUNK_ROWS;
                    add_rows(st, c, &el, next);
                    next < c.idx.artists.len()
                })
            });
            if more {
                grow(st, catalog, list);
            }
        });
    }
    Effect::new(move |_| {
        if list.get().is_some() {
            if let Some(id) = st.get_value().marked {
                mark(id, true);
            }
            let catalog = lib.catalog;
            set_timeout(move || grow(st, catalog, list), Duration::from_millis(80));
        }
    });

    Effect::new(move |_| {
        let now = lib.playing.get().map(|p| p.1);
        let before = st.get_value().marked;
        if let Some(id) = before.filter(|b| Some(*b) != now) {
            mark(id, false);
        }
        if let Some(id) = now {
            mark(id, true);
        }
        st.update_value(|s| s.marked = now);
    });

    let measure = move || -> bool {
        let Some(el) = rail.get_untracked() else {
            return false;
        };
        let Some(c) = lib.catalog.get_untracked() else {
            return false;
        };
        let r = el.get_bounding_client_rect();
        let x = (r.left() - 40.0) as f32;
        let row_at = |y: f64| {
            document()
                .element_from_point(x, y as f32)
                .and_then(|e| artist_id(&e))
                .and_then(|id| c.row_of(id))
        };
        let bottom = window()
            .inner_height()
            .ok()
            .and_then(|h| h.as_f64())
            .unwrap_or(r.bottom());
        let first = (0..8).find_map(|i| row_at(r.top() + 4.0 + f64::from(i) * 40.0));
        let last_row = (0..8).find_map(|i| row_at(bottom - 8.0 - f64::from(i) * 40.0));
        let (Some(a), Some(b)) = (first.or(last_row), last_row.or(first)) else {
            return false;
        };
        let (a, b) = (a.min(b), a.max(b));
        if let (Some(la), Some(lb)) = (c.letter_at(a), c.letter_at(b))
            && st.get_value().range != Some((la, lb))
        {
            st.update_value(|s| s.range = Some((la, lb)));
            let letters = el.children();
            for i in 0..letters.length() {
                if let Some(l) = letters.item(i) {
                    let on = (la..=lb).contains(&(i as usize));
                    let _ = l.class_list().toggle_with_force("on", on);
                }
            }
        }
        if let Some(shell) = shell() {
            let y = f64::from(shell.scroll_top());
            let now = now_ms();
            let (ly, lt) = st.get_value().last;
            st.update_value(|s| s.last = (y, now));
            let px_per_frame = if now > lt && now - lt < 300.0 {
                (y - ly) / (now - lt) * 16.7
            } else {
                0.0
            };
            let pitch = ((b - a).max(1) as f64).recip() * f64::from(shell.client_height());
            let ahead =
                ((px_per_frame.abs() * PRELOAD_FRAMES / pitch.max(1.0)) as usize).min(MAX_PRELOAD);
            if ahead > 0 {
                let rows: Vec<usize> = if px_per_frame > 0.0 {
                    (b + 1..b + 1 + ahead).collect()
                } else {
                    (a.saturating_sub(ahead)..a).rev().collect()
                };
                crate::preload::predict(rows.into_iter().filter_map(|r| thumb_of(&c, r)));
            }
        }
        true
    };
    let scrolled = Closure::<dyn FnMut()>::new(move || {
        if queued.get_value() {
            return;
        }
        queued.set_value(true);
        request_animation_frame(move || {
            if let (Some(el), Some(sh), Some(pane)) =
                (rail.get_untracked(), shell(), st.try_get_value())
                && pane.at.is_none()
            {
                place_rail(
                    &el.into(),
                    pane.rail,
                    f64::from(sh.scroll_top()),
                    f64::from(sh.scroll_height()),
                );
            }
            set_timeout(
                move || {
                    if queued.try_update_value(|q| *q = false).is_some() && !measure() {
                        settle(measure, queued, UNDRAWN_TRIES);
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
    fn settle(measure: impl Fn() -> bool + Copy + 'static, alive: StoredValue<bool>, tries: u8) {
        request_animation_frame(move || {
            if alive.try_get_value().is_some() && !measure() && tries > 1 {
                settle(measure, alive, tries - 1);
            }
        });
    }
    Effect::new(move |_| {
        if rail.get().is_some() && lib.catalog.with(Option::is_some) {
            set_timeout(
                move || settle(measure, queued, 30),
                Duration::from_millis(150),
            );
        }
    });

    Effect::new(move |_| {
        conn.fixes.track();
        if let Some(el) = rail.get() {
            let el: HtmlElement = el.into();
            request_animation_frame(move || set_timeout(move || fit_rail(&el, st), Duration::ZERO));
        }
    });
    let resized = Closure::<dyn FnMut()>::new(move || {
        if let Some(el) = rail.get_untracked() {
            fit_rail(&el.into(), st);
        }
    });
    let _ = window().add_event_listener_with_callback("resize", resized.as_ref().unchecked_ref());
    let resized = StoredValue::new_local(Some(resized));
    on_cleanup(move || {
        if let Some(f) = resized.try_update_value(Option::take).flatten() {
            let _ =
                window().remove_event_listener_with_callback("resize", f.as_ref().unchecked_ref());
        }
    });

    let light = move |idx: Option<usize>| {
        let before = st.get_value().at;
        if before == idx {
            return;
        }
        st.update_value(|s| s.at = idx);
        let Some(el) = rail.get_untracked() else {
            return;
        };
        let letters = el.children();
        if let Some(b) = before.and_then(|i| letters.item(i as u32)) {
            let _ = b.class_list().remove_1("at");
        }
        if let Some(a) = idx.and_then(|i| letters.item(i as u32)) {
            let _ = a.class_list().add_1("at");
        }
    };
    fn scroll_to(
        st: StoredValue<Pane>,
        catalog: RwSignal<Option<Arc<Catalog>>>,
        list: NodeRef<leptos::html::Div>,
        tries: u8,
    ) {
        request_animation_frame(move || {
            let Some(idx) = st.try_update_value(|s| s.target.take()).flatten() else {
                return;
            };
            let found = catalog.with_untracked(|c| {
                c.as_ref()
                    .and_then(|c| c.row_from(idx).map(|r| (r, c.idx.artists[r].id)))
            });
            match found.filter(|&(_, id)| row_el(id).is_some()) {
                Some((_, id)) => land(id, st, 4),
                None if tries > 0 => {
                    let needed =
                        found.map_or(usize::MAX, |(r, _)| (r / CHUNK_ROWS + 2) * CHUNK_ROWS);
                    if let Some(el) = list.try_get_untracked().flatten() {
                        catalog.with_untracked(|c| {
                            if let Some(c) = c {
                                add_rows(st, c, &el, needed);
                            }
                        });
                    }
                    st.update_value(|s| s.target = Some(idx));
                    scroll_to(st, catalog, list, tries - 1);
                }
                None => {}
            }
        });
    }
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
        let before = st.get_value().at;
        if before.is_none()
            && let Some(sh) = shell()
        {
            let pinned = r.top() - sh.get_bounding_client_rect().top();
            let _ = el.style().set_property("top", &format!("{pinned}px"));
        }
        light(Some(idx));
        if let Some(b) = bubble.get_untracked() {
            let _ = b.class_list().remove_1("hide");
            if before != Some(idx) {
                b.set_text_content(Some(&RAIL[idx].to_string()));
            }
        }
        if before == Some(idx) {
            return;
        }
        if let Some(c) = lib.catalog.get_untracked() {
            let down = before.is_none_or(|b| idx >= b);
            let next: Vec<usize> = if down {
                (idx + 1..RAIL.len()).take(2).collect()
            } else {
                (0..idx).rev().take(2).collect()
            };
            crate::preload::predict(
                std::iter::once(idx)
                    .chain(next)
                    .filter_map(|l| c.row_from(l))
                    .flat_map(|row| row..row + PER_LETTER)
                    .filter_map(|row| thumb_of(&c, row)),
            );
        }
        let scheduled = st.get_value().target.is_some();
        st.update_value(|s| s.target = Some(idx));
        if !scheduled {
            scroll_to(st, lib.catalog, list, 3);
        }
    };
    let release = move || {
        light(None);
        if let (Some(el), Some(sh), Some(pane)) =
            (rail.get_untracked(), shell(), st.try_get_value())
        {
            place_rail(
                &el.into(),
                pane.rail,
                f64::from(sh.scroll_top()),
                f64::from(sh.scroll_height()),
            );
        }
        if let Some(b) = bubble.get_untracked() {
            let _ = b.class_list().add_1("hide");
        }
    };
    let stop_glide = move || st.update_value(|s| s.run = s.run.wrapping_add(1));
    let press = move |e: &PointerEvent| {
        stop_glide();
        if e.pointer_type() == "mouse" && e.button() == 0 {
            st.update_value(|s| {
                s.grab = Some(Grab {
                    id: e.pointer_id(),
                    y: f64::from(e.client_y()),
                    t: now_ms(),
                    ..Grab::default()
                })
            });
        }
    };
    let drag = move |e: &PointerEvent| {
        let Some(mut g) = st.get_value().grab.filter(|g| g.id == e.pointer_id()) else {
            return;
        };
        if e.buttons() & 1 == 0 {
            st.update_value(|s| s.grab = None);
            return;
        }
        let y = f64::from(e.client_y());
        if !g.moved {
            if (y - g.y).abs() < GRAB_SLOP {
                return;
            }
            g.moved = true;
            if let Some(el) = e
                .current_target()
                .and_then(|t| t.dyn_into::<HtmlElement>().ok())
            {
                let _ = el.set_pointer_capture(e.pointer_id());
                let _ = el.class_list().add_1("grabbing");
            }
        }
        let now = now_ms();
        let dy = y - g.y;
        if let Some(shell) = shell() {
            shell.set_scroll_top(shell.scroll_top() - dy.round() as i32);
        }
        let dt = (now - g.t).max(1.0);
        g.speed = 0.7 * (-dy / dt) + 0.3 * g.speed;
        g.y = y;
        g.t = now;
        st.update_value(|s| s.grab = Some(g));
    };
    let letgo = move |e: &PointerEvent| {
        let Some(g) = st.get_value().grab.filter(|g| g.id == e.pointer_id()) else {
            return;
        };
        st.update_value(|s| s.grab = None);
        if !g.moved {
            return;
        }
        if let Some(el) = e
            .current_target()
            .and_then(|t| t.dyn_into::<HtmlElement>().ok())
        {
            let _ = el.class_list().remove_1("grabbing");
        }
        let swallow = Closure::<dyn FnMut(web_sys::MouseEvent)>::new(|c: web_sys::MouseEvent| {
            c.prevent_default();
            c.stop_propagation();
        });
        let opts = web_sys::AddEventListenerOptions::new();
        opts.set_capture(true);
        opts.set_once(true);
        let _ = window().add_event_listener_with_callback_and_add_event_listener_options(
            "click",
            swallow.as_ref().unchecked_ref(),
            &opts,
        );
        set_timeout(
            move || {
                let _ = window().remove_event_listener_with_callback_and_bool(
                    "click",
                    swallow.as_ref().unchecked_ref(),
                    true,
                );
                drop(swallow);
            },
            Duration::from_millis(50),
        );
        let still = now_ms() - g.t > 80.0;
        if let Some(shell) = shell().filter(|_| !still) {
            let mine = st.get_value().run;
            glide(shell, g.speed, now_ms(), st, mine);
        }
    };
    let warm = move |e: &PointerEvent| {
        let id = e
            .target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok())
            .and_then(|t| artist_id(&t));
        if let Some(id) = id
            && st.get_value().warmed != Some(id)
        {
            st.update_value(|s| s.warmed = Some(id));
            if let Some(c) = lib.catalog.get_untracked() {
                warm_artist(&c, id);
            }
        }
    };
    let handle = Closure::<dyn FnMut(web_sys::Event)>::new(move |e: web_sys::Event| {
        let kind = e.type_();
        if let Some(p) = e.dyn_ref::<PointerEvent>() {
            match kind.as_str() {
                "pointerover" if p.pointer_type() == "mouse" => warm(p),
                "pointerdown" => {
                    warm(p);
                    press(p);
                }
                "pointermove" => drag(p),
                "pointerup" | "pointercancel" | "lostpointercapture" => letgo(p),
                _ => {}
            }
            return;
        }
        match kind.as_str() {
            "wheel" => stop_glide(),
            "dragstart" => e.prevent_default(),
            "load" => {
                if let Some(img) = e
                    .target()
                    .and_then(|t| t.dyn_into::<web_sys::HtmlImageElement>().ok())
                {
                    let _ = img.class_list().add_1("on");
                }
            }
            _ => {}
        }
    });
    Effect::new(move |_| {
        if let Some(el) = list.get() {
            for kind in [
                "pointerover",
                "pointerdown",
                "pointermove",
                "pointerup",
                "pointercancel",
                "lostpointercapture",
                "wheel",
                "dragstart",
                "load",
            ] {
                let opts = web_sys::AddEventListenerOptions::new();
                opts.set_capture(kind == "load");
                opts.set_passive(kind == "wheel");
                let _ = el.add_event_listener_with_callback_and_add_event_listener_options(
                    kind,
                    handle.as_ref().unchecked_ref(),
                    &opts,
                );
            }
        }
    });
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
            let letters: String = RAIL
                .iter()
                .zip(c.letters())
                .map(|(l, p)| if p { format!("<span>{l}</span>") } else { format!(r#"<span class="dim">{l}</span>"#) })
                .collect();
            let painted = FIRST_PAINT.min(c.idx.artists.len());
            let first = artist_rows(&c, &c.idx.artists[..painted]);
            let kept = st.try_get_value().map_or(0, |s| s.built);
            st.update_value(|s| {
                s.built = painted;
                s.range = None;
            });
            if let Some(el) = list.get_untracked() {
                while el.child_element_count() > 1 {
                    if let Some(extra) = el.last_element_child() {
                        extra.remove();
                    }
                }
                add_rows(st, &c, &el, kept);
            }
            let total = c.idx.artists.len();
            let end = format!(
                "End of list ({} {})",
                tonearm_proto::tidy::grouped(u32::try_from(total).unwrap_or(u32::MAX)),
                if total == 1 { "artist" } else { "artists" },
            );
            view! {
                <div class="al">
                    <div
                        class="grow"
                        node_ref=list
                    >
                        <ul class="list" style:contain-intrinsic-size=part_chunk(painted) inner_html=first></ul>
                    </div>
                    <div
                        class="rail"
                        node_ref=rail
                        aria-hidden="true"
                        inner_html=letters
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
                        on:pointerup=move |_| release()
                        on:pointercancel=move |_| release()
                    >
                    </div>
                    <div class="bubble hide" node_ref=bubble aria-hidden="true"></div>
                </div>
                <div class="lend">
                    <p class="muted">{end}</p>
                    <button
                        class="btn ghost sm"
                        type="button"
                        on:click=move |_| {
                            if let Some(sh) = shell() {
                                sh.scroll_to_with_x_and_y(0.0, 0.0);
                            }
                        }
                    >
                        "Back to top"
                    </button>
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
    let checking = RwSignal::new(false);
    let check_cover = Callback::new(move |()| find_cover());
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
                                    <button
                                        class="link-row alt"
                                        type="button"
                                        on:click=move |_| {
                                            checking.set(true);
                                            more.set(false);
                                        }
                                    >
                                        "Check this album"
                                    </button>
                                    <button class="link-row alt danger-ghost" type="button" on:click=move |_| removing.set(Some(id))>
                                        "Remove album from disk\u{2026}"
                                    </button>
                                }
                            })
                    }}
                </div>
            </section>
            {move || checking.get().then(|| on_demand(Screen::AlbumCheck(id, checking, check_cover)))}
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
