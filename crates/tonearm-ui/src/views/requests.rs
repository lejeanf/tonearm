//! Requests segment: ask Lidarr for music that is not in the library yet, and follow each
//! request from "requested" to "imported". Everything goes through the server (`/api/lidarr…`
//! and the `Lidarr` WebSocket message); this page never talks to Lidarr itself.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{
    AlbumHit, ArtistDetail, LidarrState, Presence, ReleaseKind, RequestBody, RequestItem,
    SearchResults, Stage,
};

use super::lidarr::lidarr_words;
use crate::http;
use crate::preview::CoverState;
use crate::route::{Route, Section, intern};
use crate::ui::{Avatar, CoverArt, Ic, Store, Toggle, store};
use crate::ws::Conn;

const STEPS: [&str; 4] = ["Requested", "Downloading", "Waiting for import", "Imported"];

/// Four segments, the finished ones filled. The text line is the accessible status.
#[component]
fn Steps(step: u8, pct: u8) -> impl IntoView {
    let label = if step == 1 {
        format!("Step 2 of 4 · Downloading {pct} %")
    } else {
        format!("Step {} of 4 · {}", step + 1, STEPS[usize::from(step)])
    };
    view! {
        <ol class="steps" aria-hidden="true">
            {(0..4u8)
                .map(|i| view! { <li class:done=i < step class:cur=i == step></li> })
                .collect_view()}
        </ol>
        <p class="muted">{label}</p>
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

/// What a result is, counting what Tonearm is already following (which is newer than the
/// result itself).
fn effective(state: &LidarrState, hit: &AlbumHit) -> Presence {
    match state.requests.iter().find(|r| r.id == hit.id) {
        Some(r) => match r.stage {
            Stage::Imported => Presence::InLibrary,
            Stage::Failed => hit.presence,
            _ => Presence::Requested,
        },
        None => hit.presence,
    }
}

fn kind_text(k: ReleaseKind) -> &'static str {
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
fn NotConnected() -> impl IntoView {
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
    let results = RwSignal::new(None::<Result<SearchResults, String>>);
    let searching = RwSignal::new(false);
    let ticket = StoredValue::new(0u32);
    Effect::new(move |_| {
        let q = st.search.get().trim().to_owned();
        ticket.update_value(|t| *t += 1);
        let mine = ticket.get_value();
        if q.chars().count() < 2 {
            results.set(None);
            searching.set(false);
            return;
        }
        searching.set(true);
        // Lidarr's search asks MusicBrainz: wait for a pause in the typing.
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
                        searching.try_set(false);
                    }
                });
            },
            Duration::from_millis(450),
        );
    });
    let items = move |keep: fn(Stage) -> bool| {
        state.with(|s| {
            s.requests
                .iter()
                .filter(|r| keep(r.stage))
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    view! {
        {move || {
            state
                .with(|s| s.problem.clone())
                .map(|p| view! { <p class="err-msg pad" role="alert">{p.words()}</p> })
        }}
        {move || searching.get().then(|| view! { <p class="muted pad" role="status">"Searching\u{2026}"</p> })}
        {move || {
            results
                .get()
                .map(|r| match r {
                    Err(e) => view! { <p class="err-msg pad" role="alert">{e}</p> }.into_any(),
                    Ok(r) => view! { <Found found=r/> }.into_any(),
                })
        }}
        <section aria-labelledby="h-ip">
            <h2 class="gh" id="h-ip">"In progress"</h2>
            <ul class="list">
                {move || {
                    let list = items(|s| matches!(s, Stage::Requested | Stage::Downloading | Stage::Importing));
                    if list.is_empty() {
                        view! {
                            <li class="job muted">"Nothing is being requested. Search for an artist or an album to ask for it."</li>
                        }
                            .into_any()
                    } else {
                        list.into_iter().map(|r| view! { <Progress item=r/> }).collect_view().into_any()
                    }
                }}
            </ul>
        </section>
        {move || {
            let list = items(|s| s == Stage::Failed);
            (!list.is_empty())
                .then(|| {
                    view! {
                        <section aria-labelledby="h-na">
                            <h2 class="gh" id="h-na">"Needs attention"</h2>
                            <ul class="list">
                                {list.into_iter().map(|r| view! { <Attention item=r/> }).collect_view()}
                            </ul>
                        </section>
                    }
                })
        }}
        {move || {
            let list = items(|s| s == Stage::Imported);
            (!list.is_empty())
                .then(|| {
                    view! {
                        <section aria-labelledby="h-im">
                            <h2 class="gh" id="h-im">"Imported"</h2>
                            <ul class="list">
                                {list.into_iter().map(|r| view! { <Done item=r/> }).collect_view()}
                            </ul>
                        </section>
                    }
                })
        }}
        <p class="muted pad">"Downloads land in your music folder and appear here once Lidarr has imported them."</p>
    }
}

fn say_done(st: Store, r: Result<String, http::Failure>, ok: &str) {
    match r {
        Ok(_) => st.flash(ok),
        Err(e) => st.flash(&lidarr_words(e)),
    }
}

#[component]
fn Progress(item: RequestItem) -> impl IntoView {
    let step = match item.stage {
        Stage::Requested => 0,
        Stage::Downloading => 1,
        _ => 2,
    };
    view! {
        <li class="job">
            <div class="rt">{format!("{} \u{b7} {}", item.title, item.artist)}</div>
            <Steps step=step pct=item.pct/>
            {(!item.note.is_empty()).then(|| view! { <p class="muted">{item.note.clone()}</p> })}
        </li>
    }
}

#[component]
fn Attention(item: RequestItem) -> impl IntoView {
    let st = store();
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
    view! {
        <li class="job warn-job">
            <div class="rt">{format!("{} \u{b7} {}", item.title, item.artist)}</div>
            <p class="muted">
                {if item.note.is_empty() { "Lidarr reported a problem.".to_owned() } else { item.note.clone() }}
            </p>
            <div class="btns">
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
                    on:click=move |_| follow("dismiss", clear_id.clone(), "Cleared")
                >
                    "Clear"
                </button>
            </div>
        </li>
    }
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
                "Cleared",
            );
        });
    };
    view! {
        <li class="row">
            <CoverArt title=item.title.clone() state=CoverState::Ok small=true/>
            <span class="rt">
                {item.title.clone()}
                <small>
                    {format!(
                        "{} \u{b7} {}",
                        item.artist,
                        if item.in_library { "In your library" } else { "Imported, the library is updating" },
                    )}
                </small>
            </span>
            <button class="btn ghost sm" type="button" aria-label=format!("Clear {}", item.title) on:click=clear>
                "Clear"
            </button>
        </li>
    }
}

#[component]
fn Found(found: SearchResults) -> impl IntoView {
    let nothing = found.artists.is_empty() && found.albums.is_empty();
    view! {
        {nothing.then(|| view! { <p class="muted pad" role="status">"Lidarr found nothing for that search."</p> })}
        {(!found.artists.is_empty())
            .then(|| {
                view! {
                    <section aria-labelledby="h-ra">
                        <h2 class="gh" id="h-ra">"Artists"</h2>
                        <ul class="list">
                            {found
                                .artists
                                .into_iter()
                                .map(|a| {
                                    let href = Route::RequestArtist(intern(&a.id)).href();
                                    let sub = [
                                        a.disambiguation.clone(),
                                        if a.in_lidarr { "In Lidarr".to_owned() } else { String::new() },
                                    ]
                                        .into_iter()
                                        .filter(|s| !s.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" \u{b7} ");
                                    view! {
                                        <li class="row">
                                            <Avatar name=a.name.clone()/>
                                            <span class="rt">{a.name.clone()} <small>{sub}</small></span>
                                            <a
                                                class="btn ghost sm"
                                                href=href
                                                aria-label=format!("Choose albums by {}", a.name)
                                            >
                                                "Choose albums"
                                            </a>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    </section>
                }
            })}
        {(!found.albums.is_empty())
            .then(|| {
                view! {
                    <section aria-labelledby="h-rr">
                        <h2 class="gh" id="h-rr">"Albums"</h2>
                        <ul class="list">
                            {found.albums.into_iter().map(|a| view! { <AlbumRow hit=a/> }).collect_view()}
                        </ul>
                    </section>
                }
            })}
    }
}

#[component]
fn AlbumRow(hit: AlbumHit) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let busy = RwSignal::new(false);
    let h = hit.clone();
    let presence = Memo::new(move |_| conn.lidarr.with(|s| effective(s, &h)));
    let body = RequestBody::Album {
        artist: hit.artist_id.clone(),
        album: hit.id.clone(),
    };
    let title = hit.title.clone();
    let request = move |_| {
        busy.set(true);
        let body = body.clone();
        spawn_local(async move {
            say_done(
                st,
                http::post("/api/lidarr/request", &body).await,
                "Request sent to Lidarr",
            );
            busy.try_set(false);
        });
    };
    let sub = format!(
        "{}{} \u{b7} {}",
        hit.artist,
        hit.year.map(|y| format!(" \u{b7} {y}")).unwrap_or_default(),
        kind_text(hit.kind)
    );
    view! {
        <li class="row">
            <CoverArt title=hit.title.clone() state=CoverState::Ok small=true/>
            <span class="rt">{hit.title.clone()} <small>{sub}</small></span>
            <button
                class="btn ghost sm"
                type="button"
                disabled=move || busy.get() || matches!(presence.get(), Presence::Requested | Presence::InLibrary)
                aria-label=move || match presence.get() {
                    Presence::Requested => format!("Requested: {title}"),
                    Presence::InLibrary => format!("In your library: {title}"),
                    _ => format!("Request {title}"),
                }
                on:click=request
            >
                {move || match presence.get() {
                    Presence::Requested => view! { <Ic n="check"/>"Requested" }.into_any(),
                    Presence::InLibrary => "In library".into_any(),
                    _ => "Request".into_any(),
                }}
            </button>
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

/// Pick individual albums of an artist instead of the whole discography. Lidarr lists an
/// artist's releases only once it holds the artist, so an artist it does not know yet is
/// first added with nothing monitored (an explicit step), then only the chosen albums are
/// monitored and searched for, and "future releases" has Lidarr monitor what the artist
/// releases next.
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
        <section class="head" aria-labelledby="h-ra">
            <Avatar name=detail.name.clone() big=true/>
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
        move |i: usize| conn.lidarr.with(|s| effective(s, &releases[i]))
    };
    // None, studio albums, the latest album, everything that can still be asked for.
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
                match http::post("/api/lidarr/request", &body).await {
                    Ok(_) => {
                        st.flash("Request sent to Lidarr");
                        sel.try_set(HashSet::new());
                        load_artist(id, all, st, 0);
                    }
                    Err(e) => st.flash(&lidarr_words(e)),
                }
                busy.try_set(false);
            });
        }
    };
    let total = releases.len();
    view! {
        <section class="head" aria-labelledby="h-ra">
            <Avatar name=detail.name.clone() big=true/>
            <div class="htxt">
                <h2 id="h-ra">{detail.name.clone()}</h2>
                <p class="muted">{format!("{total} releases")}</p>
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
                                    <CoverArt title=r.title.clone() state=CoverState::Ok small=true/>
                                    <span class="rt">
                                        {r.title.clone()}
                                        <small>
                                            {r.year.map(|y| format!("{y} \u{b7} ")).unwrap_or_default()}
                                            {format!("{} tracks", r.tracks)}
                                        </small>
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
    }
}
