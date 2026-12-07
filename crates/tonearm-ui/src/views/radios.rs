//! Radios tab: the favourites, and Discover, which searches the radio-browser directory
//! through the server (`/api/radio/search`, `/api/radio/filters`).

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::{
    Command, FilterValue, RadioFilters, RadioHit, RadioSearch, Station, StationDraft,
    looks_like_url,
};

use crate::http;
use crate::preview::CoverState;
use crate::route::{Route, Section};
use crate::station;
use crate::ui::{CoverArt, Ic, Sheet, go, store};
use crate::ws::Conn;

#[component]
pub fn Radios(route: RwSignal<Route>) -> impl IntoView {
    let st = store();
    let discover = move || route.get() == Route::RadiosDiscover;
    let ph = move || {
        if discover() {
            "Search stations or paste a stream URL"
        } else {
            "Search your favourites"
        }
    };
    // Pasting a stream address while on Favourites jumps to Discover, keeping the query.
    Effect::new(move |_| {
        if looks_like_url(&st.radio_q.get()).is_some() && route.get_untracked() == Route::Radios {
            go(Route::RadiosDiscover);
        }
    });
    view! {
        <div class="msticky">
            <div class="search">
                <Ic n="search"/>
                <input
                    type="search"
                    aria-label=ph
                    placeholder=ph
                    autocomplete="off"
                    spellcheck="false"
                    prop:value=move || st.radio_q.get()
                    on:input=move |e| st.radio_q.set(event_target_value(&e))
                />
            </div>
            <nav class="seg" aria-label="Radio sections" style:--n="2" style:--i=move || usize::from(discover()).to_string()>
                <a
                    href=Route::Radios.href()
                    aria-current=move || (!discover()).then_some("page")
                >
                    "Favourites"
                </a>
                <a
                    href=Route::RadiosDiscover.href()
                    aria-current=move || discover().then_some("page")
                >
                    "Discover"
                </a>
            </nav>
        </div>
        {move || if discover() { view! { <Discover/> }.into_any() } else { view! { <Favourites/> }.into_any() }}
    }
}

fn tile(name: &str) -> impl IntoView + use<> {
    view! { <CoverArt title=name.to_owned() state=CoverState::Ok small=true/> }
}

/// A favourite's tile: its logo from this server over the initials.
fn tile_of(s: &Station) -> impl IntoView + use<> {
    view! { <CoverArt title=s.station.name.clone() state=CoverState::Ok small=true logo=s.logo_src().unwrap_or_default()/> }
}

/// The line under a favourite's name: tags, country and the stream's codec and bitrate.
fn meta_of(s: &Station) -> String {
    let st = &s.station;
    meta_line(&st.tags, &st.country, &st.codec, st.bitrate)
}

/// "jazz, live · Norway · AAC 128 kbps", leaving out what is unknown.
fn meta_line(tags: &[String], country: &str, codec: &str, bitrate: u32) -> String {
    let quality = if bitrate > 0 {
        format!("{codec} {bitrate} kbps")
    } else {
        codec.to_owned()
    };
    [
        tags.iter().take(3).cloned().collect::<Vec<_>>().join(", "),
        country.to_owned(),
        quality,
    ]
    .into_iter()
    .map(|p| p.trim().to_owned())
    .filter(|p| !p.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ")
}

/// Same stream address for the purposes of "already in favourites" (the server decides for
/// real; this only flips the + to a tick).
fn same_stream(a: &str, b: &str) -> bool {
    tonearm_proto::radio::stream_key(a) == tonearm_proto::radio::stream_key(b)
}

#[component]
fn Favourites() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let sure = RwSignal::new(None::<u32>);
    // The favourite the player is on (playing or paused): bold, and a tap on it must not
    // restart the stream.
    let on_air = Memo::new(move |_| station::playing_id(conn));
    // The server answers with the new list; only a refusal needs a word.
    let run = move |cmd: Command| {
        conn.send(cmd, move |r| {
            if let Err(why) = r {
                st.tell(&why);
            }
        });
    };
    view! {
        {move || {
            let Some(all) = conn.radios.get() else {
                return view! { <p class="muted pad center" role="status">"Loading favourites\u{2026}"</p> }
                    .into_any();
            };
            let q = st.radio_q.get().trim().to_lowercase();
            let n = all.len();
            let list: Vec<(usize, Station)> = all
                .into_iter()
                .enumerate()
                .filter(|(_, f)| f.station.name.to_lowercase().contains(&q) || meta_of(f).to_lowercase().contains(&q))
                .collect();
            if n == 0 {
                view! {
                    <p class="muted pad center">
                        "No favourites yet. Find stations in "
                        <a class="link" href=Route::RadiosDiscover.href()>"Discover"</a>
                        ", or import your old list once in "
                        <a class="link" href=Route::Section(Section::Radios).href()>"Settings \u{2192} Radios"</a>
                        "."
                    </p>
                }
                    .into_any()
            } else if list.is_empty() {
                let shown = st.radio_q.get();
                view! {
                    <ul class="list">
                        <li>
                            <a class="row" href=Route::RadiosDiscover.href()>
                                <span class="ico"><Ic n="search"/></span>
                                <span class="rt">"Search all stations for \u{201c}" {shown} "\u{201d} \u{2192}"</span>
                            </a>
                        </li>
                    </ul>
                }
                    .into_any()
            } else {
                view! {
                    <ul class="list">
                        {list
                            .into_iter()
                            .map(|(i, f)| {
                                let id = f.id;
                                let name = f.station.name.clone();
                                let first = i == 0;
                                let last = i + 1 == n;
                                view! {
                                    <li class="split">
                                        <button
                                            class="row"
                                            class:now=move || on_air.get() == Some(id)
                                            aria-current=move || (on_air.get() == Some(id)).then_some("true")
                                            type="button"
                                            on:click=move |_| {
                                                if on_air.get_untracked() != Some(id) {
                                                    run(Command::RadioPlay { id });
                                                } else if !conn.live.is_playing() {
                                                    // Paused on this station: carry on, do not start over.
                                                    conn.command(Command::Play, None);
                                                }
                                            }
                                        >
                                            {tile_of(&f)}
                                            <span class="rt">{name.clone()}<small>{meta_of(&f)}</small></span>
                                        </button>
                                        <div class="tact">
                                            <button
                                                class="ib"
                                                type="button"
                                                aria-label=format!("Move {name} up")
                                                title="Move up"
                                                disabled=first
                                                on:click=move |_| run(Command::RadioMove { id, delta: -1 })
                                            >
                                                <Ic n="up"/>
                                            </button>
                                            <button
                                                class="ib"
                                                type="button"
                                                aria-label=format!("Move {name} down")
                                                title="Move down"
                                                disabled=last
                                                on:click=move |_| run(Command::RadioMove { id, delta: 1 })
                                            >
                                                <Ic n="down"/>
                                            </button>
                                            <button
                                                class="ib del"
                                                class:armed=move || sure.get() == Some(id)
                                                type="button"
                                                aria-label=format!("Remove {name} from favourites")
                                                title="Remove"
                                                on:click=move |_| {
                                                    if sure.get_untracked() == Some(id) {
                                                        sure.set(None);
                                                        run(Command::RadioRemove { id });
                                                    } else {
                                                        sure.set(Some(id));
                                                        st.tell("Tap the bin again to remove");
                                                    }
                                                }
                                            >
                                                <Ic n="trash"/>
                                            </button>
                                        </div>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
                    .into_any()
            }
        }}
    }
}

/// What the result area shows.
#[derive(Clone)]
enum Found {
    Loading,
    Hits(RadioSearch),
    Failed(String),
}

/// How long the search box rests before the server is asked.
const DEBOUNCE: Duration = Duration::from_millis(300);
const COLS: [&str; 3] = ["Genre", "Country", "Language"];
/// A filter list longer than this gets a search field.
const LONG_LIST: usize = 12;
/// Entries of a filter list drawn at once.
const SHOWN: usize = 100;

fn search_url(q: &str, picked: &[String; 3]) -> String {
    let mut url = format!("/api/radio/search?q={}", http::seg(q.trim()));
    for (key, v) in ["tag", "country", "language"].into_iter().zip(picked) {
        if !v.is_empty() {
            url.push_str(&format!("&{key}={}", http::seg(v)));
        }
    }
    url
}

/// A directory result: a tap or the + opens the confirmation sheet, a tick shows it is
/// already a favourite.
fn station_row(hit: RadioHit, target: RwSignal<RadioHit>, adding: RwSignal<bool>) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let name = hit.name.clone();
    let stream = hit.url.clone();
    let fav = move || {
        conn.radios.with(|v| {
            v.as_ref().is_some_and(|v| {
                v.iter()
                    .any(|f| f.station.streams.iter().any(|u| same_stream(u, &stream)))
            })
        })
    };
    let meta = meta_line(&hit.tags, &hit.country, &hit.codec, hit.bitrate);
    let open = {
        let hit = hit.clone();
        move || {
            target.set(hit.clone());
            adding.set(true);
        }
    };
    let open_row = open.clone();
    view! {
        <li class="split">
            <button class="row" type="button" on:click=move |_| open_row()>
                {tile(&name)}
                <span class="rt">{name.clone()}<small>{meta}</small></span>
            </button>
            {move || {
                if fav() {
                    view! {
                        <span class="ib done" role="img" aria-label=format!("{} is in favourites", hit.name) title="In favourites">
                            <Ic n="check"/>
                        </span>
                    }
                        .into_any()
                } else {
                    let open = open.clone();
                    view! {
                        <button
                            class="ib"
                            type="button"
                            aria-label=format!("Add {} to favourites", hit.name)
                            title="Add to favourites"
                            on:click=move |_| open()
                        >
                            <Ic n="plus"/>
                        </button>
                    }
                        .into_any()
                }
            }}
        </li>
    }
}

/// The results, or why there are none.
fn results(
    found: Found,
    q: String,
    retry: RwSignal<u32>,
    target: RwSignal<RadioHit>,
    adding: RwSignal<bool>,
) -> AnyView {
    match found {
        Found::Loading => {
            let text = if looks_like_url(&q).is_some() {
                "Looking up\u{2026}"
            } else {
                "Searching\u{2026}"
            };
            view! { <p class="muted pad center" role="status">{text}</p> }.into_any()
        }
        Found::Failed(why) => view! {
            <p class="err-msg pad center" role="alert">{why}</p>
            <button class="btn ghost" type="button" on:click=move |_| retry.update(|n| *n += 1)>
                "Try again"
            </button>
        }
        .into_any(),
        Found::Hits(s) if s.hits.is_empty() => {
            let q = q.trim().to_owned();
            let text = if q.is_empty() {
                "No station found.".to_owned()
            } else {
                format!("No station found for \u{201c}{q}\u{201d}.")
            };
            view! { <p class="muted pad center" role="status">{text}</p> }.into_any()
        }
        Found::Hits(s) => {
            let heading = s.from_url.then(|| {
                if s.hits.first().is_some_and(|h| !h.stationuuid.is_empty()) {
                    "Matches this URL"
                } else {
                    "Not in the directory"
                }
            });
            view! {
                {heading.map(|h| view! { <h2 class="gh">{h}</h2> })}
                <ul class="list">
                    {s.hits.into_iter().map(|h| station_row(h, target, adding)).collect_view()}
                </ul>
            }
            .into_any()
        }
    }
}

#[component]
fn Discover() -> impl IntoView {
    let st = store();
    let filters: [RwSignal<Option<FilterValue>>; 3] = [
        RwSignal::new(None),
        RwSignal::new(None),
        RwSignal::new(None),
    ];
    let lists = RwSignal::new(None::<Result<RadioFilters, String>>);
    spawn_local(async move {
        let got = http::get::<RadioFilters>("/api/radio/filters")
            .await
            .map_err(String::from);
        lists.try_set(Some(got));
    });
    let picking = RwSignal::new(false);
    let col = RwSignal::new(0usize);
    let adding = RwSignal::new(false);
    let target = RwSignal::new(RadioHit::default());
    let found = RwSignal::new(Found::Loading);
    let retry = RwSignal::new(0u32);
    // The text the server is asked about: the search box after it has rested, or at once when
    // it holds an address (a paste).
    let query = RwSignal::new(st.radio_q.get_untracked());
    Effect::new(move |_| {
        let q = st.radio_q.get();
        if q == query.get_untracked() {
            return;
        }
        if looks_like_url(&q).is_some() {
            query.set(q);
            return;
        }
        set_timeout(
            move || {
                if st.radio_q.get_untracked() == q {
                    query.set(q);
                }
            },
            DEBOUNCE,
        );
    });
    // Each search supersedes the one before: its answer is dropped if it arrives late.
    let latest = StoredValue::new(0u32);
    Effect::new(move |_| {
        let q = query.get();
        let picked = filters.map(|f| f.get().map(|v| v.value).unwrap_or_default());
        retry.track();
        let id = latest.try_get_value().unwrap_or_default().wrapping_add(1);
        latest.try_set_value(id);
        found.set(Found::Loading);
        spawn_local(async move {
            let got = http::get::<RadioSearch>(&search_url(&q, &picked)).await;
            if latest.try_get_value() != Some(id) {
                return;
            }
            found.try_set(match got {
                Ok(s) => Found::Hits(s),
                Err(e) => Found::Failed(e.text),
            });
        });
    });
    view! {
        <div class="chips" role="group" aria-label="Filters">
            {(0..3)
                .map(|c| {
                    view! {
                        <button
                            class="chip"
                            type="button"
                            aria-pressed=move || if filters[c].with(Option::is_none) { "false" } else { "true" }
                            on:click=move |_| {
                                col.set(c);
                                picking.set(true);
                            }
                        >
                            {move || match filters[c].get() {
                                None => COLS[c].to_owned(),
                                Some(f) => format!("{}: {}", COLS[c], f.label),
                            }}
                            <Ic n="chevron-down"/>
                        </button>
                    }
                })
                .collect_view()}
        </div>
        {move || results(found.get(), query.get(), retry, target, adding)}
        <Sheet open=picking title=Signal::derive(move || COLS[col.get()].to_owned())>
            {move || filter_list(col.get_untracked(), lists, filters, picking)}
        </Sheet>
        <StationSheet open=adding target=target/>
    }
}

/// The values of one filter, searchable when there are many.
fn filter_list(
    c: usize,
    lists: RwSignal<Option<Result<RadioFilters, String>>>,
    filters: [RwSignal<Option<FilterValue>>; 3],
    picking: RwSignal<bool>,
) -> AnyView {
    let all: Vec<FilterValue> = match lists.get_untracked() {
        None => {
            return view! { <p class="muted pad center" role="status">"Loading\u{2026}"</p> }
                .into_any();
        }
        Some(Err(why)) => {
            return view! { <p class="err-msg pad center" role="alert">{why}</p> }.into_any();
        }
        Some(Ok(l)) => [l.tags, l.countries, l.languages]
            .into_iter()
            .nth(c)
            .unwrap_or_default(),
    };
    let needle = RwSignal::new(String::new());
    let long = all.len() > LONG_LIST;
    view! {
        {long
            .then(|| {
                view! {
                    <div class="search">
                        <Ic n="search"/>
                        <input
                            type="search"
                            aria-label=format!("Search {}", COLS[c].to_lowercase())
                            placeholder="Search"
                            autocomplete="off"
                            spellcheck="false"
                            prop:value=move || needle.get()
                            on:input=move |e| needle.set(event_target_value(&e))
                        />
                    </div>
                }
            })}
        <ul class="actions">
            <li>
                <button
                    class="act"
                    type="button"
                    on:click=move |_| {
                        filters[c].set(None);
                        picking.set(false);
                    }
                >
                    "Any"
                    {move || filters[c].with(Option::is_none).then(|| view! { <Ic n="check"/> })}
                </button>
            </li>
            {move || {
                let n = needle.get().trim().to_lowercase();
                all.iter()
                    .filter(|v| n.is_empty() || v.label.to_lowercase().contains(&n))
                    .take(SHOWN)
                    .cloned()
                    .map(|v| {
                        let label = v.label.clone();
                        let on = filters[c].with(|f| f.as_ref().is_some_and(|f| f.value == v.value));
                        view! {
                            <li>
                                <button
                                    class="act"
                                    type="button"
                                    on:click=move |_| {
                                        filters[c].set(Some(v.clone()));
                                        picking.set(false);
                                    }
                                >
                                    {label}
                                    {on.then(|| view! { <Ic n="check"/> })}
                                </button>
                            </li>
                        }
                    })
                    .collect_view()
            }}
        </ul>
    }
    .into_any()
}

fn text_row(
    label: &'static str,
    v: RwSignal<String>,
    ty: &'static str,
    ph: &'static str,
) -> impl IntoView {
    view! {
        <label class="setrow">
            <span>{label}</span>
            <input
                class="inp fld"
                type=ty
                autocomplete="off"
                autocapitalize="off"
                spellcheck="false"
                placeholder=ph
                prop:value=move || v.get()
                on:input=move |e| v.set(event_target_value(&e))
            />
        </label>
    }
}

/// The confirmation sheet: everything that will be saved, filled in from the result and
/// editable before saving. The server checks it again.
#[component]
fn StationSheet(open: RwSignal<bool>, target: RwSignal<RadioHit>) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    view! {
        <Sheet open=open title="Add to favourites">
            {move || {
                let d = target.get_untracked();
                let name = RwSignal::new(d.name.clone());
                let url = RwSignal::new(d.url.clone());
                let logo = RwSignal::new(d.favicon.clone());
                let home = RwSignal::new(d.homepage.clone());
                let tags = RwSignal::new(d.tags.join(", "));
                let country = RwSignal::new(d.country.clone());
                let language = RwSignal::new(d.language.clone());
                let codec = RwSignal::new(d.codec.clone());
                let bitrate = RwSignal::new(if d.bitrate > 0 { d.bitrate.to_string() } else { String::new() });
                let desc = RwSignal::new(String::new());
                let resolved = (!d.resolved_from.is_empty()).then(|| d.resolved_from.clone());
                let has_logo = !d.favicon.is_empty();
                let error = RwSignal::new(None::<String>);
                let save = move || {
                    let (n, u) = (name.get_untracked().trim().to_owned(), url.get_untracked().trim().to_owned());
                    let lower = u.to_lowercase();
                    let Ok(bitrate) = (match bitrate.get_untracked().trim() {
                        "" => Ok(0),
                        b => b.parse::<u32>(),
                    }) else {
                        error.set(Some("The bitrate must be a number.".to_owned()));
                        return;
                    };
                    if n.is_empty() || !(lower.starts_with("http://") || lower.starts_with("https://")) {
                        error.set(Some("Enter a name and a stream address starting with http:// or https://.".to_owned()));
                        return;
                    }
                    let draft = StationDraft {
                        name: n,
                        streams: vec![u.clone()],
                        logo: logo.get_untracked().trim().to_owned(),
                        homepage: home.get_untracked().trim().to_owned(),
                        country: country.get_untracked().trim().to_owned(),
                        language: language.get_untracked().trim().to_owned(),
                        codec: codec.get_untracked().trim().to_owned(),
                        bitrate,
                        tags: tags
                            .get_untracked()
                            .split(',')
                            .map(|t| t.trim().to_owned())
                            .filter(|t| !t.is_empty())
                            .collect(),
                        description: desc.get_untracked().trim().to_owned(),
                    };
                    conn.send(Command::RadioAdd { station: Box::new(draft) }, move |r| match r {
                        Err(why) => {
                            let mut c = why.chars();
                            error.set(Some(c.next().map(|f| f.to_uppercase().chain(c).collect::<String>() + ".").unwrap_or_default()));
                        }
                        Ok(()) => {
                            open.set(false);
                            // Undo removes the station that now has this stream address.
                            st.say_undo(
                                "Added to favourites",
                                Callback::new(move |()| {
                                    let id = conn.radios.with_untracked(|v| {
                                        v.as_ref().and_then(|v| {
                                            v.iter()
                                                .find(|f| f.station.streams.iter().any(|s| same_stream(s, &u)))
                                                .map(|f| f.id)
                                        })
                                    });
                                    if let Some(id) = id {
                                        conn.send(Command::RadioRemove { id }, |_| {});
                                    }
                                }),
                            );
                        }
                    });
                };
                view! {
                    <form
                        class="stack"
                        novalidate
                        on:submit=move |e| {
                            e.prevent_default();
                            save();
                        }
                    >
                        <div class="logo-row">
                            <CoverArt title=if name.get_untracked().is_empty() { "Radio".to_owned() } else { name.get_untracked() } state=CoverState::Ok small=true/>
                            <p class="muted">
                                {if has_logo {
                                    "Logo: the server fetches it once, after you add the station."
                                } else {
                                    "This station has no logo: its initials are shown."
                                }}
                            </p>
                        </div>
                        <div class="group">
                            {text_row("Name", name, "text", "Required")}
                            {text_row("Stream URL", url, "url", "https://\u{2026}")}
                        </div>
                        {resolved
                            .map(|p| {
                                view! {
                                    <p class="muted">
                                        "This address was a playlist (" {p}
                                        "). Tonearm took the stream address above from it."
                                    </p>
                                }
                            })}
                        <div class="group">
                            {text_row("Logo address", logo, "url", "Optional")}
                            {text_row("Homepage", home, "url", "Optional")}
                            {text_row("Genre / tags", tags, "text", "jazz, live")}
                            {text_row("Country", country, "text", "")}
                            {text_row("Language", language, "text", "")}
                            {text_row("Codec", codec, "text", "AAC")}
                            {text_row("Bitrate (kbps)", bitrate, "text", "128")}
                            {text_row("Description", desc, "text", "Optional")}
                        </div>
                        <p class="muted">"Local network addresses are refused."</p>
                        {move || error.get().map(|m| view! { <p class="err-msg" role="alert">{m}</p> })}
                        <button class="btn" type="submit">"Add to favourites"</button>
                        <button class="btn ghost" type="button" on:click=move |_| open.set(false)>
                            "Cancel"
                        </button>
                    </form>
                }
            }}
        </Sheet>
    }
}
