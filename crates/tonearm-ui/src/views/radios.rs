//! Radios tab: favourites and a directory search (sample results until M3).

use leptos::prelude::*;

use crate::preview::{self, CoverState, STATIONS};
use crate::route::{Route, Section};
use std::time::Duration;

use crate::ui::{CoverArt, Ic, RadioFav, Sheet, go, store};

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
        if preview::looks_like_url(&st.radio_q.get()).is_some()
            && route.get_untracked() == Route::Radios
        {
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

#[component]
fn Favourites() -> impl IntoView {
    let st = store();
    let sure = RwSignal::new(None::<u32>);
    let mv = move |id: u32, d: isize| {
        st.radios.update(|v| {
            if let Some(i) = v.iter().position(|f| f.id == id) {
                let j = i as isize + d;
                if (0..v.len() as isize).contains(&j) {
                    v.swap(i, j as usize);
                }
            }
        });
    };
    view! {
        {move || {
            let q = st.radio_q.get().trim().to_lowercase();
            let all = st.radios.get();
            let n = all.len();
            let list: Vec<(usize, RadioFav)> = all
                .into_iter()
                .enumerate()
                .filter(|(_, f)| f.name.to_lowercase().contains(&q) || f.meta.to_lowercase().contains(&q))
                .collect();
            if n == 0 {
                view! {
                    <p class="muted pad center">
                        "No favourites yet. Find stations in Discover, or import your old list once in "
                        <a class="link" href=Route::Section(Section::Radios).href()>"Settings → Radios"</a>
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
                                <span class="rt">"Search all stations for “" {shown} "” →"</span>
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
                                let nm = f.name.clone();
                                let first = i == 0;
                                let last = i + 1 == n;
                                view! {
                                    <li class="split">
                                        <button class="row" type="button" on:click=move |_| st.say(&format!("Playing {nm}"))>
                                            {tile(&f.name)}
                                            <span class="rt">{f.name.clone()}<small>{f.meta.clone()}</small></span>
                                        </button>
                                        <div class="tact">
                                            <button
                                                class="ib"
                                                type="button"
                                                aria-label=format!("Move {} up", f.name)
                                                title="Move up"
                                                disabled=first
                                                on:click=move |_| mv(id, -1)
                                            >
                                                <Ic n="up"/>
                                            </button>
                                            <button
                                                class="ib"
                                                type="button"
                                                aria-label=format!("Move {} down", f.name)
                                                title="Move down"
                                                disabled=last
                                                on:click=move |_| mv(id, 1)
                                            >
                                                <Ic n="down"/>
                                            </button>
                                            <button
                                                class="ib del"
                                                type="button"
                                                aria-label=format!("Remove {} from favourites", f.name)
                                                title="Remove"
                                                on:click=move |_| {
                                                    if sure.get_untracked() == Some(id) {
                                                        st.radios.update(|v| v.retain(|f| f.id != id));
                                                        sure.set(None);
                                                    } else {
                                                        sure.set(Some(id));
                                                        st.say("Tap the bin again to remove");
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

/// What the station form is for.
#[derive(Clone)]
enum Form {
    /// A directory result (index into `STATIONS`).
    Station(usize),
    /// A pasted stream that is not in the directory.
    Stream(preview::Detected),
}

fn station_row(i: usize, target: RwSignal<Form>, adding: RwSignal<bool>) -> impl IntoView + use<> {
    let st = store();
    let name = STATIONS[i].0;
    let fav = move || st.radios.with(|v| v.iter().any(|f| f.id == i as u32));
    view! {
        <li class="split">
            <button class="row" type="button" on:click=move |_| st.say(&format!("Playing {name}"))>
                {tile(name)}
                <span class="rt">{name}<small>{preview::station_meta(i)}</small></span>
            </button>
            {move || {
                if fav() {
                    view! {
                        <span class="ib done" role="img" aria-label=format!("{name} is in favourites") title="In favourites">
                            <Ic n="check"/>
                        </span>
                    }
                        .into_any()
                } else {
                    view! {
                        <button
                            class="ib"
                            type="button"
                            aria-label=format!("Add {name} to favourites")
                            title="Add to favourites"
                            on:click=move |_| {
                                target.set(Form::Station(i));
                                adding.set(true);
                            }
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

/// The result area while the search text is a stream address.
fn url_result(
    u: String,
    done: RwSignal<String>,
    target: RwSignal<Form>,
    adding: RwSignal<bool>,
) -> impl IntoView {
    if done.get() != u {
        return view! { <p class="muted pad" role="status">"Looking up\u{2026}"</p> }.into_any();
    }
    match preview::lookup_url(&u) {
        preview::Lookup::Match(i) => view! {
            <h2 class="gh">"Matches this URL"</h2>
            <ul class="list match">{station_row(i, target, adding)}</ul>
        }
        .into_any(),
        preview::Lookup::Unknown(d) => {
            let line = format!("{} \u{b7} {}", d.url, d.summary());
            view! {
                <h2 class="gh">"Not in the directory"</h2>
                <ul class="list">
                    <li class="split">
                        <div class="row">
                            <span class="ico"><Ic n="link"/></span>
                            <span class="rt">"Add this stream"<small>{line}</small></span>
                        </div>
                        <div class="tact">
                            <button
                                class="ib"
                                type="button"
                                aria-label="Add this stream to favourites"
                                title="Add to favourites"
                                on:click=move |_| {
                                    target.set(Form::Stream(d.clone()));
                                    adding.set(true);
                                }
                            >
                                <Ic n="plus"/>
                            </button>
                        </div>
                    </li>
                </ul>
            }
            .into_any()
        }
        preview::Lookup::Refused(m) => {
            view! { <p class="muted pad" role="status">{m}</p> }.into_any()
        }
    }
}

const COLS: [&str; 3] = ["Genre", "Country", "Language"];

#[component]
fn Discover() -> impl IntoView {
    let st = store();
    let filters = [
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    ];
    let picking = RwSignal::new(false);
    let col = RwSignal::new(0usize);
    let adding = RwSignal::new(false);
    let target = RwSignal::new(Form::Station(0));
    let url = Memo::new(move |_| preview::looks_like_url(&st.radio_q.get()));
    // Simulated lookup delay (the real one is a server round trip).
    let done = RwSignal::new(String::new());
    Effect::new(move |_| {
        if let Some(u) = url.get() {
            set_timeout(move || done.set(u), Duration::from_millis(350));
        }
    });
    view! {
        <div class="chips" role="group" aria-label="Filters">
            {(0..3)
                .map(|c| {
                    view! {
                        <button
                            class="chip"
                            type="button"
                            aria-pressed=move || if filters[c].with(|f| f.is_empty()) { "false" } else { "true" }
                            on:click=move |_| {
                                col.set(c);
                                picking.set(true);
                            }
                        >
                            {move || {
                                let f = filters[c].get();
                                if f.is_empty() { COLS[c].to_owned() } else { format!("{}: {f}", COLS[c]) }
                            }}
                            <Ic n="chevron-down"/>
                        </button>
                    }
                })
                .collect_view()}
        </div>
        {move || {
            if let Some(u) = url.get() {
                return url_result(u, done, target, adding).into_any();
            }
            let q = st.radio_q.get().trim().to_lowercase();
            let hits: Vec<usize> = (0..STATIONS.len())
                .filter(|&i| {
                    let s = STATIONS[i];
                    s.0.to_lowercase().contains(&q)
                        && [s.1, s.2, s.3].iter().enumerate().all(|(c, v)| filters[c].with(|f| f.is_empty() || f == v))
                })
                .collect();
            if hits.is_empty() {
                return view! { <p class="muted pad center">"No station matches. Try fewer filters."</p> }.into_any();
            }
            view! {
                <ul class="list">
                    {hits
                        .into_iter()
                        .map(|i| {
                            station_row(i, target, adding)
                        })
                        .collect_view()}
                </ul>
            }
                .into_any()
        }}
        <Sheet open=picking title=Signal::derive(move || COLS[col.get()].to_owned())>
            {move || {
                let c = col.get_untracked();
                let mut vals = vec![""];
                vals.extend(preview::station_values(c));
                view! {
                    <ul class="actions">
                        {vals
                            .into_iter()
                            .map(|v| {
                                view! {
                                    <li>
                                        <button
                                            class="act"
                                            type="button"
                                            on:click=move |_| {
                                                filters[c].set(v.to_owned());
                                                picking.set(false);
                                            }
                                        >
                                            {if v.is_empty() { "Any" } else { v }}
                                            {(filters[c].with_untracked(|f| f == v)).then(|| view! { <Ic n="check"/> })}
                                        </button>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
            }}
        </Sheet>
        <StationSheet open=adding target=target/>
    }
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

/// The one station form: pre-filled from the directory (`target` = result index) or empty
/// ("Add a station by URL"). Shows everything that will be saved, editable before saving.
#[component]
fn StationSheet(open: RwSignal<bool>, target: RwSignal<Form>) -> impl IntoView {
    let st = store();
    view! {
        <Sheet
            open=open
            title=Signal::derive(move || {
                match target.get() {
                    Form::Station(_) => "Add to favourites".to_owned(),
                    Form::Stream(_) => "Add this stream".to_owned(),
                }
            })
        >
            {move || {
                let (t, d) = match target.get_untracked() {
                    Form::Station(i) => (Some(i), Some(preview::station_detail(i))),
                    Form::Stream(s) => (
                        None,
                        Some(preview::StationDetail {
                            name: s.name,
                            url: s.url,
                            resolved_from: None,
                            homepage: s.homepage,
                            tags: s.genre,
                            country: String::new(),
                            language: String::new(),
                            codec: s.codec,
                            bitrate: s.bitrate,
                        }),
                    ),
                };
                let get = |f: fn(&preview::StationDetail) -> String| d.as_ref().map(f).unwrap_or_default();
                let name = RwSignal::new(get(|d| d.name.clone()));
                let url = RwSignal::new(get(|d| d.url.clone()));
                let home = RwSignal::new(get(|d| d.homepage.clone()));
                let tags = RwSignal::new(get(|d| d.tags.clone()));
                let country = RwSignal::new(get(|d| d.country.clone()));
                let language = RwSignal::new(get(|d| d.language.clone()));
                let codec = RwSignal::new(get(|d| d.codec.clone()));
                let bitrate = RwSignal::new(get(|d| d.bitrate.clone()));
                let desc = RwSignal::new(String::new());
                let resolved = d.as_ref().and_then(|d| d.resolved_from.clone());
                let error = RwSignal::new(None::<&'static str>);
                let tested = RwSignal::new(None::<String>);
                let save = move || {
                    let (n, u) = (name.get_untracked().trim().to_owned(), url.get_untracked().trim().to_lowercase());
                    if n.is_empty() || !(u.starts_with("http://") || u.starts_with("https://")) {
                        error.set(Some("Enter a name and a stream address starting with http:// or https://."));
                    } else if preview::is_local_host(&preview::url_host(&u)) {
                        error.set(Some("Local network addresses are refused."));
                    } else {
                        let c = codec.get_untracked();
                        let b = bitrate.get_untracked();
                        let meta = [tags.get_untracked(), country.get_untracked(), format!("{c} {b}").trim().to_owned()]
                            .into_iter()
                            .filter(|p| !p.trim().is_empty())
                            .collect::<Vec<_>>()
                            .join(" \u{b7} ");
                        let id = t.map_or_else(
                            || st.radios.with_untracked(|v| v.iter().map(|f| f.id + 1).max().unwrap_or(0).max(100)),
                            |i| i as u32,
                        );
                        st.radios.update(|v| v.push(RadioFav { id, name: n, meta }));
                        open.set(false);
                        st.say_undo(
                            "Added to favourites",
                            Callback::new(move |()| st.radios.update(|v| v.retain(|f| f.id != id))),
                        );
                    }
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
                            <p class="muted">"Logo: the server will fetch and cache it. A placeholder is shown for now."</p>
                        </div>
                        <div class="group">
                            {text_row("Name", name, "text", "Required")}
                            {text_row("Stream URL", url, "url", "https://\u{2026}")}
                        </div>
                        {resolved
                            .map(|p| {
                                view! {
                                    <p class="muted">
                                        "The directory listed a playlist (" {p}
                                        "). Tonearm resolved it to the stream address above."
                                    </p>
                                }
                            })}
                        <div class="group">
                            {text_row("Homepage", home, "url", "Optional")}
                            {text_row("Genre / tags", tags, "text", "jazz, live")}
                            {text_row("Country", country, "text", "")}
                            {text_row("Language", language, "text", "")}
                            {text_row("Codec", codec, "text", "AAC")}
                            {text_row("Bitrate (kbps)", bitrate, "text", "128")}
                            {text_row("Description", desc, "text", "Optional")}
                        </div>
                        <div class="btns">
                            <button
                                class="btn ghost sm"
                                type="button"
                                on:click=move |_| {
                                    st.say("Playing a preview");
                                    tested
                                        .set(
                                            Some(
                                                format!(
                                                    "Stream OK \u{b7} {} {} kbps",
                                                    codec.get_untracked(),
                                                    bitrate.get_untracked(),
                                                ),
                                            ),
                                        );
                                }
                            >
                                <Ic n="play"/>"Test stream"
                            </button>
                            <p class="muted" role="status">{move || tested.get()}</p>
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
