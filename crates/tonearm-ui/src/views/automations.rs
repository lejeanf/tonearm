//! Settings > Devices and Automations: Shelly devices, and rules built from one trigger,
//! optional conditions and ordered actions. Preview only: nothing runs until M9.

use leptos::prelude::*;

use super::settings::Group;
use crate::preview::{
    self, ACTION_KINDS, Action, Automation, CONDITION_KINDS, Condition, Days, Device, Names,
    TEMPLATES, TRIGGER_KINDS, Trigger, fmt_w,
};
use crate::route::{Route, Section};
use crate::ui::{Ic, Saved, Sheet, Store, Switch, go, pulse, store};

/// The sentence for a draft, with the live device and playlist names.
fn sentence(st: Store, a: &Automation) -> String {
    let pl: Vec<(u32, String)> = st
        .playlists
        .with(|v| v.iter().map(|p| (p.id, p.name.clone())).collect());
    st.devices.with(|d| {
        preview::summary(
            a,
            &Names {
                devices: d,
                playlists: &pl,
            },
        )
    })
}

fn first_device(st: Store) -> u32 {
    st.devices.with(|d| d.first().map_or(0, |d| d.id))
}

fn first_playlist(st: Store) -> u32 {
    st.playlists.with(|p| p.first().map_or(0, |p| p.id))
}

// ---------------------------------------------------------------- devices

fn status_dot(online: bool) -> impl IntoView {
    view! {
        <i class="sd" class:on=online role="img" aria-label=if online { "Online" } else { "Offline" }></i>
    }
}

#[component]
pub fn Devices() -> impl IntoView {
    let st = store();
    let adding = RwSignal::new(false);
    view! {
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| adding.set(true)>
                <Ic n="plus"/>"Add device"
            </button>
        </div>
        {move || {
            let devs = st.devices.get();
            if devs.is_empty() {
                return view! { <p class="muted pad center">"No devices yet. Add a Shelly plug to read its power."</p> }
                    .into_any();
            }
            view! {
                <ul class="list">
                    {devs
                        .into_iter()
                        .map(|d| {
                            view! {
                                <li>
                                    <a class="row" href=Route::Device(d.id).href()>
                                        <span class="ico"><Ic n="plug"/></span>
                                        <span class="rt">
                                            {d.name.clone()}
                                            <small>{d.model.clone()} " · " {d.addr.clone()}</small>
                                        </span>
                                        {status_dot(d.online)}
                                        <span class="val">
                                            {if d.online { format!("{} W now", d.watts) } else { "Offline".to_owned() }}
                                        </span>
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

/// 0 choose, 1 found on the network, 2 address (and optional password), 3 tested and named.
#[component]
fn AddFlow(open: RwSignal<bool>) -> impl IntoView {
    let st = store();
    let stage = RwSignal::new(0u8);
    let addr = RwSignal::new(String::new());
    let pass = RwSignal::new(String::new());
    let name = RwSignal::new(String::new());
    let model = RwSignal::new("Shelly Plug S Gen3".to_owned());
    let back = move |to: u8| {
        view! {
            <button class="btn ghost" type="button" on:click=move |_| stage.set(to)>
                <Ic n="chevron-left"/>"Back"
            </button>
        }
    };
    move || {
        match stage.get() {
        0 => view! {
            <div class="actions">
                <button class="act" type="button" on:click=move |_| stage.set(1)>
                    <Ic n="search"/>"Find on network"
                </button>
                <button class="act" type="button" on:click=move |_| stage.set(2)>
                    <Ic n="link"/>"Enter address manually"
                </button>
            </div>
        }
            .into_any(),
        1 => view! {
            <p class="muted">"Found on your network:"</p>
            <ul class="actions">
                {preview::SAMPLE_FOUND
                    .iter()
                    .map(|&(m, a)| {
                        view! {
                            <li>
                                <button
                                    class="act"
                                    type="button"
                                    on:click=move |_| {
                                        model.set(m.to_owned());
                                        addr.set(a.to_owned());
                                        stage.set(2);
                                    }
                                >
                                    <Ic n="plug"/>
                                    {m} " · " {a}
                                </button>
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
            {back(0)}
        }
            .into_any(),
        2 => view! {
            <div class="stack">
                <label class="setrow col">
                    <span>"Address"</span>
                    <input
                        class="inp"
                        inputmode="url"
                        autocomplete="off"
                        placeholder="192.0.2.40"
                        prop:value=move || addr.get()
                        on:input=move |e| addr.set(event_target_value(&e))
                    />
                </label>
                <label class="setrow col">
                    <span>"Password (optional)"</span>
                    <input
                        class="inp"
                        type="password"
                        autocomplete="off"
                        prop:value=move || pass.get()
                        on:input=move |e| pass.set(event_target_value(&e))
                    />
                    <small class="muted">"Only if the device has authentication on."</small>
                </label>
                <button
                    class="btn"
                    type="button"
                    disabled=move || addr.with(|a| a.trim().is_empty())
                    on:click=move |_| stage.set(3)
                >
                    "Test connection"
                </button>
                {back(0)}
            </div>
        }
            .into_any(),
        _ => view! {
            <div class="stack">
                <p class="ok-msg" role="status">
                    <Ic n="check"/>
                    "Connected"
                </p>
                <div class="group">
                    <div class="setrow"><span class="grow">"Model"</span><span class="val">{move || model.get()}</span></div>
                    <div class="setrow"><span class="grow">"Firmware"</span><span class="val">"1.4.4"</span></div>
                    <div class="setrow"><span class="grow">"Power now"</span><span class="val">"3 W"</span></div>
                </div>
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
                    disabled=move || name.with(|n| n.trim().is_empty())
                    on:click=move |_| {
                        st.devices.update(|v| {
                            let id = v.iter().map(|d| d.id + 1).max().unwrap_or(0);
                            v.push(Device {
                                id,
                                model: model.get_untracked(),
                                name: name.get_untracked().trim().to_owned(),
                                addr: addr.get_untracked().trim().to_owned(),
                                watts: 3,
                                online: true,
                            });
                        });
                        open.set(false);
                        st.say("Device added");
                    }
                >
                    "Save"
                </button>
                {back(2)}
            </div>
        }
            .into_any(),
    }
    }
}

fn spark_points(vals: &[u32]) -> String {
    let max = f64::from(*vals.iter().max().unwrap_or(&1)).max(10.0);
    let step = 300.0 / (vals.len().max(2) - 1) as f64;
    vals.iter()
        .enumerate()
        .map(|(i, v)| {
            format!(
                "{:.1},{:.1}",
                i as f64 * step,
                56.0 - f64::from(*v) * 52.0 / max
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[component]
pub fn DevicePage(id: u32) -> impl IntoView {
    let st = store();
    let Some(d) = st.devices.with(|v| v.iter().find(|d| d.id == id).cloned()) else {
        return view! { <p class="muted pad">"Device not found."</p> }.into_any();
    };
    let name = RwSignal::new(d.name.clone());
    let saved = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let points = spark_points(&preview::sparkline(id, d.watts));
    view! {
        <section class="card" aria-labelledby="h-dev">
            <h2 id="h-dev">{d.name.clone()}</h2>
            <p class="bigw">{if d.online { format!("{} W now", d.watts) } else { "Offline".to_owned() }}</p>
            <svg class="spark" viewBox="0 0 300 60" role="img" aria-label="Power over the last minutes">
                <polyline points=points></polyline>
            </svg>
            <p class="muted">"Last 5 minutes (sample)"</p>
        </section>
        <Group title="Details">
            <div class="setrow"><span class="grow">"Model"</span><span class="val">{d.model.clone()}</span></div>
            <div class="setrow"><span class="grow">"Address"</span><span class="val">{d.addr.clone()}</span></div>
            <label class="setrow col">
                <span>"Name"<Saved on=saved/></span>
                <input
                    class="inp"
                    autocomplete="off"
                    aria-label="Device name"
                    prop:value=move || name.get()
                    on:input=move |e| name.set(event_target_value(&e))
                    on:change=move |_| {
                        let n = name.get_untracked().trim().to_owned();
                        let cur = st.devices.with_untracked(|v| v.iter().find(|x| x.id == id).map(|x| x.name.clone()));
                        if n.is_empty() {
                            name.set(cur.unwrap_or_default());
                        } else {
                            st.devices.update(|v| {
                                if let Some(x) = v.iter_mut().find(|x| x.id == id) {
                                    x.name = n;
                                }
                            });
                            pulse(saved);
                        }
                    }
                />
            </label>
        </Group>
        <button
            class="btn danger"
            type="button"
            on:click=move |_| {
                if confirm.get_untracked() {
                    st.devices.update(|v| v.retain(|x| x.id != id));
                    go(Route::Section(Section::Devices));
                } else {
                    confirm.set(true);
                }
            }
        >
            <Ic n="trash"/>
            {move || if confirm.get() { "Tap again to remove" } else { "Remove device" }}
        </button>
    }
    .into_any()
}

// ---------------------------------------------------------------- automation list

#[component]
pub fn Automations() -> impl IntoView {
    let st = store();
    let templates = RwSignal::new(false);
    view! {
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| templates.set(true)>
                <Ic n="plus"/>"New automation"
            </button>
        </div>
        {move || {
            let list = st.automations.get();
            if list.is_empty() {
                return view! { <p class="muted pad center">"No automations yet. Start from a template."</p> }.into_any();
            }
            list.into_iter()
                .map(|a| {
                    let id = a.id;
                    let on = RwSignal::new(a.enabled);
                    Effect::new(move |_| {
                        let v = on.get();
                        st.automations.update_untracked(|l| {
                            if let Some(x) = l.iter_mut().find(|x| x.id == id) {
                                x.enabled = v;
                            }
                        });
                    });
                    let text = sentence(st, &a);
                    view! {
                        <section class="card auto" aria-label=a.name.clone()>
                            <div class="auto-head">
                                <h2>{a.name.clone()}</h2>
                                <Switch on=on label=format!("Enable {}", a.name)/>
                            </div>
                            <p class="sentence">{text}</p>
                            <div class="auto-foot">
                                <span class="muted">{a.last_run.clone()}</span>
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
                                        let id = st.automations.with_untracked(|v| v.iter().map(|a| a.id + 1).max().unwrap_or(0));
                                        let a = preview::template(i, id, first_device(st), first_playlist(st));
                                        st.automations.update(|v| v.push(a));
                                        templates.set(false);
                                        go(Route::Automation(id));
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

fn device_options(st: Store) -> Vec<(String, String)> {
    st.devices.with(|v| {
        v.iter()
            .map(|d| (d.id.to_string(), d.name.clone()))
            .collect()
    })
}

fn id_of(s: &str) -> u32 {
    s.parse().unwrap_or(0)
}

fn trigger_fields(st: Store, draft: RwSignal<Automation>, kind: usize) -> AnyView {
    let tr = move |f: &dyn Fn(&mut Trigger)| draft.update(|d| f(&mut d.trigger));
    let dev = move || {
        draft.with(|d| match &d.trigger {
            Trigger::PowerAbove { device, .. } | Trigger::PowerBelow { device, .. } => *device,
            Trigger::SwitchOn(x) | Trigger::SwitchOff(x) => *x,
            _ => 0,
        })
    };
    let device_row = select_row(
        "Device",
        device_options(st),
        move || dev().to_string(),
        move |v| {
            let v = id_of(&v);
            tr(&|t| match t {
                Trigger::PowerAbove { device, .. } | Trigger::PowerBelow { device, .. } => {
                    *device = v
                }
                Trigger::SwitchOn(x) | Trigger::SwitchOff(x) => *x = v,
                _ => {}
            });
        },
    );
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
                    Trigger::PowerAbove { watts, .. } | Trigger::PowerBelow { watts, .. } => *watts = v.max(0) as u32,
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
                    Trigger::PowerAbove { secs, .. } | Trigger::PowerBelow { secs, .. } => *secs = v.max(0) as u32,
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

/// Shows the live reading, and samples the machine to suggest a threshold.
#[component]
fn Learn(draft: RwSignal<Automation>, #[prop(into)] dev: Signal<u32>) -> impl IntoView {
    let st = store();
    let sampled = RwSignal::new(false);
    // Sample result for the preview: a coffee machine heating up.
    const PEAK: u32 = 1350;
    let above = move || {
        matches!(
            draft.with(|d| d.trigger.clone()),
            Trigger::PowerAbove { .. }
        )
    };
    view! {
        <div class="learn">
            <p>
                {move || {
                    let id = dev.get();
                    st.devices
                        .with(|v| v.iter().find(|d| d.id == id).map(|d| format!("{} reads {} W now", d.name, d.watts)))
                        .unwrap_or_default()
                }}
            </p>
            {move || {
                above()
                    .then(|| {
                        if sampled.get() {
                            let s = preview::suggest_threshold(PEAK);
                            view! {
                                <p>
                                    "Sampled peak: " {fmt_w(PEAK)} " W. Suggested threshold: " {fmt_w(s)} " W."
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
                            }
                                .into_any()
                        } else {
                            view! {
                                <p class="muted">"Not sure what number to use? Let Tonearm measure it."</p>
                                <button class="btn ghost sm" type="button" on:click=move |_| sampled.set(true)>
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

fn condition_fields(draft: RwSignal<Automation>, i: usize, kind: usize) -> AnyView {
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
            move || read(&|c| if let Condition::Days(d) = c { days_index(*d) } else { String::new() }),
            move |v| cond(&|c| if let Condition::Days(d) = c { *d = days_of(&v) }),
        )
        .into_any(),
        _ => ().into_any(),
    }
}

fn action_fields(st: Store, draft: RwSignal<Automation>, i: usize, kind: usize) -> AnyView {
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
                    if let Action::MonitorVolume(v) = a {
                        *v
                    } else {
                        0
                    }
                })
            },
            move |v| {
                act(&|a| {
                    if let Action::MonitorVolume(x) = a {
                        *x = v.clamp(-60, 0)
                    }
                })
            },
        )
        .into_any(),
        5 => {
            let opts = st.playlists.with(|v| {
                v.iter()
                    .map(|p| (p.id.to_string(), p.name.clone()))
                    .collect()
            });
            let shuffle = move || {
                draft.with(|d| {
                    matches!(
                        d.actions.get(i),
                        Some(Action::PlayPlaylist { shuffle: true, .. })
                    )
                })
            };
            view! {
                {select_row(
                    "Playlist",
                    opts,
                    move || num(&|a| if let Action::PlayPlaylist { id, .. } = a { *id as i32 } else { 0 }).to_string(),
                    move |v| act(&|a| if let Action::PlayPlaylist { id, .. } = a { *id = id_of(&v) }),
                )}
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
            let chosen = draft.with_untracked(|d| match d.actions.get(i) {
                Some(Action::PlayRadio(s)) => s.clone(),
                _ => String::new(),
            });
            let mut opts: Vec<(String, String)> = expect_context::<crate::ws::Conn>()
                .radios
                .with_untracked(|v| {
                    v.iter()
                        .flatten()
                        .map(|s| (s.station.name.clone(), s.station.name.clone()))
                        .collect()
                });
            if !opts.iter().any(|(v, _)| *v == chosen) {
                opts.insert(0, (chosen, "Choose a favourite".to_owned()));
            }
            select_row(
                "Station",
                opts,
                move || {
                    draft.with(|d| match d.actions.get(i) {
                        Some(Action::PlayRadio(s)) => s.clone(),
                        _ => String::new(),
                    })
                },
                move |v| {
                    act(&|a| {
                        if let Action::PlayRadio(s) = a {
                            *s = v.clone()
                        }
                    })
                },
            )
            .into_any()
        }
        9 => num_row(
            "Minutes",
            move || {
                num(&|a| {
                    if let Action::FadeOut(m) = a {
                        *m as i32
                    } else {
                        0
                    }
                })
            },
            move |v| {
                act(&|a| {
                    if let Action::FadeOut(m) = a {
                        *m = v.clamp(1, 120) as u32
                    }
                })
            },
        )
        .into_any(),
        10 => num_row(
            "Seconds",
            move || {
                num(&|a| {
                    if let Action::Wait(s) = a {
                        *s as i32
                    } else {
                        0
                    }
                })
            },
            move |v| {
                act(&|a| {
                    if let Action::Wait(s) = a {
                        *s = v.clamp(1, 3600) as u32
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
    let st = store();
    let Some(orig) = st
        .automations
        .with(|v| v.iter().find(|a| a.id == id).cloned())
    else {
        return view! { <p class="muted pad">"Automation not found."</p> }.into_any();
    };
    let draft = RwSignal::new(orig);
    let t_kind = Memo::new(move |_| draft.with(|d| d.trigger.kind()));
    let c_kinds = Memo::new(move |_| {
        draft.with(|d| d.conditions.iter().map(Condition::kind).collect::<Vec<_>>())
    });
    let a_kinds =
        Memo::new(move |_| draft.with(|d| d.actions.iter().map(Action::kind).collect::<Vec<_>>()));
    let picking = RwSignal::new(false);
    let which = RwSignal::new(Pick::Trigger);
    let dry = RwSignal::new(false);
    let confirm = RwSignal::new(false);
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
            Pick::Trigger => draft.update(|d| d.trigger = Trigger::new(k, first_device(st))),
            Pick::Condition => draft.update(|d| d.conditions.push(Condition::new(k))),
            Pick::Action => draft.update(|d| d.actions.push(Action::new(k, first_playlist(st)))),
        }
        picking.set(false);
    };
    let open_pick = move |p: Pick| {
        which.set(p);
        picking.set(true);
    };
    view! {
        <section class="card summary" aria-labelledby="h-sum">
            <h2 id="h-sum">"In plain English"</h2>
            <p class="sentence">{move || draft.with(|d| sentence(st, d))}</p>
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
            {move || trigger_fields(st, draft, t_kind.get())}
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
                                {action_fields(st, draft, i, k)}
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
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| dry.set(true)>"Test now (dry run)"</button>
            <button
                class="btn"
                type="button"
                on:click=move |_| {
                    let d = draft.get_untracked();
                    st.automations.update(|v| {
                        if let Some(x) = v.iter_mut().find(|x| x.id == id) {
                            *x = d;
                        }
                    });
                    st.say("Saved");
                    go(Route::Section(Section::Automations));
                }
            >
                "Save"
            </button>
        </div>
        <p class="muted pad">"Changes are kept when you tap Save."</p>
        <button
            class="btn danger"
            type="button"
            on:click=move |_| {
                if confirm.get_untracked() {
                    st.automations.update(|v| v.retain(|x| x.id != id));
                    go(Route::Section(Section::Automations));
                } else {
                    confirm.set(true);
                }
            }
        >
            <Ic n="trash"/>
            {move || if confirm.get() { "Tap again to delete" } else { "Delete automation" }}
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
            {move || {
                let d = draft.get_untracked();
                let pl: Vec<(u32, String)> = st.playlists.with(|v| v.iter().map(|p| (p.id, p.name.clone())).collect());
                let steps: Vec<String> = st.devices.with(|devs| {
                    let n = Names { devices: devs, playlists: &pl };
                    d.actions.iter().map(|a| preview::action_text(a, &n)).collect()
                });
                view! {
                    <p>{if d.conditions.is_empty() { "No conditions." } else { "All conditions are met (sample)." }}</p>
                    <ol class="steps-list">{steps.into_iter().map(|s| view! { <li>{s}</li> }).collect_view()}</ol>
                    <p class="muted">"Dry run: nothing was changed."</p>
                }
            }}
        </Sheet>
    }
    .into_any()
}
