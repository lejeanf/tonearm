//! Settings > Updates: the schedule (saved on the server), the release list with Install and
//! Roll back, and the progress sheet that follows the server's job until the new version
//! answers (or was rolled back).

use std::cmp::Ordering;

use leptos::either::Either;
use leptos::prelude::*;
use tonearm_proto::update::{Job, JobAction, Release, Stage, UpdateState, compare};
use tonearm_proto::{Command, setting};

use super::settings::Group;
use crate::ui::{Choice, Ic, Info, Sheet, Toggle, store};
use crate::ws::Conn;

/// Check intervals as shown, and as saved (hours).
const EVERY: [&str; 4] = ["6 h", "12 h", "Daily", "Weekly"];

/// A switch bound to an `on`/`off` setting: follows the server, sends changes, and goes back
/// to the server's value when a change is refused.
fn bound_switch(conn: Conn, key: &'static str) -> RwSignal<bool> {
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
    match now.saturating_sub(unix_s) {
        0..60 => "Just now".to_owned(),
        s @ 60..3600 => format!("{} min ago", s / 60),
        s @ 3600..86400 => format!("{} h ago", s / 3600),
        s => format!("{} days ago", s / 86400),
    }
}

fn shown_version(v: &str) -> String {
    if v == "0.0.0" {
        "Development build".to_owned()
    } else {
        v.to_owned()
    }
}

/// What the user is about to do from the confirmation sheet.
#[derive(Clone, PartialEq)]
struct Target {
    version: String,
    rollback: bool,
    older: bool,
}

#[component]
pub fn Updates() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let check = bound_switch(conn, setting::UPDATE_CHECK);
    let auto = bound_switch(conn, setting::UPDATE_AUTO_INSTALL);
    let every = bound_interval(conn);
    let beta = RwSignal::new(false);
    let target = RwSignal::new(None::<Target>);
    let sheet = RwSignal::new(false);
    let state = move || conn.update.get().unwrap_or_default();
    let installed = Signal::derive(move || {
        conn.server_version
            .get()
            .map(|v| shown_version(&v))
            .unwrap_or_else(|| "\u{2014}".to_owned())
    });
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
            target.set(None);
            sheet.set(true);
        }
    });
    let check_now = move |_| {
        conn.send(Command::UpdateCheck, |r| {
            if let Err(e) = r {
                store().say(&e);
            }
        })
    };
    view! {
        <Group title="Updates">
            <Info label="Installed" value=installed/>
            <Toggle label="Check for updates automatically" on=check/>
            {move || check.get().then(|| view! { <Choice label="Check every" options=&EVERY value=every/> })}
            <Toggle
                label="Install updates automatically"
                on=auto
                hint="Only stable releases are installed automatically"
                disabled=Signal::derive(move || !check.get())
            />
            <Toggle label="Show beta versions" on=beta quiet=true/>
        </Group>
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
        </div>
        <ul class="list vers" class:busy=move || state().checking aria-busy=move || state().checking.to_string()>
            <li class="vbar">
                <span class="grow">
                    "Last checked"
                    <small role="status">
                        {move || {
                            let s = state();
                            if s.checking {
                                "Checking\u{2026}".to_owned()
                            } else if let Some(e) = s.error {
                                e
                            } else {
                                s.checked_at.map_or_else(|| "Never".to_owned(), ago)
                            }
                        }}
                    </small>
                </span>
                <button class="vbtn tint" type="button" disabled=move || state().checking on:click=check_now>
                    <span class="ic-wrap" class:spin=move || state().checking><Ic n="refresh"/></span>
                    "Check now"
                </button>
            </li>
            {move || {
                let s = state();
                let current = conn.server_version.get().unwrap_or_default();
                let latest = s.releases.iter().find(|r| !r.prerelease).map(|r| r.version.clone());
                let busy = s.job.as_ref().is_some_and(|j| !j.stage.finished());
                let rows: Vec<_> = s
                    .releases
                    .iter()
                    .filter(|r| beta.get() || !r.prerelease || r.version == current)
                    .cloned()
                    .collect();
                if rows.is_empty() {
                    let text = if s.checked_at.is_some() { "No releases yet" } else { "Not checked yet" };
                    return view! { <li class="vbar muted">{text}</li> }.into_any();
                }
                rows.into_iter()
                    .map(|r| {
                        version_row(
                            r,
                            &current,
                            latest.as_deref(),
                            s.previous.as_deref(),
                            busy || !s.helper,
                            target,
                            sheet,
                        )
                    })
                    .collect_view()
                    .into_any()
            }}
        </ul>
        <UpdateSheet open=sheet target=target/>
    }
}

/// One release: version, tags, date, notes (a native disclosure); Installed, Install or
/// Roll back.
fn version_row(
    r: Release,
    current: &str,
    latest: Option<&str>,
    previous: Option<&str>,
    disabled: bool,
    target: RwSignal<Option<Target>>,
    sheet: RwSignal<bool>,
) -> impl IntoView + use<> {
    let is_cur = r.version == current;
    let newer = compare(&r.version, current) == Some(Ordering::Greater);
    let rollback = previous == Some(r.version.as_str());
    let tag = if latest == Some(r.version.as_str()) {
        "Latest"
    } else if rollback {
        "Previous"
    } else {
        ""
    };
    let status = if is_cur {
        Some("Installed")
    } else if !r.installable && !rollback {
        Some("Unsigned")
    } else {
        None
    };
    let (verb, label) = match status {
        Some(text) => ("", text),
        None if rollback => ("Roll back to ", "Roll back"),
        None => ("Install ", "Install"),
    };
    let class = match status {
        Some(_) => "vcur",
        None if newer => "vbtn fill",
        None => "vbtn tint",
    };
    let version = r.version.clone();
    let action = view! {
        <button
            class=class
            type="button"
            disabled=disabled || status.is_some()
            aria-label=format!("{verb}{}", r.version)
            on:click=move |_| {
                target.set(Some(Target { version: version.clone(), rollback, older: !newer }));
                sheet.set(true);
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
        <li class="ver" class:cur=is_cur class:new=newer>
            <div class="vline">
                <details class="vrow">
                    <summary>
                        <span class="vn">{r.version}</span>
                        {r.prerelease.then_some(view! { <span class="tag beta">"Beta"</span> })}
                        {(!tag.is_empty()).then_some(view! { <span class="tag">{tag}</span> })}
                        <small>{r.date}</small>
                    </summary>
                    <p class="vnotes">{notes}</p>
                </details>
                {action}
            </div>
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

/// Confirm, then follow the server's job.
#[component]
fn UpdateSheet(open: RwSignal<bool>, target: RwSignal<Option<Target>>) -> impl IntoView {
    let conn = expect_context::<Conn>();
    // The job this sheet follows once the server confirmed it started.
    let job = Signal::derive(move || {
        conn.update
            .with(|u| u.as_ref().and_then(|u: &UpdateState| u.job.clone()))
    });
    let title = Signal::derive(move || match (target.get(), job.get()) {
        (Some(t), _) if t.rollback => format!("Roll back to {}", t.version),
        (Some(t), _) => format!("Install {}", t.version),
        (None, Some(j)) if j.action == JobAction::Rollback => format!("Roll back to {}", j.version),
        (None, Some(j)) => format!("Install {}", j.version),
        (None, None) => "Update".to_owned(),
    });
    let go = move |_| {
        let Some(t) = target.get_untracked() else {
            return;
        };
        let cmd = if t.rollback {
            Command::UpdateRollback
        } else {
            Command::UpdateInstall { version: t.version }
        };
        conn.send(cmd, move |r| match r {
            // From now on the sheet shows the server's job.
            Ok(()) => {
                target.try_set(None);
            }
            Err(e) => {
                store().say(&e);
                open.try_set(false);
            }
        });
    };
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
            {move || match target.get() {
                Some(t) => {
                    let verb = if t.rollback { "Roll back to" } else { "Install" };
                    let older = if t.older && !t.rollback { " It is older than the installed version." } else { "" };
                    Either::Left(view! {
                        <div class="stack">
                            <p>
                                {format!("{verb} {}?{older} ", t.version)}
                                "Tonearm restarts and playback pauses for a few seconds. If the new version does not start correctly, the previous one comes back by itself."
                            </p>
                            <button class="btn" type="button" on:click=go>{format!("{verb} {} now", t.version)}</button>
                            <button class="btn ghost" type="button" on:click=move |_| open.set(false)>"Cancel"</button>
                        </div>
                    })
                }
                None => Either::Right(progress(job)),
            }}
            {move || {
                (target.get().is_none() && job.get().is_some_and(|j| j.stage.finished()))
                    .then(|| view! { <button class="btn" type="button" on:click=close>"Close"</button> })
            }}
        </Sheet>
    }
}

/// The steps of the job and, when it failed or was rolled back, why.
fn progress(job: Signal<Option<Job>>) -> impl IntoView {
    view! {
        <ol class="prog" role="status">
            {move || {
                let Some(j) = job.get() else { return Vec::new() };
                let at = step_index(j.stage);
                let ok = j.stage == Stage::Done;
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
                        let (done, muted) = (n < at || ok, n > at);
                        view! { <li class:done=done class:muted=muted>{text}</li> }
                    })
                    .collect::<Vec<_>>()
            }}
        </ol>
        {move || {
            let j = job.get()?;
            let warn = match j.stage {
                Stage::RolledBack => "Rolled back. ",
                Stage::Failed => "Not installed. ",
                _ => return None,
            };
            Some(view! { <p class="warn" role="alert">{warn}{j.message.unwrap_or_default()}</p> })
        }}
    }
}
