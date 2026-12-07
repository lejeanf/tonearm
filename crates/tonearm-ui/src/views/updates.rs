//! Settings > Updates: the running version, the release list with Install and Roll back, the
//! schedule (saved on the server, collapsed by default), and the progress sheet that follows
//! the server's job until the new version answers (or was rolled back).

use leptos::prelude::*;
use tonearm_proto::update::{Job, JobAction, Release, Stage, UpdateState, compare};
use tonearm_proto::{Command, setting};

use crate::ui::{Choice, Ic, Sheet, Toggle, store};
use crate::ws::Conn;

/// Check intervals as shown, and as saved (hours).
const EVERY: [&str; 4] = ["6 h", "12 h", "Daily", "Weekly"];

/// A switch bound to an `on`/`off` setting: follows the server, sends changes, and goes back
/// to the server's value when a change is refused.
pub(super) fn bound_switch(conn: Conn, key: &'static str) -> RwSignal<bool> {
    let on = RwSignal::new(false);
    let server = move || {
        conn.settings
            .with(|s| s.get(key).is_some_and(|v| v == "on"))
    };
    Effect::new(move |_| on.set(server()));
    Effect::new(move |_| {
        let want = on.get();
        if want != untrack(server) {
            let value = if want { "on" } else { "off" }.to_owned();
            conn.send(
                Command::SetSetting {
                    key: key.to_owned(),
                    value,
                },
                move |r| {
                    if let Err(e) = r {
                        store().say(&e);
                        on.try_set(untrack(server));
                    }
                },
            );
        }
    });
    on
}

/// The check interval, bound like [`bound_switch`].
fn bound_interval(conn: Conn) -> RwSignal<usize> {
    let server = move || {
        conn.settings.with(|s| {
            let v = s
                .get(setting::UPDATE_INTERVAL_H)
                .map_or("24", String::as_str);
            setting::UPDATE_INTERVALS
                .iter()
                .position(|h| *h == v)
                .unwrap_or(2)
        })
    };
    let i = RwSignal::new(2usize);
    Effect::new(move |_| i.set(server()));
    Effect::new(move |_| {
        let want = i.get();
        if want != untrack(server) {
            conn.send(
                Command::SetSetting {
                    key: setting::UPDATE_INTERVAL_H.to_owned(),
                    value: setting::UPDATE_INTERVALS[want].to_owned(),
                },
                move |r| {
                    if let Err(e) = r {
                        store().say(&e);
                        i.try_set(untrack(server));
                    }
                },
            );
        }
    });
    i
}

/// "Just now", "5 min ago", "3 h ago", "2 days ago".
fn ago(unix_s: u64) -> String {
    let now = (js_sys::Date::now() / 1000.0) as u64;
    let s = now.saturating_sub(unix_s);
    let (n, unit) = match s {
        0..60 => return "Just now".to_owned(),
        60..3600 => (s / 60, "min"),
        3600..86400 => (s / 3600, "h"),
        _ => (s / 86400, "days"),
    };
    format!("{n} {unit} ago")
}

/// `2026-12-06` as "6 Dec", with the year when it is not this one.
fn short_date(date: &str) -> String {
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let mut parts = date.split('-').map(str::parse::<u32>);
    let (Some(Ok(y)), Some(Ok(m @ 1..=12)), Some(Ok(d))) =
        (parts.next(), parts.next(), parts.next())
    else {
        return date.to_owned();
    };
    let month = MONTHS[m as usize - 1];
    if y == js_sys::Date::new_0().get_full_year() {
        format!("{d} {month}")
    } else {
        format!("{d} {month} {y}")
    }
}

#[component]
pub fn Updates() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let beta = RwSignal::new(false);
    // The version whose Install or Roll back was tapped once: a second tap starts it.
    let armed = RwSignal::new(None::<String>);
    let sheet = RwSignal::new(false);
    let state = move || conn.update.get().unwrap_or_default();
    let running = move || {
        conn.update.with(|u| {
            u.as_ref()
                .and_then(|u| u.job.as_ref())
                .is_some_and(|j| !j.stage.finished())
        })
    };
    // A job running when the page opens (another device started it, or automatic installs)
    // shows its progress.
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
            // The sheet follows the server's job from here.
            Ok(()) => {
                sheet.try_set(true);
            }
            Err(e) => store().say(&e),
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
                // Newest first: what is listed before the running version is newer.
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

/// The running version, whether a newer stable one is out, when that was checked, and Check now.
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
        let current = conn.server_version.get().unwrap_or_default();
        let newer = s
            .releases
            .iter()
            .find(|r| !r.prerelease)
            .filter(|r| compare(&r.version, &current).is_some_and(|o| o.is_gt()));
        let head = match newer {
            Some(r) => view! { <b>{format!("{} available", r.version)}</b> }.into_any(),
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
                store().say(&e);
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

/// The rarely changed settings, behind one row that says what they are set to.
fn schedule(conn: Conn) -> impl IntoView {
    let check = bound_switch(conn, setting::UPDATE_CHECK);
    let auto = bound_switch(conn, setting::UPDATE_AUTO_INSTALL);
    let every = bound_interval(conn);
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

/// One release on one line: version, tag, date (a native disclosure for the notes), then
/// Installed, Install or Roll back. After the first tap, what the second one will do.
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
    // First tap: "Tap again to ..."; second tap: go.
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
    let notes = if r.notes.is_empty() {
        "No release notes.".to_owned()
    } else {
        r.notes
    };
    view! {
        <li class="ver" class:cur=is_cur>
            <details>
                <summary>
                    <span class="vn">{r.version}</span>
                    {r.prerelease.then_some(view! { <span class="tag beta">"Beta"</span> })}
                    {is_latest.then_some(view! { <span class="tag">"Latest"</span> })}
                    <time datetime=r.date.clone()>{short_date(&r.date)}</time>
                </summary>
                <p class="vnotes">{notes}</p>
            </details>
            {action}
            {hint.map(|h| view! { <p class="vhint" role="status">{h}</p> })}
        </li>
    }
}

/// The steps shown while a job runs, with the stage that marks each one current.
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

/// Follows the server's job: its steps, then why it stopped and Close.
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
    let close = move |_| {
        open.set(false);
        // A new server version comes with a new interface: load it.
        let fresh = conn
            .server_version
            .get_untracked()
            .is_some_and(|v| v != env!("CARGO_PKG_VERSION"));
        if fresh && let Some(w) = web_sys::window() {
            let _ = w.location().reload();
        }
    };
    view! {
        <Sheet open=open title=title>
            {progress(job, close)}
        </Sheet>
    }
}

/// The steps of the job and, once it finished, why it stopped (if it failed or was rolled
/// back) and a Close button. A failed job shows no steps.
fn progress(
    job: Signal<Option<Job>>,
    close: impl Fn(leptos::ev::MouseEvent) + Clone + Send + Sync + 'static,
) -> impl IntoView {
    view! {
        <ol class="prog" role="status">
            {move || {
                // A failed job does not say where it stopped: no steps, only why.
                let Some(j) = job.get().filter(|j| j.stage != Stage::Failed) else {
                    return Vec::new();
                };
                // Steps before `at` are ticked; a rollback means the health check failed.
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
