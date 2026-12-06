//! Settings tab: the simple room-audio view first (live: it follows the room and sends its
//! commands), then the Advanced pages. Only the room card and Advanced > cuemix-web are
//! connected to the server; every other form is still a preview: the controls work locally
//! and nothing is saved until the settings API exists.

use leptos::prelude::*;
use tonearm_proto::{Command, RoomChannel, setting};

use super::automations::{Automations, Devices};
use std::time::Duration;

use crate::preview;
use crate::room;
use crate::route::{Route, Section};
use crate::ui::{Choice, Field, Ic, Info, Knob, Secret, Sheet, Submit, Toggle, fmt_db, store};
use crate::ws::{Conn, Status};

fn summary(s: Section, conn: Conn) -> String {
    if s == Section::RoomAudio {
        return conn.room.with(|r| room::status_short(r).to_owned());
    }
    static_summary(s).to_owned()
}

fn static_summary(s: Section) -> &'static str {
    // Only what is true on a real install: the sample sections say nothing here.
    match s {
        Section::Radios => "myMPD import",
        _ => "",
    }
}

#[component]
pub fn Settings() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let configured = Memo::new(move |_| conn.room.with(|r| r.configured));
    let connected = Memo::new(move |_| conn.room.with(|r| r.connected));
    view! {
        {move || {
            if configured.get() {
                view! {
                    <p class="muted pad" role="status" hidden=move || connected.get()>
                        {move || conn.room.with(|r| format!("The room isn't reachable: {}", room::status(r)))}
                    </p>
                    <section class="levels" aria-label="Room audio">
                        <Level name="Monitors" icon="volume" channel=RoomChannel::Main/>
                        <Level name="Headphones" icon="headphones" channel=RoomChannel::Phones/>
                    </section>
                }
                    .into_any()
            } else {
                view! {
                    <ul class="list" aria-label="Room audio">
                        <li>
                            <a class="row" href=Route::Section(Section::RoomAudio).href()>
                                <span class="ico"><Ic n="volume"/></span>
                                <span class="rt">
                                    "Connect cuemix-web"
                                    <small>"Monitors and headphones, here"</small>
                                </span>
                                <Ic n="chevron-right"/>
                            </a>
                        </li>
                    </ul>
                }
                    .into_any()
            }
        }}
        <button
            class="disclose"
            type="button"
            aria-expanded=move || if st.adv_open.get() { "true" } else { "false" }
            aria-controls="adv-list"
            on:click=move |_| st.adv_open.update(|v| *v = !*v)
        >
            <span class="grow">"Advanced settings"</span>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <section id="adv-list" aria-label="Advanced settings" hidden=move || !st.adv_open.get()>
            <ul class="list">
                {Section::ALL
                    .into_iter()
                    .map(|s| {
                        view! {
                            <li>
                                <a class="row" href=Route::Section(s).href()>
                                    <span class="ico"><Ic n=s.icon()/></span>
                                    <span class="rt">{s.label()}</span>
                                    <span class="val">{move || summary(s, conn)}</span>
                                    <Ic n="chevron-right"/>
                                </a>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </section>
    }
}

/// One cuemix-style card: knob, value, name and an outlined On/Off button. It shows the room's
/// real level and state; moving the knob or pressing the button sends the command and the
/// card then follows what the room reports.
#[component]
fn Level(name: &'static str, icon: &'static str, channel: RoomChannel) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let level = Memo::new(move |_| {
        conn.room.with(|r| match channel {
            RoomChannel::Main => r.main,
            RoomChannel::Phones => r.phones,
        })
    });
    let connected = Memo::new(move |_| conn.room.with(|r| r.connected));
    let value = RwSignal::new(room::shown_db(&level.get_untracked()));
    // While the user is turning the knob the room's older echoes must not pull it back.
    let held = RwSignal::new(false);
    let grip = StoredValue::new(0u32);
    Effect::new(move |_| {
        let l = level.get();
        if !held.get() {
            value.set(room::shown_db(&l));
        }
    });
    let throttle = room::Throttle::new();
    let send = move |db: i32| {
        let cmd = if room::drag_sets_return_level(&level.get_untracked()) {
            Command::RoomReturnLevel { channel, db }
        } else {
            Command::RoomSet { channel, db }
        };
        conn.send_toast(cmd);
    };
    let on_input = Callback::new(move |db: i32| {
        held.set(true);
        let n = grip.get_value().wrapping_add(1);
        grip.set_value(n);
        set_timeout(
            move || {
                if grip.try_get_value() == Some(n) {
                    held.try_set(false);
                }
            },
            Duration::from_millis(800),
        );
        throttle.push(db, send);
    });
    let on = Memo::new(move |_| room::intent(&level.get()));
    let dim = Memo::new(move |_| !on.get() && level.with(|l| l.fading.is_none()));
    view! {
        <div class="lvl" class:off=move || dim.get()>
            <Knob value=value label=name disabled=Signal::derive(move || !connected.get()) on_input=on_input/>
            <div class="dbv">{move || fmt_db(value.get())}</div>
            <div class="lbl">{name}</div>
            <button
                class="onoff"
                type="button"
                disabled=move || !connected.get()
                aria-label=format!("{name} power")
                aria-pressed=move || if on.get() { "true" } else { "false" }
                on:click=move |_| {
                    conn.send_toast(Command::RoomPower {
                        channel,
                        on: !on.get_untracked(),
                    })
                }
            >
                <Ic n=icon/>
                {move || if on.get() { "On" } else { "Off" }}
            </button>
        </div>
    }
}

#[component]
pub fn Group(title: &'static str, children: Children) -> impl IntoView {
    view! {
        <section class="gsec">
            <h2 class="gh">{title}</h2>
            <div class="group">{children()}</div>
        </section>
    }
}

/// The page behind an Advanced row.
#[component]
pub fn SectionPage(section: Section) -> impl IntoView {
    match section {
        Section::Playback => view! { <Playback/> }.into_any(),
        Section::Library => view! { <LibraryPage/> }.into_any(),
        Section::RoomAudio => view! { <RoomAudio/> }.into_any(),
        Section::Requests => view! { <RequestsPage/> }.into_any(),
        Section::CoverSources => view! { <CoverSources/> }.into_any(),
        Section::Radios => view! { <RadiosPage/> }.into_any(),
        Section::Devices => view! { <Devices/> }.into_any(),
        Section::Automations => view! { <Automations/> }.into_any(),
        Section::Activity => view! { <Activity/> }.into_any(),
        Section::Updates => view! { <Updates/> }.into_any(),
        Section::Security => view! { <Security/> }.into_any(),
        Section::About => view! { <About/> }.into_any(),
    }
}

#[component]
fn Playback() -> impl IntoView {
    view! {
        <Group title="Playback">
            <Choice label="Crossfade" options=&["Off", "2 s", "4 s", "8 s"] value=RwSignal::new(0)/>
            <Choice label="ReplayGain" options=&["Off", "Track", "Album"] value=RwSignal::new(2)/>
            <Toggle label="Gapless playback" on=RwSignal::new(true) hint="Albums play without a pause"/>
            <Info label="MPD output" value="Analog output"/>
        </Group>
        <p class="muted pad">"The output is set on the server and shown here for reference."</p>
    }
}

#[component]
fn LibraryPage() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let status = move || conn.library.get().unwrap_or_default();
    let scanning = move || {
        conn.library
            .with(|l| l.as_ref().is_some_and(|l| l.scanning))
    };
    let last_scan = move || {
        let l = status();
        if l.scanning {
            "Scanning\u{2026}".to_owned()
        } else if let Some(e) = l.error {
            e
        } else if l.built_ms == 0 {
            "Not read yet".to_owned()
        } else {
            let when: String =
                js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(l.built_ms as f64))
                    .to_locale_string("default", &wasm_bindgen::JsValue::UNDEFINED)
                    .into();
            format!("{when} \u{b7} {:.1} s", f64::from(l.build_ms) / 1000.0)
        }
    };
    let count = move |f: fn(&tonearm_proto::library::LibraryStatus) -> u32| {
        Signal::derive(move || f(&status()).to_string())
    };
    let choosing = RwSignal::new(false);
    view! {
        <RootSheet open=choosing/>
        <Group title="Music folder">
            <button class="row" type="button" aria-haspopup="dialog" on:click=move |_| choosing.set(true)>
                <span class="rt">
                    "Root folder"
                    <small>{move || format!("{} · {}", st.root.get(), preview::free_space(&st.root.get()))}</small>
                </span>
                <Ic n="chevron-right"/>
            </button>
            {move || {
                (st.root.get() != preview::LIDARR_ROOT)
                    .then(|| {
                        view! {
                            <p class="muted pad warn-line">
                                {format!("Lidarr uses {} \u{2014} update it in Lidarr too", preview::LIDARR_ROOT)}
                            </p>
                        }
                    })
            }}
            <div class="setrow">
                <span class="grow">
                    "Last scan"
                    <small role="status">{last_scan}</small>
                </span>
                <button
                    class="btn ghost sm"
                    type="button"
                    disabled=scanning
                    on:click=move |_| {
                        conn.send(Command::LibraryRescan, move |r| match r {
                            Ok(()) => st.flash("Rescan started"),
                            Err(e) => st.tell(&e),
                        });
                    }
                >
                    <span class="ic-wrap" class:spin=scanning><Ic n="refresh"/></span>
                    {move || if scanning() { "Scanning\u{2026}" } else { "Rescan" }}
                </button>
            </div>
            <Choice label="Auto-rescan" options=&["Off", "1 h", "6 h", "24 h"] value=RwSignal::new(2)/>
        </Group>
        <Group title="In the library">
            <Info label="Artists" value=count(|l| l.artists)/>
            <Info label="Albums" value=count(|l| l.albums)/>
            <Info label="Tracks" value=count(|l| l.tracks)/>
            <Info label="Missing covers" value=count(|l| l.covers.missing)/>
            <Info label="Low-res covers" value=count(|l| l.covers.low_res)/>
        </Group>
    }
}

fn url_check(v: &str) -> Option<&'static str> {
    tonearm_proto::validate::cuemix_url(v).err()
}

/// Advanced > cuemix-web: where the room is, and whether it answers.
#[component]
fn RoomAudio() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let address = RwSignal::new(String::new());
    // The address in force follows the server (another device may change it).
    Effect::new(move |_| {
        let v = conn
            .settings
            .with(|s| s.get(setting::ROOM_CUEMIX_URL).cloned())
            .unwrap_or_default();
        if address.get_untracked() != v {
            address.set(v);
        }
    });
    let submit: Submit = Callback::new(
        move |(value, done): (String, Callback<Result<(), String>>)| {
            conn.send(
                Command::SetSetting {
                    key: setting::ROOM_CUEMIX_URL.to_owned(),
                    value,
                },
                move |r| done.run(r),
            );
        },
    );
    let version = Signal::derive(move || {
        conn.room.with(|r| match (&r.cuemix_version, r.connected) {
            (Some(v), true) => v.clone(),
            _ => "\u{2014}".to_owned(),
        })
    });
    view! {
        <Group title="cuemix-web">
            <Field
                label="Address"
                kind="url"
                value=address
                placeholder="http://192.0.2.10:8080"
                check=url_check
                submit=submit
            />
            <Info label="Status" value=Signal::derive(move || conn.room.with(room::status))/>
            <Info label="Version" value=version/>
        </Group>
        <p class="muted pad">
            "The address of your cuemix-web server, such as http://192.0.2.10:8080. Leave it empty to turn the room off."
        </p>
        <Group title="Behaviour">
            <Choice
                label="When headphones turn off"
                options=&["Fade to silence", "Pause", "Keep playing"]
                value=RwSignal::new(0)
            />
        </Group>
    }
}

#[component]
fn RequestsPage() -> impl IntoView {
    let st = store();
    view! {
        <Group title="Lidarr">
            <Field
                label="Address"
                kind="url"
                value=RwSignal::new("http://lidarr.example.lan:8686".to_owned())
            />
            <Secret label="API key"/>
            <Field label="Root folder" value=RwSignal::new("/srv/music".to_owned()) check=abs_path/>
            <Choice
                label="Quality profile"
                options=&["Lossless", "Lossless + MP3", "Any"]
                value=RwSignal::new(0)
            />
            <div class="setrow">
                <button class="btn ghost" type="button" on:click=move |_| st.say("Lidarr answered")>
                    "Test connection"
                </button>
            </div>
        </Group>
    }
}

const SOURCES: [&str; 3] = ["MusicBrainz / Cover Art Archive", "Deezer", "iTunes"];

#[component]
fn CoverSources() -> impl IntoView {
    let order = RwSignal::new(vec![0usize, 1, 2]);
    let swap = move |i: usize, j: usize| {
        order.update(|o| {
            if j < o.len() {
                o.swap(i, j);
            }
        });
    };
    view! {
        <Group title="Order of lookup">
            <ol class="plain">
                {move || {
                    let o = order.get();
                    let n = o.len();
                    o.iter()
                        .enumerate()
                        .map(|(i, &s)| {
                            view! {
                                <li class="setrow">
                                    <span class="no">{i + 1}</span>
                                    <span class="grow">{SOURCES[s]}</span>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Move {} up", SOURCES[s])
                                        disabled=i == 0
                                        on:click=move |_| swap(i, i.wrapping_sub(1))
                                    >
                                        <Ic n="up"/>
                                    </button>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Move {} down", SOURCES[s])
                                        disabled=i + 1 == n
                                        on:click=move |_| swap(i, i + 1)
                                    >
                                        <Ic n="down"/>
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ol>
        </Group>
        <Group title="Optional sources">
            <Secret label="fanart.tv" set=false/>
            <Secret label="Discogs" set=false/>
            <Secret label="Last.fm" set=false/>
        </Group>
        <Group title="Quality">
            <Choice label="Minimum size" options=&["Any", "500 px", "1000 px"] value=RwSignal::new(1)/>
            <Toggle label="Re-check wanted covers weekly" on=RwSignal::new(true)/>
        </Group>
    }
}

#[component]
fn RadiosPage() -> impl IntoView {
    view! {
        <Group title="Privacy">
            <Toggle
                label="Fetch station logos through Tonearm"
                on=RwSignal::new(true)
                hint="Your devices never contact the logo servers"
            />
        </Group>
        <Group title="Import">
            <super::radio_import::RadioImport/>
        </Group>
    }
}

#[component]
fn Activity() -> impl IntoView {
    // 0 = all, otherwise 1 + index into the sources.
    let filter = RwSignal::new(0usize);
    view! {
        <div class="chips" role="group" aria-label="Filter by source">
            {std::iter::once("All")
                .chain(preview::SOURCES)
                .enumerate()
                .map(|(i, name)| {
                    view! {
                        <button
                            class="chip"
                            type="button"
                            aria-pressed=move || if filter.get() == i { "true" } else { "false" }
                            on:click=move |_| filter.set(i)
                        >
                            {name}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <ul class="list logs">
            {move || {
                let f = filter.get();
                preview::ACTIVITY
                    .iter()
                    .filter(|(_, src, _)| f == 0 || preview::SOURCES[f - 1] == *src)
                    .map(|(time, src, msg)| {
                        view! {
                            <li class="log">
                                <span class="muted">{*time}</span>
                                <span class="src">{*src}</span>
                                <span class="msg">{*msg}</span>
                            </li>
                        }
                    })
                    .collect_view()
            }}
        </ul>
    }
}

/// Updates: the version that is running. Checking, installing and rolling back arrive with
/// the first published release; until then nothing here is sample data.
#[component]
fn Updates() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let version = Signal::derive(move || {
        conn.server_version
            .get()
            .map(|v| {
                if v == "0.0.0" {
                    "Development build".to_owned()
                } else {
                    v
                }
            })
            .unwrap_or_else(|| "\u{2014}".to_owned())
    });
    view! {
        <Group title="Version">
            <Info label="Installed" value=version/>
        </Group>
        <p class="note">
            "No releases are published yet. Once they are, Tonearm checks for them here and can install or roll back a version."
        </p>
    }
}

#[component]
fn Security() -> impl IntoView {
    let st = store();
    let link = RwSignal::new(false);
    view! {
        <Group title="Admin access">
            <Toggle label="Require the admin token" on=RwSignal::new(true) hint="For changing settings"/>
            <div class="setrow col">
                <button class="btn ghost" type="button" on:click=move |_| link.update(|v| *v = !*v)>
                    {move || if link.get() { "Hide pairing link" } else { "Show pairing link" }}
                </button>
                {move || {
                    link.get()
                        .then(|| view! { <code class="code">"https://tonearm.example.lan/#pair=sample-only"</code> })
                }}
            </div>
        </Group>
        <Group title="Paired devices">
            <ul class="plain">
                {[("Phone", "today"), ("Kitchen tablet", "2 days ago"), ("Laptop", "3 weeks ago")]
                    .into_iter()
                    .map(|(name, seen)| {
                        view! {
                            <li class="setrow">
                                <span class="grow">{name}<small>"Last seen " {seen}</small></span>
                                <button
                                    class="btn ghost sm"
                                    type="button"
                                    aria-label=format!("Revoke {name}")
                                    on:click=move |_| st.say("Device revoked")
                                >
                                    "Revoke"
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </Group>
    }
}

/// The M0 server card; the e2e harness relies on these element ids.
#[component]
fn About() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let version = move || {
        conn.server_version
            .get()
            .unwrap_or_else(|| "unknown".to_owned())
    };
    let rtt = move || match conn.rtt_ms.get() {
        Some(ms) => format!("{ms:.0} ms"),
        None => "no ping yet".to_owned(),
    };
    view! {
        <section class="card" aria-labelledby="h-server">
            <h2 id="h-server">"Server"</h2>
            <dl class="rows">
                <dt>"Connection"</dt>
                <dd id="conn-state">{move || conn.status.get().label()}</dd>
                <dt>"Server version"</dt>
                <dd id="server-version">{version}</dd>
                <dt>"Interface version"</dt>
                <dd>{env!("CARGO_PKG_VERSION")}</dd>
                <dt>"Round trip"</dt>
                <dd id="rtt">{rtt}</dd>
            </dl>
            <Show when=move || !conn.protocol_ok.get()>
                <p class="warn" role="alert">
                    "The server speaks a different protocol version. Reload this page to update."
                </p>
            </Show>
            <button
                class="btn"
                type="button"
                id="ping"
                disabled=move || conn.status.get() != Status::Connected
                on:click=move |_| conn.ping()
            >
                "Ping server"
            </button>
        </section>
    }
}

/// Arr-style folder browser: type or paste a path, or walk the tree; then confirm.
#[component]
fn RootSheet(open: RwSignal<bool>) -> impl IntoView {
    let st = store();
    view! {
        <Sheet open=open title="Root folder">
            {move || {
                let text = RwSignal::new(st.root.get_untracked());
                let confirming = RwSignal::new(false);
                let check = move || preview::check_folder(&text.get());
                let path = move || preview::normalize_path(&text.get());
                view! {
                    {move || {
                        if confirming.get() {
                            let p = path();
                            let shown = p.clone();
                            view! {
                                <div class="stack">
                                    <p>
                                        {format!("Change root folder to {shown}? The library will be rescanned; ")}
                                        "playlists that point to files outside the new folder will show missing tracks."
                                    </p>
                                    <button
                                        class="btn"
                                        type="button"
                                        on:click=move |_| {
                                            st.root.set(p.clone());
                                            open.set(false);
                                            st.say("Root folder changed");
                                        }
                                    >
                                        "Change root folder"
                                    </button>
                                    <button class="btn ghost" type="button" on:click=move |_| confirming.set(false)>
                                        "Back"
                                    </button>
                                </div>
                            }
                                .into_any()
                        } else {
                            view! {
                                <div class="stack">
                                    <label class="setrow col">
                                        <span>"Folder path"</span>
                                        <input
                                            class="inp"
                                            inputmode="url"
                                            autocomplete="off"
                                            autocapitalize="off"
                                            spellcheck="false"
                                            prop:value=move || text.get()
                                            on:input=move |e| text.set(event_target_value(&e))
                                        />
                                    </label>
                                    <p
                                        role="status"
                                        class=move || if check() == preview::FolderCheck::Ok { "ok-msg" } else { "err-msg" }
                                    >
                                        {move || match check() {
                                            preview::FolderCheck::Ok => {
                                                format!("Folder exists \u{b7} readable \u{b7} {}", preview::free_space(&path()))
                                            }
                                            preview::FolderCheck::NotFound => "Not found".to_owned(),
                                            preview::FolderCheck::NotReadable => "Not readable by MPD".to_owned(),
                                            preview::FolderCheck::Outside => {
                                                "Outside the folders Tonearm may browse".to_owned()
                                            }
                                        }}
                                    </p>
                                    <ul class="list">
                                        {move || {
                                            preview::folder_parent(&path())
                                                .map(|up| {
                                                    view! {
                                                        <li>
                                                            <button class="row" type="button" on:click=move |_| text.set(up.clone())>
                                                                <span class="ico"><Ic n="corner-left-up"/></span>
                                                                <span class="rt">"Up"</span>
                                                            </button>
                                                        </li>
                                                    }
                                                })
                                        }}
                                        {move || {
                                            let here = path();
                                            preview::subfolders(&here)
                                                .into_iter()
                                                .map(|name| {
                                                    let next = format!("{}/{name}", here.trim_end_matches('/'));
                                                    view! {
                                                        <li>
                                                            <button class="row" type="button" on:click=move |_| text.set(next.clone())>
                                                                <span class="ico"><Ic n="folder"/></span>
                                                                <span class="rt">{name}</span>
                                                                <Ic n="chevron-right"/>
                                                            </button>
                                                        </li>
                                                    }
                                                })
                                                .collect_view()
                                        }}
                                    </ul>
                                    <button
                                        class="btn"
                                        type="button"
                                        disabled=move || check() != preview::FolderCheck::Ok || path() == st.root.get()
                                        on:click=move |_| confirming.set(true)
                                    >
                                        "Choose this folder"
                                    </button>
                                    <button class="btn ghost" type="button" on:click=move |_| open.set(false)>
                                        "Cancel"
                                    </button>
                                </div>
                            }
                                .into_any()
                        }
                    }}
                }
            }}
        </Sheet>
    }
}

fn abs_path(v: &str) -> Option<&'static str> {
    if v.starts_with('/') {
        None
    } else {
        Some("Enter an absolute path starting with /")
    }
}
