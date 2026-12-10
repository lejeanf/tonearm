//! Requests segment. Everything goes through the server (`/api/lidarr…` and the `Lidarr`
//! WebSocket message); this page never talks to Lidarr itself.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{
    AlbumHit, ArtistDetail, LidarrState, Presence, ReleaseKind, RequestBody, RequestItem,
    SearchResults, Stage,
};
use tonearm_proto::setting;

use super::lidarr::lidarr_words;
use super::unstick::{self, Panel};
use super::updates::ago;
use crate::http;
use crate::route::{Route, Section, intern};
use crate::ui::{Ic, Store, Toggle, store};
use crate::ws::Conn;

const CAP: usize = 6;
/// Artist hits whose bands, duos and aliases are looked up (MusicBrainz, one a second).
const PROJECTS_FOR: usize = 3;

#[component]
fn Steps(step: u8, pct: u8) -> impl IntoView {
    view! {
        <ol class="steps" aria-hidden="true">
            {(0..4u8)
                .map(|i| view! { <li class:done=i < step class:cur=i == step></li> })
                .collect_view()}
        </ol>
        {(step == 1)
            .then(|| {
                view! {
                    <div
                        class="bar"
                        role="progressbar"
                        aria-label="Download progress"
                        aria-valuemin="0"
                        aria-valuemax="100"
                        aria-valuenow=pct
                    >
                        <i style:width=format!("{pct}%")></i>
                    </div>
                }
            })}
    }
}

fn since(ms: u64) -> String {
    ago(ms / 1000).to_lowercase()
}

fn stage_words(item: &RequestItem) -> String {
    match item.stage {
        Stage::Requested => match item.last_search_ms {
            Some(t) => format!(
                "No source found yet \u{b7} Lidarr keeps looking \u{b7} last search {}",
                since(t)
            ),
            None => "Looking for a source".to_owned(),
        },
        Stage::Downloading => format!("Downloading \u{b7} {} %", item.pct),
        Stage::Importing => "Waiting for Lidarr to import".to_owned(),
        _ => "In your library".to_owned(),
    }
}

fn headline(note: &str) -> &'static str {
    let n = note.to_ascii_lowercase();
    if n.contains("eligible for import")
        || n.contains("could not import")
        || n.contains("importfailed")
        || n.contains("import failed")
        || n.contains("importblocked")
    {
        "Downloaded, but Lidarr couldn't import it"
    } else if n.contains("metadata profile") {
        "Lidarr refused this release (metadata profile)"
    } else if n.contains("not monitoring") {
        "Lidarr is not monitoring this album"
    } else if n.contains("download failed") {
        "The download failed"
    } else if n.contains("no longer has") || n.contains("not know this album") {
        "Lidarr no longer lists this album"
    } else {
        "Lidarr reported a problem"
    }
}

/// What an album is, counting what Tonearm is already following (which is newer than the
/// `listed` answer the page was built from).
pub(super) fn effective(state: &LidarrState, id: &str, listed: Presence) -> Presence {
    match state
        .requests
        .iter()
        .find(|r| r.id == id && r.removed_ms.is_none())
    {
        Some(r) => match r.stage {
            Stage::Imported => Presence::InLibrary,
            Stage::Failed => listed,
            _ => Presence::Requested,
        },
        None => listed,
    }
}

/// Sends a request and says what came of it. True when Lidarr answered.
pub(super) async fn send_request(st: Store, body: &RequestBody) -> bool {
    let answer = http::post("/api/lidarr/request", body).await;
    let ok = answer.is_ok();
    match answer {
        Ok(t) if t.contains("\"requested\":0") => st.flash("Already in Lidarr"),
        r => say_done(st, r, "Request sent to Lidarr"),
    }
    ok
}

pub(super) fn kind_text(k: ReleaseKind) -> &'static str {
    match k {
        ReleaseKind::Album => "Album",
        ReleaseKind::Ep => "EP",
        ReleaseKind::Single => "Single",
        ReleaseKind::Other => "Other release",
    }
}

#[component]
pub fn Requests() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let configured = Memo::new(move |_| conn.lidarr.with(|l| l.configured));
    move || {
        if configured.get() {
            view! { <Connected/> }.into_any()
        } else {
            view! { <NotConnected/> }.into_any()
        }
    }
}

#[component]
pub(super) fn NotConnected() -> impl IntoView {
    view! {
        <ul class="list gap">
            <li class="job">
                <div class="rt">"Lidarr is not connected"</div>
                <p class="muted">
                    "Connect Lidarr to ask for music that is not in your library yet. Tonearm needs its address and API key."
                </p>
                <div class="btns">
                    <a class="btn" href=Route::Section(Section::Requests).href()>
                        "Open Lidarr settings"
                    </a>
                </div>
            </li>
        </ul>
    }
}

#[component]
fn Connected() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let state = conn.lidarr;
    unstick::provide();
    let results = RwSignal::new(None::<Result<SearchResults, String>>);
    let searching = RwSignal::new(false);
    // A search Lidarr has not made before can take half a minute: say why after a while.
    let slow = RwSignal::new(false);
    // The search the shown results answer: labels are looked up for it, once.
    let answered = RwSignal::new(String::new());
    let answered_q = Memo::new(move |_| answered.get());
    let ticket = StoredValue::new(0u32);
    Effect::new(move |_| {
        let q = st.search.get().trim().to_owned();
        ticket.update_value(|t| *t += 1);
        let mine = ticket.get_value();
        slow.set(false);
        if q.chars().count() < 2 {
            results.set(None);
            answered.set(String::new());
            searching.set(false);
            return;
        }
        searching.set(true);
        set_timeout(
            move || {
                if ticket.get_value() == mine {
                    slow.try_set(true);
                }
            },
            Duration::from_secs(4),
        );
        set_timeout(
            move || {
                if ticket.get_value() != mine {
                    return;
                }
                spawn_local(async move {
                    let url = format!("/api/lidarr/search?q={}", http::seg(&q));
                    let r = http::get::<SearchResults>(&url).await.map_err(lidarr_words);
                    if ticket.get_value() == mine {
                        results.try_set(Some(r));
                        answered.try_set(q);
                        searching.try_set(false);
                        slow.try_set(false);
                    }
                });
            },
            Duration::from_millis(450),
        );
    });
    view! {
        {move || {
            state
                .with(|s| s.problem.clone())
                .map(|p| view! { <p class="err-msg pad" role="alert">{p.words()}</p> })
        }}
        {move || {
            searching
                .get()
                .then(|| {
                    let words = if slow.get() {
                        "Still searching: Lidarr is asking MusicBrainz\u{2026}"
                    } else {
                        "Searching\u{2026}"
                    };
                    view! { <p class="muted pad" role="status">{words}</p> }
                })
        }}
        {move || {
            results
                .get()
                .map(|r| match r {
                    Err(e) => view! { <p class="err-msg pad" role="alert">{e}</p> }.into_any(),
                    Ok(r) => view! { <Found found=r/> }.into_any(),
                })
        }}
        {move || {
            let q = answered_q.get();
            (!q.is_empty()).then(|| view! { <super::explore::Labels q=q/> })
        }}
        {move || (st.search.get().trim().chars().count() < 2).then(|| view! { <super::discover::Discover/> })}
        <InProgress/>
        <NeedsAttention/>
        <Imported/>
        <Recent/>
    }
}

fn listed(keep: impl Fn(&RequestItem) -> bool) -> Vec<RequestItem> {
    expect_context::<Conn>()
        .lidarr
        .with(|s| s.requests.iter().filter(|r| keep(r)).cloned().collect())
}

/// The ids of the requests to list: rows are kept while their request changes, so an opened
/// panel stays open.
fn ids(keep: fn(&RequestItem) -> bool) -> Memo<Vec<String>> {
    let conn = expect_context::<Conn>();
    Memo::new(move |_| {
        conn.lidarr.with(|s| {
            s.requests
                .iter()
                .filter(|r| r.removed_ms.is_none() && keep(r))
                .map(|r| r.id.clone())
                .collect()
        })
    })
}

fn item_of(id: String) -> Memo<Option<RequestItem>> {
    let conn = expect_context::<Conn>();
    Memo::new(move |_| {
        conn.lidarr
            .with(|s| s.requests.iter().find(|r| r.id == id).cloned())
    })
}

#[component]
fn InProgress() -> impl IntoView {
    let list = ids(|r| {
        matches!(
            r.stage,
            Stage::Requested | Stage::Downloading | Stage::Importing
        )
    });
    view! {
        <section aria-labelledby="h-ip">
            <h2 class="gh" id="h-ip">"In progress"</h2>
            <ul class="list">
                {move || {
                    list.with(Vec::is_empty)
                        .then(|| {
                            view! {
                                <li class="job muted">
                                    "Search for an artist or album to request it. Lidarr finds it, and it appears in your library once imported."
                                </li>
                            }
                        })
                }}
                <For each=move || list.get() key=|id| id.clone() children=|id| view! { <Progress id=id/> }/>
            </ul>
        </section>
    }
}

#[component]
fn NeedsAttention() -> impl IntoView {
    let list = ids(|r| r.stage == Stage::Failed);
    view! {
        <section aria-labelledby="h-na" hidden=move || list.with(Vec::is_empty)>
            <h2 class="gh" id="h-na">"Needs attention"</h2>
            <ul class="list">
                <For each=move || list.get() key=|id| id.clone() children=|id| view! { <Attention id=id/> }/>
            </ul>
        </section>
    }
}

#[component]
fn Imported() -> impl IntoView {
    move || {
        let list = listed(|r| r.removed_ms.is_none() && r.stage == Stage::Imported);
        (!list.is_empty()).then(|| {
            view! {
                <section aria-labelledby="h-im">
                    <h2 class="gh" id="h-im">"Imported"</h2>
                    <ul class="list">
                        {list.into_iter().map(|r| view! { <Done item=r/> }).collect_view()}
                    </ul>
                </section>
            }
        })
    }
}

#[component]
fn Recent() -> impl IntoView {
    move || {
        let mut list = listed(|r| r.removed_ms.is_some());
        list.sort_by_key(|r| std::cmp::Reverse(r.removed_ms));
        (!list.is_empty())
            .then(|| {
                let n = list.len();
                view! {
                    <details class="recent">
                        <summary class="gh">{format!("Recently requested \u{b7} {n}")}</summary>
                        <ul class="list">
                            {list
                                .into_iter()
                                .map(|r| {
                                    let outcome = if r.finished_ms.is_some() { "in your library" } else { "removed" };
                                    let when = since(r.removed_ms.unwrap_or(r.at_ms));
                                    view! {
                                        <li class="row">
                                            <span class="rt">
                                                {r.title.clone()}
                                                <small>{format!("{} \u{b7} {outcome} \u{b7} {when}", r.artist)}</small>
                                            </span>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    </details>
                }
            })
    }
}

pub(super) fn say_done(st: Store, r: Result<String, http::Failure>, ok: &str) {
    match r {
        Ok(_) => st.flash(ok),
        Err(e) => st.flash(&lidarr_words(e)),
    }
}

/// The button that folds a row's reasons and choices in and out.
fn why_button(open: RwSignal<bool>, title: &str) -> impl IntoView + use<> {
    let label = format!("Why and options for {title}");
    view! {
        <button
            class="btn ghost sm whybtn"
            type="button"
            aria-label=label
            aria-expanded=move || if open.get() { "true" } else { "false" }
            on:click=move |_| open.update(|v| *v = !*v)
        >
            "Why and options"
            <Ic n="chevron-right"/>
        </button>
    }
}

#[component]
fn Progress(id: String) -> impl IntoView {
    let item = item_of(id.clone());
    let stuck = unstick::stuck_of(id.clone());
    let open = RwSignal::new(false);
    let stage = Memo::new(move |_| item.with(|r| r.as_ref().map_or(Stage::Requested, |r| r.stage)));
    let (artist, title) = item.with_untracked(|r| {
        r.as_ref()
            .map_or_else(Default::default, |r| (r.artist.clone(), r.title.clone()))
    });
    let head = format!("{title} \u{b7} {artist}");
    let button_title = title.clone();
    // The panel stays as it is while the stage moves between waiting and downloading.
    let importing = Memo::new(move |_| stage.get() == Stage::Importing);
    let shown = Memo::new(move |_| open.get() && !importing.get());
    view! {
        <li class="job">
            <div class="rt">{head}</div>
            {move || {
                item.get()
                    .map(|r| {
                        let step = match r.stage {
                            Stage::Requested => 0,
                            Stage::Downloading => 1,
                            _ => 2,
                        };
                        view! { <Steps step=step pct=r.pct/> }
                    })
            }}
            <div class="whyline">
                <p class="muted">
                    {move || {
                        item.get()
                            .map(|r| {
                                stuck.with(|s| unstick::summary(&r, s, stage_words(&r)))
                            })
                    }}
                </p>
                {move || (!importing.get()).then(|| why_button(open, &button_title))}
            </div>
            <p class="muted">
                {move || item.get().map(|r| format!("Requested {}", since(r.at_ms)))}
            </p>
            {move || {
                let note = item.get().map(|r| r.note).unwrap_or_default();
                let said = stuck.with(|s| !s.queue.is_empty());
                (!note.is_empty() && !said).then(|| view! { <p class="muted">{note}</p> })
            }}
            {move || {
                shown
                    .get()
                    .then(|| {
                        view! { <Panel id=id.clone() artist=artist.clone() title=title.clone() stage=stage/> }
                    })
            }}
        </li>
    }
}

#[component]
fn Attention(id: String) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let current = item_of(id.clone());
    let Some(item) = current.get_untracked() else {
        return ().into_any();
    };
    let open = RwSignal::new(false);
    let stage = Memo::new(move |_| Stage::Failed);
    let panel = StoredValue::new((id, item.artist.clone(), item.title.clone()));
    let note = Memo::new(move |_| {
        current.with(|r| r.as_ref().map(|r| r.note.clone()).unwrap_or_default())
    });
    let (retry_id, clear_id) = (item.id.clone(), item.id.clone());
    let follow = move |what: &'static str, id: String, ok: &'static str| {
        spawn_local(async move {
            let body = tonearm_proto::lidarr::FollowRequest { id };
            say_done(
                st,
                http::post(&format!("/api/lidarr/{what}"), &body).await,
                ok,
            );
        });
    };
    let queue = move || {
        conn.settings
            .with(|s| s.get(setting::LIDARR_URL).cloned())
            .filter(|a| !a.is_empty())
            .map(|a| format!("{}/activity/queue", a.trim_end_matches('/')))
    };
    view! {
        <li class="job warn-job">
            <div class="rt">{format!("{} \u{b7} {}", item.title, item.artist)}</div>
            <p>{move || headline(&note.get())}</p>
            <details class="why" hidden=move || note.with(String::is_empty)>
                <summary>"Details"</summary>
                <p class="muted">{move || note.get()}</p>
            </details>
            <div class="btns wrap">
                {move || {
                    queue()
                        .map(|href| {
                            view! {
                                <a class="btn ghost sm" href=href target="_blank" rel="noopener">
                                    "Open in Lidarr"
                                </a>
                            }
                        })
                }}
                <button
                    class="btn ghost sm"
                    type="button"
                    on:click=move |_| follow("retry", retry_id.clone(), "Searching again")
                >
                    "Search again"
                </button>
                <button
                    class="btn ghost sm"
                    type="button"
                    on:click=move |_| follow("dismiss", clear_id.clone(), "Removed from the list")
                >
                    "Remove from list"
                </button>
            </div>
            {why_button(open, &item.title)}
            {move || {
                open.get()
                    .then(|| {
                        let (id, artist, title) = panel.get_value();
                        view! { <Panel id=id artist=artist title=title stage=stage no_search=true/> }
                    })
            }}
        </li>
    }
        .into_any()
}

#[component]
fn Done(item: RequestItem) -> impl IntoView {
    let st = store();
    let id = item.id.clone();
    let clear = move |_| {
        let id = id.clone();
        spawn_local(async move {
            let body = tonearm_proto::lidarr::FollowRequest { id };
            say_done(
                st,
                http::post("/api/lidarr/dismiss", &body).await,
                "Removed from the list",
            );
        });
    };
    view! {
        <li class="row">
            <span class="rt">
                {item.title.clone()}
                <small>
                    {format!(
                        "{} \u{b7} {}",
                        item.artist,
                        if item.in_library { "In your library" } else { "Imported, the library is updating" },
                    )}
                </small>
                {(!item.note.is_empty()).then(|| view! { <small>{item.note.clone()}</small> })}
            </span>
            <button
                class="btn ghost sm"
                type="button"
                aria-label=format!("Remove {} from list", item.title)
                on:click=clear
            >
                "Remove from list"
            </button>
        </li>
    }
}

#[component]
pub(super) fn Section(
    id: &'static str,
    title: &'static str,
    count: usize,
    children: Children,
) -> impl IntoView {
    let all = RwSignal::new(false);
    view! {
        <section aria-labelledby=id>
            <h2 class="gh" id=id>{title}</h2>
            <ul class="list capped" class:all=move || all.get()>
                {children()}
            </ul>
            {move || {
                (count > CAP && !all.get())
                    .then(|| {
                        view! {
                            <div class="btns">
                                <button class="btn ghost sm" type="button" on:click=move |_| all.set(true)>
                                    {format!("Show all ({count})")}
                                </button>
                            </div>
                        }
                    })
            }}
        </section>
    }
}

#[component]
fn Found(found: SearchResults) -> impl IntoView {
    let nothing = found.artists.is_empty() && found.albums.is_empty();
    let (singles, albums): (Vec<_>, Vec<_>) = found
        .albums
        .into_iter()
        .partition(|a| matches!(a.kind, ReleaseKind::Ep | ReleaseKind::Single));
    let albums_section = |id: &'static str, title: &'static str, hits: Vec<AlbumHit>| {
        (!hits.is_empty()).then(|| {
            let n = hits.len();
            view! {
                <Section id=id title=title count=n>
                    {hits.into_iter().map(|a| view! { <AlbumRow hit=a/> }).collect_view()}
                </Section>
            }
        })
    };
    view! {
        {nothing.then(|| view! { <p class="muted pad" role="status">"Lidarr found nothing for that search."</p> })}
        {(!found.artists.is_empty())
            .then(|| {
                let n = found.artists.len();
                view! {
                    <Section id="h-ra" title="Artists" count=n>
                        {found
                            .artists
                            .into_iter()
                            .enumerate()
                            .map(|(i, a)| {
                                let href = Route::RequestArtist(intern(&a.id)).href();
                                let projects = (i < PROJECTS_FOR)
                                    .then(|| view! { <super::explore::ProjectsOf id=a.id.clone() name=a.name.clone()/> });
                                let sub = [
                                    a.disambiguation.clone(),
                                    if a.in_lidarr { "In Lidarr".to_owned() } else { String::new() },
                                ]
                                    .into_iter()
                                    .filter(|s| !s.is_empty())
                                    .collect::<Vec<_>>()
                                    .join(" \u{b7} ");
                                view! {
                                    <li>
                                        <a class="row" href=href>
                                            <span class="rt">{a.name.clone()} <small>{sub}</small></span>
                                            <span class="chev"><Ic n="chevron-right"/></span>
                                        </a>
                                        {projects}
                                    </li>
                                }
                            })
                            .collect_view()}
                    </Section>
                }
            })}
        {albums_section("h-rr", "Albums", albums)}
        {albums_section("h-rs", "Singles & EPs", singles)}
    }
}

fn hit_sub(hit: &AlbumHit, with_artist: bool) -> String {
    [
        with_artist.then(|| hit.artist.clone()),
        hit.year.map(|y| y.to_string()),
        Some(kind_text(hit.kind).to_owned()),
        (hit.tracks > 0).then(|| crate::live::plural(hit.tracks as usize, "track")),
    ]
    .into_iter()
    .flatten()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ")
}

#[component]
pub(super) fn AlbumRow(hit: AlbumHit) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let busy = RwSignal::new(false);
    let h = hit.clone();
    let presence = Memo::new(move |_| conn.lidarr.with(|s| effective(s, &h.id, h.presence)));
    let body = RequestBody::Album {
        completes: None,
        artist: hit.artist_id.clone(),
        album: hit.id.clone(),
    };
    let title = hit.title.clone();
    let request = move |_| {
        busy.set(true);
        let body = body.clone();
        spawn_local(async move {
            send_request(st, &body).await;
            busy.try_set(false);
        });
    };
    let sub = hit_sub(&hit, true);
    view! {
        <li class="row">
            {hit.cover.then(|| view! { <super::discover::CoverThumb id=hit.id.clone()/> })}
            <span class="rt">{hit.title.clone()} <small>{sub}</small></span>
            {move || {
                if presence.get() == Presence::InLibrary {
                    view! { <span class="val">"In your library"</span> }.into_any()
                } else {
                    let title = title.clone();
                    view! {
                        <button
                            class="btn ghost sm"
                            type="button"
                            disabled=move || busy.get() || presence.get() == Presence::Requested
                            aria-label=move || match presence.get() {
                                Presence::Requested => format!("Requested: {title}"),
                                _ => format!("Request {title}"),
                            }
                            on:click=request.clone()
                        >
                            {move || match presence.get() {
                                Presence::Requested => view! { <Ic n="check"/>"Requested" }.into_any(),
                                _ => "Request".into_any(),
                            }}
                        </button>
                    }
                        .into_any()
                }
            }}
        </li>
    }
}

/// Loads the artist; with `wait` more tries it looks again every 2 s while Lidarr has not
/// listed any release yet (it fills them in a moment after the artist is added).
fn load_artist(
    id: &'static str,
    detail: RwSignal<Option<Result<ArtistDetail, String>>>,
    st: Store,
    wait: u8,
) {
    spawn_local(async move {
        let url = format!("/api/lidarr/artist/{id}");
        let r = http::get::<ArtistDetail>(&url).await.map_err(lidarr_words);
        let again = wait > 0 && matches!(&r, Ok(d) if d.in_lidarr && d.releases.is_empty());
        if let Ok(d) = &r {
            st.artist_title.try_set(d.name.clone());
        }
        detail.try_set(Some(r));
        if again {
            set_timeout(
                move || load_artist(id, detail, st, wait - 1),
                Duration::from_secs(2),
            );
        }
    });
}

/// Lidarr lists releases only for artists it holds, so an unknown artist is first added with
/// nothing monitored (docs/ARCHITECTURE.md, "Requests (Lidarr)").
#[component]
pub fn RequestArtist(id: &'static str) -> impl IntoView {
    let st = store();
    st.artist_title.set(String::new());
    let detail = RwSignal::new(None::<Result<ArtistDetail, String>>);
    load_artist(id, detail, st, 0);
    move || match detail.get() {
        None => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg pad" role="alert">{e}</p> }.into_any(),
        Some(Ok(d)) if !d.in_lidarr => view! { <AddArtist id=id detail=d all=detail/> }.into_any(),
        Some(Ok(d)) => view! { <Picker id=id detail=d all=detail/> }.into_any(),
    }
}

#[component]
fn AddArtist(
    id: &'static str,
    detail: ArtistDetail,
    all: RwSignal<Option<Result<ArtistDetail, String>>>,
) -> impl IntoView {
    let st = store();
    let busy = RwSignal::new(false);
    let add = move |_| {
        busy.set(true);
        spawn_local(async move {
            match http::post_empty(&format!("/api/lidarr/artist/{id}/add")).await {
                Ok(_) => load_artist(id, all, st, 15),
                Err(e) => st.flash(&lidarr_words(e)),
            }
            busy.try_set(false);
        });
    };
    view! {
        <section class="head plain" aria-labelledby="h-ra">
            <div class="htxt">
                <h2 id="h-ra">{detail.name.clone()}</h2>
                <p class="muted">"Not in Lidarr yet"</p>
            </div>
        </section>
        <p class="note">
            "Lidarr lists an artist's releases once it knows the artist. Adding it does not download anything: nothing is monitored until you pick albums."
        </p>
        <div class="reqbar">
            <button class="btn" type="button" disabled=move || busy.get() on:click=add>
                {move || if busy.get() { "Adding\u{2026}" } else { "Load releases" }}
            </button>
        </div>
    }
}

const GROUPS: [(ReleaseKind, &str); 4] = [
    (ReleaseKind::Album, "Albums"),
    (ReleaseKind::Ep, "EPs"),
    (ReleaseKind::Single, "Singles"),
    (ReleaseKind::Other, "Live / compilations"),
];

#[component]
fn Picker(
    id: &'static str,
    detail: ArtistDetail,
    all: RwSignal<Option<Result<ArtistDetail, String>>>,
) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let releases = Arc::new(detail.releases.clone());
    let sel = RwSignal::new(HashSet::<String>::new());
    let future = RwSignal::new(detail.future);
    let was_future = detail.future;
    let busy = RwSignal::new(false);
    let open = [
        RwSignal::new(true),
        RwSignal::new(false),
        RwSignal::new(false),
        RwSignal::new(false),
    ];
    let presence_of = {
        let releases = releases.clone();
        move |i: usize| {
            conn.lidarr
                .with(|s| effective(s, &releases[i].id, releases[i].presence))
        }
    };
    let preset = {
        let releases = releases.clone();
        let presence_of = presence_of.clone();
        move |k: u8| -> HashSet<String> {
            let free = |i: usize| matches!(presence_of(i), Presence::New | Presence::InLidarr);
            let latest = (0..releases.len())
                .filter(|&i| releases[i].kind == ReleaseKind::Album && free(i))
                .max_by_key(|&i| releases[i].year);
            (0..releases.len())
                .filter(|&i| match k {
                    1 => releases[i].kind == ReleaseKind::Album && free(i),
                    2 => Some(i) == latest,
                    3 => free(i),
                    _ => false,
                })
                .map(|i| releases[i].id.clone())
                .collect()
        }
    };
    let count = move || sel.with(HashSet::len);
    let can_request = move || count() > 0 || (future.get() && !was_future);
    let request = {
        let artist = id.to_owned();
        move |_| {
            let albums: Vec<String> = sel.get_untracked().into_iter().collect();
            let body = RequestBody::Artist {
                artist: artist.clone(),
                albums,
                future: future.get_untracked(),
            };
            busy.set(true);
            spawn_local(async move {
                if send_request(st, &body).await {
                    sel.try_set(HashSet::new());
                    load_artist(id, all, st, 0);
                }
                busy.try_set(false);
            });
        }
    };
    let total = releases.len();
    view! {
        <section class="head plain" aria-labelledby="h-ra">
            <div class="htxt">
                <h2 id="h-ra">{detail.name.clone()}</h2>
                <p class="muted">{crate::live::plural(total, "release")}</p>
            </div>
        </section>
        {(total == 0)
            .then(|| {
                view! {
                    <p class="muted pad" role="status">
                        "Lidarr is still loading this artist's releases\u{2026}"
                    </p>
                }
            })}
        <div class="chips" role="group" aria-label="Quick select">
            {[("None", 0u8), ("Studio albums", 1), ("Latest album", 2), ("All", 3)]
                .into_iter()
                .map(|(label, k)| {
                    let preset = preset.clone();
                    let pressed = preset.clone();
                    view! {
                        <button
                            class="chip"
                            type="button"
                            aria-pressed=move || if sel.get() == pressed(k) { "true" } else { "false" }
                            on:click=move |_| sel.set(preset(k))
                        >
                            {label}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <p class="muted" role="status">
            {move || match count() {
                1 => "1 album selected".to_owned(),
                n => format!("{n} albums selected"),
            }}
        </p>
        {GROUPS
            .iter()
            .enumerate()
            .filter(|(_, (k, _))| releases.iter().any(|r| r.kind == *k))
            .map(|(g, (kind, name))| {
                let ids: Vec<usize> = (0..releases.len()).filter(|&i| releases[i].kind == *kind).collect();
                let rows = ids.len();
                let list = ids
                    .into_iter()
                    .map(|i| {
                        let r = releases[i].clone();
                        let rid = r.id.clone();
                        let rid2 = r.id.clone();
                        let presence_of = presence_of.clone();
                        let locked = {
                            let presence_of = presence_of.clone();
                            move || matches!(presence_of(i), Presence::Requested | Presence::InLibrary)
                        };
                        view! {
                            <li>
                                <button
                                    class="row"
                                    type="button"
                                    role="checkbox"
                                    aria-checked=move || if sel.with(|s| s.contains(&rid)) { "true" } else { "false" }
                                    disabled=locked
                                    on:click=move |_| {
                                        sel.update(|s| {
                                            if !s.remove(&rid2) {
                                                s.insert(rid2.clone());
                                            }
                                        })
                                    }
                                >
                                    <span class="chk" class:on={
                                        let id = r.id.clone();
                                        move || sel.with(|s| s.contains(&id))
                                    } aria-hidden="true">
                                        <Ic n="check"/>
                                    </span>
                                    <span class="rt">
                                        {r.title.clone()} <small>{hit_sub(&r, false)}</small>
                                    </span>
                                    <span class="val">
                                        {move || match presence_of(i) {
                                            Presence::InLibrary => "In library",
                                            Presence::Requested => "Requested",
                                            _ => "",
                                        }}
                                    </span>
                                </button>
                            </li>
                        }
                    })
                    .collect_view();
                view! {
                    <button
                        class="disclose"
                        type="button"
                        aria-expanded=move || if open[g].get() { "true" } else { "false" }
                        aria-controls=format!("rg-{g}")
                        on:click=move |_| open[g].update(|v| *v = !*v)
                    >
                        <span class="grow">{*name} " \u{b7} " {rows}</span>
                        <span class="chev"><Ic n="chevron-right"/></span>
                    </button>
                    <ul class="list" id=format!("rg-{g}") hidden=move || !open[g].get()>
                        {list}
                    </ul>
                }
            })
            .collect_view()}
        <div class="group">
            <Toggle
                quiet=true
                label="Also get future releases"
                on=future
                hint="New releases by this artist are requested automatically. Off: only the albums you pick."
            />
        </div>
        <div class="reqbar">
            <button class="btn" type="button" disabled=move || busy.get() || !can_request() on:click=request>
                {move || match (count(), future.get()) {
                    (0, true) => "Get future releases".to_owned(),
                    (0, false) => "Request albums".to_owned(),
                    (1, _) => "Request 1 album".to_owned(),
                    (n, _) => format!("Request {n} albums"),
                }}
            </button>
        </div>
        <div class="reqpad" aria-hidden="true"></div>
    }
}
