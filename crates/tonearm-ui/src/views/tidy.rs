use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use tonearm_proto::tidy::{BatchInfo, Work, WorkStatus, grouped};

use super::tidy_albums::{Albums, Artists};
use super::tidy_names::Names;
use crate::http;
use crate::route::Route;
use crate::ui::{Ic, Sheet, store};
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
    /// Bumped to read the work state again.
    pub poll: RwSignal<u32>,
    /// Bumped when the library changed: the lists are read again.
    pub rev: RwSignal<u32>,
    /// An album to show on the Albums tab.
    pub fix: RwSignal<Option<String>>,
    /// An album to show on the File names tab.
    pub names: RwSignal<Option<String>>,
}

impl Writes {
    pub fn open(self) -> bool {
        self.work
            .with(|w| w.as_ref().is_some_and(|w| w.writable && !w.status.running))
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

fn bump(s: RwSignal<u32>) {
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
    let w = Writes {
        work: RwSignal::new(None),
        ask: RwSignal::new(None),
        poll: RwSignal::new(0),
        rev: RwSignal::new(0),
        fix: RwSignal::new(fix),
        names: RwSignal::new(names),
    };
    Effect::new(move |_| {
        if w.fix.with(Option::is_some) {
            tab.set(0);
        }
    });
    expect_context::<Conn>().on_fixes_changed(move || bump(w.rev));
    Effect::new(move |_| {
        w.poll.get();
        spawn_local(async move {
            let Ok(new) = http::get::<Work>("/api/tidy/work").await else {
                return;
            };
            let was = w
                .work
                .try_with_untracked(|o| o.as_ref().is_some_and(|o| o.status.running));
            let running = new.status.running;
            w.work.try_set(Some(new));
            if running {
                set_timeout(move || bump(w.poll), POLL);
            } else if was == Some(true) {
                bump(w.rev);
            }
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
        <Job w=w/>
        {move || match tab.get() {
            0 => view! { <Albums w=w tab=tab/> }.into_any(),
            1 => view! { <Artists w=w/> }.into_any(),
            2 => {
                // The dry run is worked out afresh after a write; the tables update in place.
                w.rev.get();
                view! { <Names w=w/> }.into_any()
            }
            _ => view! { <Changes w=w/> }.into_any(),
        }}
        <Confirm w=w/>
    }
}

fn set_status(w: Writes, status: WorkStatus) {
    w.work.try_update(|o| {
        if let Some(o) = o {
            o.status = status;
        }
    });
}

/// The running job and its Stop button, then what it came to and what it could not do.
#[component]
fn Job(w: Writes) -> impl IntoView {
    let st = store();
    let s = Memo::new(move |_| {
        w.work
            .with(|o| o.as_ref().map(|o| o.status.clone()).unwrap_or_default())
    });
    let running = Memo::new(move |_| s.with(|s| s.running));
    let stoppable = Memo::new(move |_| s.with(|s| s.stoppable));
    let failed = Memo::new(move |_| s.with(|s| s.failed.clone()));
    let held = Memo::new(move |_| s.with(|s| s.held.clone()));
    let stop = move |_| {
        w.work.try_update(|o| {
            if let Some(o) = o {
                o.status.stopping = true;
            }
        });
        spawn_local(async move {
            if let Err(e) = http::post_empty("/api/tidy/stop").await {
                st.flash(&e.text);
            }
        });
    };
    view! {
        <Show
            when=move || running.get()
            fallback=move || {
                let summary = s.with(|s| s.summary.clone());
                (!summary.is_empty()).then(|| view! { <p class="job-end" role="status">{summary}</p> })
            }
        >
            <section class="run-card" aria-label="Progress">
                <p class="job-head">
                    {move || {
                        s.with(|s| match (s.what.as_str(), s.total) {
                            ("", _) => "Starting\u{2026}".to_owned(),
                            (what, 0) => format!("{what}\u{2026}"),
                            (what, total) => {
                                format!("{what} {} of {}\u{2026}", grouped(s.done), grouped(total))
                            }
                        })
                    }}
                </p>
                <Show when=move || stoppable.get()>
                    <button
                        class="btn ghost"
                        type="button"
                        disabled=move || s.with(|s| s.stopping)
                        on:click=stop
                    >
                        "Stop"
                    </button>
                </Show>
                <progress
                    aria-label="Progress"
                    max=move || s.with(|s| s.total.max(1).to_string())
                    value=move || s.with(|s| (s.total > 0).then(|| s.done.to_string()))
                ></progress>
                <p class="job-sub">
                    {move || {
                        s.with(|s| {
                            if s.stopping {
                                return "Stopping after this album\u{2026}".to_owned();
                            }
                            let counts = (s.moved + s.skipped + s.errors > 0 || s.what == "Renaming")
                                .then(|| {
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
                        })
                    }}
                </p>
            </section>
        </Show>
        <Show when=move || !running.get() && (failed.with(|f| !f.is_empty()) || held.with(|h| !h.is_empty()))>
            <ul class="job-errs" aria-label="Problems" tabindex="0">
                {move || {
                    held.get()
                        .into_iter()
                        .map(|b| {
                            let folder = b.folder.clone();
                            view! {
                                <li class="held">
                                    <span>{format!("{}: {}, so its artist folder was left alone", b.folder, b.reason)}</span>
                                    <button
                                        class="link"
                                        type="button"
                                        aria-label=format!("Fix tags: {folder}")
                                        on:click=move |_| w.fix.set(Some(b.id.clone()))
                                    >
                                        "Fix tags"
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()
                }}
                {move || {
                    failed
                        .get()
                        .into_iter()
                        .map(|f| view! { <li class="err-msg path">{f}</li> })
                        .collect_view()
                }}
            </ul>
        </Show>
    }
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
        // The progress panel is up before the server answers.
        let job = a.url != "/api/tidy/lidarr/apply";
        let before = w
            .work
            .with_untracked(|o| o.as_ref().map(|o| o.status.clone()));
        if job {
            set_status(
                w,
                WorkStatus {
                    running: true,
                    ..Default::default()
                },
            );
        }
        spawn_local(async move {
            let r = match &a.body {
                Some(body) => http::post(&a.url, body).await,
                None => http::post_empty(&a.url).await,
            };
            match r {
                Ok(_) => bump(w.poll),
                Err(e) => {
                    if let Some(before) = before.filter(|_| job) {
                        set_status(w, before);
                    }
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

#[component]
fn Changes(w: Writes) -> impl IntoView {
    // The runs that are unfolded: the list is drawn again whenever a job ends.
    let open = RwSignal::new(Vec::<u64>::new());
    view! {
        {move || {
            let batches = w.work.with(|o| o.as_ref().map(|o| o.batches.clone()).unwrap_or_default());
            if batches.is_empty() {
                return view! { <p class="muted">"No change yet."</p> }.into_any();
            }
            let runs: Vec<Vec<BatchInfo>> = batches
                .chunk_by(|a, b| a.run != 0 && a.run == b.run)
                .map(<[BatchInfo]>::to_vec)
                .collect();
            // Rows without a chevron keep its place, so every Undo lines up.
            let spacer = runs.iter().any(|r| r.len() > 1);
            view! {
                <ul class="ctbl hist" aria-label="Changes">
                    {runs.into_iter().map(|r| change(w, open, r, spacer)).collect_view()}
                </ul>
            }
                .into_any()
        }}
    }
}

fn state(batches: &[BatchInfo]) -> &'static str {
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

/// One row of Changes: a change, or all the batches of one rename of several albums.
fn change(
    w: Writes,
    open: RwSignal<Vec<u64>>,
    batches: Vec<BatchInfo>,
    spacer: bool,
) -> impl IntoView {
    let run = batches[0].run;
    let label = if run == 0 {
        batches[0].label.clone()
    } else {
        format!(
            "Rename of {}",
            plural(batches.iter().map(|b| b.albums).sum(), "album")
        )
    };
    let files = plural(batches.iter().map(|b| b.files).sum(), "file");
    let state = state(&batches);
    let undo = Ask {
        text: format!("Undo \u{201c}{label}\u{201d}?"),
        button: "Undo",
        url: if run == 0 {
            format!("/api/tidy/batch/{}/undo", batches[0].id)
        } else {
            format!("/api/tidy/run/{run}/undo")
        },
        body: None,
    };
    let unfolds = batches.len() > 1;
    let unfolded = move || open.with(|o| o.contains(&run));
    let parts = StoredValue::new(batches);
    view! {
        <li class:open=move || unfolds && unfolded()>
            <div class="ctr">
                <div class="c-main">
                    <span>{label.clone()}</span>
                    <small>{files}</small>
                </div>
                <span class="c-meta">{state}</span>
                <div class="c-act">
                    {(state != "undone").then(|| w.button("btn ghost", "Undo".into(), undo))}
                </div>
                {if unfolds {
                    view! {
                        <button
                            class="c-tog"
                            type="button"
                            aria-label=format!("Details: {label}")
                            aria-expanded=move || unfolded().to_string()
                            on:click=move |_| {
                                open.update(|o| match o.iter().position(|r| *r == run) {
                                    Some(i) => {
                                        o.remove(i);
                                    }
                                    None => o.push(run),
                                })
                            }
                        >
                            <Ic n="chevron-right"/>
                        </button>
                    }
                        .into_any()
                } else {
                    spacer.then(|| view! { <span class="c-tog" aria-hidden="true"></span> }).into_any()
                }}
            </div>
            <Show when=move || unfolds && unfolded()>
                <ul class="c-more" aria-label="Albums">
                    {parts
                        .get_value()
                        .into_iter()
                        .map(|b| {
                            let undo = Ask {
                                text: format!("Undo \u{201c}{}\u{201d}?", b.label),
                                button: "Undo",
                                url: format!("/api/tidy/batch/{}/undo", b.id),
                                body: None,
                            };
                            view! {
                                <li class="ctr">
                                    <div class="c-main">
                                        <span>{b.label.clone()}</span>
                                        <small>{plural(b.files, "file")}</small>
                                    </div>
                                    <span class="c-meta">{state_of(&b)}</span>
                                    <div class="c-act">
                                        {(!b.undone).then(|| w.button("btn ghost", "Undo".into(), undo))}
                                    </div>
                                    <span class="c-tog" aria-hidden="true"></span>
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            </Show>
        </li>
    }
}

fn state_of(b: &BatchInfo) -> &'static str {
    state(std::slice::from_ref(b))
}
