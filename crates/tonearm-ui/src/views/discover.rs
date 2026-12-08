//! Discover, above "In progress" on the Requests page: new releases by artists you have,
//! the action that adds your library's artists to Lidarr (unmonitored), and, when switched
//! on in Settings, artists you might like (ListenBrainz). The server does all the work
//! (`/api/lidarr/discover…`); this page only shows it.

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{DiscoverData, NewRelease, RequestBody, Suggestion};

use super::lidarr::lidarr_words;
use super::requests::{Section, kind_text, say_done};
use crate::http;
use crate::route::{Route, intern};
use crate::ui::{Ic, Sheet, store};
use crate::ws::Conn;

pub type Data = RwSignal<Option<Result<DiscoverData, String>>>;

/// Reads the server's Discover data into `data`.
pub fn load(data: Data, refresh: bool) {
    spawn_local(async move {
        let url = if refresh {
            "/api/lidarr/discover?refresh=1"
        } else {
            "/api/lidarr/discover"
        };
        let r = http::get::<DiscoverData>(url).await.map_err(lidarr_words);
        data.try_set(Some(r));
    });
}

/// Keeps `data` fresh every 2 s while the add job runs.
pub fn poll_while_running(data: Data) {
    Effect::new(move |_| {
        let running = data.with(|d| matches!(d, Some(Ok(d)) if d.job.running));
        if running {
            set_timeout(move || load(data, false), Duration::from_secs(2));
        }
    });
}

const MONTHS: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];

/// `2026-03-12` as "out 12 March" (upcoming) or "12 March 2026".
fn date_words(iso: &str, upcoming: bool) -> String {
    let mut p = iso.split('-');
    let (Some(y), Some(m), Some(d)) = (p.next(), p.next(), p.next()) else {
        return iso.to_owned();
    };
    let (Some(month), Ok(day)) = (
        m.parse::<usize>()
            .ok()
            .and_then(|m| MONTHS.get(m.wrapping_sub(1))),
        d.parse::<u32>(),
    ) else {
        return iso.to_owned();
    };
    if upcoming {
        let this_year = js_sys::Date::new_0().get_full_year().to_string();
        if y == this_year {
            format!("out {day} {month}")
        } else {
            format!("out {day} {month} {y}")
        }
    } else {
        format!("{day} {month} {y}")
    }
}

/// A 40 px picture, shown only once it has loaded: a row without one stays a text row.
#[component]
pub fn CoverThumb(id: String) -> impl IntoView {
    let loaded = RwSignal::new(false);
    let failed = RwSignal::new(false);
    view! {
        {move || {
            (!failed.get())
                .then(|| {
                    view! {
                        <img
                            class="rowcv"
                            class:ok=move || loaded.get()
                            src=format!("/api/lidarr/cover/{id}")
                            alt=""
                            on:load=move |_| loaded.set(true)
                            on:error=move |_| failed.set(true)
                        />
                    }
                })
        }}
    }
}

#[component]
pub fn Discover() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let data: Data = RwSignal::new(None);
    Effect::new(move |_| {
        // A change in the followed requests (a request sent, an import) changes the list.
        let _ = conn.lidarr.with(|s| s.requests.len());
        load(data, false);
    });
    poll_while_running(data);
    move || match data.get() {
        None => ().into_any(),
        Some(Err(e)) => conn
            .lidarr
            .with(|s| s.problem.is_none())
            .then(|| view! { <p class="err-msg pad" role="alert">{e}</p> })
            .into_any(),
        Some(Ok(d)) => view! { <Loaded d=d data=data/> }.into_any(),
    }
}

#[component]
fn Loaded(d: DiscoverData, data: Data) -> impl IntoView {
    let n = d.releases.len();
    let nothing = d.releases.is_empty();
    let similar = d.similar.clone();
    view! {
        <div data-testid="discover">
            {if nothing {
                view! {
                    <section aria-labelledby="h-dn">
                        <h2 class="gh" id="h-dn">"New from your artists"</h2>
                        <p class="muted pad">"No new releases from your artists"</p>
                    </section>
                }
                    .into_any()
            } else {
                view! {
                    <Section id="h-dn" title="New from your artists" count=n>
                        {d.releases.into_iter().map(|r| view! { <ReleaseRow r=r data=data/> }).collect_view()}
                    </Section>
                }
                    .into_any()
            }}
            <AddArtists data=data/>
            {(!similar.is_empty())
                .then(|| {
                    let n = similar.len();
                    view! {
                        <Section id="h-dl" title="You might like" count=n>
                            {similar.into_iter().map(|s| view! { <SuggestionRow s=s/> }).collect_view()}
                        </Section>
                    }
                })}
        </div>
    }
}

#[component]
fn ReleaseRow(r: NewRelease, data: Data) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let busy = RwSignal::new(false);
    let id = r.id.clone();
    let requested = Memo::new(move |_| {
        conn.lidarr.with(|s| {
            s.requests
                .iter()
                .any(|x| x.id == id && x.removed_ms.is_none())
        })
    });
    let body = RequestBody::Album {
        artist: r.artist_id.clone(),
        album: r.id.clone(),
    };
    let request = move |_| {
        busy.set(true);
        let body = body.clone();
        spawn_local(async move {
            let r = http::post("/api/lidarr/request", &body).await;
            let ok = r.is_ok();
            say_done(st, r, "Request sent to Lidarr");
            if ok {
                load(data, false);
            }
            busy.try_set(false);
        });
    };
    let sub = [
        r.artist.clone(),
        date_words(&r.date, r.upcoming),
        kind_text(r.kind).to_owned(),
    ]
    .join(" \u{b7} ");
    let title = r.title.clone();
    view! {
        <li class="row">
            {r.cover.then(|| view! { <CoverThumb id=r.id.clone()/> })}
            <span class="rt">{r.title.clone()} <small>{sub}</small></span>
            <button
                class="btn ghost sm"
                type="button"
                disabled=move || busy.get() || requested.get()
                aria-label=move || {
                    if requested.get() { format!("Requested: {title}") } else { format!("Request {title}") }
                }
                on:click=request
            >
                {move || {
                    if requested.get() {
                        view! { <Ic n="check"/>"Requested" }.into_any()
                    } else {
                        "Request".into_any()
                    }
                }}
            </button>
        </li>
    }
}

/// A suggested artist, why it is suggested, and Request (which opens its albums to choose).
#[component]
fn SuggestionRow(s: Suggestion) -> impl IntoView {
    let href = Route::RequestArtist(intern(&s.id)).href();
    let mut sub = s.reasons.clone();
    if !s.comment.is_empty() {
        sub.push(s.comment.clone());
    }
    view! {
        <li class="row">
            <span class="rt">{s.name.clone()} <small>{sub.join(" \u{b7} ")}</small></span>
            <a class="btn ghost sm" href=href aria-label=format!("Request {}", s.name)>
                "Request"
            </a>
        </li>
    }
}

/// "N of your M library artists are in Lidarr", the button that adds the others (after a
/// confirmation that says it writes to Lidarr), and what the last run did.
#[component]
pub fn AddArtists(data: Data) -> impl IntoView {
    let st = store();
    let open = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let start = move |_| {
        busy.set(true);
        open.set(false);
        spawn_local(async move {
            let r = http::post_empty("/api/lidarr/discover/add-artists").await;
            if let Err(e) = r {
                st.flash(&lidarr_words(e));
            }
            load(data, false);
            busy.try_set(false);
        });
    };
    move || {
        let Some(Ok(d)) = data.get() else {
            return ().into_any();
        };
        let (total, have) = (d.artists.total, d.artists.in_lidarr);
        let missing = total.saturating_sub(have);
        let job = d.job.clone();
        view! {
            <section aria-label="Library artists in Lidarr">
                <ul class="list">
                    <li class="job" data-testid="add-artists">
                        <div class="rt">
                            {format!("{have} of your {total} library artists are in Lidarr")}
                        </div>
                        {job
                            .running
                            .then(|| {
                                view! {
                                    <p class="muted" role="status">
                                        {format!("Adding to Lidarr\u{2026} {} of {}", job.done, job.total)}
                                    </p>
                                }
                            })}
                        {(job.started && !job.running)
                            .then(|| {
                                let names = job.not_matched.clone();
                                view! {
                                    <p class="muted" role="status">
                                        {format!(
                                            "Added {} \u{b7} already there {} \u{b7} not matched {}",
                                            job.added,
                                            job.already,
                                            names.len(),
                                        )}
                                    </p>
                                    {(!job.error.is_empty())
                                        .then(|| view! { <p class="err-msg" role="alert">{job.error.clone()}</p> })}
                                    {(!names.is_empty())
                                        .then(|| {
                                            view! {
                                                <details>
                                                    <summary>"Details"</summary>
                                                    <p class="muted">
                                                        "Lidarr found no artist with exactly this name: "
                                                        {names.join(", ")}
                                                    </p>
                                                </details>
                                            }
                                        })}
                                }
                            })}
                        {(missing > 0 && !job.running)
                            .then(|| {
                                view! {
                                    <div class="btns">
                                        <button
                                            class="btn ghost sm"
                                            type="button"
                                            disabled=move || busy.get()
                                            on:click=move |_| open.set(true)
                                        >
                                            "Add the others to Lidarr\u{2026}"
                                        </button>
                                    </div>
                                }
                            })}
                    </li>
                </ul>
                <Sheet open=open title="Add artists to Lidarr">
                    <p>
                        {format!(
                            "Adds {missing} artists to Lidarr, unmonitored: nothing downloads. They will appear in Lidarr's artist list.",
                        )}
                    </p>
                    <div class="btns">
                        <button class="btn" type="button" on:click=start>
                            {format!("Add {missing} artists")}
                        </button>
                        <button class="btn ghost" type="button" on:click=move |_| open.set(false)>
                            "Cancel"
                        </button>
                    </div>
                </Sheet>
            </section>
        }
            .into_any()
    }
}
