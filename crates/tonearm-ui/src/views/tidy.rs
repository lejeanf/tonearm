//! The Tags & names page.

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use tonearm_proto::tidy::Work;

use super::tidy_albums::{Albums, Artists};
use super::tidy_names::Names;
use crate::http;
use crate::ui::{Sheet, store};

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
pub fn Tidy() -> impl IntoView {
    let tab = RwSignal::new(0usize);
    let w = Writes {
        work: RwSignal::new(None),
        ask: RwSignal::new(None),
        poll: RwSignal::new(0),
        rev: RwSignal::new(0),
    };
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
                .get()
                .map(|now| {
                    view! {
                        {(!now.writable).then(|| view! { <p class="muted">{now.why}</p> })}
                        {now
                            .status
                            .running
                            .then(|| {
                                view! {
                                    <p role="status">
                                        {format!(
                                            "{}: {} of {}",
                                            now.status.what,
                                            now.status.done,
                                            now.status.total,
                                        )}
                                    </p>
                                }
                            })}
                        {now
                            .status
                            .failed
                            .into_iter()
                            .map(|f| view! { <p class="err-msg path" role="alert">{f}</p> })
                            .collect_view()}
                    }
                })
        }}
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
        spawn_local(async move {
            let r = match &a.body {
                Some(body) => http::post(&a.url, body).await,
                None => http::post_empty(&a.url).await,
            };
            match r {
                Ok(_) if a.url == "/api/tidy/lidarr/apply" => bump(w.poll),
                Ok(_) => {
                    w.work.try_update(|o| {
                        if let Some(o) = o {
                            o.status.running = true;
                        }
                    });
                    bump(w.poll);
                }
                Err(e) => st.flash(&e.text),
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
    view! {
        {move || {
            let batches = w.work.with(|o| o.as_ref().map(|o| o.batches.clone()).unwrap_or_default());
            if batches.is_empty() {
                return view! { <p class="muted">"No change yet."</p> }.into_any();
            }
            view! {
                <ul class="ctbl hist" aria-label="Changes">
                    {batches
                        .into_iter()
                        .map(|b| {
                            let state = if b.undone {
                                "undone"
                            } else if b.unfinished {
                                "not finished"
                            } else {
                                "done"
                            };
                            let undo = Ask {
                                text: format!("Undo \u{201c}{}\u{201d}?", b.label),
                                button: "Undo",
                                url: format!("/api/tidy/batch/{}/undo", b.id),
                                body: None,
                            };
                            view! {
                                <li>
                                    <div class="ctr">
                                        <div class="c-main">
                                            <span>{b.label}</span>
                                            <small>{format!("{} file{}", b.files, if b.files == 1 { "" } else { "s" })}</small>
                                        </div>
                                        <span class="c-meta">{state}</span>
                                        <div class="c-act">
                                            {(!b.undone).then(|| w.button("btn ghost", "Undo".into(), undo))}
                                        </div>
                                    </div>
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            }
                .into_any()
        }}
    }
}
