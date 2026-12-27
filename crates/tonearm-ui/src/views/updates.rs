use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::update::{Job, JobAction, Release, Stage, UpdateState, compare};
use tonearm_proto::{Command, setting};

use super::release_notes::release_notes;
use crate::dates::{MONTHS_SHORT, ago};
use crate::http;
use crate::ui::{Choice, Ic, LOADING, Sheet, Toggle, echoed, store};
use crate::ws::Conn;

const EVERY: [&str; 4] = ["6 h", "12 h", "Daily", "Weekly"];

pub(super) fn bound_switch(conn: Conn, key: &'static str) -> RwSignal<bool> {
    let server = Memo::new(move |_| {
        conn.settings
            .with(|s| s.get(key).is_some_and(|v| v == "on"))
    });
    echoed(server, move |on, done| {
        let value = if on { "on" } else { "off" }.to_owned();
        conn.send(
            Command::SetSetting {
                key: key.to_owned(),
                value,
            },
            done,
        );
    })
}

pub(super) fn bound_choice(
    conn: Conn,
    key: &'static str,
    values: &'static [&'static str],
    default: usize,
) -> RwSignal<usize> {
    let server = Memo::new(move |_| {
        conn.settings.with(|s| {
            s.get(key)
                .and_then(|v| values.iter().position(|x| x == v))
                .unwrap_or(default)
        })
    });
    echoed(server, move |i, done| {
        conn.send(
            Command::SetSetting {
                key: key.to_owned(),
                value: values[i].to_owned(),
            },
            done,
        );
    })
}

fn short_date(date: &str) -> String {
    let mut parts = date.split('-').map(str::parse::<u32>);
    let (Some(Ok(y)), Some(Ok(m @ 1..=12)), Some(Ok(d))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return date.to_owned();
    };
    let month = MONTHS_SHORT[m as usize - 1];
    if y == js_sys::Date::new_0().get_full_year() {
        format!("{d} {month}")
    } else {
        format!("{d} {month} {y}")
    }
}

fn newer_stable(conn: Conn) -> Option<String> {
    let current = conn.server_version.get().unwrap_or_default();
    conn.update.with(|u| {
        u.as_ref()?
            .releases
            .iter()
            .find(|r| !r.prerelease)
            .filter(|r| compare(&r.version, &current).is_some_and(|o| o.is_gt()))
            .map(|r| r.version.clone())
    })
}

#[derive(Clone, Copy)]
struct Notes {
    open: RwSignal<Vec<String>>,
    got: RwSignal<Vec<(String, Result<String, String>)>>,
}

impl Notes {
    fn new(conn: Conn) -> Self {
        let notes = Self {
            open: RwSignal::default(),
            got: RwSignal::default(),
        };
        let offered = Memo::new(move |_| newer_stable(conn));
        Effect::new(move |_| {
            if let Some(version) = offered.get() {
                notes.open.update(|o| o.push(version));
            }
        });
        let checked =
            Memo::new(move |_| conn.update.with(|u| u.as_ref().and_then(|u| u.checked_at)));
        Effect::new(move |before: Option<Option<u64>>| {
            let at = checked.get();
            let again = before.is_some_and(|b| b != at);
            for version in notes.open.get() {
                let here = notes
                    .got
                    .with_untracked(|g| g.iter().any(|(v, r)| *v == version && r.is_ok()));
                if again || !here {
                    notes.fetch(version);
                }
            }
            at
        });
        notes
    }

    fn fetch(self, version: String) {
        spawn_local(async move {
            let url = format!("/api/updates/notes/{}", http::seg(&version));
            let answer = http::get::<String>(&url).await.map_err(String::from);
            self.got.try_update(|g| {
                g.retain(|(v, _)| *v != version);
                g.push((version, answer));
            });
        });
    }

    fn toggle(self, version: &str) {
        self.open.update(|o| {
            let before = o.len();
            o.retain(|v| v != version);
            if o.len() == before {
                o.push(version.to_owned());
            }
        });
    }

    fn view(self, version: String) -> impl IntoView {
        let of = version.clone();
        let got = Memo::new(move |_| {
            self.got
                .with(|g| g.iter().find(|(v, _)| *v == of).map(|(_, r)| r.clone()))
        });
        move || match got.get() {
            None => view! { <p role="status">{LOADING}</p> }.into_any(),
            Some(Ok(text)) => release_notes(&text),
            Some(Err(why)) => {
                let version = version.clone();
                view! {
                    <p role="alert">{why}</p>
                    <button class="btn" type="button" on:click=move |_| self.fetch(version.clone())>
                        "Try again"
                    </button>
                }
                .into_any()
            }
        }
    }
}

#[component]
pub fn Updates() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let beta = RwSignal::new(false);
    let armed = RwSignal::new(None::<String>);
    let sheet = RwSignal::new(false);
    let notes = Notes::new(conn);
    let state = move || conn.update.get().unwrap_or_default();
    let running = move || {
        conn.update.with(|u| {
            u.as_ref()
                .and_then(|u| u.job.as_ref())
                .is_some_and(|j| !j.stage.finished())
        })
    };
    Effect::new(move |_| {
        if running() && !sheet.get_untracked() {
            sheet.set(true);
        }
    });
    let start = move |version: String, rollback: bool| {
        armed.set(None);
        let cmd = if rollback {
            Command::UpdateRollback
        } else {
            Command::UpdateInstall { version }
        };
        conn.send(cmd, move |r| match r {
            Ok(()) => {
                sheet.try_set(true);
            }
            Err(e) => store().tell(&e),
        });
    };
    view! {
        {installed_card(conn)}
        {move || {
            conn.update.with(|u| match u {
                Some(u) if !u.helper => Some(view! {
                    <p class="note">
                        "The installer helper is not set up on this server, so updates cannot be installed from here yet. Re-run the installer to add it."
                    </p>
                }),
                _ => None,
            })
        }}
        <div class="ghbar">
            <h2 class="gh">"Versions"</h2>
            <button
                class="betas"
                type="button"
                aria-pressed=move || if beta.get() { "true" } else { "false" }
                on:click=move |_| beta.update(|b| *b = !*b)
            >
                {move || beta.get().then(|| view! { <Ic n="check"/> })}
                "Betas"
            </button>
        </div>
        <ul class="list vers" class:busy=move || state().checking>
            {move || {
                let s = state();
                let current = conn.server_version.get().unwrap_or_default();
                let at = s.releases.iter().position(|r| r.version == current).unwrap_or(usize::MAX);
                let latest = s.releases.iter().find(|r| !r.prerelease).map(|r| r.version.clone());
                let busy = s.job.as_ref().is_some_and(|j| !j.stage.finished());
                armed.track();
                let rows: Vec<_> = s
                    .releases
                    .iter()
                    .enumerate()
                    .filter(|(_, r)| beta.get() || !r.prerelease || r.version == current)
                    .map(|(n, r)| (n < at, r.clone()))
                    .collect();
                if rows.is_empty() {
                    return view! { <li class="ver muted">"No releases yet"</li> }.into_any();
                }
                rows.into_iter()
                    .map(|(newer, r)| {
                        version_row(
                            r,
                            newer,
                            &current,
                            latest.as_deref(),
                            s.previous.as_deref(),
                            busy || !s.helper,
                            armed,
                            notes,
                            start,
                        )
                    })
                    .collect_view()
                    .into_any()
            }}
        </ul>
        {schedule(conn)}
        {update_sheet(conn, sheet)}
    }
}

fn installed_card(conn: Conn) -> impl IntoView {
    let state = move || conn.update.get().unwrap_or_default();
    let name = move || match conn.server_version.get().as_deref() {
        Some("0.0.0") => "Development build".to_owned(),
        Some(v) => format!("Tonearm {v}"),
        None => "Tonearm".to_owned(),
    };
    let status = move || {
        let s = state();
        if s.checking {
            return view! { "Checking\u{2026}" }.into_any();
        }
        if let Some(e) = s.error {
            return view! { <span class="bad">{e}</span> }.into_any();
        }
        let Some(at) = s.checked_at else {
            return view! { "Not checked yet" }.into_any();
        };
        let head = match newer_stable(conn) {
            Some(v) => view! { <b>{format!("{v} available")}</b> }.into_any(),
            None => view! { <span class="good">"Up to date"</span> }.into_any(),
        };
        let when = ago(at);
        let when = if when == "Just now" {
            "just now".to_owned()
        } else {
            when
        };
        view! { {head} {format!(" \u{b7} checked {when}")} }.into_any()
    };
    let check_now = move |_| {
        conn.send(Command::UpdateCheck, |r| {
            if let Err(e) = r {
                store().tell(&e);
            }
        })
    };
    view! {
        <section class="upd" aria-label="Installed version">
            <div class="grow">
                <h2>{name}</h2>
                <p role="status">{status}</p>
            </div>
            <button
                type="button"
                aria-label="Check now"
                title="Check now"
                disabled=move || state().checking
                on:click=check_now
            >
                <span class="ic-wrap" class:spin=move || state().checking><Ic n="refresh"/></span>
            </button>
        </section>
    }
}

fn schedule(conn: Conn) -> impl IntoView {
    let check = bound_switch(conn, setting::UPDATE_CHECK);
    let auto = bound_switch(conn, setting::UPDATE_AUTO_INSTALL);
    let every = bound_choice(
        conn,
        setting::UPDATE_INTERVAL_H,
        &setting::UPDATE_INTERVALS,
        2,
    );
    let open = RwSignal::new(false);
    let summary = move || {
        if !check.get() {
            return "Checks off".to_owned();
        }
        let often = ["Every 6 h", "Every 12 h", "Daily", "Weekly"][every.get()];
        let how = if auto.get() { "auto" } else { "manual" };
        format!("{often} \u{b7} {how} install")
    };
    view! {
        <button
            class="disclose"
            type="button"
            aria-expanded=move || if open.get() { "true" } else { "false" }
            aria-controls="upd-settings"
            on:click=move |_| open.update(|v| *v = !*v)
        >
            <span class="grow">"Update settings"</span>
            <small>{summary}</small>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <div id="upd-settings" class="group" hidden=move || !open.get()>
            <Toggle label="Check for updates automatically" on=check/>
            {move || check.get().then(|| view! { <Choice label="Check every" options=&EVERY value=every/> })}
            <Toggle
                label="Install updates automatically"
                on=auto
                hint="Only stable releases are installed automatically"
                disabled=Signal::derive(move || !check.get())
            />
        </div>
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one row of the list, built in one place"
)]
fn version_row<F: Fn(String, bool) + Copy + 'static>(
    r: Release,
    newer: bool,
    current: &str,
    latest: Option<&str>,
    previous: Option<&str>,
    disabled: bool,
    armed: RwSignal<Option<String>>,
    notes: Notes,
    start: F,
) -> impl IntoView + use<F> {
    let is_cur = r.version == current;
    let rollback = previous == Some(r.version.as_str());
    let is_latest = latest == Some(r.version.as_str());
    let status = if is_cur {
        Some("Installed")
    } else if !r.installable && !rollback {
        Some("Unsigned")
    } else {
        None
    };
    let is_armed = armed.get_untracked().as_deref() == Some(r.version.as_str());
    let (verb, label) = match status {
        Some(text) => ("", text),
        None if is_armed && rollback => ("Tap again to roll back to ", "Tap again"),
        None if is_armed => ("Tap again to install ", "Tap again"),
        None if rollback => ("Roll back to ", "Roll back"),
        None => ("Install ", "Install"),
    };
    let class = match status {
        Some(_) => "vcur",
        None if is_armed || (newer && is_latest) => "vbtn fill",
        None if newer || rollback => "vbtn tint",
        None => "vbtn quiet",
    };
    let hint = (is_armed && status.is_none()).then(|| {
        format!("Restarts Tonearm, so music pauses for a few seconds. If it does not start, {current} comes back.")
    });
    let version = r.version.clone();
    let action = view! {
        <button
            class=class
            type="button"
            disabled=disabled || status.is_some()
            aria-label=format!("{verb}{}", r.version)
            on:click=move |_| {
                if is_armed {
                    start(version.clone(), rollback);
                } else {
                    armed.set(Some(version.clone()));
                }
            }
        >
            {label}
        </button>
    };
    let id = format!("notes-{}", r.version);
    let toggled = r.version.clone();
    let shown = r.version.clone();
    let open = Memo::new(move |_| notes.open.with(|o| o.contains(&shown)));
    let of = r.version.clone();
    view! {
        <li class="ver" class:cur=is_cur>
            <button
                class="vsum"
                type="button"
                aria-expanded=move || if open.get() { "true" } else { "false" }
                aria-controls=id.clone()
                on:click=move |_| notes.toggle(&toggled)
            >
                <span class="chev"><Ic n="chevron-right"/></span>
                <span class="vn">{r.version}</span>
                {r.prerelease.then_some(view! { <span class="tag beta">"Beta"</span> })}
                {is_latest.then_some(view! { <span class="tag">"Latest"</span> })}
                <time datetime=r.date.clone()>{short_date(&r.date)}</time>
            </button>
            {action}
            {hint.map(|h| view! { <p class="vhint" role="status">{h}</p> })}
            <div class="vnotes" id=id hidden=move || !open.get()>
                {move || open.get().then(|| notes.view(of.clone()))}
            </div>
        </li>
    }
}

const STEPS: [(Stage, &str); 6] = [
    (Stage::Downloading, "Downloading"),
    (Stage::Verifying, "Verifying signature"),
    (Stage::Installing, "Installing"),
    (Stage::Restarting, "Restarting"),
    (Stage::HealthCheck, "Checking the new version"),
    (Stage::Done, "Done"),
];

fn step_index(stage: Stage) -> usize {
    match stage {
        Stage::Downloading => 0,
        Stage::Verifying => 1,
        Stage::Waiting | Stage::Installing => 2,
        Stage::Restarting => 3,
        Stage::HealthCheck => 4,
        Stage::Done | Stage::RolledBack | Stage::Failed => 5,
    }
}

fn update_sheet(conn: Conn, open: RwSignal<bool>) -> impl IntoView {
    let job = Signal::derive(move || {
        conn.update
            .with(|u| u.as_ref().and_then(|u: &UpdateState| u.job.clone()))
    });
    let title = Signal::derive(move || {
        job.get().map_or_else(String::new, |j| {
            let verb = if j.action == JobAction::Rollback {
                "Roll back to"
            } else {
                "Install"
            };
            format!("{verb} {}", j.version)
        })
    });
    let close = move |_| open.set(false);
    view! {
        <Sheet open=open title=title>
            {progress(job, close)}
        </Sheet>
    }
}

fn progress(
    job: Signal<Option<Job>>,
    close: impl Fn(leptos::ev::MouseEvent) + Clone + Send + Sync + 'static,
) -> impl IntoView {
    view! {
        <ol class="prog" role="status">
            {move || {
                let Some(j) = job.get().filter(|j| j.stage != Stage::Failed) else {
                    return Vec::new();
                };
                let (at, failed) = match j.stage {
                    Stage::Done => (STEPS.len(), None),
                    Stage::RolledBack => {
                        let check = step_index(Stage::HealthCheck);
                        (check, Some(check))
                    }
                    stage => (step_index(stage), None),
                };
                STEPS
                    .iter()
                    .enumerate()
                    .filter(|(_, (s, _))| j.action == JobAction::Install || !matches!(s, Stage::Downloading | Stage::Verifying))
                    .map(|(n, (_, label))| {
                        let text = if n == 0 && at == 0 && j.total > 0 {
                            format!("{label} {}%", j.done * 100 / j.total)
                        } else if n == 2 && j.stage == Stage::Waiting {
                            "Waiting for the installer".to_owned()
                        } else {
                            (*label).to_owned()
                        };
                        let class = if n < at {
                            "done"
                        } else if failed == Some(n) {
                            "fail"
                        } else if n > at {
                            "muted"
                        } else {
                            ""
                        };
                        view! { <li class=class>{text}</li> }
                    })
                    .collect::<Vec<_>>()
            }}
        </ol>
        {move || {
            let j = job.get().filter(|j| j.stage.finished())?;
            let warn = match j.stage {
                Stage::RolledBack => "Rolled back. ",
                Stage::Failed => "Not installed. ",
                _ => "",
            };
            let why = (!warn.is_empty()).then(|| {
                let text = format!("{warn}{}", j.message.unwrap_or_default());
                view! { <p class="warn" role="alert">{text}</p> }
            });
            let close = close.clone();
            Some(view! {
                {why}
                <button class="btn" type="button" on:click=close>"Close"</button>
            })
        }}
    }
}
