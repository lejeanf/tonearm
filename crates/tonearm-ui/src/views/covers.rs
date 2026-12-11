//! Music › Covers: the album table, its inline finder and the finder sheet
//! (docs/ARCHITECTURE.md, "Cover finder"). The Artists tab is [`super::artist_pictures`].

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde::Deserialize;
use tonearm_proto::covers::{
    BulkJob, BulkRequest, Candidate, CoverAlbum, CoverOverview, CoverSearch, CoverState as State,
    KEYED_SOURCES, KeysRequest, KeysStatus, Mark, MarkRequest, SaveRequest, SaveResult,
    SearchRequest, Suggestion, UrlRequest,
};
use tonearm_proto::library::THUMB_SMALL;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{File, FileReader, HtmlInputElement};

use crate::http;
use crate::preview::CoverState;
use crate::ui::{CoverArt, Ic, Sheet, Toggle, store};
use crate::ws::Conn;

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

const FIRST_ROWS: usize = 100;

fn pressed(on: bool) -> &'static str {
    if on { "true" } else { "false" }
}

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

#[derive(Clone, PartialEq)]
struct Item {
    album: CoverAlbum,
    sugg: Option<Suggestion>,
}

impl Item {
    fn rank(&self) -> u8 {
        match (&self.sugg, self.album.state) {
            (Some(s), _) if s.others.is_empty() && s.candidate.by_id => 0,
            (Some(s), _) if s.others.is_empty() => 1,
            (Some(_), _) => 2,
            (None, State::Missing) => 3,
            (None, State::LowRes) => 4,
            (None, State::Wanted) => 5,
            (None, _) => 6,
        }
    }
}

fn items(albums: Vec<CoverAlbum>, suggestions: &[Suggestion]) -> Vec<Item> {
    let mut out: Vec<Item> = suggestions
        .iter()
        .map(|s| Item {
            album: s.album.clone(),
            sugg: Some(s.clone()),
        })
        .collect();
    out.extend(
        albums
            .into_iter()
            .filter(|a| a.state != State::Ok && !suggestions.iter().any(|s| s.album.id == a.id))
            .map(|album| Item { album, sugg: None }),
    );
    out.sort_by_key(Item::rank);
    out
}

const NOTHING: &str = "No source knows this album";

/// A row's line on what was found; for an album named with contact text, where to fix it.
fn meta_line(item: Item, bulk: Memo<BulkJob>, is_open: Memo<bool>) -> AnyView {
    if item.album.contact && item.sugg.is_none() {
        return view! {
            "Album name looks like contact info"
            <br/>
            <a href="#/music/tags">"Fix it in Tags & names"</a>
        }
        .into_any();
    }
    view! {
        {move || {
            let line = bulk.with(|b| offer(&item, b));
            // The open finder says it itself.
            if is_open.get() && line == NOTHING { String::new() } else { line }
        }}
    }
    .into_any()
}

fn status(a: &CoverAlbum) -> String {
    match (a.state, a.px) {
        (State::LowRes, Some(px)) => format!("{px} px"),
        (State::LowRes, None) => "low-res".into(),
        (State::Wanted, _) => "wanted".into(),
        (State::NoCover, _) => "no cover exists".into(),
        _ => "missing".into(),
    }
}

fn found(c: &Candidate) -> String {
    let by_id = if c.by_id { " · by ID" } else { "" };
    format!("{} px · {}{by_id}", c.width.min(c.height), c.source)
}

fn offer(i: &Item, b: &BulkJob) -> String {
    let id = &i.album.id;
    match (&i.sugg, i.album.state) {
        (Some(s), _) if s.others.is_empty() => found(&s.candidate),
        (Some(s), _) => format!("{} covers to choose from", s.others.len() + 1),
        (None, _) if b.current_id.as_ref() == Some(id) => "Searching…".into(),
        (None, _) if b.busy.contains(id) => "MusicBrainz is busy, will retry".into(),
        (None, _) if b.nothing.contains(id) => NOTHING.into(),
        (None, State::Wanted) => "not found, looked for weekly".into(),
        (None, State::NoCover) => String::new(),
        (None, _) => "not looked for yet".into(),
    }
}

fn search(albums: Vec<String>, states: Vec<State>) -> BulkRequest {
    BulkRequest::Start {
        low_res: false,
        states,
        albums,
    }
}

fn send_bulk(req: BulkRequest) {
    let st = store();
    spawn_local(async move {
        if let Err(e) = http::post("/api/covers/bulk", &req).await {
            st.flash(&e.text);
        }
    });
}

type Ids = RwSignal<std::collections::HashSet<String>>;

#[component]
fn AlbumCovers() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let overview = RwSignal::new(None::<Result<CoverOverview, String>>);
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
    let filter = RwSignal::new(None::<State>);
    let all = Memo::new(move |_| {
        let albums = overview.with(|o| match o {
            Some(Ok(o)) if o.ready => o.albums.clone(),
            _ => Vec::new(),
        });
        bulk.with(|b| items(albums, &b.suggestions))
    });
    let shown = Memo::new(move |_| {
        let f = filter.get();
        all.with(|l| {
            l.iter()
                .filter(|i| f.is_none_or(|s| i.album.state == s))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let open: Ids = RwSignal::new(Default::default());
    let selected: Ids = RwSignal::new(Default::default());
    let every = RwSignal::new(false);
    let writing = Signal::derive(move || bulk.with(|b| b.writing > 0));
    let fixable = move || {
        selected.with(|sel| {
            all.with(|l| {
                l.iter()
                    .filter(|i| sel.contains(&i.album.id) && i.sugg.is_some())
                    .map(|i| i.album.id.clone())
                    .collect::<Vec<_>>()
            })
        })
    };
    let chip = move |s: State, what: &'static str| {
        let n = move || {
            conn.covers.with(|c| match s {
                State::Missing => c.counts.missing,
                State::LowRes => c.counts.low_res,
                State::Wanted => c.counts.wanted,
                State::NoCover => c.counts.no_cover,
                State::Ok => 0,
            })
        };
        view! {
            <button
                class="chip"
                type="button"
                hidden=move || n() == 0
                aria-pressed=move || pressed(filter.get() == Some(s))
                on:click=move |_| filter.update(|f| *f = if *f == Some(s) { None } else { Some(s) })
            >
                {move || format!("{} {what}", n())}
            </button>
        }
    };
    view! {
        <div class="sumbar" role="group" aria-label="Show only">
            {chip(State::Missing, "missing")}
            {chip(State::LowRes, "low-res")}
            {chip(State::Wanted, "wanted")}
            {chip(State::NoCover, "no cover")}
            <span class="grow"></span>
            {move || {
                let (running, done, total, hits) = bulk.with(|b| (b.running, b.done, b.total, b.found));
                if running {
                    view! {
                        <span class="muted" role="status">
                            {format!("Searching {} of {total}… · {hits} found", (done + 1).min(total))}
                        </span>
                        <button class="btn ghost" type="button" on:click=move |_| send_bulk(BulkRequest::Cancel)>
                            "Stop"
                        </button>
                    }
                    .into_any()
                } else {
                    let n = shown.with(|l| l.iter().filter(|i| i.album.state != State::NoCover && !i.album.contact).count());
                    (n > 0)
                        .then(|| {
                            view! {
                                <button
                                    class="btn ghost"
                                    type="button"
                                    on:click=move |_| {
                                        let states = match filter.get_untracked() {
                                            Some(s) => vec![s],
                                            None => vec![State::Missing, State::LowRes, State::Wanted],
                                        };
                                        send_bulk(search(Vec::new(), states));
                                    }
                                >
                                    {format!("Search all {n}")}
                                </button>
                            }
                        })
                        .into_any()
                }
            }}
            {move || {
                let ids = shown.with(|l| {
                    l.iter().filter(|i| i.sugg.is_some()).map(|i| i.album.id.clone()).collect::<Vec<_>>()
                });
                let k = ids.len();
                (k > 0)
                    .then(|| {
                        view! {
                            <button
                                class="btn"
                                type="button"
                                disabled=move || writing.get()
                                on:click=move |_| send_bulk(BulkRequest::Approve { albums: ids.clone() })
                            >
                                {format!("Fix all found ({k})")}
                            </button>
                        }
                    })
            }}
            {move || {
                let (n, failed, errors) = bulk.with(|b| (b.writing, b.failed.clone(), b.errors.len()));
                view! {
                    {(n > 0).then(|| view! { <span class="muted" role="status">{format!("Writing {n}…")}</span> })}
                    // A failure that is not one album's (the music folder is read-only).
                    {(errors == 0 && !failed.is_empty())
                        .then(|| view! { <span class="err-msg" role="alert">{failed.join(" · ")}</span> })}
                }
            }}
        </div>
        {move || match overview.get() {
            None => Some(view! { <p class="muted" role="status">"Loading…"</p> }.into_any()),
            Some(Err(e)) => Some(view! { <p class="err-msg" role="alert">{e}</p> }.into_any()),
            Some(Ok(o)) if !o.ready => {
                Some(view! { <p class="muted" role="status">"Reading the music folder…"</p> }.into_any())
            }
            Some(Ok(_)) if all.with(Vec::is_empty) => {
                Some(view! { <p class="muted" role="status">"Every album has a good cover."</p> }.into_any())
            }
            Some(Ok(_)) => None,
        }}
        {move || {
            let rows = shown.get();
            let n = rows.len();
            (n > 0)
                .then(|| {
                    let ids = StoredValue::new(rows.iter().map(|i| i.album.id.clone()).collect::<Vec<_>>());
                    let all_on = move || selected.with(|s| ids.with_value(|ids| ids.iter().all(|id| s.contains(id))));
                    let cut = if every.get() { usize::MAX } else { FIRST_ROWS };
                    view! {
                        <div class="ctbl-head">
                            <input
                                class="c-sel"
                                type="checkbox"
                                aria-label="Select every album listed"
                                prop:checked=all_on
                                on:change=move |_| {
                                    let on = all_on();
                                    selected.update(|s| {
                                        ids.with_value(|ids| {
                                            for id in ids {
                                                if on {
                                                    s.remove(id);
                                                } else {
                                                    s.insert(id.clone());
                                                }
                                            }
                                        })
                                    });
                                }
                            />
                            <span class="grow">{format!("{n} albums")}</span>
                            <span>"Cover found"</span>
                        </div>
                        <ul class="ctbl cov" aria-label="Albums to fix">
                            {rows
                                .into_iter()
                                .take(cut)
                                .map(|item| view! { <CovRow item open selected bulk writing/> })
                                .collect_view()}
                        </ul>
                        {(n > cut)
                            .then(|| {
                                view! {
                                    <button class="btn ghost" type="button" on:click=move |_| every.set(true)>
                                        {format!("Show all {n}")}
                                    </button>
                                }
                            })}
                    }
                })
        }}
        {move || {
            let n = selected.with(std::collections::HashSet::len);
            (n > 0)
                .then(|| {
                    let k = fixable().len();
                    view! {
                        <div class="ctbl-bar" role="region" aria-label="Selection">
                            <span class="grow">{format!("{n} selected")}</span>
                            <button
                                class="btn"
                                type="button"
                                disabled=move || k == 0 || writing.get()
                                on:click=move |_| {
                                    send_bulk(BulkRequest::Approve { albums: fixable() });
                                    selected.set(Default::default());
                                }
                            >
                                {if k == n { "Fix selection".to_owned() } else { format!("Fix selection ({k})") }}
                            </button>
                            <button
                                class="btn ghost"
                                type="button"
                                disabled=move || bulk.with(|b| b.running)
                                on:click=move |_| {
                                    let ids = selected.with(|sel| {
                                        shown.with(|l| {
                                            l.iter()
                                                .filter(|i| sel.contains(&i.album.id))
                                                .map(|i| i.album.id.clone())
                                                .collect::<Vec<_>>()
                                        })
                                    });
                                    send_bulk(search(ids, Vec::new()));
                                    selected.set(Default::default());
                                }
                            >
                                "Search selected"
                            </button>
                            <button class="btn ghost" type="button" on:click=move |_| selected.set(Default::default())>
                                "Clear"
                            </button>
                        </div>
                    }
                })
        }}
        // Nothing to find when every album listed waits for its name to be fixed.
        {move || {
            all.with(|l| l.is_empty() || l.iter().any(|i| !i.album.contact))
                .then(|| view! {
                    <FindCovers
                        bulk
                        unsearched=Signal::derive(move || {
                            all.with(|l| {
                                l.iter()
                                    .filter(|i| {
                                        i.sugg.is_none()
                                            && !i.album.contact
                                            && matches!(i.album.state, State::Missing | State::LowRes)
                                    })
                                    .count()
                            })
                        })
                    />
                })
        }}
    }
}

#[component]
fn CovRow(
    item: Item,
    open: Ids,
    selected: Ids,
    bulk: Memo<BulkJob>,
    writing: Signal<bool>,
) -> impl IntoView {
    let id = StoredValue::new(item.album.id.clone());
    let is_open = Memo::new(move |_| open.with(|o| id.with_value(|k| o.contains(k))));
    let toggle = move || {
        open.update(|o| {
            let k = id.get_value();
            if !o.remove(&k) {
                o.insert(k);
            }
        })
    };
    let close = Callback::new(move |()| {
        open.update(|o| {
            id.with_value(|k| o.remove(k));
        })
    });
    let title = item.album.title.clone();
    let sub = format!("{} · {}", item.album.artist, status(&item.album));
    // A link cannot sit inside a button: the row of a contact name opens by its arrow.
    let contact = item.album.contact && item.sugg.is_none();
    let wide = meta_line(item.clone(), bulk, is_open);
    let narrow = meta_line(item.clone(), bulk, is_open);
    let name_lines = view! {
        <span>{item.album.title.clone()}</span>
        <small>{sub}</small>
        <small class="c-found">{narrow}</small>
    };
    let main_cell = if contact {
        view! { <div class="c-main">{name_lines}</div> }.into_any()
    } else {
        view! {
            <button class="c-main" type="button" aria-expanded=move || pressed(is_open.get()) on:click=move |_| toggle()>
                {name_lines}
            </button>
        }
        .into_any()
    };
    let after = item.sugg.as_ref().map(|s| thumb(&s.candidate));
    let has_now = item.album.px.is_some();
    let now_state = if has_now {
        CoverState::LowRes
    } else {
        look(item.album.state)
    };
    let lib = crate::library::lib();
    let number = item.album.id.parse::<u32>().ok().filter(|_| has_now);
    let now = Memo::new(move |_| {
        number
            .and_then(|n| {
                lib.catalog.with(|c| {
                    c.as_ref()
                        .and_then(|c| c.album(n))
                        .map(|a| crate::library::cover_url(a, THUMB_SMALL))
                })
            })
            .unwrap_or_default()
    });
    let now_title = item.album.title.clone();
    let seed: Vec<Candidate> = item
        .sugg
        .as_ref()
        .map(|s| {
            std::iter::once(s.candidate.clone())
                .chain(s.others.clone())
                .collect()
        })
        .unwrap_or_default();
    let verb = if item.album.px.is_some() {
        "Replace"
    } else {
        "Fix"
    };
    let main = match (&item.sugg, item.album.state) {
        (Some(s), _) if s.others.is_empty() => {
            let ids = vec![item.album.id.clone()];
            view! {
                <button
                    class="btn"
                    type="button"
                    disabled=move || writing.get()
                    aria-label=format!("{verb} the cover of {title}")
                    on:click=move |_| send_bulk(BulkRequest::Approve { albums: ids.clone() })
                >
                    {verb}
                </button>
            }
            .into_any()
        }
        (Some(_), _) => view! {
            <button class="btn ghost" type="button" aria-label=format!("Choose a cover for {title}") on:click=move |_| toggle()>
                "Choose"
            </button>
        }
        .into_any(),
        (None, State::NoCover) => {
            let st = store();
            view! {
                <button
                    class="btn ghost"
                    type="button"
                    aria-label=format!("Remove the mark of {title}")
                    on:click=move |_| {
                        let url = format!("{}/mark", album_url(&id.get_value()));
                        spawn_local(async move {
                            match http::post(&url, &MarkRequest { mark: Mark::Clear }).await {
                                Ok(_) => st.flash("Mark removed"),
                                Err(e) => st.flash(&e.text),
                            }
                        });
                    }
                >
                    "Remove mark"
                </button>
            }
            .into_any()
        }
        (None, _) if item.album.contact => ().into_any(),
        (None, _) => view! {
            <button class="btn ghost" type="button" aria-label=format!("Search a cover for {title}") on:click=move |_| toggle()>
                "Search"
            </button>
        }
        .into_any(),
    };
    let error = Memo::new(move |_| bulk.with(|b| id.with_value(|k| b.errors.get(k).cloned())));
    let album = item.album.clone();
    let name = item.album.title.clone();
    view! {
        <li class:open=move || is_open.get()>
            <div class="ctr">
                <input
                    class="c-sel"
                    type="checkbox"
                    aria-label=format!("Select {name}")
                    prop:checked=move || selected.with(|s| id.with_value(|k| s.contains(k)))
                    on:change=move |_| {
                        selected.update(|s| {
                            let k = id.get_value();
                            if !s.remove(&k) {
                                s.insert(k);
                            }
                        })
                    }
                />
                <span class="c-art">
                    <span class="c-now">
                        {move || view! { <CoverArt title=now_title.clone() state=now_state small=true fill=true logo=now.get()/> }}
                    </span>
                    {after
                        .map(|src| {
                            view! {
                                <Ic n="chevron-right"/>
                                <CoverArt title=item.album.title.clone() state=CoverState::Ok small=true fill=true logo=src/>
                            }
                        })}
                </span>
                {main_cell}
                <span class="c-meta">{wide}</span>
                <span class="c-act">{main}</span>
                <button
                    class="c-tog"
                    type="button"
                    aria-label=format!("More for {}", item.album.title)
                    aria-expanded=move || pressed(is_open.get())
                    on:click=move |_| toggle()
                >
                    <Ic n="chevron-right"/>
                </button>
            </div>
            {move || error.get().map(|e| view! { <p class="c-err" role="alert">{e}</p> })}
            {move || {
                is_open
                    .get()
                    .then(|| {
                        let (album, seed) = (album.clone(), seed.clone());
                        view! {
                            <div class="c-more">
                                <Finder album seed done=close/>
                            </div>
                        }
                    })
            }}
        </li>
    }
}

#[component]
fn FindCovers(bulk: Memo<BulkJob>, #[prop(into)] unsearched: Signal<usize>) -> impl IntoView {
    let low_res = RwSignal::new(false);
    move || {
        let b = bulk.get();
        if b.running {
            let pct = (b.done * 100).checked_div(b.total).unwrap_or(0);
            view! {
                <div class="job" role="status">
                    <p class="rt">{format!("Looking for covers: {} of {}", (b.done + 1).min(b.total), b.total)}</p>
                    <div class="bar"><i style:width=format!("{pct}%")></i></div>
                    <p class="muted">{b.current.clone().unwrap_or_default()}</p>
                    <button class="btn ghost" type="button" on:click=move |_| send_bulk(BulkRequest::Cancel)>
                        "Stop"
                    </button>
                </div>
            }
            .into_any()
        } else {
            let n = unsearched.get();
            view! {
                <div class="job">
                    <p class="muted">
                        {if n == 0 {
                            "Every album was looked for. Nothing is written until you tap Fix.".to_owned()
                        } else {
                            format!("{n} not looked for yet. Nothing is written until you tap Fix.")
                        }}
                    </p>
                    <Toggle label="Also look for low-res covers" on=low_res quiet=true/>
                    <button
                        class="btn"
                        type="button"
                        on:click=move |_| send_bulk(BulkRequest::Start {
                            low_res: low_res.get_untracked(),
                            states: Vec::new(),
                            albums: Vec::new(),
                        })
                    >
                        "Find covers"
                    </button>
                </div>
            }
            .into_any()
        }
    }
}

#[component]
pub fn CoverFinder(sel: RwSignal<Option<CoverAlbum>>) -> impl IntoView {
    let open = sheet_for(sel);
    view! {
        <Sheet open=open title="Find cover">
            {move || {
                sel.get()
                    .map(|a| {
                        let head = format!(
                            "{} · {}{}",
                            a.title,
                            a.artist,
                            a.px.map(|p| format!(" · now {p} px")).unwrap_or_default()
                        );
                        view! {
                            <p>{head}</p>
                            <Finder album=a seed=Vec::new() done=Callback::new(move |()| sel.set(None))/>
                        }
                    })
            }}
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

/// Saving is **Fix**, or **Replace** when the album has a cover: that tap is the confirmation.
#[component]
fn Finder(album: CoverAlbum, seed: Vec<Candidate>, done: Callback<()>) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let st = store();
    let id = StoredValue::new(album.id.clone());
    let base = StoredValue::new(album_url(&album.id));
    let search = RwSignal::new(None::<CoverSearch>);
    // The search this finder started; older pushes are not shown.
    let mine = RwSignal::new(0u32);
    let error = RwSignal::new(None::<String>);
    let picked = RwSignal::new(seed.first().map(|c| c.id.clone()));
    let found_before = !seed.is_empty();
    let seed = StoredValue::new(seed);
    let confirming = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let mode = RwSignal::new(Mode::None);
    let replace = album.px.is_some();
    let contact = album.contact;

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

    // No new search when the bulk job already found something: it would only repeat it.
    {
        let url = format!("{}/search", base.get_value());
        spawn_local(async move {
            match http::get::<CoverSearch>(&url).await {
                Ok(s) => {
                    mine.try_set(s.search);
                    search.try_set(Some(s));
                }
                Err(e) if e.status == 404 && !found_before && !contact => {
                    run(SearchRequest::default())
                }
                Err(e) if e.status == 404 => {}
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    }

    let cands = Memo::new(move |_| {
        let mut all = seed.get_value();
        search.with(|s| {
            if let Some(s) = s {
                for c in &s.candidates {
                    if !all.iter().any(|x| x.id == c.id) {
                        all.push(c.clone());
                    }
                }
            }
        });
        all
    });
    let running = move || search.with(|s| s.as_ref().is_some_and(|s| s.running));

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
                    done.run(());
                }
                // The folder has a cover.jpg the list did not know about: ask once.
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
                    done.run(());
                }
                Err(e) => {
                    error.try_set(Some(e.text));
                }
            }
        });
    };

    let group = format!("cand-{}", album.id);
    let key = {
        let group = group.clone();
        move |e: leptos::ev::KeyboardEvent| {
            let ids: Vec<String> =
                cands.with_untracked(|c| c.iter().map(|c| c.id.clone()).collect());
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
            let q = format!("#{group} [role=radio][data-i=\"{next}\"]");
            if let Some(el) = document().query_selector(&q).ok().flatten()
                && let Ok(h) = el.dyn_into::<web_sys::HtmlElement>()
            {
                let _ = h.focus();
            }
        }
    };

    let toggle = move |m: Mode| mode.update(|c| *c = if *c == m { Mode::None } else { m });
    let tool = move |m: Mode, label: &'static str, icon: &'static str| {
        view! {
            <button class="chip" type="button" aria-pressed=move || pressed(mode.get() == m) on:click=move |_| toggle(m)>
                <Ic n=icon/>
                {label}
            </button>
        }
    };
    let marked = matches!(album.state, State::Wanted | State::NoCover);
    let verb = if replace { "Replace" } else { "Fix" };

    view! {
        {move || {
            (running() || (!contact && cands.with(Vec::is_empty) && search.with(Option::is_none)))
                .then(|| view! { <p class="muted" role="status">"Searching…"</p> })
        }}
        {move || {
            let waiting = search.with(|s| {
                s.as_ref().is_some_and(|s| s.notes.iter().any(|n| n.contains(" is busy")))
            });
            (!running() && !waiting && cands.with(Vec::is_empty) && search.with(Option::is_some))
                .then(|| {
                    view! {
                        <p class="muted" role="status">
                            "Nothing found. Try other words, paste an image address or upload a photo."
                        </p>
                    }
                })
        }}
        <div class="grid cand" id=group.clone() role="radiogroup" aria-label="Covers found, best first" on:keydown=key>
            {move || {
                cands
                    .get()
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
        {move || {
            confirming
                .get()
                .then(|| {
                    view! {
                        <p class="err-msg" role="alert">
                            "This folder already has a cover.jpg. Replace it? The old one is kept, so you can undo."
                        </p>
                    }
                })
        }}
        <div class="btns">
            <button
                class="btn"
                type="button"
                hidden=move || cands.with(Vec::is_empty)
                disabled=move || picked.with(Option::is_none) || busy.get()
                on:click=move |_| {
                    let again = confirming.get_untracked();
                    confirming.set(false);
                    save(replace || again);
                }
            >
                {move || {
                    if busy.get() {
                        "Writing…".to_owned()
                    } else if confirming.get() {
                        "Replace".to_owned()
                    } else {
                        format!("{verb} with this cover")
                    }
                }}
            </button>
        </div>
        <div class="chips" role="group" aria-label="Other ways">
            {tool(Mode::Words, "Other words", "search")}
            {tool(Mode::Url, "Image address", "link")}
            {tool(Mode::Upload, "Upload", "upload")}
            <button class="chip" type="button" on:click=move |_| mark(Mark::Wanted, "Added to Wanted: re-checked weekly")>
                <Ic n="clock"/>
                "Wanted"
            </button>
            <button class="chip" type="button" on:click=move |_| mark(Mark::NoCover, "Marked: no cover exists for this album")>
                <Ic n="ban"/>
                "No cover exists"
            </button>
            {marked
                .then(|| {
                    view! {
                        <button class="chip" type="button" on:click=move |_| mark(Mark::Clear, "Mark removed")>
                            <Ic n="x"/>
                            "Remove the mark"
                        </button>
                    }
                })}
        </div>
        <ul class="list" hidden=move || mode.get() == Mode::None>
            {move || (mode.get() == Mode::Words).then(|| view! { <Words album=album.clone() run=run/> })}
            {move || (mode.get() == Mode::Url).then(|| view! { <Address base=base add=add/> })}
            {move || (mode.get() == Mode::Upload).then(|| view! { <Upload base=base add=add/> })}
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
