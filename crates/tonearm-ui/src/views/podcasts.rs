use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::FilterValue;
use tonearm_proto::podcasts::{
    DISCOVER_LANGUAGES, DiscoverCategories, DiscoverKind, Discovery, Episode, EpisodeRef,
    EpisodeState, FeedRef, LibraryEpisode, PlayEpisode, PodcastSearch, Show, ShowEpisodes,
};

use super::choice_list::choice_list;
use crate::http;
use crate::live::fmt_ms;
use crate::route::{Route, Section};
use crate::ui::{Counter, Ic, Sheet, failed, loading, store};
use tonearm_proto::podcast_browse::{BrowseView, Filters, Grouping, Length, Recent};

const SEARCH: &str = "/api/podcasts/search?q=";
const EPISODES: &str = "/api/podcasts/episodes?feed=";
const BROWSE: &str = "/api/podcasts/browse";
const POLL_MS: u64 = 2000;
const TYPING: std::time::Duration = std::time::Duration::from_millis(400);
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
    let kept = Kept::new();
    move || {
        match open.get() {
        Some(show) => view! { <ShowPage show=show open=open kept=kept/> }.into_any(),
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
                Pane::Discover => view! { <DiscoverShows open=open kept=kept/> }.into_any(),
                Pane::Shows => view! { <Directory open=open pane=pane kept=kept/> }.into_any(),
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

type Listed = Option<Result<Discovery, String>>;
type Categories = Option<Result<Vec<FilterValue>, String>>;

#[derive(Clone, Copy)]
struct Kept {
    kind: RwSignal<DiscoverKind>,
    category: RwSignal<Option<FilterValue>>,
    language: RwSignal<Option<FilterValue>>,
    words: RwSignal<String>,
    listed: RwSignal<Listed>,
    query: RwSignal<String>,
    found: RwSignal<Found>,
    left_at: RwSignal<i32>,
}

impl Kept {
    fn new() -> Self {
        Self {
            kind: RwSignal::new(DiscoverKind::Trending),
            category: RwSignal::new(None),
            language: RwSignal::new(None),
            words: RwSignal::new(String::new()),
            listed: RwSignal::new(None),
            query: RwSignal::new(String::new()),
            found: RwSignal::new(None),
            left_at: RwSignal::new(0),
        }
    }
}

fn shell() -> Option<web_sys::Element> {
    document().query_selector(".shell").ok().flatten()
}

fn choice(value: &str, label: &str) -> FilterValue {
    FilterValue {
        value: value.to_owned(),
        label: label.to_owned(),
        count: 0,
    }
}

fn chosen(of: RwSignal<Option<FilterValue>>) -> String {
    of.get_untracked().map(|v| v.value).unwrap_or_default()
}

fn after_typing(words: RwSignal<String>, ask: impl Fn() + Copy + 'static) {
    let latest = Counter::new();
    Effect::new(move |previous: Option<String>| {
        let now = words.get();
        if previous.is_some_and(|p| p != now) {
            let id = latest.take();
            set_timeout(
                move || {
                    if latest.is_latest(id) {
                        ask();
                    }
                },
                TYPING,
            );
        }
        now
    });
}

fn search_box(words: RwSignal<String>, label: &'static str, hint: &'static str) -> impl IntoView {
    view! {
        <div class="msticky pod-find">
            <div class="search">
                <Ic n="search"/>
                <input
                    type="search"
                    aria-label=label
                    placeholder=hint
                    autocomplete="off"
                    spellcheck="false"
                    prop:value=move || words.get()
                    on:input=move |e| words.set(event_target_value(&e))
                />
            </div>
        </div>
    }
}

fn menu(
    name: &'static str,
    any: &'static str,
    picked: RwSignal<Option<FilterValue>>,
    open: RwSignal<bool>,
) -> impl IntoView {
    view! {
        <button
            class="inp pod-menu"
            type="button"
            aria-haspopup="dialog"
            aria-pressed=move || picked.with(Option::is_some).to_string()
            on:click=move |_| open.set(true)
        >
            <span class="grow">
                {move || match picked.get() {
                    None => any.to_owned(),
                    Some(v) => format!("{name}: {}", v.label),
                }}
            </span>
            <Ic n="chevron-down"/>
        </button>
    }
}

#[component]
fn DiscoverShows(open: RwSignal<Option<Show>>, kept: Kept) -> impl IntoView {
    let st = store();
    let Kept {
        kind,
        category,
        language,
        words,
        listed,
        ..
    } = kept;
    let latest = Counter::new();
    let load = move || {
        let typed = words.get_untracked();
        let typed = typed.trim();
        let start = if typed.is_empty() {
            format!("{DISCOVER}?kind={}", kind.get_untracked().key())
        } else {
            format!("{SEARCH}{}", http::seg(typed))
        };
        let url = format!(
            "{start}&category={}&language={}",
            http::seg(&chosen(category)),
            http::seg(&chosen(language)),
        );
        let searching = !typed.is_empty();
        let id = latest.take();
        spawn_local(async move {
            let got = if searching {
                http::get::<PodcastSearch>(&url).await.map(|f| Discovery {
                    key_set: f.key_set,
                    shows: f.web,
                })
            } else {
                http::get::<Discovery>(&url).await
            };
            if latest.is_latest(id) {
                listed.try_set(Some(got.map_err(String::from)));
            }
        });
    };
    let ask = move || {
        listed.set(None);
        load();
    };
    load();
    after_typing(words, ask);
    Effect::new(move |previous: Option<()>| {
        kind.track();
        category.track();
        language.track();
        if previous.is_some() {
            ask();
        }
    });
    let categories: RwSignal<Categories> = RwSignal::new(None);
    let load_categories = move || {
        categories.set(None);
        spawn_local(async move {
            let got = http::get::<DiscoverCategories>("/api/podcasts/discover/categories").await;
            categories.try_set(Some(match got {
                Ok(c) => Ok(c.names.iter().map(|n| choice(n, n)).collect()),
                Err(e) => Err(e.text),
            }));
        });
    };
    load_categories();
    let picking_category = RwSignal::new(false);
    let picking_language = RwSignal::new(false);
    let keyless = Memo::new(move |_| listed.with(|l| matches!(l, Some(Ok(f)) if !f.key_set)));
    let searching = Memo::new(move |_| words.with(|w| !w.trim().is_empty()));
    let toggle = move |show: Show| {
        let was = show.subscribed;
        subscription(st, show, move |show| {
            if was {
                load();
            } else {
                open.try_set(Some(show));
            }
        });
    };
    view! {
        {move || {
            (!keyless.get())
                .then(|| {
                    view! {
                        {search_box(words, "Search for shows to discover", "Search by keywords")}
                        <div class="pad pod-filters discover" role="group" aria-label="Discover filters">
                            {move || {
                                (!searching.get())
                                    .then(|| {
                                        view! {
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
                                        }
                                    })
                            }}
                            {menu("Category", "Any category", category, picking_category)}
                            {menu("Language", "Any language", language, picking_language)}
                        </div>
                    }
                })
        }}
        {move || match listed.get() {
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
                let title = if searching.get_untracked() {
                    "Results"
                } else {
                    kind.get_untracked().label()
                };
                view! {
                    {none.then(|| view! { <p class="muted pad">"Nothing listed for these choices."</p> })}
                    <Shows title=title shows=f.shows toggle=toggle open=open/>
                }
                    .into_any()
            }
        }}
        <Sheet open=picking_category title="Category">
            {move || match categories.get() {
                None => loading("Loading…"),
                Some(Ok(all)) if !all.is_empty() => {
                    choice_list("Category", all, category, picking_category)
                }
                other => {
                    let why = match other {
                        Some(Err(why)) => why,
                        _ => "The podcast directory listed no categories.".to_owned(),
                    };
                    view! {
                        {failed(why)}
                        <div class="btns">
                            <button class="btn ghost" type="button" on:click=move |_| load_categories()>
                                "Try again"
                            </button>
                        </div>
                    }
                        .into_any()
                }
            }}
        </Sheet>
        <Sheet open=picking_language title="Language">
            {move || {
                let all = DISCOVER_LANGUAGES.iter().map(|(code, name)| choice(code, name)).collect();
                choice_list("Language", all, language, picking_language)
            }}
        </Sheet>
    }
}

fn subscription(st: crate::ui::Store, show: Show, then: impl Fn(Show) + 'static) {
    let (path, said) = if show.subscribed {
        ("/api/podcasts/unsubscribe", "Unsubscribed")
    } else {
        ("/api/podcasts/subscribe", "Subscribed")
    };
    spawn_local(async move {
        let feed_id = show.feed_id;
        match http::post(path, &FeedRef { feed_id }).await {
            Ok(_) => {
                st.flash(said);
                then(Show {
                    subscribed: !show.subscribed,
                    ..show
                });
            }
            Err(e) => st.flash(&e.text),
        }
    });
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
        <div class="pad pod-filters" role="group" aria-label="Filters">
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
    episode_row(item.episode, item.show, true, act)
}

#[component]
fn Directory(open: RwSignal<Option<Show>>, pane: RwSignal<Pane>, kept: Kept) -> impl IntoView {
    let st = store();
    let Kept { query, found, .. } = kept;
    let latest = Counter::new();
    let load = move || {
        let url = format!("{SEARCH}{}", http::seg(&query.get_untracked()));
        let id = latest.take();
        spawn_local(async move {
            let got = http::get::<PodcastSearch>(&url).await.map_err(String::from);
            if latest.is_latest(id) {
                found.try_set(Some(got));
            }
        });
    };
    load();
    after_typing(query, move || {
        found.set(None);
        load();
    });
    let toggle = move |show: Show| subscription(st, show, move |_| load());
    view! {
        {search_box(query, "Search podcasts", "Search your podcasts and the web")}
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
                        view! {
                            <li class="row">
                                <button
                                    class="rt grow plain"
                                    type="button"
                                    aria-label=format!("Episodes of {name}")
                                    on:click=move |_| open.set(Some(shown.clone()))
                                >
                                    {name.clone()}
                                    <small class="muted">{line}</small>
                                </button>
                                <button
                                    class="btn ghost pod-sub"
                                    type="button"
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
fn ShowPage(show: Show, open: RwSignal<Option<Show>>, kept: Kept) -> impl IntoView {
    let st = store();
    if let Some(s) = shell() {
        kept.left_at.set(s.scroll_top());
        s.set_scroll_top(0);
    }
    let back = move |_| {
        open.set(None);
        request_animation_frame(move || {
            if let Some(s) = shell() {
                s.set_scroll_top(kept.left_at.get_untracked());
            }
        });
    };
    let shown = RwSignal::new(show.clone());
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
            <button class="back" type="button" on:click=back>
                <Ic n="chevron-left"/>
                <span>"Podcasts"</span>
            </button>
        </div>
        <h2 class="sub">{title}</h2>
        {(!author.is_empty()).then(|| view! { <p class="muted pad">{author}</p> })}
        <p class="pad">
            {move || {
                let show = shown.get();
                let label = if show.subscribed { "Subscribed" } else { "Subscribe" };
                let pick = show.clone();
                view! {
                    <button
                        class="btn pod-sub"
                        class:ghost=show.subscribed
                        type="button"
                        aria-label=format!("{label}: {}", show.title)
                        aria-pressed=show.subscribed.to_string()
                        on:click=move |_| {
                            subscription(st, pick.clone(), move |s| {
                                shown.try_set(s);
                            });
                        }
                    >
                        {label}
                    </button>
                    {(!show.subscribed)
                        .then(|| {
                            view! {
                                <small class="muted pod-why">
                                    "Play without subscribing. Subscribe to follow new episodes and download."
                                </small>
                            }
                        })}
                }
            }}
        </p>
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
                            .map(|e| episode_row(e, String::new(), shown.with(|s| s.subscribed), act))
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
    keeps: bool,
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
                {keeps
                    .then(|| {
                        view! {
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
                    })}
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
