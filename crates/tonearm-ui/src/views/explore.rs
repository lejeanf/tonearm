//! Requests search beyond Lidarr's own results (MusicBrainz, through the server): the bands,
//! duos and aliases under an artist hit, the labels named like the search, and a label's
//! artists. Each artist has Request (its albums to choose) or says it is in the library.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{LabelDetail, LabelHit, LinkedArtist, Projects};

use super::lidarr::lidarr_words;
use super::requests::Section;
use crate::http;
use crate::route::{Route, intern};
use crate::ui::{Ic, store};

/// An artist found on MusicBrainz: name, what it is, and Request or "In your library".
#[component]
fn LinkedRow(a: LinkedArtist) -> impl IntoView {
    let href = Route::RequestArtist(intern(&a.id)).href();
    let mut sub = vec![a.note.clone()];
    if a.in_lidarr && !a.in_library {
        sub.push("In Lidarr".to_owned());
    }
    let sub = sub
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
    view! {
        <li class="row">
            <span class="rt">{a.name.clone()} <small>{sub}</small></span>
            {if a.in_library {
                view! { <span class="muted">"In your library"</span> }.into_any()
            } else {
                view! {
                    <a class="btn ghost sm" href=href aria-label=format!("Request {}", a.name)>
                        "Request"
                    </a>
                }
                    .into_any()
            }}
        </li>
    }
}

/// The projects of an artist hit, read after the hits are shown, as a list inside its row;
/// nothing when it has none.
#[component]
pub fn ProjectsOf(id: String, name: String) -> impl IntoView {
    let found = RwSignal::new(Vec::<LinkedArtist>::new());
    spawn_local(async move {
        if let Ok(p) =
            http::get::<Projects>(&format!("/api/lidarr/projects/{}", http::seg(&id))).await
        {
            found.try_set(p.projects);
        }
    });
    move || {
        let list = found.get();
        (!list.is_empty()).then(|| {
            view! {
                <ul class="list sub" aria-label=format!("Projects of {name}")>
                    {list.into_iter().map(|a| view! { <LinkedRow a=a/> }).collect_view()}
                </ul>
            }
        })
    }
}

/// Labels named like the search, each opening its artists; nothing when there is none.
#[component]
pub fn Labels(q: String) -> impl IntoView {
    let found = RwSignal::new(Vec::<LabelHit>::new());
    let unavailable = RwSignal::new(false);
    spawn_local(async move {
        match http::get::<tonearm_proto::lidarr::LabelResults>(&format!(
            "/api/lidarr/labels?q={}",
            http::seg(&q)
        ))
        .await
        {
            Ok(r) => {
                found.try_set(r.labels);
            }
            Err(_) => {
                unavailable.try_set(true);
            }
        }
    });
    move || {
        if unavailable.get() {
            return Some(
                view! { <p class="muted pad" role="status">"Labels unavailable right now, try again."</p> }
                    .into_any(),
            );
        }
        let list = found.get();
        let n = list.len();
        (n > 0).then(|| {
            view! {
                <Section id="h-rl" title="Labels" count=n>
                    {list
                        .into_iter()
                        .map(|l| {
                            let href = Route::RequestLabel(intern(&l.id)).href();
                            view! {
                                <li>
                                    <a class="row" href=href>
                                        <span class="rt">{l.name} <small>{l.note}</small></span>
                                        <span class="chev"><Ic n="chevron-right"/></span>
                                    </a>
                                </li>
                            }
                        })
                        .collect_view()}
                </Section>
            }
            .into_any()
        })
    }
}

/// A label's artists, most releases first. Lidarr adds artists, not labels.
#[component]
pub fn RequestLabel(id: &'static str) -> impl IntoView {
    let st = store();
    st.artist_title.set(String::new());
    let detail = RwSignal::new(None::<Result<LabelDetail, String>>);
    spawn_local(async move {
        let r = http::get::<LabelDetail>(&format!("/api/lidarr/label/{id}"))
            .await
            .map_err(lidarr_words);
        if let Ok(d) = &r {
            st.artist_title.try_set(d.name.clone());
        }
        detail.try_set(Some(r));
    });
    move || match detail.get() {
        None => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg pad" role="alert">{e}</p> }.into_any(),
        Some(Ok(d)) => {
            let n = d.artists.len();
            view! {
                <p class="note">
                    "Artists of this label's releases. Request one to choose its albums: Lidarr adds artists, not labels."
                </p>
                {(n == 0).then(|| view! { <p class="muted pad">"MusicBrainz lists no artists for this label."</p> })}
                {(n > 0)
                    .then(|| {
                        view! {
                            <Section id="h-la" title="Artists" count=n>
                                {d.artists.into_iter().map(|a| view! { <LinkedRow a=a/> }).collect_view()}
                            </Section>
                        }
                    })}
            }
                .into_any()
        }
    }
}
