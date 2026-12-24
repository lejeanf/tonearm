use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::podcasts::{
    Episode, EpisodeRef, EpisodeState, FeedRef, Library, LibraryEpisode, PlayEpisode,
    PodcastSearch, Show, ShowEpisodes,
};

use super::podcast_browse::{Filters, Grouping, Length, Recent, choices, groups};
use crate::http;
use crate::live::fmt_ms;
use crate::route::{Route, Section};
use crate::ui::{Ic, failed, loading, store};

const SEARCH: &str = "/api/podcasts/search?q=";
const EPISODES: &str = "/api/podcasts/episodes?feed=";
const LIBRARY: &str = "/api/podcasts/library";
const POLL_MS: u64 = 2000;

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

pub fn day(ms: u64) -> String {
    let days = i64::try_from(ms / 86_400_000).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

pub fn episode_line(e: &Episode) -> String {
    let mut parts: Vec<String> = Vec::new();
    if e.published_ms > 0 {
        parts.push(day(e.published_ms));
    }
    if e.duration_s > 0 {
        parts.push(fmt_ms(e.duration_s.saturating_mul(1000)));
    }
    match e.state {
        EpisodeState::Downloading => parts.push(format!("Downloading {}%", e.percent)),
        EpisodeState::Failed => parts.push(format!("Download failed: {}", e.note)),
        _ => {}
    }
    if e.played {
        parts.push("Played".to_owned());
    } else if e.position_ms > 0 {
        parts.push(format!("Stopped at {}", fmt_ms(e.position_ms)));
    }
    parts.join(" · ")
}

#[component]
pub fn Podcasts() -> impl IntoView {
    let open: RwSignal<Option<Show>> = RwSignal::new(None);
    let episodes = RwSignal::new(false);
    move || {
        match open.get() {
        Some(show) => view! { <ShowPage show=show open=open/> }.into_any(),
        None => view! {
            <div class="seg" role="group" aria-label="Podcasts view" style:--n="2" style:--i=move || usize::from(episodes.get()).to_string()>
                <button type="button" aria-pressed=move || (!episodes.get()).to_string() on:click=move |_| episodes.set(false)>
                    "Shows"
                </button>
                <button type="button" aria-pressed=move || episodes.get().to_string() on:click=move |_| episodes.set(true)>
                    "Episodes"
                </button>
            </div>
            {move || {
                if episodes.get() {
                    view! { <Browse/> }.into_any()
                } else {
                    view! { <Directory open=open/> }.into_any()
                }
            }}
        }
            .into_any(),
    }
    }
}

fn act_on(
    st: crate::ui::Store,
    feed_id: u64,
    path: &'static str,
    ep: Episode,
    from_start: bool,
    done: &'static str,
    after: impl Fn() + Copy + 'static,
) {
    spawn_local(async move {
        let result = if path.ends_with("play") {
            http::post(
                path,
                &PlayEpisode {
                    feed_id,
                    id: ep.id.clone(),
                    from_start,
                },
            )
            .await
        } else {
            http::post(
                path,
                &EpisodeRef {
                    feed_id,
                    id: ep.id.clone(),
                },
            )
            .await
        };
        match result {
            Ok(_) => {
                if !done.is_empty() {
                    st.flash(done);
                }
                after();
            }
            Err(e) => st.flash(&e.text),
        }
    });
}

type Lib = Option<Result<Library, String>>;

fn pick<T: Copy + PartialEq>(all: &[T], text: &str, label: impl Fn(T) -> &'static str) -> T {
    all.iter()
        .copied()
        .find(|v| label(*v) == text)
        .unwrap_or(all[0])
}

#[component]
fn Browse() -> impl IntoView {
    let st = store();
    let lib: RwSignal<Lib> = RwSignal::new(None);
    let load = move || {
        spawn_local(async move {
            let got = http::get::<Library>(LIBRARY).await.map_err(String::from);
            lib.try_set(Some(got));
        });
    };
    load();
    let filters = RwSignal::new(Filters::default());
    let grouping = RwSignal::new(Grouping::Continue);
    view! {
        {move || match lib.get() {
            None => loading("Reading your podcasts…"),
            Some(Err(e)) => failed(e),
            Some(Ok(all)) => {
                let (categories, languages) = choices(&all.episodes);
                let empty = all.episodes.is_empty();
                let all = StoredValue::new(all.episodes);
                view! {
                    {empty
                        .then(|| {
                            view! {
                                <p class="muted pad">
                                    "Subscribe to a show and open it once to see its episodes here."
                                </p>
                            }
                        })}
                    <div class="pad" role="group" aria-label="Filters">
                        <label class="muted">
                            "Group by "
                            <select
                                class="inp"
                                aria-label="Group by"
                                on:change=move |e| {
                                    grouping.set(pick(&Grouping::ALL, &event_target_value(&e), Grouping::label))
                                }
                            >
                                {Grouping::ALL
                                    .iter()
                                    .map(|g| view! { <option>{g.label()}</option> })
                                    .collect_view()}
                            </select>
                        </label>
                        <select
                            class="inp"
                            aria-label="Category"
                            on:change=move |e| {
                                let v = event_target_value(&e);
                                filters.update(|f| f.category = v)
                            }
                        >
                            <option value="">"Any category"</option>
                            {categories.into_iter().map(|c| view! { <option>{c}</option> }).collect_view()}
                        </select>
                        <select
                            class="inp"
                            aria-label="Language"
                            on:change=move |e| {
                                let v = event_target_value(&e);
                                filters.update(|f| f.language = v)
                            }
                        >
                            <option value="">"Any language"</option>
                            {languages.into_iter().map(|c| view! { <option>{c}</option> }).collect_view()}
                        </select>
                        <select
                            class="inp"
                            aria-label="Length"
                            on:change=move |e| {
                                let v = pick(&Length::ALL, &event_target_value(&e), Length::label);
                                filters.update(|f| f.length = v)
                            }
                        >
                            {Length::ALL.iter().map(|l| view! { <option>{l.label()}</option> }).collect_view()}
                        </select>
                        <select
                            class="inp"
                            aria-label="Last published"
                            on:change=move |e| {
                                let v = pick(&Recent::ALL, &event_target_value(&e), Recent::label);
                                filters.update(|f| f.recent = v)
                            }
                        >
                            {Recent::ALL.iter().map(|l| view! { <option>{l.label()}</option> }).collect_view()}
                        </select>
                        <div class="chips">
                            <button
                                class="chip"
                                type="button"
                                aria-pressed=move || filters.with(|f| f.hide_explicit).to_string()
                                on:click=move |_| filters.update(|f| f.hide_explicit = !f.hide_explicit)
                            >
                                "Hide explicit"
                            </button>
                            <button
                                class="chip"
                                type="button"
                                aria-pressed=move || filters.with(|f| f.downloaded).to_string()
                                on:click=move |_| filters.update(|f| f.downloaded = !f.downloaded)
                            >
                                "Downloaded"
                            </button>
                            <button
                                class="chip"
                                type="button"
                                aria-pressed=move || filters.with(|f| f.unplayed).to_string()
                                on:click=move |_| filters.update(|f| f.unplayed = !f.unplayed)
                            >
                                "Unplayed"
                            </button>
                        </div>
                    </div>
                    {move || {
                        let now = crate::auto::now_ms();
                        let f = filters.get();
                        let g = grouping.get();
                        let groups = all
                            .with_value(|all| {
                                let shown: Vec<LibraryEpisode> = all
                                    .iter()
                                    .filter(|i| f.keeps(i, now))
                                    .cloned()
                                    .collect();
                                groups(g, &shown, all)
                            });
                        let none = groups.is_empty() && !empty;
                        view! {
                            {none.then(|| view! { <p class="muted pad">"Nothing matches."</p> })}
                            {groups
                                .into_iter()
                                .map(|grp| {
                                    let title = grp.title.clone();
                                    view! {
                                        <h2 class="sub">{grp.title}</h2>
                                        <ul class="list" aria-label=title>
                                            {grp
                                                .items
                                                .into_iter()
                                                .map(|item| browse_row(item, st, load))
                                                .collect_view()}
                                        </ul>
                                    }
                                })
                                .collect_view()}
                        }
                    }}
                }
                    .into_any()
            }
        }}
    }
}

fn browse_row(
    item: LibraryEpisode,
    st: crate::ui::Store,
    load: impl Fn() + Copy + 'static,
) -> impl IntoView {
    let feed_id = item.feed_id;
    let act = move |path: &'static str, ep: Episode, from_start: bool, done: &'static str| {
        act_on(st, feed_id, path, ep, from_start, done, load)
    };
    episode_row(item.episode, item.show, act)
}

#[component]
fn Directory(open: RwSignal<Option<Show>>) -> impl IntoView {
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
                    <Shows title="Your podcasts" shows=f.subscriptions toggle=toggle open=open/>
                    <Shows title="From the web" shows=f.web toggle=toggle open=open/>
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
    open: RwSignal<Option<Show>>,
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
                        let shown = show.clone();
                        let show_open = show.subscribed;
                        view! {
                            <li class="row">
                                {if show_open {
                                    view! {
                                        <button
                                            class="rt grow plain"
                                            type="button"
                                            aria-label=format!("Episodes of {name}")
                                            on:click=move |_| open.set(Some(shown.clone()))
                                        >
                                            {name.clone()}
                                            <small class="muted">{line}</small>
                                        </button>
                                    }
                                        .into_any()
                                } else {
                                    view! {
                                        <span class="rt grow">
                                            {name.clone()}
                                            <small class="muted">{line}</small>
                                        </span>
                                    }
                                        .into_any()
                                }}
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

type Page = Option<Result<ShowEpisodes, String>>;

#[component]
fn ShowPage(show: Show, open: RwSignal<Option<Show>>) -> impl IntoView {
    let st = store();
    let page: RwSignal<Page> = RwSignal::new(None);
    let alive = StoredValue::new(true);
    on_cleanup(move || alive.set_value(false));
    let feed_id = show.feed_id;
    let load = StoredValue::new_local(None::<Box<dyn Fn(bool)>>);
    let fetch = move |refresh: bool| {
        spawn_local(async move {
            let url = format!(
                "{EPISODES}{feed_id}{}",
                if refresh { "&refresh=1" } else { "" }
            );
            let got = http::get::<ShowEpisodes>(&url).await.map_err(String::from);
            let busy = got.as_ref().is_ok_and(|p| {
                p.episodes
                    .iter()
                    .any(|e| e.state == EpisodeState::Downloading)
            });
            if page.try_set(Some(got)).is_some() {
                return;
            }
            if busy && alive.get_value() {
                set_timeout(
                    move || {
                        if alive.get_value() {
                            load.with_value(|f| {
                                if let Some(f) = f {
                                    f(false);
                                }
                            });
                        }
                    },
                    std::time::Duration::from_millis(POLL_MS),
                );
            }
        });
    };
    load.set_value(Some(Box::new(fetch)));
    fetch(false);
    let act = move |path: &'static str, ep: Episode, from_start: bool, done: &'static str| {
        act_on(st, feed_id, path, ep, from_start, done, move || {
            fetch(false)
        });
    };
    let title = show.title.clone();
    let author = show.author.clone();
    view! {
        <div class="msticky">
            <button class="back" type="button" on:click=move |_| open.set(None)>
                <Ic n="chevron-left"/>
                <span>"Podcasts"</span>
            </button>
        </div>
        <h2 class="sub">{title}</h2>
        {(!author.is_empty()).then(|| view! { <p class="muted pad">{author}</p> })}
        {move || match page.get() {
            None => loading("Reading the feed…"),
            Some(Err(e)) => failed(e),
            Some(Ok(p)) => {
                let note = p.note.clone();
                let empty = p.episodes.is_empty();
                view! {
                    {(!note.is_empty()).then(|| view! { <p class="note pad">{note}</p> })}
                    {empty.then(|| view! { <p class="muted pad">"No episodes yet."</p> })}
                    <ul class="list" aria-label="Episodes">
                        {p
                            .episodes
                            .into_iter()
                            .map(|e| episode_row(e, String::new(), act))
                            .collect_view()}
                    </ul>
                    <p class="pad">
                        <button class="btn ghost sm" type="button" on:click=move |_| fetch(true)>
                            "Check for new episodes"
                        </button>
                    </p>
                }
                    .into_any()
            }
        }}
    }
}

fn episode_row(
    e: Episode,
    show: String,
    act: impl Fn(&'static str, Episode, bool, &'static str) + Copy + 'static,
) -> impl IntoView {
    let line = if show.is_empty() {
        episode_line(&e)
    } else {
        format!("{show} · {}", episode_line(&e))
    };
    let name = e.title.clone();
    let main = match e.state {
        EpisodeState::Downloaded => {
            let label = if !e.played && e.position_ms > 0 { "Resume" } else { "Play" };
            let ep = e.clone();
            view! {
                <button
                    class="btn sm"
                    type="button"
                    aria-label=format!("{label}: {name}")
                    on:click=move |_| act("/api/podcasts/play", ep.clone(), false, "")
                >
                    {label}
                </button>
            }
                .into_any()
        }
        EpisodeState::Downloading => view! {
            <button class="btn ghost sm" type="button" disabled=true aria-label=format!("Downloading: {name}")>
                {format!("{}%", e.percent)}
            </button>
        }
            .into_any(),
        EpisodeState::Remote | EpisodeState::Failed => {
            let ep = e.clone();
            view! {
                <button
                    class="btn ghost sm"
                    type="button"
                    aria-label=format!("Download: {name}")
                    on:click=move |_| act("/api/podcasts/download", ep.clone(), false, "Downloading")
                >
                    "Download"
                </button>
            }
                .into_any()
        }
    };
    let remove = (e.state == EpisodeState::Downloaded).then(|| {
        let ep = e.clone();
        let label = format!("Remove the download: {}", e.title);
        view! {
            <button
                class="btn-ic"
                type="button"
                aria-label=label
                on:click=move |_| act("/api/podcasts/remove-download", ep.clone(), false, "Removed")
            >
                <Ic n="trash"/>
            </button>
        }
    });
    view! {
        <li class="row">
            <span class="rt grow">
                {e.title.clone()}
                <small class="muted">{line}</small>
            </span>
            {main}
            {remove}
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_are_written_in_iso_form() {
        assert_eq!(day(0), "1970-01-01");
        assert_eq!(day(1_749_520_800_000), "2025-06-10");
        assert_eq!(day(951_782_400_000), "2000-02-29");
    }

    #[test]
    fn an_episode_line_says_where_you_stopped_or_that_it_was_played() {
        let e = Episode {
            id: "a".into(),
            title: "T".into(),
            published_ms: 1_749_520_800_000,
            duration_s: 3723,
            state: EpisodeState::Downloaded,
            position_ms: 61_000,
            ..Episode::default()
        };
        assert_eq!(episode_line(&e), "2025-06-10 · 1:02:03 · Stopped at 1:01");
        let played = Episode {
            played: true,
            position_ms: 0,
            ..e.clone()
        };
        assert_eq!(episode_line(&played), "2025-06-10 · 1:02:03 · Played");
        let busy = Episode {
            state: EpisodeState::Downloading,
            percent: 42,
            position_ms: 0,
            ..e
        };
        assert_eq!(
            episode_line(&busy),
            "2025-06-10 · 1:02:03 · Downloading 42%"
        );
    }
}
