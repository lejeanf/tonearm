//! Requests search beyond Lidarr's results: an artist hit's projects, labels, a label's
//! artists and releases.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{LabelDetail, LabelHit, LabelReleases, LinkedArtist, Projects};

use super::lidarr::lidarr_words;
use super::requests::{AlbumRow, Section};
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

/// Label hits whose counts are read when the search did not have them.
const SUMMED: usize = 2;

fn plural(n: u32, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

/// "Label · 42 artists · 180 releases", or what MusicBrainz says of it until it is read.
fn summary(l: &LabelHit) -> String {
    match (l.artists, l.releases) {
        (Some(a), Some(r)) => format!(
            "Label \u{b7} {} \u{b7} {}",
            plural(a, "artist"),
            plural(r, "release")
        ),
        _ if l.note.is_empty() => "Label".to_owned(),
        _ => format!("Label \u{b7} {}", l.note),
    }
}

/// Labels named like the search, each opening its artists and releases; nothing when there
/// is none.
#[component]
pub fn Labels(q: String) -> impl IntoView {
    let found = RwSignal::new(Vec::<LabelHit>::new());
    let unavailable = RwSignal::new(false);
    spawn_local(async move {
        let Ok(r) = http::get::<tonearm_proto::lidarr::LabelResults>(&format!(
            "/api/lidarr/labels?q={}",
            http::seg(&q)
        ))
        .await
        else {
            unavailable.try_set(true);
            return;
        };
        let unread: Vec<(usize, String)> = r
            .labels
            .iter()
            .enumerate()
            .take(SUMMED)
            .filter(|(_, l)| l.releases.is_none())
            .map(|(i, l)| (i, l.id.clone()))
            .collect();
        if found.try_set(r.labels).is_some() {
            return;
        }
        for (i, id) in unread {
            let Ok(d) =
                http::get::<LabelDetail>(&format!("/api/lidarr/label/{}", http::seg(&id))).await
            else {
                continue;
            };
            let gone = found
                .try_update(|v| {
                    if let Some(l) = v.get_mut(i).filter(|l| l.id == id) {
                        l.artists = Some(d.artist_count);
                        l.releases = Some(d.releases);
                    }
                })
                .is_none();
            if gone {
                return;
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
                                        <span class="rt">{l.name.clone()} <small>{summary(&l)}</small></span>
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

/// A label's artists (most releases first) or its albums and EPs (newest first). Lidarr
/// adds artists and albums, not labels.
#[component]
pub fn RequestLabel(id: &'static str) -> impl IntoView {
    let st = store();
    st.artist_title.set(String::new());
    let detail = RwSignal::new(None::<Result<LabelDetail, String>>);
    let releases = RwSignal::new(false);
    spawn_local(async move {
        let r = http::get::<LabelDetail>(&format!("/api/lidarr/label/{id}"))
            .await
            .map_err(lidarr_words);
        if let Ok(d) = &r {
            st.artist_title.try_set(d.name.clone());
        }
        detail.try_set(Some(r));
    });
    let tabs = view! {
        <nav class="seg" aria-label="Label" style:--n="2" style:--i=move || usize::from(releases.get()).to_string()>
            <button type="button" aria-pressed=move || if releases.get() { "false" } else { "true" } on:click=move |_| releases.set(false)>
                "Artists"
            </button>
            <button type="button" aria-pressed=move || if releases.get() { "true" } else { "false" } on:click=move |_| releases.set(true)>
                "Releases"
            </button>
        </nav>
    };
    let artists = move || match detail.get() {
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
    };
    view! {
        {tabs}
        {move || if releases.get() { view! { <Releases id=id/> }.into_any() } else { artists().into_any() }}
    }
}

/// A label's albums and EPs, a page at a time, each with Request or "In your library".
#[component]
fn Releases(id: &'static str) -> impl IntoView {
    let page = RwSignal::new(0u32);
    let shown = RwSignal::new(None::<Result<LabelReleases, String>>);
    Effect::new(move |_| {
        let p = page.get();
        spawn_local(async move {
            let r =
                http::get::<LabelReleases>(&format!("/api/lidarr/label/{id}/releases?page={p}"))
                    .await
                    .map_err(lidarr_words);
            shown.try_set(Some(r));
        });
    });
    move || match shown.get() {
        None => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg pad" role="alert">{e}</p> }.into_any(),
        Some(Ok(r)) if r.releases.is_empty() => {
            view! { <p class="muted pad">"MusicBrainz lists no albums or EPs for this label."</p> }
                .into_any()
        }
        Some(Ok(r)) => {
            let (at, pages) = (r.page, r.pages);
            view! {
                <section aria-labelledby="h-lr">
                    <h2 class="gh" id="h-lr">{format!("Albums and EPs \u{b7} {}", r.total)}</h2>
                    <ul class="list">
                        {r.releases.into_iter().map(|a| view! { <AlbumRow hit=a/> }).collect_view()}
                    </ul>
                </section>
                {(pages > 1)
                    .then(|| {
                        view! {
                            <div class="btns">
                                <button class="btn ghost sm" type="button" disabled=at == 0 on:click=move |_| page.set(at - 1)>
                                    "Newer"
                                </button>
                                <span class="muted">{format!("Page {} of {pages}", at + 1)}</span>
                                <button class="btn ghost sm" type="button" disabled=at + 1 >= pages on:click=move |_| page.set(at + 1)>
                                    "Older"
                                </button>
                            </div>
                        }
                    })}
            }
                .into_any()
        }
    }
}
