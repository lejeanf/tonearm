//! Music › Covers: the albums without a good cover in two sections (**Ready to fix**, one tap
//! each or **Fix all**; **Needs you**, covers to choose from or nothing found), the search
//! over every album, the chooser, and the finder sheet (search, pasted address, upload with
//! crop, Wanted / No cover). The Artists tab is [`super::artist_pictures`].
//!
//! Everything goes through the server (`/api/covers…`): it searches the sources, downloads,
//! checks and resizes every picture, and writes `cover.jpg`. This page only ever shows
//! images the server serves itself (the CSP allows `'self'` and `data:` images only).

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use tonearm_proto::covers::{
    BulkJob, BulkRequest, Candidate, CoverAlbum, CoverOverview, CoverSearch, CoverState as State,
    KEYED_SOURCES, KeysRequest, KeysStatus, Mark, MarkRequest, SaveRequest, SaveResult,
    SearchRequest, Suggestion, UrlRequest,
};
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{File, FileReader, HtmlInputElement};

use crate::http;
use crate::preview::CoverState;
use crate::ui::{CoverArt, Ic, Sheet, Toggle, store};
use crate::ws::Conn;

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
pub(super) fn sheet_for<T: Clone + Send + Sync + 'static>(
    sel: RwSignal<Option<T>>,
) -> RwSignal<bool> {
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

/// Rows a section shows before **Show all**.
const FIRST_ROWS: usize = 100;

fn pressed(on: bool) -> &'static str {
    if on { "true" } else { "false" }
}

/// Music › Covers: the albums without a good cover, and the artists without a photo.
#[component]
pub fn Covers() -> impl IntoView {
    let tab = RwSignal::new(0usize);
    view! {
        <nav class="seg" aria-label="Pictures" style:--n="2" style:--i=move || tab.get().to_string()>
            <button type="button" aria-pressed=move || pressed(tab.get() == 0) on:click=move |_| tab.set(0)>
                "Albums"
            </button>
            <button type="button" aria-pressed=move || pressed(tab.get() == 1) on:click=move |_| tab.set(1)>
                "Artists"
            </button>
        </nav>
        {move || {
            if tab.get() == 0 {
                view! { <AlbumCovers/> }.into_any()
            } else {
                view! { <super::artist_pictures::ArtistPictures/> }.into_any()
            }
        }}
    }
}

/// The albums sorted by what they need.
#[derive(Clone, Default, PartialEq)]
struct Lists {
    /// One cover found: one tap writes it.
    ready: Vec<Suggestion>,
    /// Covers that look different were found: the user chooses.
    choose: Vec<Suggestion>,
    /// Nothing found (the weekly re-check keeps looking).
    wanted: Vec<CoverAlbum>,
    /// Not looked for yet.
    unsearched: Vec<CoverAlbum>,
    no_cover: Vec<CoverAlbum>,
}

fn lists(albums: Vec<CoverAlbum>, suggestions: &[Suggestion]) -> Lists {
    let mut l = Lists::default();
    for s in suggestions {
        if s.others.is_empty() {
            l.ready.push(s.clone());
        } else {
            l.choose.push(s.clone());
        }
    }
    l.ready.sort_by_key(|s| !s.candidate.by_id);
    for a in albums {
        if suggestions.iter().any(|s| s.album.id == a.id) {
            continue;
        }
        match a.state {
            State::Wanted => l.wanted.push(a),
            State::NoCover => l.no_cover.push(a),
            State::Missing | State::LowRes => l.unsearched.push(a),
            State::Ok => {}
        }
    }
    l
}

/// "missing", "200 px": what is wrong with the album's cover now.
fn status(a: &CoverAlbum) -> String {
    match (a.state, a.px) {
        (State::LowRes, Some(px)) => format!("{px} px"),
        (State::LowRes, None) => "low-res".into(),
        (State::NoCover, _) => "no cover exists".into(),
        _ => "missing".into(),
    }
}

/// "1200 px · fanart.tv", "1200 px · Cover Art Archive · by ID".
fn found(c: &Candidate) -> String {
    let by_id = if c.by_id { " · by ID" } else { "" };
    format!("{} px · {}{by_id}", c.width.min(c.height), c.source)
}

#[component]
fn AlbumCovers() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let st = store();
    let sel = RwSignal::new(None::<CoverAlbum>);
    let choosing = RwSignal::new(None::<Suggestion>);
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
    let bulk = Memo::new(move |_| conn.covers.with(|c| c.bulk.clone()));
    let all = Memo::new(move |_| {
        let albums = overview.with(|o| match o {
            Some(Ok(o)) if o.ready => o.albums.clone(),
            _ => Vec::new(),
        });
        bulk.with(|b| lists(albums, &b.suggestions))
    });
    let send = move |req: BulkRequest| {
        spawn_local(async move {
            if let Err(e) = http::post("/api/covers/bulk", &req).await {
                st.flash(&e.text);
            }
        });
    };
    let writing = move || bulk.with(|b| b.writing > 0);
    let (all_ready, all_need) = (RwSignal::new(false), RwSignal::new(false));
    let headline = move || {
        conn.covers.with(|c| {
            let n = c.counts;
            let wanted = if n.wanted > 0 {
                format!(" ({} wanted)", n.wanted)
            } else {
                String::new()
            };
            format!(
                "{} without a cover{wanted} · {} low-res",
                n.missing + n.wanted,
                n.low_res
            )
        })
    };
    view! {
        <h2 class="big-h" id="h-cov">{headline}</h2>
        <p class="muted">"Covers are written as cover.jpg in the album folder."</p>
        {move || match overview.get() {
            None => Some(view! { <p class="muted" role="status">"Loading…"</p> }.into_any()),
            Some(Err(e)) => Some(view! { <p class="err-msg" role="alert">{e}</p> }.into_any()),
            Some(Ok(o)) if !o.ready => {
                Some(view! { <p class="muted" role="status">"Reading the music folder…"</p> }.into_any())
            }
            Some(Ok(_)) => None,
        }}
        <FindCovers bulk unsearched=Signal::derive(move || all.with(|l| l.unsearched.len()))/>
        {move || {
            let (writing_n, failed) = bulk.with(|b| (b.writing, b.failed.clone()));
            view! {
                {(writing_n > 0)
                    .then(|| {
                        view! {
                            <p class="muted" role="status">
                                {format!("Writing the covers: {writing_n} left…")}
                            </p>
                        }
                    })}
                {(!failed.is_empty())
                    .then(|| {
                        view! {
                            <div class="err-msg" role="alert">
                                <p>"Not written (still in the list):"</p>
                                <ul>{failed.into_iter().map(|f| view! { <li>{f}</li> }).collect_view()}</ul>
                            </div>
                        }
                    })}
            }
        }}
        {move || {
            let ready = all.with(|l| l.ready.clone());
            (!ready.is_empty())
                .then(|| {
                    let ids: Vec<String> = ready.iter().map(|s| s.album.id.clone()).collect();
                    let n = ids.len();
                    let rows = ready
                        .into_iter()
                        .take(cut(all_ready))
                        .map(|s| {
                            let (id, name) = (s.album.id.clone(), s.album.title.clone());
                            let a = s.album.clone();
                            view! {
                                <li class="row cov">
                                    <CoverArt title=name.clone() state=look(s.album.state) small=true/>
                                    <span class="rt">
                                        {name.clone()}
                                        <small>{s.album.artist.clone()} " · " {status(&s.album)}</small>
                                    </span>
                                    <span class="sugg" title=found(&s.candidate)>
                                        <CoverArt title=name.clone() state=CoverState::Ok small=true fill=true logo=thumb(&s.candidate)/>
                                        <small>{found(&s.candidate)}</small>
                                    </span>
                                    <button
                                        class="btn sm"
                                        type="button"
                                        disabled=writing
                                        aria-label=format!("Use this cover for {name}")
                                        on:click=move |_| send(BulkRequest::Approve { albums: vec![id.clone()] })
                                    >
                                        "Fix"
                                    </button>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Other choices for {name}")
                                        on:click=move |_| sel.set(Some(a.clone()))
                                    >
                                        <Ic n="more"/>
                                    </button>
                                </li>
                            }
                        })
                        .collect_view();
                    view! {
                        <div class="sect-h">
                            <h3 class="gh">"Ready to fix · " {n}</h3>
                            <button
                                class="btn"
                                type="button"
                                disabled=writing
                                on:click=move |_| send(BulkRequest::Approve { albums: ids.clone() })
                            >
                                {format!("Fix all {n}")}
                            </button>
                        </div>
                        <ul class="list cov">{rows}</ul>
                        {show_all(n, all_ready)}
                    }
                })
        }}
        {move || {
            let (choose, wanted) = all.with(|l| (l.choose.clone(), l.wanted.clone()));
            let n = choose.len() + wanted.len();
            (n > 0)
                .then(|| {
                    let shown = cut(all_need);
                    let wanted_shown = shown.saturating_sub(choose.len());
                    let mut rows = choose
                        .into_iter()
                        .take(shown)
                        .map(|s| {
                            let name = s.album.title.clone();
                            let k = s.others.len() + 1;
                            let thumbs: Vec<String> = std::iter::once(&s.candidate)
                                .chain(&s.others)
                                .take(3)
                                .map(thumb)
                                .collect();
                            let pick = s.clone();
                            view! {
                                <li class="row cov">
                                    <CoverArt title=name.clone() state=look(s.album.state) small=true/>
                                    <span class="rt">
                                        {name.clone()}
                                        <small>{s.album.artist.clone()} " · " {format!("{k} different covers")}</small>
                                    </span>
                                    <span class="thumbs" aria-hidden="true">
                                        {thumbs
                                            .into_iter()
                                            .map(|t| view! { <CoverArt title=name.clone() state=CoverState::Ok small=true fill=true logo=t/> })
                                            .collect_view()}
                                    </span>
                                    <button
                                        class="btn sm"
                                        type="button"
                                        aria-label=format!("Choose a cover for {name}")
                                        on:click=move |_| choosing.set(Some(pick.clone()))
                                    >
                                        "Choose"
                                    </button>
                                </li>
                            }
                                .into_any()
                        })
                        .collect::<Vec<_>>();
                    rows.extend(wanted.into_iter().take(wanted_shown).map(|a| {
                        let name = a.title.clone();
                        let open = a.clone();
                        view! {
                            <li class="row cov">
                                <CoverArt title=name.clone() state=look(a.state) small=true/>
                                <span class="rt">
                                    {name.clone()}
                                    <small>{a.artist.clone()} " · not found, looked for weekly"</small>
                                </span>
                                <button
                                    class="btn sm ghost"
                                    type="button"
                                    aria-label=format!("Find a cover for {name}")
                                    on:click=move |_| sel.set(Some(open.clone()))
                                >
                                    "Search"
                                </button>
                            </li>
                        }
                            .into_any()
                    }));
                    view! {
                        <div class="sect-h">
                            <h3 class="gh">"Needs you · " {n}</h3>
                        </div>
                        <ul class="list cov">{rows}</ul>
                        {show_all(n, all_need)}
                    }
                })
        }}
        <Folded
            title="Not looked for yet"
            albums=Signal::derive(move || all.with(|l| l.unsearched.clone()))
            action="Search"
            act=Callback::new(move |a: CoverAlbum| sel.set(Some(a)))
        />
        <Folded
            title="No cover exists"
            albums=Signal::derive(move || all.with(|l| l.no_cover.clone()))
            action="Remove mark"
            act=Callback::new(move |a: CoverAlbum| {
                spawn_local(async move {
                    let r = http::post(
                        &format!("{}/mark", album_url(&a.id)),
                        &MarkRequest { mark: Mark::Clear },
                    )
                    .await;
                    match r {
                        Ok(_) => st.flash("Mark removed"),
                        Err(e) => st.flash(&e.text),
                    }
                });
            })
        />
        <Chooser choosing sel/>
        <CoverFinder sel=sel/>
    }
}

/// **Show all N** under a section cut at [`FIRST_ROWS`].
fn show_all(n: usize, all: RwSignal<bool>) -> impl IntoView {
    move || {
        (n > FIRST_ROWS && !all.get()).then(|| {
            view! {
                <button class="btn ghost" type="button" on:click=move |_| all.set(true)>
                    {format!("Show all {n}")}
                </button>
            }
        })
    }
}

fn cut(all: RwSignal<bool>) -> usize {
    if all.get() { usize::MAX } else { FIRST_ROWS }
}

/// The search over every album: start it, follow it.
#[component]
fn FindCovers(bulk: Memo<BulkJob>, #[prop(into)] unsearched: Signal<usize>) -> impl IntoView {
    let st = store();
    let low_res = RwSignal::new(false);
    let send = move |req: BulkRequest| {
        spawn_local(async move {
            if let Err(e) = http::post("/api/covers/bulk", &req).await {
                st.flash(&e.text);
            }
        });
    };
    move || {
        let b = bulk.get();
        if b.running {
            let pct = (b.done * 100).checked_div(b.total).unwrap_or(0);
            view! {
                <div class="job" role="status">
                    <p class="rt">{format!("Looking for covers: {} of {}", (b.done + 1).min(b.total), b.total)}</p>
                    <div class="bar"><i style:width=format!("{pct}%")></i></div>
                    <p class="muted">{b.current.clone().unwrap_or_default()}</p>
                    <button class="btn ghost" type="button" on:click=move |_| send(BulkRequest::Cancel)>
                        "Stop"
                    </button>
                </div>
            }
                .into_any()
        } else {
            let n = unsearched.get();
            let last = (b.done > 0).then(|| {
                format!(
                    "Last run: {} looked for · {} found · {} not found",
                    b.done,
                    b.done - b.not_found,
                    b.not_found
                )
            });
            view! {
                <div class="job">
                    <p class="muted">
                        {if n == 0 {
                            "Every album was looked for.".to_owned()
                        } else {
                            format!("{n} albums not looked for yet. Nothing is written until you tap Fix.")
                        }}
                    </p>
                    <Toggle label="Also replace low-res covers" on=low_res quiet=true/>
                    <button
                        class="btn"
                        type="button"
                        on:click=move |_| send(BulkRequest::Start { low_res: low_res.get_untracked() })
                    >
                        "Find covers"
                    </button>
                    {last.map(|s| view! { <p class="muted" role="status">{s}</p> })}
                </div>
            }
                .into_any()
        }
    }
}

/// A folded list of albums with one action each.
#[component]
fn Folded(
    title: &'static str,
    #[prop(into)] albums: Signal<Vec<CoverAlbum>>,
    action: &'static str,
    act: Callback<CoverAlbum>,
) -> impl IntoView {
    let open = RwSignal::new(false);
    let all = RwSignal::new(false);
    move || {
        let list = albums.get();
        let n = list.len();
        (n > 0).then(|| {
            view! {
                <button class="disclose" type="button" aria-expanded=move || pressed(open.get()) on:click=move |_| open.update(|o| *o = !*o)>
                    <span class="rt">{title} " · " {n}</span>
                    {move || view! { <Ic n=if open.get() { "chevron-down" } else { "chevron-right" }/> }}
                </button>
                {move || {
                    open.get()
                        .then(|| {
                            let rows = list
                                .iter()
                                .take(cut(all))
                                .cloned()
                                .map(|a| {
                                    let name = a.title.clone();
                                    view! {
                                        <li class="row cov">
                                            <CoverArt title=name.clone() state=look(a.state) small=true/>
                                            <span class="rt">
                                                {name.clone()}
                                                <small>{a.artist.clone()} " · " {status(&a)}</small>
                                            </span>
                                            <button
                                                class="btn sm ghost"
                                                type="button"
                                                aria-label=format!("{action}: {name}")
                                                on:click=move |_| act.run(a.clone())
                                            >
                                                {action}
                                            </button>
                                        </li>
                                    }
                                })
                                .collect_view();
                            view! {
                                <ul class="list cov">{rows}</ul>
                                {show_all(n, all)}
                            }
                        })
                }}
            }
        })
    }
}

/// Covers that look different were found for one album: the user picks one, side by side.
#[component]
fn Chooser(
    choosing: RwSignal<Option<Suggestion>>,
    sel: RwSignal<Option<CoverAlbum>>,
) -> impl IntoView {
    let st = store();
    let open = sheet_for(choosing);
    let busy = RwSignal::new(None::<String>);
    let error = RwSignal::new(None::<String>);
    let pick = move |s: Suggestion, c: Candidate| {
        busy.set(Some(c.id.clone()));
        error.set(None);
        spawn_local(async move {
            let req = SaveRequest {
                candidate: c.id.clone(),
                replace: s.album.state == State::LowRes,
            };
            let r =
                http::post_for::<_, SaveResult>(&format!("{}/save", album_url(&s.album.id)), &req)
                    .await;
            busy.try_set(None);
            match r {
                Ok(_) => {
                    st.flash("Cover written");
                    choosing.try_set(None);
                }
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };
    view! {
        <Sheet open title="Choose a cover">
            {move || {
                choosing
                    .get()
                    .map(|s| {
                        let cands: Vec<Candidate> = std::iter::once(s.candidate.clone()).chain(s.others.clone()).collect();
                        let album = s.album.clone();
                        view! {
                            <p>
                                <strong>{s.album.title.clone()}</strong>
                                " · "
                                {s.album.artist.clone()}
                            </p>
                            <ul class="grid cand">
                                {cands
                                    .into_iter()
                                    .map(|c| {
                                        let (s2, c2) = (s.clone(), c.clone());
                                        let id = c.id.clone();
                                        let label = c.label.clone();
                                        view! {
                                            <li>
                                                <button
                                                    class="tile"
                                                    type="button"
                                                    disabled=move || busy.with(Option::is_some)
                                                    on:click=move |_| pick(s2.clone(), c2.clone())
                                                >
                                                    <CoverArt title=label.clone() state=CoverState::Ok fill=true logo=thumb(&c)/>
                                                    <span class="muted">
                                                        {move || if busy.with(|b| b.as_deref() == Some(id.as_str())) { "Writing…".to_owned() } else { found(&c) }}
                                                        {(!label.is_empty()).then(|| view! { <br/> {label.clone()} })}
                                                    </span>
                                                </button>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                            {move || error.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
                            <button
                                class="btn ghost"
                                type="button"
                                on:click=move |_| {
                                    choosing.set(None);
                                    sel.set(Some(album.clone()));
                                }
                            >
                                "None of these"
                            </button>
                        }
                    })
            }}
        </Sheet>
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
