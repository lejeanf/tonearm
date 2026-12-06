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
    match s {
        Section::Playback => "Gapless",
        Section::Library => "120 albums",
        Section::RoomAudio => "",
        Section::Requests => "Connected",
        Section::CoverSources => "3 sources",
        Section::Radios => "Logos proxied",
        Section::Devices => "3 devices",
        Section::Automations => "3 rules",
        Section::Activity => "",
        Section::Updates => preview::VERSIONS[preview::INSTALLED].version,
        Section::Security => "Token required",
        Section::About => "",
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
    let lib = preview::library();
    let tracks: u32 = lib.albums.iter().map(|a| u32::from(a.tracks)).sum();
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
                    <small role="status">{move || if st.scanning.get() { "Scanning\u{2026}".to_owned() } else { st.last_scan.get() }}</small>
                </span>
                <button
                    class="btn ghost sm"
                    type="button"
                    disabled=move || st.scanning.get()
                    on:click=move |_| {
                        st.rescan();
                        st.say("Rescan started");
                    }
                >
                    <span class="ic-wrap" class:spin=move || st.scanning.get()><Ic n="refresh"/></span>
                    {move || if st.scanning.get() { "Scanning\u{2026}" } else { "Rescan" }}
                </button>
            </div>
            <Choice label="Auto-rescan" options=&["Off", "1 h", "6 h", "24 h"] value=RwSignal::new(2)/>
        </Group>
        <Group title="In the library">
            <Info label="Artists" value=lib.artists.len().to_string()/>
            <Info label="Albums" value=lib.albums.len().to_string()/>
            <Info label="Tracks" value=tracks.to_string()/>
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
    let imported = RwSignal::new(false);
    view! {
        <Group title="Privacy">
            <Toggle
                label="Fetch station logos through Tonearm"
                on=RwSignal::new(true)
                hint="Your devices never contact the logo servers"
            />
        </Group>
        <Group title="Import">
            <div class="setrow">
                <span class="grow">"Stations from myMPD"</span>
                <button
                    class="btn ghost"
                    type="button"
                    disabled=move || imported.get()
                    on:click=move |_| imported.set(true)
                >
                    {move || {
                        if imported.get() {
                            view! { <Ic n="check"/>"Done" }.into_any()
                        } else {
                            "Import".into_any()
                        }
                    }}
                </button>
            </div>
            {move || imported.get().then(|| view! { <p class="setrow muted" role="status">"14 stations imported."</p> })}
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

/// Updates: automatic checks, then the list of versions with Install / Roll back inline.
#[component]
fn Updates() -> impl IntoView {
    let st = store();
    let auto = RwSignal::new(true);
    let every = RwSignal::new(2usize);
    let auto_install = RwSignal::new(false);
    let last = RwSignal::new("Today 06:00".to_owned());
    let checking = RwSignal::new(false);
    // Briefly highlights the newer versions after a check, so the result lands in the list.
    let fresh = RwSignal::new(false);
    let beta = RwSignal::new(0usize);
    let open_notes = RwSignal::new(None::<usize>);
    let target = RwSignal::new(0usize);
    let confirm = RwSignal::new(false);
    let check = move |_| {
        if checking.get_untracked() {
            return;
        }
        checking.set(true);
        set_timeout(
            move || {
                checking.try_set(false);
                last.try_set("Just now".to_owned());
                fresh.try_set(true);
                set_timeout(
                    move || {
                        fresh.try_set(false);
                    },
                    Duration::from_millis(1800),
                );
                let n = preview::VERSIONS
                    .iter()
                    .take(st.installed.get_untracked())
                    .filter(|v| !v.beta)
                    .count();
                st.say(&match n {
                    0 => "You're up to date".to_owned(),
                    1 => "1 update available".to_owned(),
                    n => format!("{n} updates available"),
                });
            },
            Duration::from_millis(1500),
        );
    };
    view! {
        <Group title="Updates">
            <Toggle label="Check for updates automatically" on=auto/>
            {move || {
                auto.get().then(|| view! { <Choice label="Check every" options=&["6 h", "12 h", "Daily", "Weekly"] value=every/> })
            }}
            <Toggle
                label="Install updates automatically"
                on=auto_install
                hint="Only stable releases are installed automatically"
                disabled=Signal::derive(move || !auto.get())
            />
        </Group>
        // One card: the check row on top, its result (the versions) right below it.
        <div class="ghbar">
            <h2 class="gh">"Versions"</h2>
            <div class="seg mini" role="group" aria-label="Show" style:--n="2" style:--i=move || beta.get().to_string()>
                {["Stable", "Beta"]
                    .into_iter()
                    .enumerate()
                    .map(|(i, o)| {
                        view! {
                            <button
                                type="button"
                                aria-pressed=move || if beta.get() == i { "true" } else { "false" }
                                on:click=move |_| beta.set(i)
                            >
                                {o}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </div>
        <ul class="list vers" class:busy=move || checking.get() class:fresh=move || fresh.get() aria-busy=move || checking.get().to_string()>
            <li class="vbar">
                <span class="grow">
                    "Last checked"
                    <small role="status">{move || if checking.get() { "Checking\u{2026}".to_owned() } else { last.get() }}</small>
                </span>
                <button class="vbtn tint" type="button" disabled=move || checking.get() on:click=check>
                    <span class="ic-wrap" class:spin=move || checking.get()><Ic n="refresh"/></span>
                    "Check now"
                </button>
            </li>
            {move || {
                let cur = st.installed.get();
                preview::VERSIONS
                    .iter()
                    .enumerate()
                    .filter(|(i, v)| beta.get() == 1 || !v.beta || *i == cur)
                    .map(|(i, v)| {
                        let is_cur = i == cur;
                        let newer = i < cur;
                        let notes_id = format!("vn-{i}");
                        view! {
                            <li class="ver" class:cur=is_cur class:new=newer>
                                <div class="vline">
                                    <button
                                        class="row vrow"
                                        type="button"
                                        aria-expanded=move || if open_notes.get() == Some(i) { "true" } else { "false" }
                                        aria-controls=notes_id.clone()
                                        on:click=move |_| open_notes.update(|o| *o = if *o == Some(i) { None } else { Some(i) })
                                    >
                                        <span class="rt">
                                            <span class="vn">{v.version}</span>
                                            {v.beta.then(|| view! { <span class="tag beta">"Beta"</span> })}
                                            {(!v.tag.is_empty()).then(|| view! { <span class="tag">{v.tag}</span> })}
                                            <small>{v.date} " \u{b7} " {v.summary}</small>
                                        </span>
                                    </button>
                                    {if is_cur {
                                        view! { <span class="vcur"><Ic n="check"/>"Installed"</span> }.into_any()
                                    } else if newer {
                                        view! {
                                            <button
                                                class="vbtn fill"
                                                type="button"
                                                aria-label=format!("Install {}", v.version)
                                                on:click=move |_| {
                                                    target.set(i);
                                                    confirm.set(true);
                                                }
                                            >
                                                "Install"
                                            </button>
                                        }
                                            .into_any()
                                    } else {
                                        view! {
                                            <button
                                                class="vbtn tint"
                                                type="button"
                                                aria-label=format!("Roll back to {}", v.version)
                                                on:click=move |_| {
                                                    target.set(i);
                                                    confirm.set(true);
                                                }
                                            >
                                                "Roll back"
                                            </button>
                                        }
                                            .into_any()
                                    }}
                                </div>
                                <ul class="vnotes" id=notes_id hidden=move || open_notes.get() != Some(i)>
                                    {v.notes.iter().map(|n| view! { <li>{*n}</li> }).collect_view()}
                                </ul>
                            </li>
                        }
                    })
                    .collect_view()
            }}
        </ul>
        <UpdateSheet open=confirm target=target/>
    }
}

/// Confirm, then fake progress: Downloading, Verifying signature, Restarting, Done.
#[component]
fn UpdateSheet(open: RwSignal<bool>, target: RwSignal<usize>) -> impl IntoView {
    let st = store();
    view! {
        <Sheet
            open=open
            title=Signal::derive(move || {
                let v = preview::VERSIONS[target.get()].version;
                if target.get() < st.installed.get() { format!("Install {v}") } else { format!("Roll back to {v}") }
            })
        >
            {move || {
                let i = target.get_untracked();
                let v = preview::VERSIONS[i].version;
                let verb = if i < st.installed.get_untracked() { "Install" } else { "Roll back to" };
                let stage = RwSignal::new(0u8);
                let go_on = move |_| {
                    stage.set(1);
                    set_timeout(move || { stage.try_set(2); }, Duration::from_millis(700));
                    set_timeout(move || { stage.try_set(3); }, Duration::from_millis(1400));
                    set_timeout(
                        move || {
                            stage.try_set(4);
                            st.installed.set(i);
                        },
                        Duration::from_millis(2100),
                    );
                };
                view! {
                    {move || {
                        if stage.get() == 0 {
                            view! {
                                <div class="stack">
                                    <p>
                                        {format!("{verb} {v}? ")}
                                        "Tonearm restarts; playback pauses ~5 s. If the new version fails its health check it rolls back automatically."
                                    </p>
                                    <button class="btn" type="button" on:click=go_on>{format!("{verb} {v} now")}</button>
                                    <button class="btn ghost" type="button" on:click=move |_| open.set(false)>"Cancel"</button>
                                </div>
                            }
                                .into_any()
                        } else {
                            view! {
                                <div class="stack">
                                    <ol class="list prog" role="status">
                                        {["Downloading", "Verifying signature", "Restarting", "Done"]
                                            .into_iter()
                                            .enumerate()
                                            .map(|(n, label)| {
                                                let n = n as u8 + 1;
                                                view! {
                                                    <li class="row" class:muted=move || stage.get() < n>
                                                        <span class="ico">
                                                            {move || if stage.get() > n || stage.get() == 4 { view! { <Ic n="check"/> }.into_any() } else { ().into_any() }}
                                                        </span>
                                                        <span class="rt">{label}</span>
                                                    </li>
                                                }
                                            })
                                            .collect_view()}
                                    </ol>
                                    {move || {
                                        (stage.get() == 4)
                                            .then(|| view! { <button class="btn" type="button" on:click=move |_| open.set(false)>"Close"</button> })
                                    }}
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
                                            st.rescan();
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
