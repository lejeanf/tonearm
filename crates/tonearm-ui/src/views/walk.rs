use leptos::ev;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, KeyboardEvent};

const BAR: usize = 40;

#[derive(Clone, Copy)]
pub(super) struct Steps<D: Send + Sync + 'static> {
    pub done: RwSignal<Vec<D>>,
    pub at: RwSignal<usize>,
    pub writing: RwSignal<bool>,
    pub problem: RwSignal<Option<String>>,
}

impl<D: Copy + PartialEq + Send + Sync + 'static> Steps<D> {
    pub fn new(done: Vec<D>) -> Self {
        Self {
            done: RwSignal::new(done),
            at: RwSignal::new(0),
            writing: RwSignal::new(false),
            problem: RwSignal::new(None),
        }
    }

    pub fn go(self, to: usize) {
        self.problem.try_set(None);
        self.at.try_set(to);
    }

    pub fn mark(self, rule: impl FnOnce(D) -> D) {
        let i = self.at.get_untracked();
        self.done.try_update(|d| {
            if let Some(slot) = d.get_mut(i) {
                *slot = rule(*slot);
            }
        });
        self.go(i + 1);
    }

    pub fn back(self) {
        let i = self.at.get_untracked();
        if i > 0 && !self.writing.get_untracked() {
            self.go(i - 1);
        }
    }

    pub fn count(self, what: D) -> usize {
        self.done.with(|d| d.iter().filter(|x| **x == what).count())
    }

    pub fn bar(self, i: usize, class: fn(D) -> &'static str) -> impl IntoView {
        let total = self.done.with_untracked(Vec::len);
        view! {
            <div class="fx-bar" aria-hidden="true">
                {move || {
                    if total > BAR {
                        let style = format!("flex:none;width:{}%", (i + 1) * 100 / total);
                        return view! { <i class="now" style=style></i> }.into_any();
                    }
                    self.done
                        .get()
                        .into_iter()
                        .enumerate()
                        .map(|(j, d)| view! { <i class=if j == i { "now" } else { class(d) }></i> })
                        .collect_view()
                        .into_any()
                }}
            </div>
        }
    }
}

pub(super) enum WalkKey {
    Leave,
    Write,
    Skip,
    Back,
    Other(String),
}

pub(super) fn walk_keys(on: impl Fn(WalkKey, bool) -> bool + 'static) {
    let keys = window_event_listener(ev::keydown, move |e: KeyboardEvent| {
        if e.ctrl_key() || e.alt_key() || e.meta_key() || e.is_composing() || e.repeat() {
            return;
        }
        let target = e.target().and_then(|t| t.dyn_into::<Element>().ok());
        let within = |what: &str| {
            target
                .as_ref()
                .is_some_and(|el| el.closest(what).ok().flatten().is_some())
        };
        if within("dialog") {
            return;
        }
        let choosing = within("input[type=radio],input[type=checkbox]");
        let typing = !choosing && within("input,textarea,select");
        let key = e.key();
        let handled = match key.as_str() {
            "Escape" if typing => {
                if let Some(Ok(el)) = target.clone().map(Element::dyn_into::<HtmlElement>) {
                    let _ = el.blur();
                }
                true
            }
            "Escape" => on(WalkKey::Leave, typing),
            "Enter" if within("button,a,summary") => false,
            "ArrowRight" | "ArrowLeft" if choosing => false,
            "Enter" => on(WalkKey::Write, typing),
            "ArrowRight" | "s" | "S" => on(WalkKey::Skip, typing),
            "ArrowLeft" => on(WalkKey::Back, typing),
            _ => on(WalkKey::Other(key), typing),
        };
        if handled {
            e.prevent_default();
        }
    });
    on_cleanup(move || keys.remove());
}

pub(super) fn end(
    tally: impl Fn() -> String + Send + Sync + 'static,
    note: Option<&'static str>,
    leave: impl Fn() + 'static,
) -> impl IntoView {
    view! {
        <div class="fixstep">
            <p role="status">{tally}</p>
            {note.map(|n| view! { <p class="c-note">{n}</p> })}
            <div class="btns fx-acts">
                <button class="btn" type="button" on:click=move |_| leave()>"Done"</button>
            </div>
        </div>
    }
}
