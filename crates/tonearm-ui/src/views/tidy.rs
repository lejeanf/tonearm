use std::time::Duration;

use crate::ui::Seg;
use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::JobOf;
use tonearm_proto::tidy::{BatchInfo, Blocked, Work, WorkStatus};

use super::confirm::{Ask, ConfirmSheet};
use super::job_card::JobCard;
use super::tidy_albums::{Albums, Artists};
use super::tidy_changes::Changes;
use super::tidy_fix::FixAll;
use super::tidy_names::Names;
use super::tidy_run::{self, Earlier, Run};
use crate::http;
use crate::route::Route;
use crate::ui::{Store, bump, store};
use crate::ws::Conn;

pub(super) const POLL: Duration = Duration::from_millis(1500);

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
    pub quiet: RwSignal<bool>,
}

impl Writes {
    pub fn writable(self) -> bool {
        self.work.with(|w| w.as_ref().is_some_and(|w| w.writable))
    }

    pub fn open(self) -> bool {
        self.writable() && !self.status.with(|s| s.running)
    }

    pub fn button(self, class: &'static str, text: String, ask: Ask) -> impl IntoView {
        let (text, ask) = (StoredValue::new(text), StoredValue::new(ask));
        view! {
            <Show when=move || self.open()>
                <button class=class type="button" on:click=move |_| self.ask.set(Some(ask.get_value()))>
                    {text.get_value()}
                </button>
            </Show>
        }
    }
}

#[component]
pub fn Tidy(at: Route) -> impl IntoView {
    let (start, fix, names) = match at {
        Route::TidyAlbum(id) => (0, Some(id.to_owned()), None),
        Route::TidyNames(id) => (2, None, Some(id.to_owned())),
        _ => (0, None, None),
    };
    let tab = RwSignal::new(start);
    let st = store();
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
        quiet: RwSignal::new(false),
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
    view! {
        <Seg label="Show" options=&["Albums", "Artists", "File names", "Changes"] value=tab small=true/>
        {move || {
            w.work
                .with(|o| o.as_ref().filter(|o| !o.writable).map(|o| o.why.clone()))
                .map(|why| view! { <p class="muted">{why}</p> })
        }}
        <Show when=move || !w.quiet.get()>
            <JobCard
                status=w.status
                stop="/api/tidy/stop"
                retry="/api/tidy/retry"
                head=tidy_run::head
                line=tidy_run::line
                body=Callback::new(move |()| view! { <Run w=w/> }.into_any())
                stopping=stopping_words
                held=Callback::new(move |b| held_line(w, b))
            />
        </Show>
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
        <Show when=move || tab.get() == 2 && !w.walking.get() && !w.status.with(|s| s.running)>
            <Earlier w=w/>
        </Show>
        <ConfirmSheet ask=w.ask go=Callback::new(move |a| confirmed(w, st, a))/>
    }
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

fn confirmed(w: Writes, st: Store, a: Ask) {
    if a.url != "/api/tidy/lidarr/apply" {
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
