use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use tonearm_proto::JobOf;
use tonearm_proto::tidy::{BatchInfo, Blocked, Work, WorkStatus, grouped};

use super::job_card::JobCard;
use super::tidy_albums::{Albums, Artists};
use super::tidy_changes::Changes;
use super::tidy_fix::FixAll;
use super::tidy_names::Names;
use crate::http;
use crate::route::Route;
use crate::ui::{Sheet, store};
use crate::ws::Conn;

pub(super) const POLL: Duration = Duration::from_millis(1500);

#[derive(Clone)]
pub(super) struct Ask {
    pub text: String,
    pub button: &'static str,
    pub url: String,
    pub body: Option<Value>,
}

#[derive(Clone, Copy)]
pub(super) struct Writes {
    pub work: RwSignal<Option<Work>>,
    pub ask: RwSignal<Option<Ask>>,
    pub status: Memo<WorkStatus>,
    pub asked: RwSignal<bool>,
    pub poll: RwSignal<u32>,
    pub rev: RwSignal<u32>,
    pub fix: RwSignal<Option<String>>,
    pub names: RwSignal<Option<String>>,
    pub walking: RwSignal<bool>,
}

impl Writes {
    pub fn open(self) -> bool {
        self.work.with(|w| w.as_ref().is_some_and(|w| w.writable))
            && !self.status.with(|s| s.running)
    }

    pub fn button(self, class: &'static str, text: String, ask: Ask) -> impl IntoView {
        view! {
            <button
                class=class
                type="button"
                disabled=move || !self.open()
                on:click=move |_| self.ask.set(Some(ask.clone()))
            >
                {text}
            </button>
        }
    }
}

pub(super) fn bump(s: RwSignal<u32>) {
    s.try_update(|t| *t = t.wrapping_add(1));
}

#[component]
pub fn Tidy(at: Route) -> impl IntoView {
    let (start, fix, names) = match at {
        Route::TidyAlbum(id) => (0, Some(id.to_owned()), None),
        Route::TidyNames(id) => (2, None, Some(id.to_owned())),
        _ => (0, None, None),
    };
    let tab = RwSignal::new(start);
    let conn = expect_context::<Conn>();
    let asked = RwSignal::new(false);
    let status = Memo::new(move |_| {
        let pushed = conn.job(JobOf::Tidy).get();
        if asked.get() && !pushed.running {
            WorkStatus {
                running: true,
                ..Default::default()
            }
        } else {
            pushed
        }
    });
    let w = Writes {
        work: RwSignal::new(None),
        status,
        asked,
        ask: RwSignal::new(None),
        poll: RwSignal::new(0),
        rev: RwSignal::new(0),
        fix: RwSignal::new(fix),
        names: RwSignal::new(names),
        walking: RwSignal::new(false),
    };
    Effect::new(move |_| {
        if tab.get() != 2 {
            w.walking.set(false);
        }
    });
    Effect::new(move |_| {
        if w.fix.with(Option::is_some) {
            tab.set(0);
        }
    });
    conn.on_fixes_changed(move || bump(w.rev));
    Effect::new(move |seen: Option<()>| {
        let running = conn.job(JobOf::Tidy).with(|s| s.running);
        if seen.is_some() {
            w.asked.set(false);
            if !running {
                bump(w.poll);
                bump(w.rev);
            }
        }
    });
    Effect::new(move |_| {
        w.poll.get();
        spawn_local(async move {
            let Ok(new) = http::get::<Work>("/api/tidy/work").await else {
                return;
            };
            if !new.status.running {
                w.asked.try_set(false);
            }
            w.work.try_set(Some(new));
        });
    });
    let seg = move |i: usize, text: &'static str| {
        view! {
            <button type="button" aria-pressed=move || (tab.get() == i).to_string() on:click=move |_| tab.set(i)>
                {text}
            </button>
        }
    };
    view! {
        <div class="seg four" role="group" aria-label="Show" style:--n="4" style:--i=move || tab.get().to_string()>
            {seg(0, "Albums")}
            {seg(1, "Artists")}
            {seg(2, "File names")}
            {seg(3, "Changes")}
        </div>
        {move || {
            w.work
                .with(|o| o.as_ref().filter(|o| !o.writable).map(|o| o.why.clone()))
                .map(|why| view! { <p class="muted">{why}</p> })
        }}
        <JobCard
            status=w.status
            stop="/api/tidy/stop"
            retry="/api/tidy/retry"
            line=running_line
            stopping=stopping_words
            held=Callback::new(move |b| held_line(w, b))
        />
        {move || match tab.get() {
            0 => view! { <Albums w=w tab=tab/> }.into_any(),
            1 => view! { <Artists w=w/> }.into_any(),
            2 if w.walking.get() => view! { <FixAll w=w tab=tab/> }.into_any(),
            2 => {
                w.rev.get();
                view! { <Names w=w/> }.into_any()
            }
            _ => view! { <Changes w=w/> }.into_any(),
        }}
        <Confirm w=w/>
    }
}

fn running_line(s: &WorkStatus) -> String {
    let counts = (s.moved + s.skipped + s.errors > 0 || s.what == "Renaming").then(|| {
        format!(
            "{} moved \u{b7} {} skipped \u{b7} {} failed",
            grouped(s.moved),
            grouped(s.skipped),
            grouped(s.errors),
        )
    });
    [Some(s.current.clone()).filter(|c| !c.is_empty()), counts]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

fn stopping_words(s: &WorkStatus) -> &'static str {
    match s.what.as_str() {
        "Preparing" | "Renaming" | "Undoing" => "Stopping after this album\u{2026}",
        _ => "Stopping after this file\u{2026}",
    }
}

fn held_line(w: Writes, b: Blocked) -> AnyView {
    let label = format!("Fix tags: {}", b.folder);
    let text = format!(
        "{}: {}, so its artist folder was left alone",
        b.folder, b.reason
    );
    view! {
        <li class="held">
            <span>{text}</span>
            <button class="link" type="button" aria-label=label on:click=move |_| w.fix.set(Some(b.id.clone()))>
                "Fix tags"
            </button>
        </li>
    }
    .into_any()
}

#[component]
fn Confirm(w: Writes) -> impl IntoView {
    let st = store();
    let open = RwSignal::new(false);
    Effect::new(move |_| open.set(w.ask.with(Option::is_some)));
    Effect::new(move |_| {
        if !open.get() && w.ask.with_untracked(Option::is_some) {
            w.ask.set(None);
        }
    });
    let go = move || {
        let Some(a) = w.ask.get_untracked() else {
            return;
        };
        w.ask.set(None);
        let job = a.url != "/api/tidy/lidarr/apply";
        if job {
            w.asked.set(true);
        }
        spawn_local(async move {
            let r = match &a.body {
                Some(body) => http::post(&a.url, body).await,
                None => http::post_empty(&a.url).await,
            };
            match r {
                Ok(_) => bump(w.poll),
                Err(e) => {
                    w.asked.try_set(false);
                    st.flash(&e.text);
                }
            }
        });
    };
    view! {
        <Sheet open=open title="Please confirm">
            {move || {
                w.ask
                    .get()
                    .map(|a| {
                        view! {
                            <p>{a.text}</p>
                            <div class="btns">
                                <button class="btn ghost" type="button" on:click=move |_| w.ask.set(None)>
                                    "Cancel"
                                </button>
                                <button class="btn" type="button" on:click=move |_| go()>
                                    {a.button}
                                </button>
                            </div>
                        }
                    })
            }}
        </Sheet>
    }
}

pub(super) fn state(batches: &[BatchInfo]) -> &'static str {
    let undone = batches.iter().filter(|b| b.undone).count();
    if undone == batches.len() {
        "undone"
    } else if undone > 0 {
        "partly undone"
    } else if batches.iter().any(|b| b.unfinished) {
        "not finished"
    } else {
        "done"
    }
}

pub(super) use tonearm_proto::tidy::plural;

pub(super) fn state_of(b: &BatchInfo) -> &'static str {
    state(std::slice::from_ref(b))
}
