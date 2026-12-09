use leptos::prelude::*;
use tonearm_proto::{ActivityEntry, Command, RoomChannel, Severity, Source, setting};

use super::updates::{bound_choice, bound_switch};
use std::time::Duration;

use crate::preview;
use crate::room;
use crate::route::{Route, Section};
use crate::ui::{Choice, Field, Ic, Info, Knob, Meter, Sheet, Submit, Toggle, fmt_db, store};
use crate::ws::{Conn, Status};

fn summary(s: Section, conn: Conn) -> String {
    if s == Section::RoomAudio {
        return conn.room.with(|r| room::status_short(r).to_owned());
    }
    static_summary(s).to_owned()
}

fn static_summary(s: Section) -> &'static str {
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
                    <p class="roomnote" role="status" hidden=move || connected.get()>
                        <i></i>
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

/// An off channel is grey and keeps showing the level its next On returns to.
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
    let value = RwSignal::new(room::shown_db(&level.get_untracked(), -100));
    // The room's older echoes must not pull the knob back while it is turned.
    let held = RwSignal::new(false);
    let grip = StoredValue::new(0u32);
    Effect::new(move |_| {
        let l = level.get();
        if !held.get() {
            value.set(room::shown_db(&l, value.get_untracked()));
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
    let grey = Memo::new(move |_| room::greyed(&level.get()));
    let first = if channel == RoomChannel::Main { 0 } else { 2 };
    view! {
        <div class="lvl" class:off=move || grey.get()>
            <Knob
                value=value
                label=name
                disabled=Signal::derive(move || !connected.get())
                grey=Signal::derive(move || grey.get())
                on_input=on_input
            />
            <Meter first=first/>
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

#[component]
pub fn SectionPage(section: Section) -> impl IntoView {
    match section {
        Section::Playback => view! { <Playback/> }.into_any(),
        Section::Library => view! { <LibraryPage/> }.into_any(),
        Section::RoomAudio => view! { <RoomAudio/> }.into_any(),
        Section::Requests => view! { <super::lidarr::LidarrSettings/> }.into_any(),
        Section::CoverSources => view! { <CoverSources/> }.into_any(),
        Section::Radios => view! { <RadiosPage/> }.into_any(),
        Section::Activity => view! { <Activity/> }.into_any(),
        Section::Updates => view! { <super::updates::Updates/> }.into_any(),
        Section::Security => view! { <Security/> }.into_any(),
        Section::About => view! { <About/> }.into_any(),
        // Their own chunk: see `crate::lazy`.
        Section::Devices | Section::Automations => ().into_any(),
    }
}

#[component]
fn Playback() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let crossfade = bound_choice(conn, setting::PLAYBACK_CROSSFADE, &setting::CROSSFADES, 1);
    let replaygain = bound_choice(conn, setting::PLAYBACK_REPLAYGAIN, &setting::REPLAYGAINS, 0);
    let gapless = bound_switch(conn, setting::PLAYBACK_GAPLESS);
    let output = RwSignal::new(String::new());
    leptos::task::spawn_local(async move {
        if let Ok(names) = crate::http::get::<Vec<String>>("/api/outputs").await {
            output.try_set(names.join(", "));
        }
    });
    view! {
        <Group title="Playback">
            <Choice label="Crossfade" options=&["Off", "2 s", "4 s", "8 s"] value=crossfade/>
            <Choice label="ReplayGain" options=&["Off", "Track", "Album"] value=replaygain/>
            <Toggle label="Gapless albums" on=gapless hint="No crossfade between the tracks of an album"/>
            <Info label="MPD output" value=output/>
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

#[component]
fn RoomAudio() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let address = RwSignal::new(String::new());
    // Another device may change the address.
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
fn CoverSources() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let photos = bound_switch(conn, setting::ARTIST_PHOTOS);
    view! {
        <Group title="Artist photos">
            <Toggle
                label="Artist photos from the internet"
                on=photos
                hint="On: Tonearm asks your Lidarr for its artist pictures, and fanart.tv with a key (by MusicBrainz id). Off: album covers only"
            />
        </Group>
        <Group title="Sources">
            <p class="note">
                "Tried in this order: MusicBrainz and the Cover Art Archive (by the album's release id, then by name), then the optional sources below. Tonearm asks them itself, at most one request a second per source, and sends no personal details. Wanted albums are searched again every week."
            </p>
        </Group>
        <Group title="Optional sources">
            <super::covers::CoverKeys/>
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

const SOURCES: [&str; 6] = [
    "Player",
    "Library",
    "Requests",
    "Automations",
    "Room audio",
    "System",
];

fn source_name(source: Source) -> &'static str {
    match source {
        Source::Mpd | Source::Radio => "Player",
        Source::Library | Source::Cover => "Library",
        Source::Lidarr => "Requests",
        Source::Automation | Source::Shelly => "Automations",
        Source::Cuemix => "Room audio",
        Source::Update | Source::System => "System",
    }
}

fn source_hue(source: &str) -> &'static str {
    match source {
        "Player" => "40",
        "Library" => "210",
        "Requests" => "280",
        "Automations" => "140",
        _ => "350",
    }
}

fn date(ms: u64) -> js_sys::Date {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64))
}

/// "Today", "Yesterday", "3 Dec".
fn day_name(ms: u64) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let d = date(ms);
    let day = d.to_date_string();
    let now = crate::auto::now_ms();
    if day == date(now).to_date_string() {
        "Today".to_owned()
    } else if day == date(now.saturating_sub(86_400_000)).to_date_string() {
        "Yesterday".to_owned()
    } else {
        format!("{} {}", d.get_date(), MONTHS[d.get_month() as usize % 12])
    }
}

#[component]
fn Activity() -> impl IntoView {
    let conn = expect_context::<Conn>();
    // 0 = all, otherwise 1 + index into the sources.
    let filter = RwSignal::new(0usize);
    view! {
        <div class="chips mini" role="group" aria-label="Filter by source">
            {std::iter::once("All")
                .chain(SOURCES)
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
        {move || {
            let f = filter.get();
            let shown: Vec<(String, ActivityEntry)> = conn
                .live
                .activity
                .with(|log| {
                    log.iter()
                        .rev()
                        .filter(|e| f == 0 || SOURCES[f - 1] == source_name(e.source))
                        .map(|e| (day_name(e.ts_ms), e.clone()))
                        .collect()
                });
            if shown.is_empty() {
                return view! { <p class="muted">"Nothing logged yet."</p> }.into_any();
            }
            shown
                .chunk_by(|a, b| a.0 == b.0)
                .map(|day| {
                    view! {
                        <h2 class="ctbl-head day">{day[0].0.clone()}</h2>
                        <ul class="ctbl logs" aria-label=day[0].0.clone()>
                            {day.iter().map(|(_, e)| log_row(e)).collect_view()}
                        </ul>
                    }
                })
                .collect_view()
                .into_any()
        }}
    }
}

fn log_row(e: &ActivityEntry) -> impl IntoView {
    let d = date(e.ts_ms);
    let time = format!("{:02}:{:02}", d.get_hours(), d.get_minutes());
    let source = source_name(e.source);
    let message = if e.count > 1 {
        format!("{} \u{d7}{}", e.message, e.count)
    } else {
        e.message.clone()
    };
    let level = match e.severity {
        Severity::Info => None,
        Severity::Warn => Some("warn-text"),
        Severity::Error => Some("err-text"),
    };
    view! {
        <li>
            <div class="ctr">
                <time>{time}</time>
                <span class="src" style:--h=source_hue(source)>{source}</span>
                <span class="c-main">
                    <span class=level>{message}</span>
                    {e.detail.clone().map(|d| view! { <small>{d}</small> })}
                </span>
            </div>
        </li>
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

/// The e2e harness relies on these element ids.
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
                {move || {
                    conn.server_beta
                        .get()
                        .map(|build| {
                            view! {
                                <dt>"Beta build"</dt>
                                <dd id="beta-build">{build}</dd>
                            }
                        })
                }}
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
        <p class="muted pad">
            "Tonearm is MIT-licensed. "
            <a class="link" href="/licenses.txt" target="_blank" rel="noopener">"Third-party licences"</a>
        </p>
    }
}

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
