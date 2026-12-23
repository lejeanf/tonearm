use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::podcasts::{FeedRef, PodcastSearch, Show};

use crate::http;
use crate::route::{Route, Section};
use crate::ui::{Ic, failed, loading, store};

const SEARCH: &str = "/api/podcasts/search?q=";

type Found = Option<Result<PodcastSearch, String>>;

fn meta(show: &Show) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !show.author.is_empty() {
        parts.push(show.author.clone());
    }
    if let Some(c) = show.categories.first() {
        parts.push(c.clone());
    }
    if !show.language.is_empty() {
        parts.push(show.language.clone());
    }
    if show.episode_count > 0 {
        parts.push(format!("{} episodes", show.episode_count));
    }
    parts.join(" · ")
}

#[component]
pub fn Podcasts() -> impl IntoView {
    let st = store();
    let query = RwSignal::new(String::new());
    let found: RwSignal<Found> = RwSignal::new(None);
    let ask = move |q: String| {
        found.set(None);
        spawn_local(async move {
            let url = format!("{SEARCH}{}", http::seg(&q));
            let got = http::get::<PodcastSearch>(&url).await.map_err(String::from);
            found.try_set(Some(got));
        });
    };
    ask(String::new());
    let tick = RwSignal::new(0u32);
    Effect::new(move |previous: Option<String>| {
        let q = query.get();
        if previous.is_some_and(|p| p != q) {
            let now = tick.get_untracked() + 1;
            tick.set(now);
            set_timeout(
                move || {
                    if tick.get_untracked() == now {
                        ask(q);
                    }
                },
                std::time::Duration::from_millis(400),
            );
        }
        query.get_untracked()
    });
    let toggle = move |show: Show| {
        let path = if show.subscribed {
            "/api/podcasts/unsubscribe"
        } else {
            "/api/podcasts/subscribe"
        };
        spawn_local(async move {
            match http::post(
                path,
                &FeedRef {
                    feed_id: show.feed_id,
                },
            )
            .await
            {
                Ok(_) => {
                    st.flash(if show.subscribed {
                        "Unsubscribed"
                    } else {
                        "Subscribed"
                    });
                    ask(query.get_untracked());
                }
                Err(e) => st.flash(&e.text),
            }
        });
    };
    view! {
        <div class="msticky">
            <div class="search">
                <Ic n="search"/>
                <input
                    type="search"
                    aria-label="Search podcasts"
                    placeholder="Search your podcasts and the web"
                    autocomplete="off"
                    spellcheck="false"
                    prop:value=move || query.get()
                    on:input=move |e| query.set(event_target_value(&e))
                />
            </div>
        </div>
        {move || match found.get() {
            None => loading("Searching…"),
            Some(Err(e)) => failed(e),
            Some(Ok(f)) => {
                let key_set = f.key_set;
                let q_empty = query.with(|q| q.trim().is_empty());
                let empty = f.subscriptions.is_empty() && f.web.is_empty();
                view! {
                    {(!key_set)
                        .then(|| {
                            view! {
                                <p class="note pad">
                                    "Add your free Podcast Index key and secret to search the web: "
                                    <a href=Route::Section(Section::Podcasts).href()>"Settings"</a>
                                </p>
                            }
                        })}
                    <Shows title="Your podcasts" shows=f.subscriptions toggle=toggle/>
                    <Shows title="From the web" shows=f.web toggle=toggle/>
                    {(empty && key_set && !q_empty)
                        .then(|| view! { <p class="muted pad">"Nothing found."</p> })}
                    {(empty && q_empty)
                        .then(|| {
                            view! { <p class="muted pad">"Search for a show to subscribe to it."</p> }
                        })}
                }
                    .into_any()
            }
        }}
    }
}

#[component]
fn Shows(
    title: &'static str,
    shows: Vec<Show>,
    toggle: impl Fn(Show) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    (!shows.is_empty()).then(|| {
        view! {
            <h2 class="sub">{title}</h2>
            <ul class="list" aria-label=title>
                {shows
                    .into_iter()
                    .map(|show| {
                        let line = meta(&show);
                        let label = if show.subscribed { "Subscribed" } else { "Subscribe" };
                        let name = show.title.clone();
                        let aria = format!("{label}: {name}");
                        let pick = show.clone();
                        view! {
                            <li class="row">
                                <span class="rt grow">
                                    {name}
                                    <small class="muted">{line}</small>
                                </span>
                                <button
                                    class="btn ghost"
                                    type="button"
                                    style="min-width:7.5rem"
                                    aria-label=aria
                                    aria-pressed=show.subscribed.to_string()
                                    on:click=move |_| toggle(pick.clone())
                                >
                                    {label}
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        }
    })
}
