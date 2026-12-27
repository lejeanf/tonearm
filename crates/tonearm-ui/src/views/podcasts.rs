use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::podcasts::{
    DISCOVER_LANGUAGES, DiscoverCategories, DiscoverKind, Discovery, Episode, EpisodeRef,
    EpisodeState, FeedRef, LibraryEpisode, PlayEpisode, PodcastSearch, Show, ShowEpisodes,
};

use crate::http;
use crate::live::fmt_ms;
use crate::route::{Route, Section};
use crate::ui::{Ic, failed, loading, store};
use tonearm_proto::podcast_browse::{BrowseView, Filters, Grouping, Length, Recent};

const SEARCH: &str = "/api/podcasts/search?q=";
const EPISODES: &str = "/api/podcasts/episodes?feed=";
const BROWSE: &str = "/api/podcasts/browse";
const POLL_MS: u64 = 2000;
const DISCOVER: &str = "/api/podcasts/discover";
const KEY_SIGNUP: &str = "https://api.podcastindex.org";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pane {
    Shows,
    Episodes,
    Discover,
}

impl Pane {
    const ALL: [Self; 3] = [Self::Shows, Self::Episodes, Self::Discover];

    const fn label(self) -> &'static str {
        match self {
            Self::Shows => "Shows",
            Self::Episodes => "Episodes",
            Self::Discover => "Discover",
        }
    }

    fn index(self) -> usize {
        Self::ALL.iter().position(|p| *p == self).unwrap_or(0)
    }
}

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
    let pane = RwSignal::new(Pane::Shows);
    move || {
        match open.get() {
        Some(show) => view! { <ShowPage show=show open=open/> }.into_any(),
        None => view! {
            <div class="seg" role="group" aria-label="Podcasts view" style:--n="3" style:--i=move || pane.get().index().to_string()>
                {Pane::ALL
                    .iter()
                    .map(|p| {
                        let p = *p;
                        view! {
                            <button type="button" aria-pressed=move || (pane.get() == p).to_string() on:click=move |_| pane.set(p)>
                                {p.label()}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
            {move || match pane.get() {
                Pane::Episodes => view! { <Browse/> }.into_any(),
                Pane::Discover => view! { <DiscoverShows open=open/> }.into_any(),
                Pane::Shows => view! { <Directory open=open pane=pane/> }.into_any(),
            }}
        }
            .into_any(),
    }
    }
}

#[component]
fn KeyHelp(lead: &'static str) -> impl IntoView {
    view! {
        <section class="note pad" aria-label="Podcast Index key">
            <p>{lead}</p>
            <ol>
                <li>
                    "Sign up for a free key at "
                    <a href=KEY_SIGNUP target="_blank" rel="noopener noreferrer">"api.podcastindex.org"</a>
                    "."
                </li>
                <li>"Copy the key and the secret from the email they send."</li>
                <li>
                    "Paste both in "
                    <a href=Route::Section(Section::Podcasts).href()>"Settings, Podcasts"</a>
                    "."
                </li>
            </ol>
        </section>
    }
}

type Found2 = Option<Result<Discovery, String>>;

#[component]
fn DiscoverShows(open: RwSignal<Option<Show>>) -> impl IntoView {
    let st = store();
    let kind = RwSignal::new(DiscoverKind::Trending);
    let category = RwSignal::new(String::new());
    let language = RwSignal::new(String::new());
    let data: RwSignal<Found2> = RwSignal::new(None);
    let categories = RwSignal::new(Vec::<String>::new());
    let keyed = RwSignal::new(false);
    let turn = StoredValue::new(0u32);
    let load = move || {
        let url = format!(
            "{DISCOVER}?kind={}&category={}&language={}",
            kind.get_untracked().key(),
            http::seg(&category.get_untracked()),
            http::seg(&language.get_untracked()),
        );
        let n = turn.get_value() + 1;
        turn.set_value(n);
        spawn_local(async move {
            let got = http::get::<Discovery>(&url).await.map_err(String::from);
            if turn.try_get_value() == Some(n) {
                if got.as_ref().is_ok_and(|f| f.key_set) {
                    keyed.try_set(true);
                }
                data.try_set(Some(got));
            }
        });
    };
    Effect::new(move |_| {
        kind.track();
        category.track();
        language.track();
        load();
    });
    spawn_local(async move {
        if let Ok(c) = http::get::<DiscoverCategories>("/api/podcasts/discover/categories").await {
            categories.try_set(c.names);
        }
    });
    let toggle = move |show: Show| {
        let was = show.subscribed;
        let path = if was {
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
                Ok(_) if was => {
                    st.flash("Unsubscribed");
                    load();
                }
                Ok(_) => {
                    st.flash("Subscribed");
                    open.try_set(Some(Show {
                        subscribed: true,
                        ..show
                    }));
                }
                Err(e) => st.flash(&e.text),
            }
        });
    };
    view! {
        {move || {
            keyed
                .get()
                .then(|| {
                    view! {
                        <div class="pad" role="group" aria-label="Discover filters">
                            <div class="chips">
                                {DiscoverKind::ALL
                                    .iter()
                                    .map(|k| {
                                        let k = *k;
                                        view! {
                                            <button
                                                class="chip"
                                                type="button"
                                                aria-pressed=move || (kind.get() == k).to_string()
                                                on:click=move |_| kind.set(k)
                                            >
                                                {k.label()}
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                            <select
                                class="inp"
                                aria-label="Category"
                                on:change=move |e| category.set(event_target_value(&e))
                            >
                                <option value="">"Any category"</option>
                                {move || {
                                    categories.get().into_iter().map(|c| view! { <option>{c}</option> }).collect_view()
                                }}
                            </select>
                            <select
                                class="inp"
                                aria-label="Language"
                                on:change=move |e| language.set(event_target_value(&e))
                            >
                                <option value="">"Any language"</option>
                                {DISCOVER_LANGUAGES
                                    .iter()
                                    .map(|(code, name)| view! { <option value=*code>{*name}</option> })
                                    .collect_view()}
                            </select>
                        </div>
                    }
                })
        }}
        {move || match data.get() {
            None => loading("Looking for shows…"),
            Some(Err(e)) => failed(e),
            Some(Ok(f)) if !f.key_set => {
                view! {
                    <KeyHelp lead="Add your free Podcast Index key and secret to discover shows and to search the web."/>
                }
                    .into_any()
            }
            Some(Ok(f)) => {
                let none = f.shows.is_empty();
                let title = kind.get_untracked().label();
                view! {
                    {none.then(|| view! { <p class="muted pad">"Nothing listed for these choices."</p> })}
                    <Shows title=title shows=f.shows toggle=toggle open=open/>
                }
                    .into_any()
            }
        }}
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

type Lib = Option<Result<BrowseView, String>>;

fn pick<T: Copy>(all: &[T], text: &str, label: impl Fn(T) -> &'static str) -> T {
    all.iter()
        .copied()
        .find(|v| label(*v) == text)
        .unwrap_or(all[0])
}

fn browse_url(f: &Filters, g: Grouping) -> String {
    let flag = |on: bool| if on { "1" } else { "0" };
    format!(
        "{BROWSE}?group={}&category={}&language={}&length={}&recent={}&hide_explicit={}&downloaded={}&unplayed={}",
        g.key(),
        http::seg(&f.category),
        http::seg(&f.language),
        f.length.key(),
        f.recent.key(),
        flag(f.hide_explicit),
        flag(f.downloaded),
        flag(f.unplayed),
    )
}

#[component]
fn Browse() -> impl IntoView {
    let st = store();
    let data: RwSignal<Lib> = RwSignal::new(None);
    let options = RwSignal::new((Vec::<String>::new(), Vec::<String>::new()));
    let filters = RwSignal::new(Filters::default());
    let grouping = RwSignal::new(Grouping::Continue);
    let turn = StoredValue::new(0u32);
    let load = move || {
        let url = browse_url(&filters.get_untracked(), grouping.get_untracked());
        let n = turn.get_value() + 1;
        turn.set_value(n);
        spawn_local(async move {
            let got = http::get::<BrowseView>(&url).await.map_err(String::from);
            if turn.try_get_value() != Some(n) {
                return;
            }
            if let Ok(v) = &got {
                let seen = (v.categories.clone(), v.languages.clone());
                if options.get_untracked() != seen {
                    options.try_set(seen);
                }
            }
            data.try_set(Some(got));
        });
    };
    Effect::new(move |_| {
        filters.track();
        grouping.track();
        load();
    });
    let toggle = move |name: &'static str, on: fn(&Filters) -> bool, flip: fn(&mut Filters)| {
        view! {
            <button
                class="chip"
                type="button"
                aria-pressed=move || filters.with(on).to_string()
                on:click=move |_| filters.update(flip)
            >
                {name}
            </button>
        }
    };
    view! {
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
                    {Grouping::ALL.iter().map(|g| view! { <option>{g.label()}</option> }).collect_view()}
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
                {move || options.get().0.into_iter().map(|c| view! { <option>{c}</option> }).collect_view()}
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
                {move || options.get().1.into_iter().map(|c| view! { <option>{c}</option> }).collect_view()}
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
                {toggle("Hide explicit", |f| f.hide_explicit, |f| f.hide_explicit = !f.hide_explicit)}
                {toggle("Downloaded", |f| f.downloaded, |f| f.downloaded = !f.downloaded)}
                {toggle("Unplayed", |f| f.unplayed, |f| f.unplayed = !f.unplayed)}
            </div>
        </div>
        {move || match data.get() {
            None => loading("Reading your podcasts…"),
            Some(Err(e)) => failed(e),
            Some(Ok(v)) => {
                let empty = v.total == 0;
                let none = v.groups.is_empty() && !empty;
                view! {
                    {empty
                        .then(|| {
                            view! {
                                <p class="muted pad">
                                    "Subscribe to a show in Shows or Discover and open it once to see its episodes here."
                                </p>
                            }
                        })}
                    {none.then(|| view! { <p class="muted pad">"Nothing matches."</p> })}
                    {v
                        .groups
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
fn Directory(open: RwSignal<Option<Show>>, pane: RwSignal<Pane>) -> impl IntoView {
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
                                <KeyHelp lead="Add your free Podcast Index key and secret to search the web and to discover shows."/>
                            }
                        })}
                    <Shows title="Your podcasts" shows=f.subscriptions toggle=toggle open=open/>
                    <Shows title="From the web" shows=f.web toggle=toggle open=open/>
                    {(empty && key_set && !q_empty)
                        .then(|| view! { <p class="muted pad">"Nothing found."</p> })}
                    {(empty && q_empty)
                        .then(|| {
                            view! {
                                <p class="muted pad">"Search for a show to subscribe to it."</p>
                                {key_set
                                    .then(|| {
                                        view! {
                                            <p class="pad">
                                                <button class="btn" type="button" on:click=move |_| pane.set(Pane::Discover)>
                                                    "Discover shows"
                                                </button>
                                            </p>
                                        }
                                    })}
                            }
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
            let label = if !e.played && e.position_ms > 0 {
                "Resume"
            } else {
                "Play"
            };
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
        EpisodeState::Downloading => {
            let to_play = e.clone();
            let label = if !e.played && e.position_ms > 0 {
                "Resume"
            } else {
                "Play"
            };
            let play_label = format!("{label} online: {name}");
            view! {
                <button
                    class="btn sm"
                    type="button"
                    aria-label=play_label
                    on:click=move |_| act("/api/podcasts/play", to_play.clone(), false, "")
                >
                    {label}
                </button>
                <button class="btn ghost sm" type="button" disabled=true aria-label=format!("Downloading: {name}")>
                    {format!("{}%", e.percent)}
                </button>
            }
                .into_any()
        }
        EpisodeState::Remote | EpisodeState::Failed => {
            let ep = e.clone();
            let to_play = e.clone();
            let label = if !e.played && e.position_ms > 0 {
                "Resume"
            } else {
                "Play"
            };
            let play_label = format!("{label} online: {name}");
            view! {
                <button
                    class="btn sm"
                    type="button"
                    aria-label=play_label
                    on:click=move |_| act("/api/podcasts/play", to_play.clone(), false, "")
                >
                    {label}
                </button>
                <button
                    class="btn-ic"
                    type="button"
                    aria-label=format!("Download: {name}")
                    title="Download"
                    on:click=move |_| act("/api/podcasts/download", ep.clone(), false, "Downloading")
                >
                    <Ic n="download"/>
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
    fn the_three_views_are_numbered_in_the_order_of_the_switch() {
        let labels: Vec<_> = Pane::ALL.iter().map(|p| (p.index(), p.label())).collect();
        assert_eq!(labels, [(0, "Shows"), (1, "Episodes"), (2, "Discover")]);
    }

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
