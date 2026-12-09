//! Settings > Requests (Lidarr). Only the server talks to Lidarr.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{KeyRequest, Options, Problem, TestResult};
use tonearm_proto::unstick::WhyState;
use tonearm_proto::{Command, setting};

use super::settings::Group;
use crate::http;
use crate::ui::{Field, Submit, Toggle, store};
use crate::ws::Conn;

pub fn lidarr_words(f: http::Failure) -> String {
    if f.status == 408 {
        // Tonearm's own time limit ran out before Lidarr answered: the same as Lidarr being slow.
        return Problem::Slow.words();
    }
    serde_json::from_str::<Problem>(&f.text).map_or(f.text, |p| p.words())
}

fn address_check(v: &str) -> Option<&'static str> {
    tonearm_proto::validate::lidarr_url(v).err()
}

#[component]
pub fn LidarrSettings() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let address = RwSignal::new(String::new());
    // The address in force follows the server (another device may change it).
    Effect::new(move |_| {
        let v = conn
            .settings
            .with(|s| s.get(setting::LIDARR_URL).cloned())
            .unwrap_or_default();
        if address.get_untracked() != v {
            address.set(v);
        }
    });
    let submit: Submit = Callback::new(
        move |(value, done): (String, Callback<Result<(), String>>)| {
            conn.send(
                Command::SetSetting {
                    key: setting::LIDARR_URL.to_owned(),
                    value,
                },
                move |r| done.run(r),
            );
        },
    );
    let configured = Memo::new(move |_| conn.lidarr.with(|l| l.configured));
    let key_set = Memo::new(move |_| conn.lidarr.with(|l| l.key_set));
    let test = RwSignal::new(None::<Result<TestResult, String>>);
    let testing = RwSignal::new(false);
    let options = RwSignal::new(None::<Result<Options, String>>);
    let load_options = move || {
        spawn_local(async move {
            let r = http::get::<Options>("/api/lidarr/options")
                .await
                .map_err(lidarr_words);
            options.try_set(Some(r));
        });
    };
    Effect::new(move |_| {
        let _ = (address.get(), key_set.get());
        if configured.get() {
            load_options();
        } else {
            options.set(None);
        }
    });
    let run_test = move |_| {
        testing.set(true);
        test.set(None);
        spawn_local(async move {
            let r = http::post_empty("/api/lidarr/test")
                .await
                .map_err(lidarr_words)
                .and_then(|text| {
                    serde_json::from_str::<TestResult>(&text)
                        .map_err(|_| "Unexpected answer from the server".to_owned())
                });
            if matches!(&r, Ok(t) if t.ok) {
                load_options();
            }
            test.try_set(Some(r));
            testing.try_set(false);
        });
    };
    let status = move || match test.get() {
        None if testing.get() => "Testing\u{2026}".to_owned(),
        None => "\u{2014}".to_owned(),
        Some(Ok(t)) if t.ok => format!("Connected \u{b7} Lidarr {}", t.version.unwrap_or_default()),
        Some(Ok(t)) => match t.problem {
            Some(Problem::Unreachable { .. }) => "Can't reach Lidarr".to_owned(),
            Some(Problem::Slow) => "Lidarr is slow".to_owned(),
            Some(Problem::Unauthorized) => "Wrong API key".to_owned(),
            Some(Problem::Refused { .. }) => "Address refused this server".to_owned(),
            Some(Problem::NotLidarr) => "Not Lidarr".to_owned(),
            Some(Problem::Other { .. }) | None => "Error".to_owned(),
        },
        Some(Err(_)) => "Error".to_owned(),
    };
    let detail = move || match test.get() {
        Some(Ok(t)) => t.problem.map(|p| p.words()),
        Some(Err(e)) => Some(e),
        None => None,
    };
    view! {
        <Group title="Connection">
            {move || {
                address
                    .get()
                    .is_empty()
                    .then(|| {
                        view! {
                            <p class="muted pad" role="note">
                                "Nothing was saved from the earlier preview: enter the address and API key again."
                            </p>
                        }
                    })
            }}
            <Field
                label="Address"
                kind="url"
                value=address
                placeholder="http://192.0.2.20:8686"
                check=address_check
                submit=submit
            />
            <ApiKey/>
            <div class="setrow">
                <span class="grow">"Status"</span>
                <span class="val wrap" role="status">{status}</span>
            </div>
            {move || detail().map(|d| view! { <p class="err-msg pad" role="alert">{d}</p> })}
            <div class="setrow">
                <button
                    class="btn ghost"
                    type="button"
                    disabled=move || testing.get() || !configured.get()
                    on:click=run_test
                >
                    "Test connection"
                </button>
            </div>
        </Group>
        <p class="muted pad">
            "Lidarr's address, such as http://192.0.2.20:8686 (add its URL base if it has one). Copy the API key from Lidarr, Settings, General."
        </p>
        {move || {
            configured
                .get()
                .then(|| {
                    view! {
                        <Folders options=options/>
                        <Slskd/>
                        <DiscoverSettings/>
                    }
                })
        }}
    }
}

#[component]
fn ApiKey() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let is_set = Signal::derive(move || conn.lidarr.with(|l| l.key_set));
    view! {
        <SecretKey path="/api/lidarr/key" label="Lidarr API key" caption="API key" add="Add key" is_set=is_set/>
    }
}

/// An API key: write-only. The server says whether one is set, never what it is.
#[component]
fn SecretKey(
    path: &'static str,
    label: &'static str,
    caption: &'static str,
    add: &'static str,
    is_set: Signal<bool>,
    #[prop(optional)] saved: Option<Callback<()>>,
) -> impl IntoView {
    let st = store();
    let editing = RwSignal::new(false);
    let text = RwSignal::new(String::new());
    let is_set = move || is_set.get();
    let save = move |key: String| {
        spawn_local(async move {
            match http::post(path, &KeyRequest { key }).await {
                Ok(_) => {
                    st.flash("Saved");
                    if let Some(saved) = saved {
                        saved.run(());
                    }
                }
                Err(e) => st.flash(&lidarr_words(e)),
            }
        });
    };
    view! {
        <div class="setrow col">
            <span>{caption}</span>
            <div class="inline">
                {move || {
                    if editing.get() {
                        view! {
                            <input
                                class="inp"
                                type="password"
                                aria-label=label
                                autocomplete="off"
                                spellcheck="false"
                                prop:value=move || text.get()
                                on:input=move |e| text.set(event_target_value(&e))
                            />
                            <button
                                class="btn ghost"
                                type="button"
                                on:click=move |_| {
                                    let v = text.get_untracked().trim().to_owned();
                                    if !v.is_empty() {
                                        save(v);
                                    }
                                    text.set(String::new());
                                    editing.set(false);
                                }
                            >
                                "Done"
                            </button>
                        }
                            .into_any()
                    } else {
                        view! {
                            <span class="val grow">{move || if is_set() { "Set" } else { "Not set" }}</span>
                            <button class="btn ghost" type="button" on:click=move |_| editing.set(true)>
                                {move || if is_set() { "Replace" } else { add }}
                            </button>
                            {move || {
                                is_set()
                                    .then(|| {
                                        view! {
                                            <button
                                                class="btn ghost"
                                                type="button"
                                                on:click=move |_| save(String::new())
                                            >
                                                "Remove"
                                            </button>
                                        }
                                    })
                            }}
                        }
                            .into_any()
                    }
                }}
            </div>
        </div>
    }
}

/// slskd, optional: what Soulseek is doing about a request, and a folder the user gives.
#[component]
fn Slskd() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let address = RwSignal::new(String::new());
    let folder = RwSignal::new(String::new());
    let follow = move |key: &'static str, into: RwSignal<String>| {
        Effect::new(move |_| {
            let v = conn
                .settings
                .with(|s| s.get(key).cloned())
                .unwrap_or_default();
            if into.get_untracked() != v {
                into.set(v);
            }
        });
    };
    follow(setting::SLSKD_URL, address);
    follow(setting::SLSKD_DOWNLOADS, folder);
    let save = move |key: &'static str| -> Submit {
        Callback::new(
            move |(value, done): (String, Callback<Result<(), String>>)| {
                conn.send(
                    Command::SetSetting {
                        key: key.to_owned(),
                        value,
                    },
                    move |r| done.run(r),
                );
            },
        )
    };
    let key_set = RwSignal::new(false);
    let load = Callback::new(move |()| {
        spawn_local(async move {
            if let Ok(w) = http::get::<WhyState>("/api/lidarr/why").await {
                key_set.try_set(w.slskd_key_set);
            }
        });
    });
    load.run(());
    view! {
        <Group title="Soulseek (slskd), optional">
            <Field
                label="slskd URL"
                kind="url"
                value=address
                placeholder="http://192.0.2.20:5030"
                check=address_check
                submit=save(setting::SLSKD_URL)
            />
            <SecretKey
                path="/api/lidarr/slskd-key"
                label="slskd API key"
                caption="slskd API key"
                add="Add slskd key"
                is_set=key_set.into()
                saved=load
            />
            <Field
                label="slskd downloads, as Lidarr sees them"
                value=folder
                placeholder="/data/music/slskd"
                submit=save(setting::SLSKD_DOWNLOADS)
            />
        </Group>
        <p class="muted pad">
            "Shows in Requests what slskd is doing about an album. A read-only key is enough for that; saying that a user is offline, and downloading a folder you give, need a read-write key."
        </p>
    }
}

/// Root folder and profiles, from Lidarr's own lists. Until one is chosen the first is used.
#[component]
fn Folders(options: RwSignal<Option<Result<Options, String>>>) -> impl IntoView {
    view! {
        <Group title="New artists">
            {move || match options.get() {
                None => view! { <p class="note" role="status">"Loading\u{2026}"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(o)) => {
                    let roots: Vec<String> = o.root_folders.iter().map(|r| r.path.clone()).collect();
                    let music_root = o.music_root.clone();
                    view! {
                        <Pick
                            label="Root folder"
                            key=setting::LIDARR_ROOT_FOLDER
                            choices=o.root_folders.into_iter().map(|r| (r.path.clone(), r.path)).collect()
                        />
                        <MappedRoot roots=roots music_root=music_root/>
                        <Pick
                            label="Quality profile"
                            key=setting::LIDARR_QUALITY_PROFILE
                            choices=o.quality_profiles.into_iter().map(|p| (p.id.to_string(), p.name)).collect()
                        />
                        <Pick
                            label="Metadata profile"
                            key=setting::LIDARR_METADATA_PROFILE
                            choices=o.metadata_profiles.into_iter().map(|p| (p.id.to_string(), p.name)).collect()
                        />
                    }
                        .into_any()
                }
            }}
        </Group>
        <p class="muted pad">
            "Where Lidarr puts new artists. The root folder you pick stands for Tonearm's music folder (the two may have different paths), so finished albums are found there and the library is rescanned."
        </p>
    }
}

/// "Lidarr's /music is Tonearm's /srv/music.": the chosen root folder stands for Tonearm's
/// music folder, whatever the two are called.
#[component]
fn MappedRoot(roots: Vec<String>, music_root: String) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let chosen = move || {
        let v = conn
            .settings
            .with(|s| s.get(setting::LIDARR_ROOT_FOLDER).cloned())
            .unwrap_or_default();
        if roots.contains(&v) {
            Some(v)
        } else {
            roots.first().cloned()
        }
    };
    move || {
        let root = chosen()?;
        (!music_root.is_empty()).then(|| {
            view! { <p class="muted pad">{format!("Lidarr's {root} is Tonearm's {music_root}.")}</p> }
        })
    }
}

/// One setting chosen from a list (value, text); the first entry is what applies while the
/// setting is empty.
#[component]
fn Pick(label: &'static str, key: &'static str, choices: Vec<(String, String)>) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let st = store();
    let first = choices.first().map(|c| c.0.clone()).unwrap_or_default();
    let known: Vec<String> = choices.iter().map(|c| c.0.clone()).collect();
    let current = move || {
        let v = conn
            .settings
            .with(|s| s.get(key).cloned())
            .unwrap_or_default();
        if known.contains(&v) { v } else { first.clone() }
    };
    view! {
        <label class="setrow">
            <span class="grow">{label}</span>
            <select
                class="inp num"
                aria-label=label
                on:change=move |e| {
                    let value = event_target_value(&e);
                    conn.send(
                        Command::SetSetting {
                            key: key.to_owned(),
                            value,
                        },
                        move |r| {
                            if let Err(m) = r {
                                st.tell(&m);
                            }
                        },
                    );
                }
            >
                {choices
                    .into_iter()
                    .map(|(v, t)| {
                        let want = v.clone();
                        let current = current.clone();
                        view! { <option value=v selected=move || current() == want>{t}</option> }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}

#[component]
fn DiscoverSettings() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let related = super::updates::bound_switch(conn, setting::DISCOVER_RELATED);
    let similar = super::updates::bound_switch(conn, setting::DISCOVER_SIMILAR);
    let data: super::discover::Data = RwSignal::new(None);
    super::discover::load(data, false);
    super::discover::poll_while_running(data);
    view! {
        <Group title="Discover">
            <Toggle
                label="Suggest related artists (MusicBrainz)"
                on=related
                hint="Band members, side projects and collaborations of your artists. Sends the MusicBrainz ids of your artists to MusicBrainz and nothing else."
            />
            <Toggle
                label="Suggest similar artists (ListenBrainz)"
                on=similar
                hint="Sends the MusicBrainz ids of your artists to ListenBrainz and nothing else."
            />
        </Group>
        <super::discover::AddArtists data=data/>
    }
}
