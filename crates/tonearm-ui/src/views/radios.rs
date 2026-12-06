//! Radios tab: favourites and a directory search (sample results until M3).

use leptos::prelude::*;

use crate::preview::{self, CoverState, STATIONS};
use crate::route::{Route, Section};
use crate::station;
use std::time::Duration;
use tonearm_proto::{Command, Station, StationDraft};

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

/// A favourite's tile: its logo from this server over the initials.
fn tile_of(s: &Station) -> impl IntoView + use<> {
    view! { <CoverArt title=s.station.name.clone() state=CoverState::Ok small=true logo=s.logo_src().unwrap_or_default()/> }
}

/// The line under a favourite's name: tags, country and the stream's codec and bitrate.
fn meta_of(s: &Station) -> String {
    let st = &s.station;
    let quality = if st.bitrate > 0 {
        format!("{} {} kbps", st.codec, st.bitrate)
    } else {
        st.codec.clone()
    };
    [
        st.tags
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", "),
        st.country.clone(),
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
    let norm = |u: &str| u.trim().trim_end_matches('/').to_lowercase();
    norm(a) == norm(b)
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
    let conn = expect_context::<Conn>();
    let name = STATIONS[i].0;
    let stream = preview::station_detail(i).url;
    let fav = move || {
        conn.radios.with(|v| {
            v.as_ref().is_some_and(|v| {
                v.iter()
                    .any(|f| f.station.streams.iter().any(|u| same_stream(u, &stream)))
            })
        })
    };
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
    let conn = expect_context::<Conn>();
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
                let d = match target.get_untracked() {
                    Form::Station(i) => Some(preview::station_detail(i)),
                    Form::Stream(s) => Some(preview::StationDetail {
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
                let error = RwSignal::new(None::<String>);
                let tested = RwSignal::new(None::<String>);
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
                    } else if preview::is_local_host(&preview::url_host(&lower)) {
                        error.set(Some("Local network addresses are refused.".to_owned()));
                    } else {
                        let draft = StationDraft {
                            name: n,
                            streams: vec![u.clone()],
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
                            ..StationDraft::default()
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
