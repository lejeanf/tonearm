//! Settings > Devices and Automations: Shelly devices that read power, and rules built from
//! one trigger, optional conditions and ordered actions. The server keeps and runs them; this
//! only edits them and shows what the server sends.

use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::Command;
use tonearm_proto::automation::{
    Action, AutomationReply, Condition, Days, Device, DryRun, MAX_HOLD_S, MAX_WAIT_S, MAX_WATTS,
    Names, Password, Rule, TEMPLATES, Tested, Trigger, fmt_w, suggest_threshold, summary, template,
    validate_rule,
};

use super::settings::Group;
use crate::auto::{Autos, browser_offset, last_run_line, now_ms, trigger_device};
use crate::route::{Route, Section};
use crate::ui::{Ic, Saved, Sheet, Store, Switch, go, pulse, store};
use crate::ws::Conn;

const LEARN_SECS: u32 = 30;

fn conn() -> Conn {
    expect_context::<Conn>()
}

fn stations(conn: Conn) -> Vec<(u32, String)> {
    conn.radios.with(|r| {
        r.as_ref()
            .map(|v| v.iter().map(|s| (s.id, s.station.name.clone())).collect())
            .unwrap_or_default()
    })
}

/// The sentence for a rule, with the real device and radio names.
fn sentence(rule: &Rule) -> String {
    let conn = conn();
    let stations = stations(conn);
    conn.auto.devices.with(|d| {
        summary(
            rule,
            &Names {
                devices: d,
                stations: &stations,
            },
        )
    })
}

fn first_device(auto: Autos) -> u32 {
    auto.devices.with(|d| d.first().map_or(0, |d| d.id))
}

fn playlist_names(st: Store) -> Vec<String> {
    st.playlists
        .with(|p| p.iter().map(|p| p.name.clone()).collect())
}

fn parse_password(p: &str) -> Option<Password> {
    (!p.is_empty()).then(|| Password(p.to_owned()))
}

// ---------------------------------------------------------------- devices

fn status_dot(online: bool) -> impl IntoView {
    view! {
        <i class="sd" class:on=online role="img" aria-label=if online { "Online" } else { "Offline" }></i>
    }
}

fn device_meta(d: &Device) -> String {
    let mut parts = Vec::new();
    if !d.model.is_empty() {
        parts.push(d.model.clone());
    }
    parts.push(d.addr.clone());
    if d.channel == 1 {
        parts.push("channel 2".to_owned());
    }
    parts.join(" \u{b7} ")
}

fn power_now(auto: Autos, id: u32) -> String {
    auto.watts(id)
        .map_or_else(|| "Offline".to_owned(), |w| format!("{} W now", fmt_w(w)))
}

#[component]
pub fn Devices() -> impl IntoView {
    let auto = conn().auto;
    let adding = RwSignal::new(false);
    view! {
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| adding.set(true)>
                <Ic n="plus"/>"Add device"
            </button>
        </div>
        {move || {
            let devs = auto.devices.get();
            if devs.is_empty() {
                let text = if auto.loaded.get() {
                    "No devices yet. Add a Shelly plug that measures power, such as the one on the coffee machine."
                } else {
                    "Loading\u{2026}"
                };
                return view! { <p class="muted pad center">{text}</p> }.into_any();
            }
            view! {
                <ul class="list">
                    {devs
                        .into_iter()
                        .map(|d| {
                            let id = d.id;
                            view! {
                                <li>
                                    <a class="row" href=Route::Device(id).href()>
                                        <span class="ico"><Ic n="plug"/></span>
                                        <span class="rt">
                                            {d.name.clone()}
                                            <small>{device_meta(&d)}</small>
                                        </span>
                                        {move || status_dot(auto.watts(id).is_some())}
                                        <span class="val">{move || power_now(auto, id)}</span>
                                        <Ic n="chevron-right"/>
                                    </a>
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            }
                .into_any()
        }}
        <p class="muted pad">"Power readings come from Shelly devices on your network."</p>
        <Sheet open=adding title="Add device">
            <AddFlow open=adding/>
        </Sheet>
    }
}

fn tested_text(t: &Tested) -> String {
    format!("{} \u{b7} {} W now", t.model, fmt_w(t.watts))
}

#[component]
fn AddFlow(open: RwSignal<bool>) -> impl IntoView {
    let st = store();
    let conn = conn();
    let addr = RwSignal::new(String::new());
    let chan = RwSignal::new("0".to_owned());
    let pass = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let testing = RwSignal::new(false);
    let saving = RwSignal::new(false);
    let tested = RwSignal::new(None::<Result<Tested, String>>);
    let error = RwSignal::new(None::<String>);
    let reset = move || {
        tested.set(None);
        error.set(None);
    };
    let channel = move || u8::from(chan.get_untracked() == "1");
    let test = move |_| {
        testing.set(true);
        reset();
        let cmd = Command::DeviceTest {
            addr: addr.get_untracked().trim().to_owned(),
            channel: channel(),
            password: parse_password(&pass.get_untracked()),
            device: None,
        };
        conn.send_reply(cmd, move |r| {
            testing.try_set(false);
            let out = match r {
                Ok(Some(AutomationReply::Tested { tested, .. })) => Ok(tested),
                Ok(_) => Err("The server sent no answer".to_owned()),
                Err(e) => Err(e),
            };
            tested.try_set(Some(out));
        });
    };
    let add = move |_| {
        let Some(Ok(t)) = tested.get_untracked() else {
            return;
        };
        saving.set(true);
        error.set(None);
        let device = Device {
            id: 0,
            name: name.get_untracked().trim().to_owned(),
            addr: addr.get_untracked().trim().to_owned(),
            channel: channel(),
            model: t.model,
            has_password: false,
        };
        let cmd = Command::DeviceSave {
            device,
            password: parse_password(&pass.get_untracked()),
        };
        conn.send_reply(cmd, move |r| {
            saving.try_set(false);
            match r {
                Ok(_) => {
                    open.try_set(false);
                    st.flash("Device added");
                }
                Err(e) => {
                    error.try_set(Some(e));
                }
            }
        });
    };
    view! {
        <div class="stack">
            <label class="setrow col">
                <span>"Address"</span>
                <input
                    class="inp"
                    inputmode="url"
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck="false"
                    placeholder="192.0.2.40"
                    prop:value=move || addr.get()
                    on:input=move |e| {
                        addr.set(event_target_value(&e));
                        reset();
                    }
                />
                <small class="muted">"The device's address on your network: a host name or number, with :port if it is not 80."</small>
            </label>
            {select_row(
                "Channel",
                vec![("0".to_owned(), "Channel 1".to_owned()), ("1".to_owned(), "Channel 2".to_owned())],
                move || chan.get(),
                move |v| {
                    chan.set(v);
                    reset();
                },
            )}
            <label class="setrow col">
                <span>"Password (optional)"</span>
                <input
                    class="inp"
                    type="password"
                    autocomplete="new-password"
                    prop:value=move || pass.get()
                    on:input=move |e| {
                        pass.set(event_target_value(&e));
                        reset();
                    }
                />
                <small class="muted">"Only if the device has authentication on."</small>
            </label>
            <button
                class="btn"
                type="button"
                disabled=move || testing.get() || addr.with(|a| a.trim().is_empty())
                on:click=test
            >
                {move || if testing.get() { "Testing\u{2026}" } else { "Test" }}
            </button>
            <div role="status">
                {move || match tested.get() {
                    Some(Ok(t)) => {
                        view! {
                            <p class="ok-msg"><Ic n="check"/>{tested_text(&t)}</p>
                        }
                            .into_any()
                    }
                    Some(Err(e)) => view! { <p class="err-msg">{e}</p> }.into_any(),
                    None => ().into_any(),
                }}
            </div>
            {move || {
                matches!(tested.get(), Some(Ok(_)))
                    .then(|| {
                        view! {
                            <label class="setrow col">
                                <span>"Name it"</span>
                                <input
                                    class="inp"
                                    placeholder="Coffee machine"
                                    autocomplete="off"
                                    prop:value=move || name.get()
                                    on:input=move |e| name.set(event_target_value(&e))
                                />
                            </label>
                            <button
                                class="btn"
                                type="button"
                                disabled=move || saving.get() || name.with(|n| n.trim().is_empty())
                                on:click=add
                            >
                                "Add"
                            </button>
                        }
                    })
            }}
            {move || error.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
        </div>
    }
}

fn spark_points(vals: &[Option<u32>]) -> String {
    let max = f64::from(vals.iter().flatten().copied().max().unwrap_or(1)).max(10.0);
    let step = 300.0 / (vals.len().max(2) - 1) as f64;
    vals.iter()
        .enumerate()
        .map(|(i, v)| {
            format!(
                "{:.1},{:.1}",
                i as f64 * step,
                56.0 - f64::from(v.unwrap_or(0)) * 52.0 / max
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[component]
pub fn DevicePage(id: u32) -> impl IntoView {
    let auto = conn().auto;
    let exists = Memo::new(move |_| auto.devices.with(|v| v.iter().any(|d| d.id == id)));
    let body = move || {
        if exists.get() {
            view! { <DeviceBody id=id/> }.into_any()
        } else if !auto.loaded.get() {
            view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any()
        } else {
            view! { <p class="muted pad">"Device not found."</p> }.into_any()
        }
    };
    body.into_any()
}

#[component]
fn DeviceBody(id: u32) -> impl IntoView {
    let st = store();
    let conn = conn();
    let auto = conn.auto;
    let dev = move || {
        auto.devices
            .with(|v| v.iter().find(|d| d.id == id).cloned())
    };
    let name = RwSignal::new(dev().map(|d| d.name).unwrap_or_default());
    let saved = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let pw_open = RwSignal::new(false);
    let testing = RwSignal::new(false);
    let tested = RwSignal::new(None::<Result<Tested, String>>);
    let used_by = move || {
        auto.rules.with(|v| {
            v.iter()
                .filter(|r| trigger_device(&r.trigger) == Some(id))
                .count()
        })
    };
    let save = move |d: Device, pass: Option<Password>, done: Box<dyn FnOnce(bool)>| {
        conn.send_reply(
            Command::DeviceSave {
                device: d,
                password: pass,
            },
            move |r| match r {
                Ok(_) => done(true),
                Err(e) => {
                    st.tell(&e);
                    done(false);
                }
            },
        );
    };
    let rename = move |_| {
        let n = name.get_untracked().trim().to_owned();
        let Some(d) = dev() else { return };
        if n.is_empty() || n == d.name {
            name.set(d.name);
            return;
        }
        save(
            Device {
                name: n,
                ..d.clone()
            },
            None,
            Box::new(move |ok| {
                if ok {
                    pulse(saved);
                } else {
                    name.try_set(d.name);
                }
            }),
        );
    };
    let remove_password = move |_| {
        if let Some(d) = dev() {
            save(
                d,
                Some(Password(String::new())),
                Box::new(move |ok| {
                    if ok {
                        st.flash("Password removed");
                    }
                }),
            );
        }
    };
    let test = move |_| {
        let Some(d) = dev() else { return };
        testing.set(true);
        tested.set(None);
        let cmd = Command::DeviceTest {
            addr: d.addr,
            channel: d.channel,
            password: None,
            device: Some(id),
        };
        conn.send_reply(cmd, move |r| {
            testing.try_set(false);
            let out = match r {
                Ok(Some(AutomationReply::Tested { tested, .. })) => Ok(tested),
                Ok(_) => Err("The server sent no answer".to_owned()),
                Err(e) => Err(e),
            };
            tested.try_set(Some(out));
        });
    };
    let points = move || {
        auto.history
            .with(|h| h.get(&id).map(|v| spark_points(v)).unwrap_or_default())
    };
    view! {
        <section class="card" aria-labelledby="h-dev">
            <h2 id="h-dev">{move || dev().map(|d| d.name).unwrap_or_default()}</h2>
            <p class="bigw">{move || power_now(auto, id)}</p>
            <svg class="spark" viewBox="0 0 300 60" role="img" aria-label="Power over the last minutes">
                <polyline points=points></polyline>
            </svg>
            <p class="muted">"Last 5 minutes"</p>
        </section>
        <Group title="Details">
            <div class="setrow">
                <span class="grow">"Model"</span>
                <span class="val">
                    {move || dev().map(|d| if d.model.is_empty() { "Unknown".to_owned() } else { d.model }).unwrap_or_default()}
                </span>
            </div>
            <div class="setrow">
                <span class="grow">"Address"</span>
                <span class="val">{move || dev().map(|d| d.addr).unwrap_or_default()}</span>
            </div>
            <div class="setrow">
                <span class="grow">"Channel"</span>
                <span class="val">{move || dev().map(|d| u32::from(d.channel) + 1).unwrap_or(1)}</span>
            </div>
            <label class="setrow col">
                <span>"Name"<Saved on=saved/></span>
                <input
                    class="inp"
                    autocomplete="off"
                    aria-label="Device name"
                    prop:value=move || name.get()
                    on:input=move |e| name.set(event_target_value(&e))
                    on:change=rename
                />
            </label>
            <div class="setrow">
                <span class="grow">"Password"</span>
                <span class="val">
                    {move || if dev().is_some_and(|d| d.has_password) { "Saved" } else { "None" }}
                </span>
            </div>
            <div class="btns">
                <button class="btn ghost sm" type="button" on:click=move |_| pw_open.set(true)>
                    {move || if dev().is_some_and(|d| d.has_password) { "Change password" } else { "Set password" }}
                </button>
                {move || {
                    dev()
                        .is_some_and(|d| d.has_password)
                        .then(|| {
                            view! {
                                <button class="btn ghost sm" type="button" on:click=remove_password>
                                    "Remove password"
                                </button>
                            }
                        })
                }}
            </div>
        </Group>
        <div class="btns">
            <button class="btn ghost" type="button" disabled=move || testing.get() on:click=test>
                {move || if testing.get() { "Testing\u{2026}" } else { "Test again" }}
            </button>
        </div>
        <div role="status">
            {move || match tested.get() {
                Some(Ok(t)) => view! { <p class="ok-msg pad"><Ic n="check"/>{tested_text(&t)}</p> }.into_any(),
                Some(Err(e)) => view! { <p class="err-msg pad">{e}</p> }.into_any(),
                None => ().into_any(),
            }}
        </div>
        {move || {
            let n = used_by();
            (n > 0)
                .then(|| {
                    view! {
                        <p class="muted pad">
                            {if n == 1 {
                                "1 automation uses this device. It will stop working if you remove it.".to_owned()
                            } else {
                                format!("{n} automations use this device. They will stop working if you remove it.")
                            }}
                        </p>
                    }
                })
        }}
        <button
            class="btn danger"
            type="button"
            on:click=move |_| {
                if confirm.get_untracked() {
                    conn.send_reply(
                        Command::DeviceRemove { id },
                        move |r| match r {
                            Ok(_) => go(Route::Section(Section::Devices)),
                            Err(e) => st.tell(&e),
                        },
                    );
                } else {
                    confirm.set(true);
                }
            }
        >
            <Ic n="trash"/>
            {move || if confirm.get() { "Tap again to remove" } else { "Remove device" }}
        </button>
        <Sheet open=pw_open title="Device password">
            <PasswordForm id=id open=pw_open/>
        </Sheet>
    }
}

#[component]
fn PasswordForm(id: u32, open: RwSignal<bool>) -> impl IntoView {
    let st = store();
    let conn = conn();
    let pass = RwSignal::new(String::new());
    let error = RwSignal::new(None::<String>);
    let go_save = move |_| {
        let Some(d) = conn
            .auto
            .devices
            .with_untracked(|v| v.iter().find(|d| d.id == id).cloned())
        else {
            return;
        };
        let cmd = Command::DeviceSave {
            device: d,
            password: parse_password(&pass.get_untracked()),
        };
        conn.send_reply(cmd, move |r| match r {
            Ok(_) => {
                open.try_set(false);
                st.flash("Password saved");
            }
            Err(e) => {
                error.try_set(Some(e));
            }
        });
    };
    view! {
        <div class="stack">
            <label class="setrow col">
                <span>"New password"</span>
                <input
                    class="inp"
                    type="password"
                    autocomplete="new-password"
                    prop:value=move || pass.get()
                    on:input=move |e| pass.set(event_target_value(&e))
                />
                <small class="muted">"It is kept on the server and never shown again."</small>
            </label>
            <button class="btn" type="button" disabled=move || pass.with(String::is_empty) on:click=go_save>
                "Save password"
            </button>
            {move || error.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
        </div>
    }
}

// ---------------------------------------------------------------- automation list

#[component]
pub fn Automations() -> impl IntoView {
    let st = store();
    let conn = conn();
    let auto = conn.auto;
    let templates = RwSignal::new(false);
    view! {
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| templates.set(true)>
                <Ic n="plus"/>"New automation"
            </button>
        </div>
        {move || {
            let list = auto.rules.get();
            if list.is_empty() {
                let text = if auto.loaded.get() {
                    "No automations yet. Start from a template."
                } else {
                    "Loading\u{2026}"
                };
                return view! { <p class="muted pad center">{text}</p> }.into_any();
            }
            list.into_iter()
                .map(|a| {
                    let id = a.id;
                    let server = a.enabled;
                    let on = RwSignal::new(server);
                    Effect::new(move |_| {
                        let v = on.get();
                        let now = auto
                            .rules
                            .with_untracked(|l| l.iter().find(|x| x.id == id).map_or(v, |x| x.enabled));
                        if v != now {
                            conn.send_reply(
                                Command::RuleEnable { id, on: v },
                                move |r| {
                                    if let Err(e) = r {
                                        on.try_set(!v);
                                        st.tell(&e);
                                    }
                                },
                            );
                        }
                    });
                    let text = sentence(&a);
                    view! {
                        <section class="card auto" aria-label=a.name.clone()>
                            <div class="auto-head">
                                <h2>{a.name.clone()}</h2>
                                <Switch on=on label=format!("Enable {}", a.name)/>
                            </div>
                            <p class="sentence">{text}</p>
                            <div class="auto-foot">
                                <span class="muted">
                                    {move || {
                                        let run = auto.last_run(id);
                                        let now = now_ms();
                                        let off = run.as_ref().map_or(0, |r| browser_offset(r.ts_ms));
                                        last_run_line(run.as_ref(), now, off, browser_offset(now))
                                    }}
                                </span>
                                <a class="link-row" href=Route::Automation(id).href()>
                                    "Edit"
                                    <Ic n="chevron-right"/>
                                </a>
                            </div>
                        </section>
                    }
                })
                .collect_view()
                .into_any()
        }}
        {move || {
            let tz = auto.time_zone.get();
            (!tz.is_empty())
                .then(|| {
                    view! { <p class="muted pad">"Times are in the server's time zone: " {tz}</p> }
                })
        }}
        <Sheet open=templates title="Start from a template">
            <ul class="actions">
                {TEMPLATES
                    .iter()
                    .enumerate()
                    .map(|(i, &(title, desc))| {
                        view! {
                            <li>
                                <button
                                    class="act two"
                                    type="button"
                                    on:click=move |_| {
                                        let playlist = playlist_names(st)
                                            .into_iter()
                                            .next()
                                            .unwrap_or_else(|| "Morning".to_owned());
                                        auto.draft.set(Some(template(i, first_device(auto), &playlist)));
                                        templates.set(false);
                                        go(Route::Automation(0));
                                    }
                                >
                                    <span class="grow">{title}<small>{desc}</small></span>
                                    <Ic n="chevron-right"/>
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
        </Sheet>
    }
    .into_any()
}

// ---------------------------------------------------------------- editor fields

fn num_row(
    label: &'static str,
    get: impl Fn() -> i32 + Send + Sync + 'static,
    set: impl Fn(i32) + 'static,
) -> impl IntoView {
    view! {
        <label class="setrow">
            <span class="grow">{label}</span>
            <input
                class="inp num"
                type="number"
                inputmode="numeric"
                prop:value=move || get().to_string()
                on:input=move |e| {
                    if let Ok(v) = event_target_value(&e).trim().parse::<i32>() {
                        set(v);
                    }
                }
            />
        </label>
    }
}

fn time_row(
    label: &'static str,
    get: impl Fn() -> String + Send + Sync + 'static,
    set: impl Fn(String) + 'static,
) -> impl IntoView {
    view! {
        <label class="setrow">
            <span class="grow">{label}</span>
            <input
                class="inp num"
                type="time"
                prop:value=get
                on:input=move |e| set(event_target_value(&e))
            />
        </label>
    }
}

fn select_row(
    label: &'static str,
    options: Vec<(String, String)>,
    get: impl Fn() -> String + Clone + Send + Sync + 'static,
    set: impl Fn(String) + 'static,
) -> impl IntoView {
    view! {
        <label class="setrow">
            <span class="grow">{label}</span>
            <select class="inp num" on:change=move |e| set(event_target_value(&e))>
                {options
                    .into_iter()
                    .map(|(v, t)| {
                        let g = get.clone();
                        let v2 = v.clone();
                        view! { <option value=v selected=move || g() == v2>{t}</option> }
                    })
                    .collect_view()}
            </select>
        </label>
    }
}

fn days_options() -> Vec<(String, String)> {
    Days::ALL
        .iter()
        .enumerate()
        .map(|(i, d)| (i.to_string(), d.label().to_owned()))
        .collect()
}

fn days_index(d: Days) -> String {
    Days::ALL
        .iter()
        .position(|x| *x == d)
        .unwrap_or(0)
        .to_string()
}

fn days_of(s: &str) -> Days {
    Days::ALL[s.parse::<usize>().unwrap_or(0).min(2)]
}

/// The devices to choose from; a device the rule names that is gone shows as "Choose a device".
fn device_options(auto: Autos, current: u32) -> Vec<(String, String)> {
    auto.devices.with(|v| {
        let mut o: Vec<(String, String)> = v
            .iter()
            .map(|d| (d.id.to_string(), d.name.clone()))
            .collect();
        if !v.iter().any(|d| d.id == current) {
            o.insert(0, ("0".to_owned(), "Choose a device".to_owned()));
        }
        o
    })
}

fn id_of(s: &str) -> u32 {
    s.parse().unwrap_or(0)
}

// (title, one-line description) of every option, in picker order; the index is the kind.
const TRIGGER_KINDS: [(&str, &str); 7] = [
    (
        "Device power goes above\u{2026}",
        "A plug reads more than some watts, for some seconds. Good for a coffee machine.",
    ),
    (
        "Device power drops below\u{2026}",
        "A plug reads less than some watts, for some seconds. Good for \"the amp went quiet\".",
    ),
    ("Device turns on", "A Shelly switch is switched on."),
    ("Device turns off", "A Shelly switch is switched off."),
    (
        "At a time",
        "A time of day, on every day, weekdays or weekends.",
    ),
    ("Playback starts", "Anything starts playing."),
    ("Playback stops", "Playback stops or the queue ends."),
];
const CONDITION_KINDS: [(&str, &str); 5] = [
    ("Between two times", "Only run inside a time window."),
    (
        "On certain days",
        "Only run every day, on weekdays or on weekends.",
    ),
    ("At most once a day", "Skip if it already ran today."),
    ("Nothing is playing", "Only run when the player is idle."),
    (
        "Monitors are off",
        "Only run while the monitors are switched off.",
    ),
];
const ACTION_KINDS: [(&str, &str); 10] = [
    (
        "Turn monitors on",
        "Switches the monitors on through cuemix-web.",
    ),
    ("Turn monitors off", "Switches the monitors off."),
    ("Turn headphones on", "Switches the headphones output on."),
    ("Turn headphones off", "Switches the headphones output off."),
    ("Set monitor volume", "Sets the monitor level in dB."),
    (
        "Play a playlist",
        "Starts one of your playlists, optionally shuffled.",
    ),
    ("Play a radio station", "Starts a favourite radio station."),
    (
        "Pause playback",
        "Pauses; playing resumes from the same place.",
    ),
    ("Stop playback", "Stops and clears the current song."),
    ("Wait", "Pauses the steps below for some seconds."),
];

fn trigger_kind(t: &Trigger) -> usize {
    match t {
        Trigger::PowerAbove { .. } => 0,
        Trigger::PowerBelow { .. } => 1,
        Trigger::SwitchOn { .. } => 2,
        Trigger::SwitchOff { .. } => 3,
        Trigger::At { .. } => 4,
        Trigger::PlaybackStarts => 5,
        Trigger::PlaybackStops => 6,
    }
}

fn new_trigger(kind: usize, device: u32) -> Trigger {
    match kind {
        0 => Trigger::PowerAbove {
            device,
            watts: 1000,
            secs: 10,
        },
        1 => Trigger::PowerBelow {
            device,
            watts: 5,
            secs: 60,
        },
        2 => Trigger::SwitchOn { device },
        3 => Trigger::SwitchOff { device },
        4 => Trigger::At {
            time: "07:30".into(),
            days: Days::Weekdays,
        },
        5 => Trigger::PlaybackStarts,
        _ => Trigger::PlaybackStops,
    }
}

fn condition_kind(c: &Condition) -> usize {
    match c {
        Condition::Between { .. } => 0,
        Condition::Days { .. } => 1,
        Condition::OncePerDay => 2,
        Condition::NothingPlaying => 3,
        Condition::MonitorsOff => 4,
    }
}

fn new_condition(kind: usize) -> Condition {
    match kind {
        0 => Condition::Between {
            from: "07:30".into(),
            to: "11:00".into(),
        },
        1 => Condition::Days {
            days: Days::Weekdays,
        },
        2 => Condition::OncePerDay,
        3 => Condition::NothingPlaying,
        _ => Condition::MonitorsOff,
    }
}

fn action_kind(a: &Action) -> usize {
    match a {
        Action::MonitorsOn => 0,
        Action::MonitorsOff => 1,
        Action::HeadphonesOn => 2,
        Action::HeadphonesOff => 3,
        Action::MonitorVolume { .. } => 4,
        Action::PlayPlaylist { .. } => 5,
        Action::PlayRadio { .. } => 6,
        Action::Pause => 7,
        Action::Stop => 8,
        Action::Wait { .. } => 9,
    }
}

fn new_action(kind: usize, playlist: &str, station: u32) -> Action {
    match kind {
        0 => Action::MonitorsOn,
        1 => Action::MonitorsOff,
        2 => Action::HeadphonesOn,
        3 => Action::HeadphonesOff,
        4 => Action::MonitorVolume { db: -30 },
        5 => Action::PlayPlaylist {
            name: playlist.to_owned(),
            shuffle: false,
        },
        6 => Action::PlayRadio { station },
        7 => Action::Pause,
        8 => Action::Stop,
        _ => Action::Wait { secs: 10 },
    }
}

fn trigger_fields(draft: RwSignal<Rule>, kind: usize) -> AnyView {
    let auto = conn().auto;
    let tr = move |f: &dyn Fn(&mut Trigger)| draft.update(|d| f(&mut d.trigger));
    let dev = move || {
        draft.with(|d| match &d.trigger {
            Trigger::PowerAbove { device, .. }
            | Trigger::PowerBelow { device, .. }
            | Trigger::SwitchOn { device }
            | Trigger::SwitchOff { device } => *device,
            _ => 0,
        })
    };
    let device_row = view! {
        {select_row(
            "Device",
            device_options(auto, dev()),
            move || dev().to_string(),
            move |v| {
                let v = id_of(&v);
                tr(&|t| match t {
                    Trigger::PowerAbove { device, .. }
                    | Trigger::PowerBelow { device, .. }
                    | Trigger::SwitchOn { device }
                    | Trigger::SwitchOff { device } => *device = v,
                    _ => {}
                });
            },
        )}
        {move || {
            auto.devices
                .with(Vec::is_empty)
                .then(|| view! { <p class="muted pad">"Add a device in Settings, Devices, first."</p> })
        }}
    };
    match kind {
        0 | 1 => view! {
            {device_row}
            {num_row(
                "Watts",
                move || draft.with(|d| match &d.trigger {
                    Trigger::PowerAbove { watts, .. } | Trigger::PowerBelow { watts, .. } => *watts as i32,
                    _ => 0,
                }),
                move |v| tr(&|t| match t {
                    Trigger::PowerAbove { watts, .. } | Trigger::PowerBelow { watts, .. } => {
                        *watts = v.clamp(0, MAX_WATTS as i32) as u32
                    }
                    _ => {}
                }),
            )}
            {num_row(
                "For (seconds)",
                move || draft.with(|d| match &d.trigger {
                    Trigger::PowerAbove { secs, .. } | Trigger::PowerBelow { secs, .. } => *secs as i32,
                    _ => 0,
                }),
                move |v| tr(&|t| match t {
                    Trigger::PowerAbove { secs, .. } | Trigger::PowerBelow { secs, .. } => {
                        *secs = v.clamp(0, MAX_HOLD_S as i32) as u32
                    }
                    _ => {}
                }),
            )}
            <Learn draft=draft dev=Signal::derive(dev)/>
        }
            .into_any(),
        2 | 3 => device_row.into_any(),
        4 => view! {
            {time_row(
                "Time",
                move || draft.with(|d| match &d.trigger { Trigger::At { time, .. } => time.clone(), _ => String::new() }),
                move |v| tr(&|t| if let Trigger::At { time, .. } = t { *time = v.clone() }),
            )}
            {select_row(
                "Days",
                days_options(),
                move || draft.with(|d| match &d.trigger { Trigger::At { days, .. } => days_index(*days), _ => String::new() }),
                move |v| tr(&|t| if let Trigger::At { days, .. } = t { *days = days_of(&v) }),
            )}
        }
            .into_any(),
        _ => ().into_any(),
    }
}

/// Shows the live reading, and watches the machine for a while to suggest a threshold.
#[component]
fn Learn(draft: RwSignal<Rule>, #[prop(into)] dev: Signal<u32>) -> impl IntoView {
    let auto = conn().auto;
    let left = RwSignal::new(None::<u32>);
    let peak = RwSignal::new(0u32);
    let result = RwSignal::new(None::<u32>);
    Effect::new(move |_| {
        let w = auto.watts(dev.get_untracked());
        if left.get_untracked().is_some()
            && let Some(w) = w
        {
            peak.update(|p| *p = (*p).max(w));
        }
    });
    fn tick(left: RwSignal<Option<u32>>, peak: RwSignal<u32>, result: RwSignal<Option<u32>>) {
        set_timeout(
            move || match left.try_get_untracked().flatten() {
                Some(n) if n > 1 => {
                    left.set(Some(n - 1));
                    tick(left, peak, result);
                }
                Some(_) => {
                    left.set(None);
                    result.set(Some(peak.get_untracked()));
                }
                None => {}
            },
            Duration::from_secs(1),
        );
    }
    let start = move |_| {
        peak.set(auto.watts(dev.get_untracked()).unwrap_or(0));
        result.set(None);
        left.set(Some(LEARN_SECS));
        tick(left, peak, result);
    };
    let above = move || {
        matches!(
            draft.with(|d| d.trigger.clone()),
            Trigger::PowerAbove { .. }
        )
    };
    let online = move || auto.watts(dev.get()).is_some();
    view! {
        <div class="learn">
            <p>
                {move || {
                    let id = dev.get();
                    let name = auto.devices.with(|v| v.iter().find(|d| d.id == id).map(|d| d.name.clone()));
                    name.map(|n| match auto.watts(id) {
                        Some(w) => format!("{n} reads {} W now", fmt_w(w)),
                        None => format!("{n} is offline. Check that it is plugged in and its address is right."),
                    })
                }}
            </p>
            {move || {
                above()
                    .then(|| {
                        if let Some(n) = left.get() {
                            view! {
                                <p>
                                    "Measuring: turn the machine on now. " {n} " s left. Highest so far: "
                                    {move || fmt_w(peak.get())} " W."
                                </p>
                            }
                                .into_any()
                        } else if let Some(p) = result.get() {
                            if p == 0 {
                                view! {
                                    <p>"Nothing measured. Make sure the machine draws power, then try again."</p>
                                    <button class="btn ghost sm" type="button" on:click=start>
                                        <Ic n="zap"/>"Measure again"
                                    </button>
                                }
                                    .into_any()
                            } else {
                                let s = suggest_threshold(p);
                                view! {
                                    <p>
                                        "Measured peak: " {fmt_w(p)} " W. Suggested threshold: " {fmt_w(s)} " W."
                                    </p>
                                    <button
                                        class="btn ghost sm"
                                        type="button"
                                        on:click=move |_| {
                                            draft.update(|d| {
                                                if let Trigger::PowerAbove { watts, .. } = &mut d.trigger {
                                                    *watts = s;
                                                }
                                            });
                                        }
                                    >
                                        "Use " {fmt_w(s)} " W"
                                    </button>
                                    <button class="btn ghost sm" type="button" on:click=start>
                                        <Ic n="zap"/>"Measure again"
                                    </button>
                                }
                                    .into_any()
                            }
                        } else {
                            view! {
                                <p class="muted">"Not sure what number to use? Let Tonearm measure it for 30 seconds."</p>
                                <button class="btn ghost sm" type="button" disabled=move || !online() on:click=start>
                                    <Ic n="zap"/>"Learn: turn the machine on now"
                                </button>
                            }
                                .into_any()
                        }
                    })
            }}
        </div>
    }
}

fn condition_fields(draft: RwSignal<Rule>, i: usize, kind: usize) -> AnyView {
    let cond = move |f: &dyn Fn(&mut Condition)| {
        draft.update(|d| {
            if let Some(c) = d.conditions.get_mut(i) {
                f(c);
            }
        });
    };
    let read = move |f: &dyn Fn(&Condition) -> String| {
        draft.with(|d| d.conditions.get(i).map(f).unwrap_or_default())
    };
    match kind {
        0 => view! {
            {time_row(
                "From",
                move || read(&|c| if let Condition::Between { from, .. } = c { from.clone() } else { String::new() }),
                move |v| cond(&|c| if let Condition::Between { from, .. } = c { *from = v.clone() }),
            )}
            {time_row(
                "To",
                move || read(&|c| if let Condition::Between { to, .. } = c { to.clone() } else { String::new() }),
                move |v| cond(&|c| if let Condition::Between { to, .. } = c { *to = v.clone() }),
            )}
        }
            .into_any(),
        1 => select_row(
            "Days",
            days_options(),
            move || read(&|c| if let Condition::Days { days } = c { days_index(*days) } else { String::new() }),
            move |v| cond(&|c| if let Condition::Days { days } = c { *days = days_of(&v) }),
        )
        .into_any(),
        _ => ().into_any(),
    }
}

fn action_fields(draft: RwSignal<Rule>, i: usize, kind: usize) -> AnyView {
    let conn = conn();
    let act = move |f: &dyn Fn(&mut Action)| {
        draft.update(|d| {
            if let Some(a) = d.actions.get_mut(i) {
                f(a);
            }
        });
    };
    let num =
        move |f: &dyn Fn(&Action) -> i32| draft.with(|d| d.actions.get(i).map(f).unwrap_or(0));
    match kind {
        4 => num_row(
            "Level (dB)",
            move || {
                num(&|a| {
                    if let Action::MonitorVolume { db } = a {
                        *db
                    } else {
                        0
                    }
                })
            },
            move |v| {
                act(&|a| {
                    if let Action::MonitorVolume { db } = a {
                        *db = v.clamp(-100, 0)
                    }
                })
            },
        )
        .into_any(),
        5 => {
            let shuffle = move || {
                draft.with(|d| {
                    matches!(
                        d.actions.get(i),
                        Some(Action::PlayPlaylist { shuffle: true, .. })
                    )
                })
            };
            view! {
                <label class="setrow col">
                    <span>"Playlist"</span>
                    <input
                        class="inp"
                        list="playlist-names"
                        autocomplete="off"
                        placeholder="Playlist name"
                        prop:value=move || draft.with(|d| match d.actions.get(i) {
                            Some(Action::PlayPlaylist { name, .. }) => name.clone(),
                            _ => String::new(),
                        })
                        on:input=move |e| act(&|a| if let Action::PlayPlaylist { name, .. } = a { *name = event_target_value(&e) })
                    />
                </label>
                <button
                    class="setrow sw-row"
                    type="button"
                    role="switch"
                    aria-checked=move || if shuffle() { "true" } else { "false" }
                    on:click=move |_| act(&|a| if let Action::PlayPlaylist { shuffle, .. } = a { *shuffle = !*shuffle })
                >
                    <span class="grow">"Shuffle"</span>
                    <span class="sw" aria-hidden="true"><i></i></span>
                </button>
            }
                .into_any()
        }
        6 => {
            let mut opts: Vec<(String, String)> = stations(conn)
                .into_iter()
                .map(|(id, n)| (id.to_string(), n))
                .collect();
            if opts.is_empty() {
                return view! { <p class="muted pad">"No radio favourites yet. Add some in Settings, Radios."</p> }
                    .into_any();
            }
            let chosen = draft.with_untracked(|d| match d.actions.get(i) {
                Some(Action::PlayRadio { station }) => station.to_string(),
                _ => String::new(),
            });
            if !opts.iter().any(|(v, _)| *v == chosen) {
                opts.insert(0, (chosen, "Choose a favourite".to_owned()));
            }
            select_row(
                "Station",
                opts,
                move || {
                    draft.with(|d| match d.actions.get(i) {
                        Some(Action::PlayRadio { station }) => station.to_string(),
                        _ => String::new(),
                    })
                },
                move |v| {
                    act(&|a| {
                        if let Action::PlayRadio { station } = a {
                            *station = id_of(&v)
                        }
                    })
                },
            )
            .into_any()
        }
        9 => num_row(
            "Seconds",
            move || {
                num(&|a| {
                    if let Action::Wait { secs } = a {
                        *secs as i32
                    } else {
                        0
                    }
                })
            },
            move |v| {
                act(&|a| {
                    if let Action::Wait { secs } = a {
                        *secs = v.clamp(1, MAX_WAIT_S as i32) as u32
                    }
                })
            },
        )
        .into_any(),
        _ => ().into_any(),
    }
}

// ---------------------------------------------------------------- editor

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pick {
    Trigger,
    Condition,
    Action,
}

#[component]
pub fn AutomationEditor(id: u32) -> impl IntoView {
    let auto = conn().auto;
    if id == 0 {
        let rule = auto
            .draft
            .get_untracked()
            .unwrap_or_else(|| template(3, first_device(auto), "Morning"));
        return view! { <Editor orig=rule/> }.into_any();
    }
    let exists = Memo::new(move |_| auto.rules.with(|v| v.iter().any(|r| r.id == id)));
    let body = move || {
        if exists.get() {
            let rule = auto
                .rules
                .with_untracked(|v| v.iter().find(|r| r.id == id).cloned())
                .unwrap_or_else(|| template(3, 0, "Morning"));
            view! { <Editor orig=rule/> }.into_any()
        } else if !auto.loaded.get() {
            view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any()
        } else {
            view! { <p class="muted pad">"Automation not found."</p> }.into_any()
        }
    };
    body.into_any()
}

fn dry_report(r: DryRun) -> impl IntoView {
    view! {
        <p>{r.trigger}</p>
        <ul class="steps-list">
            {r
                .checks
                .into_iter()
                .map(|c| {
                    let (mark, word) = if c.pass { ("\u{2713}", "Passed: ") } else { ("\u{2717}", "Failed: ") };
                    view! {
                        <li>
                            <span aria-hidden="true">{mark}" "</span>
                            <span class="sr">{word}</span>
                            {c.text}
                            {c.reason.map(|x| format!(" \u{2014} {x}"))}
                        </li>
                    }
                })
                .collect_view()}
        </ul>
        <ol class="steps-list">{r.steps.into_iter().map(|s| view! { <li>{s}</li> }).collect_view()}</ol>
        <p>
            <strong>{if r.would_run { "Would run now" } else { "Would be skipped" }}</strong>
        </p>
        <p class="muted">"Dry run: nothing was changed."</p>
    }
}

#[component]
fn Editor(orig: Rule) -> impl IntoView {
    let st = store();
    let conn = conn();
    let auto = conn.auto;
    let id = orig.id;
    let draft = RwSignal::new(orig);
    let t_kind = Memo::new(move |_| draft.with(|d| trigger_kind(&d.trigger)));
    let c_kinds = Memo::new(move |_| {
        draft.with(|d| d.conditions.iter().map(condition_kind).collect::<Vec<_>>())
    });
    let a_kinds =
        Memo::new(move |_| draft.with(|d| d.actions.iter().map(action_kind).collect::<Vec<_>>()));
    let picking = RwSignal::new(false);
    let which = RwSignal::new(Pick::Trigger);
    let dry = RwSignal::new(false);
    let dry_res = RwSignal::new(None::<Result<DryRun, String>>);
    let confirm = RwSignal::new(false);
    let error = RwSignal::new(None::<String>);
    let saving = RwSignal::new(false);
    let swap = move |i: usize, j: usize| {
        draft.update(|d| {
            if j < d.actions.len() {
                d.actions.swap(i, j);
            }
        });
    };
    let pick_title = move || match which.get() {
        Pick::Trigger => "Choose a trigger",
        Pick::Condition => "Add a condition",
        Pick::Action => "Add an action",
    };
    let options = move || -> Vec<(&'static str, &'static str)> {
        match which.get_untracked() {
            Pick::Trigger => TRIGGER_KINDS.to_vec(),
            Pick::Condition => CONDITION_KINDS.to_vec(),
            Pick::Action => ACTION_KINDS.to_vec(),
        }
    };
    let choose = move |k: usize| {
        match which.get_untracked() {
            Pick::Trigger => draft.update(|d| d.trigger = new_trigger(k, first_device(auto))),
            Pick::Condition => draft.update(|d| d.conditions.push(new_condition(k))),
            Pick::Action => {
                let playlist = playlist_names(st).into_iter().next().unwrap_or_default();
                let station = stations(conn).first().map_or(0, |s| s.0);
                draft.update(|d| d.actions.push(new_action(k, &playlist, station)));
            }
        }
        picking.set(false);
    };
    let open_pick = move |p: Pick| {
        which.set(p);
        picking.set(true);
    };
    // The draft as the server should see it, or the reason it cannot be sent.
    let checked = move || -> Option<Rule> {
        let mut d = draft.get_untracked();
        if id != 0
            && let Some(live) = auto
                .rules
                .with_untracked(|v| v.iter().find(|r| r.id == id).map(|r| r.enabled))
        {
            d.enabled = live;
        }
        let ids: Vec<u32> = auto
            .devices
            .with_untracked(|v| v.iter().map(|d| d.id).collect());
        match validate_rule(&d, &ids) {
            Ok(()) => {
                error.set(None);
                Some(d)
            }
            Err(e) => {
                error.set(Some(e));
                None
            }
        }
    };
    let save = move |_| {
        let Some(rule) = checked() else { return };
        saving.set(true);
        conn.send_reply(Command::RuleSave { rule }, move |r| {
            saving.try_set(false);
            match r {
                Err(e) => {
                    error.try_set(Some(e));
                }
                Ok(reply) => {
                    st.flash("Saved");
                    if id == 0 {
                        auto.draft.set(None);
                        match reply {
                            Some(AutomationReply::Saved { saved, .. }) => {
                                go(Route::Automation(saved))
                            }
                            _ => go(Route::Section(Section::Automations)),
                        }
                    } else {
                        go(Route::Section(Section::Automations));
                    }
                }
            }
        });
    };
    let dry_run = move |_| {
        let Some(rule) = checked() else { return };
        dry_res.set(None);
        dry.set(true);
        conn.send_reply(Command::RuleDryRun { rule }, move |r| {
            let out = match r {
                Ok(Some(AutomationReply::DryRun { report, .. })) => Ok(report),
                Ok(_) => Err("The server sent no report".to_owned()),
                Err(e) => Err(e),
            };
            dry_res.try_set(Some(out));
        });
    };
    view! {
        <section class="card summary" aria-labelledby="h-sum">
            <h2 id="h-sum">"In plain English"</h2>
            <p class="sentence">{move || draft.with(sentence)}</p>
        </section>
        <Group title="Name">
            <label class="setrow">
                <span class="sr">"Name"</span>
                <input
                    class="inp"
                    autocomplete="off"
                    prop:value=move || draft.with(|d| d.name.clone())
                    on:input=move |e| draft.update(|d| d.name = event_target_value(&e))
                />
            </label>
        </Group>
        <Group title="When">
            <button class="row" type="button" on:click=move |_| open_pick(Pick::Trigger)>
                <span class="rt">{move || TRIGGER_KINDS[t_kind.get()].0}</span>
                <span class="val">"Change"</span>
                <Ic n="chevron-right"/>
            </button>
            {move || trigger_fields(draft, t_kind.get())}
        </Group>
        <Group title="Only if">
            {move || {
                c_kinds
                    .get()
                    .into_iter()
                    .enumerate()
                    .map(|(i, k)| {
                        view! {
                            <div class="step">
                                <div class="step-head">
                                    <span class="grow">{CONDITION_KINDS[k].0}</span>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Remove condition: {}", CONDITION_KINDS[k].0)
                                        on:click=move |_| draft.update(|d| {
                                            d.conditions.remove(i);
                                        })
                                    >
                                        <Ic n="x"/>
                                    </button>
                                </div>
                                {condition_fields(draft, i, k)}
                            </div>
                        }
                    })
                    .collect_view()
            }}
            <button class="row add" type="button" on:click=move |_| open_pick(Pick::Condition)>
                <Ic n="plus"/>
                <span class="rt">"Add condition"</span>
            </button>
        </Group>
        <Group title="Then">
            {move || {
                let n = a_kinds.get().len();
                a_kinds
                    .get()
                    .into_iter()
                    .enumerate()
                    .map(|(i, k)| {
                        view! {
                            <div class="step">
                                <div class="step-head">
                                    <span class="no">{i + 1}</span>
                                    <span class="grow">{ACTION_KINDS[k].0}</span>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Move step {} up", i + 1)
                                        disabled=i == 0
                                        on:click=move |_| swap(i, i.wrapping_sub(1))
                                    >
                                        <Ic n="up"/>
                                    </button>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Move step {} down", i + 1)
                                        disabled=i + 1 == n
                                        on:click=move |_| swap(i, i + 1)
                                    >
                                        <Ic n="down"/>
                                    </button>
                                    <button
                                        class="btn-ic"
                                        type="button"
                                        aria-label=format!("Remove step {}", i + 1)
                                        on:click=move |_| draft.update(|d| {
                                            d.actions.remove(i);
                                        })
                                    >
                                        <Ic n="x"/>
                                    </button>
                                </div>
                                {action_fields(draft, i, k)}
                            </div>
                        }
                    })
                    .collect_view()
            }}
            <button class="row add" type="button" on:click=move |_| open_pick(Pick::Action)>
                <Ic n="plus"/>
                <span class="rt">"Add action"</span>
            </button>
        </Group>
        <datalist id="playlist-names">
            {move || {
                playlist_names(st)
                    .into_iter()
                    .map(|n| view! { <option value=n></option> })
                    .collect_view()
            }}
        </datalist>
        {move || error.get().map(|e| view! { <p class="err-msg pad" role="alert">{e}</p> })}
        <div class="btns">
            <button class="btn ghost" type="button" on:click=dry_run>"Test now (dry run)"</button>
            <button class="btn" type="button" disabled=move || saving.get() on:click=save>
                "Save"
            </button>
        </div>
        <p class="muted pad">
            {if id == 0 {
                "This automation is created when you tap Save, and starts switched off."
            } else {
                "Changes are kept when you tap Save."
            }}
        </p>
        <button
            class="btn danger"
            type="button"
            on:click=move |_| {
                if id == 0 {
                    auto.draft.set(None);
                    go(Route::Section(Section::Automations));
                } else if confirm.get_untracked() {
                    conn.send_reply(
                        Command::RuleRemove { id },
                        move |r| match r {
                            Ok(_) => go(Route::Section(Section::Automations)),
                            Err(e) => st.tell(&e),
                        },
                    );
                } else {
                    confirm.set(true);
                }
            }
        >
            <Ic n="trash"/>
            {move || {
                if id == 0 {
                    "Discard"
                } else if confirm.get() {
                    "Tap again to delete"
                } else {
                    "Delete automation"
                }
            }}
        </button>
        <Sheet open=picking title=Signal::derive(move || pick_title().to_owned())>
            <ul class="actions">
                {move || {
                    options()
                        .into_iter()
                        .enumerate()
                        .map(|(k, (title, desc))| {
                            view! {
                                <li>
                                    <button class="act two" type="button" on:click=move |_| choose(k)>
                                        <span class="grow">{title}<small>{desc}</small></span>
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </Sheet>
        <Sheet open=dry title="Dry run">
            {move || match dry_res.get() {
                None => view! { <p class="muted" role="status">"Checking\u{2026}"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(r)) => dry_report(r).into_any(),
            }}
        </Sheet>
    }
}
