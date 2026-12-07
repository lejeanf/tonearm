//! The cover finder: albums without a good cover, the finder sheet (search, pasted address,
//! upload with crop, Wanted / No cover) and the bulk job.
//!
//! Everything goes through the server (`/api/covers…`): it searches the sources, downloads,
//! checks and resizes every picture, and writes `cover.jpg`. This page only ever shows
//! images the server serves itself (the CSP allows `'self'` and `data:` images only).

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use tonearm_proto::covers::{
    BulkRequest, Candidate, CoverAlbum, CoverOverview, CoverSearch, CoverState as State,
    KEYED_SOURCES, KeysRequest, KeysStatus, Mark, MarkRequest, SaveRequest, SaveResult,
    SearchRequest, UrlRequest,
};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{File, FileReader, HtmlInputElement};

use crate::http;
use crate::preview::CoverState;
use crate::ui::{CoverArt, Ic, Sheet, Toggle, store};
use crate::ws::Conn;

const FILTERS: [(State, &str); 4] = [
    (State::Missing, "Missing"),
    (State::LowRes, "Low-res"),
    (State::Wanted, "Wanted"),
    (State::NoCover, "No cover exists"),
];

/// The look of a cover tile for a server state.
fn look(s: State) -> CoverState {
    match s {
        State::Ok => CoverState::Ok,
        State::Missing => CoverState::Missing,
        State::LowRes => CoverState::LowRes,
        State::Wanted => CoverState::Wanted,
        State::NoCover => CoverState::NoCover,
    }
}

fn thumb(c: &Candidate) -> String {
    format!("/api/covers/candidate/{}", http::seg(&c.id))
}

fn album_url(id: &str) -> String {
    format!("/api/covers/album/{}", http::seg(id))
}

/// A sheet open while `sel` holds something; closing it clears `sel`.
fn sheet_for<T: Clone + Send + Sync + 'static>(sel: RwSignal<Option<T>>) -> RwSignal<bool> {
    let open = RwSignal::new(false);
    // Both directions only write on a real change: `set` always notifies, and two effects
    // that keep re-notifying each other would never stop.
    Effect::new(move |_| {
        let want = sel.with(Option::is_some);
        if open.get_untracked() != want {
            open.set(want);
        }
    });
    Effect::new(move |_| {
        if !open.get() && sel.with_untracked(Option::is_some) {
            sel.set(None);
        }
    });
    open
}

#[component]
pub fn Covers() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let filter = RwSignal::new(State::Missing);
    let sel = RwSignal::new(None::<CoverAlbum>);
    let overview = RwSignal::new(None::<Result<CoverOverview, String>>);
    // The list again whenever the server says it changed (a cover written, a mark, a rescan).
    let changed = Memo::new(move |_| conn.covers.with(|c| (c.counts, c.revision)));
    // While the library is read the counts change several times a second: only the answer to
    // the latest request is shown, never an older one that arrives last.
    let latest = StoredValue::new(0u32);
    Effect::new(move |_| {
        // Read, not `track()`: a memo that is never read never follows its sources.
        changed.get();
        let id = latest.try_get_value().unwrap_or_default().wrapping_add(1);
        latest.try_set_value(id);
        spawn_local(async move {
            let r = http::get::<CoverOverview>("/api/covers").await;
            if latest.try_get_value() == Some(id) {
                overview.try_set(Some(r.map_err(String::from)));
            }
        });
    });
    let count = move |s: State| {
        conn.covers.with(|c| match s {
            State::Missing => c.counts.missing,
            State::LowRes => c.counts.low_res,
            State::Wanted => c.counts.wanted,
            State::NoCover => c.counts.no_cover,
            State::Ok => 0,
        })
    };
    view! {
        <section aria-labelledby="h-cov">
            <h2 id="h-cov" class="big-h">
                {move || count(State::Missing)} " missing · " {move || count(State::LowRes)} " low-res · "
                {move || count(State::Wanted)} " wanted"
            </h2>
            <p class="muted">"Tap an album to find a cover for it. Covers are written as cover.jpg in the album folder."</p>
            <div class="chips" role="group" aria-label="Filter albums">
                {FILTERS
                    .into_iter()
                    .map(|(s, name)| {
                        view! {
                            <button
                                class="chip"
                                type="button"
                                aria-pressed=move || if filter.get() == s { "true" } else { "false" }
                                on:click=move |_| filter.set(s)
                            >
                                {name} " · " {move || count(s)}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </section>
        <Bulk/>
        {move || match overview.get() {
            None => view! { <p class="muted" role="status">"Loading…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
            Some(Ok(o)) if !o.ready => {
                view! { <p class="muted" role="status">"Reading the music folder…"</p> }.into_any()
            }
            Some(Ok(o)) => {
                let f = filter.get();
                let list: Vec<CoverAlbum> = o.albums.into_iter().filter(|a| a.state == f).collect();
                if list.is_empty() {
                    return view! { <p class="muted">"No albums here."</p> }.into_any();
                }
                view! {
                    <ul class="grid">
                        {list
                            .into_iter()
                            .map(|a| {
                                let (title, artist, state) = (a.title.clone(), a.artist.clone(), a.state);
                                let px = a.px.map(|p| format!(" · {p} px"));
                                view! {
                                    <li class="tilebox">
                                        <button
                                            class="tile cover-tile"
                                            type="button"
                                            on:click=move |_| sel.set(Some(a.clone()))
                                        >
                                            <CoverArt title=title.clone() state=look(state) badge=true/>
                                            <span class="tt">{title.clone()}</span>
                                            <span class="muted">{artist.clone()} {px}</span>
                                        </button>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
                    .into_any()
            }
        }}
        <CoverFinder sel=sel/>
    }
}

/// The bulk job: start it, follow it, approve what it suggests.
#[component]
fn Bulk() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let st = store();
    let low_res = RwSignal::new(false);
    let send = move |req: BulkRequest| {
        spawn_local(async move {
            if let Err(e) = http::post("/api/covers/bulk", &req).await {
                st.flash(&e.text);
            }
        });
    };
    let bulk = Memo::new(move |_| conn.covers.with(|c| c.bulk.clone()));
    view! {
        <section class="bulk" aria-labelledby="h-bulk">
            <h3 class="gh" id="h-bulk">"All albums at once"</h3>
            {move || {
                let b = bulk.get();
                if b.running {
                    let pct = (b.done * 100).checked_div(b.total).unwrap_or(0);
                    view! {
                        <div class="job" role="status">
                            <p class="rt">{format!("Searching {} of {}", (b.done + 1).min(b.total), b.total)}</p>
                            <div class="bar"><i style:width=format!("{pct}%")></i></div>
                            <p class="muted">{b.current.clone().unwrap_or_default()}</p>
                            <button class="btn ghost" type="button" on:click=move |_| send(BulkRequest::Cancel)>
                                "Stop"
                            </button>
                        </div>
                    }
                        .into_any()
                } else {
                    let summary = (b.done > 0)
                        .then(|| {
                            format!(
                                "Last run: {} searched · {} to review · {} added to Wanted · {} written",
                                b.done,
                                b.suggestions.len(),
                                b.not_found,
                                b.written,
                            )
                        });
                    view! {
                        <div class="job">
                            <p class="muted">
                                "Looks for a cover for every album that has none, one album at a time. Nothing is written until you approve it."
                            </p>
                            <Toggle label="Also replace low-res covers" on=low_res quiet=true/>
                            <button
                                class="btn"
                                type="button"
                                on:click=move |_| send(BulkRequest::Start { low_res: low_res.get_untracked() })
                            >
                                "Find covers"
                            </button>
                            {summary.map(|s| view! { <p class="muted" role="status">{s}</p> })}
                        </div>
                    }
                        .into_any()
                }
            }}
            {move || {
                let (writing, failed) = bulk.with(|b| (b.writing, b.failed.clone()));
                view! {
                    {(writing > 0)
                        .then(|| {
                            view! {
                                <p class="muted" role="status">
                                    {format!("Writing the approved covers: {writing} left…")}
                                </p>
                            }
                        })}
                    {(!failed.is_empty())
                        .then(|| {
                            view! {
                                <div class="err-msg" role="alert">
                                    <p>"Not written (the suggestion stays in the list):"</p>
                                    <ul>{failed.into_iter().map(|f| view! { <li>{f}</li> }).collect_view()}</ul>
                                </div>
                            }
                        })}
                }
            }}
            {move || {
                let sug = bulk.with(|b| b.suggestions.clone());
                (!sug.is_empty())
                    .then(|| {
                        let by_id = sug.iter().filter(|s| s.candidate.by_id).count();
                        let all: Vec<String> = sug.iter().map(|s| s.album.id.clone()).collect();
                        let n = all.len();
                        view! {
                            <h3 class="gh">"Suggestions to review"</h3>
                            <div class="btns">
                                <button
                                    class="btn"
                                    type="button"
                                    disabled=move || bulk.with(|b| b.writing > 0)
                                    on:click=move |_| send(BulkRequest::Approve { albums: all.clone() })
                                >
                                    {format!("Use all {n}")}
                                </button>
                                {(by_id > 0)
                                    .then(|| {
                                        view! {
                                            <button
                                                class="btn ghost"
                                                type="button"
                                                on:click=move |_| send(BulkRequest::ApproveById)
                                            >
                                                {format!("Use the {by_id} MusicBrainz matches")}
                                            </button>
                                        }
                                    })}
                            </div>
                            <ul class="list sug">
                                {sug
                                    .into_iter()
                                    .map(|s| {
                                        let id = s.album.id.clone();
                                        let id2 = id.clone();
                                        let c = &s.candidate;
                                        let what = format!(
                                            "{} × {} · {}{}",
                                            c.width,
                                            c.height,
                                            c.source,
                                            if c.by_id { " · MusicBrainz match" } else { "" },
                                        );
                                        let name = s.album.title.clone();
                                        view! {
                                            <li class="row">
                                                <CoverArt title=name.clone() state=CoverState::Ok small=true logo=thumb(c)/>
                                                <span class="rt">
                                                    {name.clone()} " · " {s.album.artist.clone()}
                                                    <small>{what}</small>
                                                </span>
                                                <button
                                                    class="btn-ic"
                                                    type="button"
                                                    aria-label=format!("Use this cover for {name}")
                                                    on:click=move |_| send(BulkRequest::Approve { albums: vec![id.clone()] })
                                                >
                                                    <Ic n="check"/>
                                                </button>
                                                <button
                                                    class="btn-ic"
                                                    type="button"
                                                    aria-label=format!("Skip {name}")
                                                    on:click=move |_| send(BulkRequest::Dismiss { albums: vec![id2.clone()] })
                                                >
                                                    <Ic n="x"/>
                                                </button>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        }
                    })
            }}
        </section>
    }
}

/// The finder sheet for the album `sel` holds. The album pages can open it with an album from
/// `GET /api/covers/album/{id}`.
#[component]
pub fn CoverFinder(sel: RwSignal<Option<CoverAlbum>>) -> impl IntoView {
    let open = sheet_for(sel);
    view! {
        <Sheet open=open title="Find cover">
            {move || sel.get().map(|a| view! { <Finder album=a sel=sel/> })}
        </Sheet>
    }
}

#[derive(Deserialize)]
struct Started {
    search: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    None,
    Words,
    Url,
    Upload,
}

#[component]
fn Finder(album: CoverAlbum, sel: RwSignal<Option<CoverAlbum>>) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let st = store();
    let id = StoredValue::new(album.id.clone());
    let base = StoredValue::new(album_url(&album.id));
    let search = RwSignal::new(None::<CoverSearch>);
    // The search this sheet started; older pushes are not shown.
    let mine = RwSignal::new(0u32);
    let error = RwSignal::new(None::<String>);
    let picked = RwSignal::new(None::<String>);
    let confirming = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let mode = RwSignal::new(Mode::None);
    let more = RwSignal::new(false);

    Effect::new(move |_| {
        conn.cover_search.with(|s| {
            if let Some(s) = s
                && s.album == id.get_value()
                && s.search >= mine.get_untracked()
            {
                search.set(Some(s.clone()));
            }
        });
    });

    let run = move |req: SearchRequest| {
        error.set(None);
        picked.set(None);
        let url = format!("{}/search", base.get_value());
        let album = id.get_value();
        spawn_local(async move {
            match http::post_for::<_, Started>(&url, &req).await {
                Ok(s) => {
                    mine.try_set(s.search);
                    // A push may have come first.
                    if search
                        .try_with_untracked(|cur| cur.as_ref().is_none_or(|c| c.search < s.search))
                        .unwrap_or(false)
                    {
                        search.try_set(Some(CoverSearch {
                            album,
                            search: s.search,
                            running: true,
                            candidates: Vec::new(),
                            notes: Vec::new(),
                        }));
                    }
                }
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };

    // The last results of this album if there are some, a new search otherwise.
    {
        let url = format!("{}/search", base.get_value());
        spawn_local(async move {
            match http::get::<CoverSearch>(&url).await {
                Ok(s) => {
                    mine.try_set(s.search);
                    search.try_set(Some(s));
                }
                Err(e) if e.status == 404 => run(SearchRequest::default()),
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    }

    // A candidate added by hand: first in the list, and picked.
    let add = move |c: Candidate| {
        picked.set(Some(c.id.clone()));
        search.update(|s| match s {
            Some(s) => {
                if !s.candidates.iter().any(|x| x.id == c.id) {
                    s.candidates.insert(0, c);
                }
            }
            None => {
                *s = Some(CoverSearch {
                    album: id.get_value(),
                    search: 0,
                    running: false,
                    candidates: vec![c],
                    notes: Vec::new(),
                });
            }
        });
    };

    let save = move |replace: bool| {
        let Some(candidate) = picked.get_untracked() else {
            return;
        };
        busy.set(true);
        error.set(None);
        let b = base.get_value();
        spawn_local(async move {
            let r = http::post_for::<_, SaveResult>(
                &format!("{b}/save"),
                &SaveRequest { candidate, replace },
            )
            .await;
            busy.try_set(false);
            match r {
                Ok(res) => {
                    let msg = format!("cover.jpg written, {} × {}", res.width, res.height);
                    if res.undo {
                        let undo = Callback::new(move |()| {
                            let b = b.clone();
                            spawn_local(async move {
                                match http::post_empty(&format!("{b}/undo")).await {
                                    Ok(_) => st.flash("Cover put back as it was"),
                                    Err(e) => st.flash(&e.text),
                                }
                            });
                        });
                        st.say_undo(&msg, undo);
                    } else {
                        st.flash(&msg);
                    }
                    sel.try_set(None);
                }
                Err(e) if e.status == 409 => {
                    confirming.try_set(true);
                }
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };

    let mark = move |m: Mark, said: &'static str| {
        let b = base.get_value();
        spawn_local(async move {
            match http::post(&format!("{b}/mark"), &MarkRequest { mark: m }).await {
                Ok(_) => {
                    st.flash(said);
                    sel.try_set(None);
                }
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };

    let key = move |e: leptos::ev::KeyboardEvent| {
        let ids: Vec<String> = search.with_untracked(|s| {
            s.as_ref()
                .map(|s| s.candidates.iter().map(|c| c.id.clone()).collect())
                .unwrap_or_default()
        });
        let n = ids.len();
        if n == 0 {
            return;
        }
        let cur = picked
            .get_untracked()
            .and_then(|p| ids.iter().position(|i| *i == p))
            .unwrap_or(0);
        let next = match e.key().as_str() {
            "ArrowRight" | "ArrowDown" => (cur + 1) % n,
            "ArrowLeft" | "ArrowUp" => (cur + n - 1) % n,
            _ => return,
        };
        e.prevent_default();
        picked.set(Some(ids[next].clone()));
        confirming.set(false);
        let q = format!("[role=radio][data-i=\"{next}\"]");
        if let Some(el) = document().query_selector(&q).ok().flatten()
            && let Ok(h) = el.dyn_into::<web_sys::HtmlElement>()
        {
            let _ = h.focus();
        }
    };

    let toggle = move |m: Mode| mode.update(|c| *c = if *c == m { Mode::None } else { m });
    let marked = matches!(album.state, State::Wanted | State::NoCover);
    let (artist, title) = (album.artist.clone(), album.title.clone());
    let current = album.px.map(|p| format!(" · now {p} px"));

    view! {
        <p>
            <strong>{title}</strong>
            " · "
            {artist}
            {current}
        </p>
        <h3 class="gh" id="cand-h">"Candidates, best first"</h3>
        {move || {
            search
                .with(|s| match s {
                    None => Some("Searching…".to_owned()),
                    Some(s) if s.running => Some("Searching…".to_owned()),
                    Some(s) if s.candidates.is_empty() => {
                        Some("Nothing found. Try other words, paste an image address or upload a photo.".to_owned())
                    }
                    Some(_) => None,
                })
                .map(|t| view! { <p class="muted" role="status">{t}</p> })
        }}
        <div class="grid cand" role="radiogroup" aria-labelledby="cand-h" on:keydown=key>
            {move || {
                let cands = search.with(|s| s.as_ref().map(|s| s.candidates.clone()).unwrap_or_default());
                cands
                    .into_iter()
                    .enumerate()
                    .map(|(i, c)| {
                        let cid = c.id.clone();
                        let on = Memo::new(move |_| picked.with(|p| p.as_deref() == Some(cid.as_str())));
                        let first = i == 0;
                        let size = format!("{} × {} · {}", c.width, c.height, c.source);
                        let from = (c.source_width > c.width)
                            .then(|| format!("from {} × {}", c.source_width, c.source_height));
                        let tag = if c.by_id {
                            Some("MusicBrainz match")
                        } else if c.exact {
                            Some("Same title")
                        } else {
                            None
                        };
                        let label = c.label.clone();
                        let src = thumb(&c);
                        let pick = c.id.clone();
                        view! {
                            <button
                                class="tile"
                                type="button"
                                role="radio"
                                attr:data-i=i
                                aria-checked=move || if on.get() { "true" } else { "false" }
                                tabindex=move || {
                                    if on.get() || (first && picked.with(Option::is_none)) { "0" } else { "-1" }
                                }
                                on:click=move |_| {
                                    picked.set(Some(pick.clone()));
                                    confirming.set(false);
                                }
                            >
                                <CoverArt title=label.clone() state=CoverState::Ok logo=src/>
                                <span class="chk" class:on=move || on.get() aria-hidden="true">
                                    <Ic n="check"/>
                                </span>
                                <span class="muted">
                                    {size} {from.map(|f| view! { <br/> {f} })}
                                    {tag.map(|t| view! { <br/> {t} })}
                                    {(!label.is_empty()).then(|| view! { <br/> {label.clone()} })}
                                </span>
                            </button>
                        }
                    })
                    .collect_view()
            }}
        </div>
        {move || {
            search
                .with(|s| s.as_ref().map(|s| s.notes.clone()).unwrap_or_default())
                .into_iter()
                .map(|n| view! { <p class="note">{n}</p> })
                .collect_view()
        }}
        {move || error.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
        <button
            class="btn"
            type="button"
            hidden=move || search.with(|s| s.as_ref().is_none_or(|s| s.candidates.is_empty()))
            disabled=move || picked.with(Option::is_none) || busy.get()
            on:click=move |_| save(false)
        >
            {move || if busy.get() { "Writing…" } else { "Use this cover" }}
        </button>
        {move || {
            confirming
                .get()
                .then(|| {
                    view! {
                        <div class="confirm" role="alertdialog" aria-label="Replace cover.jpg">
                            <p>"This folder already has a cover.jpg. Replace it? The old one is kept, so you can undo."</p>
                            <div class="btns">
                                <button
                                    class="btn"
                                    type="button"
                                    on:click=move |_| {
                                        confirming.set(false);
                                        save(true);
                                    }
                                >
                                    "Replace"
                                </button>
                                <button class="btn ghost" type="button" on:click=move |_| confirming.set(false)>
                                    "Cancel"
                                </button>
                            </div>
                        </div>
                    }
                })
        }}
        <button
            class="disclose"
            type="button"
            aria-expanded=move || if more.get() { "true" } else { "false" }
            aria-controls="cf-more"
            on:click=move |_| more.update(|v| *v = !*v)
        >
            <span class="grow">"Not here?"</span>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <ul class="list" id="cf-more" hidden=move || !more.get()>
            <li>
                <button
                    class="row"
                    type="button"
                    aria-expanded=move || if mode.get() == Mode::Words { "true" } else { "false" }
                    on:click=move |_| toggle(Mode::Words)
                >
                    <span class="ico"><Ic n="search"/></span>
                    <span class="rt">"Search with different words"</span>
                </button>
            </li>
            {move || (mode.get() == Mode::Words).then(|| view! { <Words album=album.clone() run=run/> })}
            <li>
                <button
                    class="row"
                    type="button"
                    aria-expanded=move || if mode.get() == Mode::Url { "true" } else { "false" }
                    on:click=move |_| toggle(Mode::Url)
                >
                    <span class="ico"><Ic n="link"/></span>
                    <span class="rt">"Paste image address"</span>
                </button>
            </li>
            {move || (mode.get() == Mode::Url).then(|| view! { <Address base=base add=add/> })}
            <li>
                <button
                    class="row"
                    type="button"
                    aria-expanded=move || if mode.get() == Mode::Upload { "true" } else { "false" }
                    on:click=move |_| toggle(Mode::Upload)
                >
                    <span class="ico"><Ic n="upload"/></span>
                    <span class="rt">"Upload a photo"</span>
                </button>
            </li>
            {move || (mode.get() == Mode::Upload).then(|| view! { <Upload base=base add=add/> })}
            <li>
                <button
                    class="row"
                    type="button"
                    on:click=move |_| mark(Mark::Wanted, "Added to Wanted: re-checked weekly")
                >
                    <span class="ico"><Ic n="clock"/></span>
                    <span class="rt">"Add to Wanted (re-check weekly)"</span>
                </button>
            </li>
            <li>
                <button
                    class="row"
                    type="button"
                    on:click=move |_| mark(Mark::NoCover, "Marked: no cover exists for this album")
                >
                    <span class="ico"><Ic n="ban"/></span>
                    <span class="rt">"No cover exists"</span>
                </button>
            </li>
            {marked
                .then(|| {
                    view! {
                        <li>
                            <button class="row" type="button" on:click=move |_| mark(Mark::Clear, "Mark removed")>
                                <span class="ico"><Ic n="x"/></span>
                                <span class="rt">"Remove the mark"</span>
                            </button>
                        </li>
                    }
                })}
        </ul>
    }
}

#[component]
fn Words(album: CoverAlbum, #[prop(into)] run: Callback<SearchRequest>) -> impl IntoView {
    let (artist, title) = album.search.unwrap_or((album.artist, album.title));
    let (artist, title) = (RwSignal::new(artist), RwSignal::new(title));
    let mbid = RwSignal::new(String::new());
    let go = move || {
        let some = |s: String| {
            let s = s.trim().to_owned();
            (!s.is_empty()).then_some(s)
        };
        run.run(SearchRequest {
            artist: some(artist.get_untracked()),
            album: some(title.get_untracked()),
            mbid: some(mbid.get_untracked()),
        });
    };
    view! {
        <li class="job">
            <label class="setrow col">
                <span>"Artist"</span>
                <input class="inp" prop:value=move || artist.get() on:input=move |e| artist.set(event_target_value(&e))/>
            </label>
            <label class="setrow col">
                <span>"Album"</span>
                <input class="inp" prop:value=move || title.get() on:input=move |e| title.set(event_target_value(&e))/>
            </label>
            <label class="setrow col">
                <span>"MusicBrainz release id (optional)"</span>
                <input
                    class="inp"
                    placeholder="00000000-0000-0000-0000-000000000000"
                    prop:value=move || mbid.get()
                    on:input=move |e| mbid.set(event_target_value(&e))
                />
            </label>
            <button class="btn" type="button" on:click=move |_| go()>
                "Search"
            </button>
        </li>
    }
}

#[component]
fn Address(base: StoredValue<String>, #[prop(into)] add: Callback<Candidate>) -> impl IntoView {
    let url = RwSignal::new(String::new());
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let fetch = move || {
        let u = url.get_untracked().trim().to_owned();
        if u.is_empty() {
            return;
        }
        busy.set(true);
        error.set(None);
        let b = base.get_value();
        spawn_local(async move {
            let r =
                http::post_for::<_, Candidate>(&format!("{b}/url"), &UrlRequest { url: u }).await;
            busy.try_set(false);
            match r {
                Ok(c) => add.run(c),
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };
    view! {
        <li class="job">
            <label class="setrow col">
                <span>"Image address"</span>
                <input
                    class="inp"
                    type="url"
                    placeholder="https://example.com/cover.jpg"
                    prop:value=move || url.get()
                    on:input=move |e| url.set(event_target_value(&e))
                />
            </label>
            <p class="muted">"Tonearm downloads it and adds it to the candidates; your device never contacts that site."</p>
            {move || error.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
            <button class="btn" type="button" disabled=move || busy.get() on:click=move |_| fetch()>
                {move || if busy.get() { "Fetching…" } else { "Fetch" }}
            </button>
        </li>
    }
}

/// Pick a photo, frame the square, send it: the server decodes, crops and re-encodes it.
#[component]
fn Upload(base: StoredValue<String>, #[prop(into)] add: Callback<Candidate>) -> impl IntoView {
    let file = StoredValue::new_local(None::<File>);
    let image = RwSignal::new(None::<String>);
    let x = RwSignal::new(50.0f64);
    let y = RwSignal::new(50.0f64);
    let zoom = RwSignal::new(1.0f64);
    let busy = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);

    let on_file = move |e: leptos::ev::Event| {
        let input = event_target::<HtmlInputElement>(&e);
        let Some(f) = input.files().and_then(|l| l.item(0)) else {
            return;
        };
        error.set(None);
        if f.size() > 15.0 * 1024.0 * 1024.0 {
            error.set(Some("That file is over 15 MB.".to_owned()));
            return;
        }
        let Ok(reader) = FileReader::new() else {
            return;
        };
        file.set_value(Some(f.clone()));
        let r = reader.clone();
        // A data: URL, because the CSP only allows `data:` images, not `blob:`.
        let cb = Closure::once_into_js(move || {
            if let Some(s) = r.result().ok().and_then(|v| v.as_string()) {
                image.try_set(Some(s));
            }
        });
        reader.set_onloadend(Some(cb.unchecked_ref()));
        let _ = reader.read_as_data_url(&f);
    };

    let send = move || {
        let Some(f) = file.get_value() else { return };
        busy.set(true);
        error.set(None);
        let url = format!(
            "{}/upload?x={:.3}&y={:.3}&zoom={:.3}",
            base.get_value(),
            x.get_untracked() / 100.0,
            y.get_untracked() / 100.0,
            zoom.get_untracked(),
        );
        let kind = f.type_();
        spawn_local(async move {
            let init = http::post_init(&kind, f.as_ref());
            let r = http::fetch(&url, &init).await.and_then(|t| {
                serde_json::from_str::<Candidate>(&t).map_err(|_| http::Failure {
                    status: 0,
                    text: "unexpected answer from the server".to_owned(),
                })
            });
            busy.try_set(false);
            match r {
                Ok(c) => add.run(c),
                Err(e) if e.status == 415 => {
                    error.try_set(Some("Use a JPEG, PNG or WebP picture.".to_owned()));
                }
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };

    let slider = move |label: &'static str,
                       v: RwSignal<f64>,
                       min: &'static str,
                       max: &'static str,
                       step: &'static str| {
        view! {
            <label class="setrow col">
                <span>{label}</span>
                <input
                    type="range"
                    min=min
                    max=max
                    step=step
                    prop:value=move || v.get().to_string()
                    on:input=move |e| {
                        if let Ok(n) = event_target_value(&e).parse::<f64>() {
                            v.set(n);
                        }
                    }
                />
            </label>
        }
    };

    view! {
        <li class="job">
            <label class="setrow col">
                <span>"Image file (JPEG, PNG or WebP, up to 15 MB)"</span>
                <input class="inp" type="file" accept="image/jpeg,image/png,image/webp" on:change=on_file/>
            </label>
            {move || {
                image
                    .get()
                    .map(|src| {
                        view! {
                            <div class="cropbox">
                                <img
                                    class="crop"
                                    src=src
                                    alt="The square that will be the cover"
                                    style:object-position=move || format!("{}% {}%", x.get(), y.get())
                                    style:transform-origin=move || format!("{}% {}%", x.get(), y.get())
                                    style:transform=move || format!("scale({})", zoom.get())
                                />
                            </div>
                            {slider("Left – right", x, "0", "100", "1")}
                            {slider("Top – bottom", y, "0", "100", "1")}
                            {slider("Zoom", zoom, "1", "4", "0.05")}
                            <button class="btn" type="button" disabled=move || busy.get() on:click=move |_| send()>
                                {move || if busy.get() { "Sending…" } else { "Add to candidates" }}
                            </button>
                        }
                    })
            }}
            {move || error.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
        </li>
    }
}

fn key_set(k: &KeysStatus, name: &str) -> bool {
    match name {
        "fanart_tv" => k.fanart_tv,
        "discogs" => k.discogs,
        "lastfm" => k.lastfm,
        _ => false,
    }
}

fn key_request(name: &str, value: String) -> KeysRequest {
    let mut r = KeysRequest::default();
    match name {
        "fanart_tv" => r.fanart_tv = Some(value),
        "discogs" => r.discogs = Some(value),
        "lastfm" => r.lastfm = Some(value),
        _ => {}
    }
    r
}

/// Settings › Cover sources: the optional keys. Write-only: the server says whether one is
/// set, never what it is.
#[component]
pub fn CoverKeys() -> impl IntoView {
    let keys = RwSignal::new(None::<Result<KeysStatus, String>>);
    spawn_local(async move {
        let r = http::get::<KeysStatus>("/api/covers/keys").await;
        keys.try_set(Some(r.map_err(String::from)));
    });
    move || match keys.get() {
        None => view! { <p class="note" role="status">"Loading…"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Some(Ok(_)) => KEYED_SOURCES
            .iter()
            .map(|&(name, label)| view! { <KeyRow name=name label=label keys=keys/> })
            .collect_view()
            .into_any(),
    }
}

#[component]
fn KeyRow(
    name: &'static str,
    label: &'static str,
    keys: RwSignal<Option<Result<KeysStatus, String>>>,
) -> impl IntoView {
    let st = store();
    let editing = RwSignal::new(false);
    let text = RwSignal::new(String::new());
    let is_set = move || keys.with(|k| matches!(k, Some(Ok(k)) if key_set(k, name)));
    let save = move |value: String| {
        spawn_local(async move {
            let r = http::post_for::<_, KeysStatus>("/api/covers/keys", &key_request(name, value))
                .await;
            match r {
                Ok(k) => {
                    keys.try_set(Some(Ok(k)));
                    st.flash("Saved");
                }
                Err(e) => st.flash(&e.text),
            }
        });
    };
    view! {
        <div class="setrow col">
            <span>{label}</span>
            <div class="inline">
                {move || {
                    if editing.get() {
                        view! {
                            <input
                                class="inp"
                                type="password"
                                aria-label=format!("{label} key")
                                autocomplete="off"
                                prop:value=move || text.get()
                                on:input=move |e| text.set(event_target_value(&e))
                            />
                            <button
                                class="btn ghost"
                                type="button"
                                on:click=move |_| {
                                    let v = text.get_untracked().trim().to_owned();
                                    if !v.is_empty() {
                                        save(v);
                                    }
                                    text.set(String::new());
                                    editing.set(false);
                                }
                            >
                                "Done"
                            </button>
                        }
                            .into_any()
                    } else {
                        view! {
                            <span class="val grow">{move || if is_set() { "Set" } else { "Off · add key" }}</span>
                            <button class="btn ghost" type="button" on:click=move |_| editing.set(true)>
                                {move || if is_set() { "Replace" } else { "Add key" }}
                            </button>
                            {move || {
                                is_set()
                                    .then(|| {
                                        view! {
                                            <button class="btn ghost" type="button" on:click=move |_| save(String::new())>
                                                "Remove"
                                            </button>
                                        }
                                    })
                            }}
                        }
                            .into_any()
                    }
                }}
            </div>
        </div>
    }
}
