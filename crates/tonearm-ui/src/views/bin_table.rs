//! The pieces Duplicates and the trash share: the tick-box table, the job card, the
//! confirmation sheet and the writes behind them. Both pages are in the `duplicates` chunk.

use leptos::ev::MouseEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use tonearm_proto::duplicates::{DupDone, fmt_bytes};
use tonearm_proto::tidy::{WorkStatus, grouped, plural};

use crate::http;
use crate::route::Route;
use crate::ui::{Sheet, Store, store};

pub(super) fn bump(s: RwSignal<u32>) {
    s.try_update(|t| *t = t.wrapping_add(1));
}

/// When a copy was flagged or trashed: "Today 14:03", "3 Dec 09:12".
pub(super) fn when(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let now = crate::auto::now_ms();
    crate::auto::when_text(
        ms,
        now,
        crate::auto::browser_offset(ms),
        crate::auto::browser_offset(now),
    )
}

/// The rows ticked in a table: paths in Flagged, song ids in To review, entries in the trash.
#[derive(Clone, Default)]
pub(super) struct Picked(pub(super) Vec<String>);

impl Picked {
    pub(super) fn has(&self, path: &str) -> bool {
        self.0.iter().any(|p| p == path)
    }

    pub(super) fn toggle(&mut self, path: &str) {
        match self.0.iter().position(|p| p == path) {
            Some(i) => {
                self.0.swap_remove(i);
            }
            None => self.0.push(path.to_owned()),
        }
    }

    /// A click on the row `id` of the rows `ids`, top to bottom. With `range` (Shift) every row
    /// from the last one clicked to this one is ticked, and what was ticked elsewhere stays;
    /// otherwise the row is ticked or unticked. Either way it is the last one clicked.
    pub(super) fn click(
        &mut self,
        ids: &[String],
        last: &mut Option<String>,
        id: &str,
        range: bool,
    ) {
        let at = |id: &str| ids.iter().position(|i| i == id);
        let from = last.as_deref().filter(|_| range).and_then(at);
        match (from, at(id)) {
            (Some(a), Some(b)) => {
                for i in &ids[a.min(b)..=a.max(b)] {
                    if !self.has(i) {
                        self.0.push(i.clone());
                    }
                }
            }
            _ => self.toggle(id),
        }
        *last = Some(id.to_owned());
    }

    /// Drops what is not among `ids`: a ticked row that left the screen is no longer ticked.
    pub(super) fn only(&mut self, ids: &[String]) {
        self.0.retain(|p| ids.contains(p));
    }
}

#[derive(Clone)]
pub(super) struct Ask {
    pub(super) text: String,
    pub(super) button: &'static str,
    pub(super) url: &'static str,
    pub(super) body: Option<Value>,
    /// A second write, sent when the first one went through.
    pub(super) next: Option<(&'static str, Value)>,
}

/// One write. Says what failed, and is `true` when the server took the request.
async fn write(st: Store, url: &'static str, body: &Option<Value>) -> bool {
    let r = match body {
        Some(b) => http::post(url, b).await,
        None => http::post_empty(url).await,
    };
    match r {
        Ok(text) => {
            if let Ok(d) = serde_json::from_str::<DupDone>(&text)
                && let Some(first) = d.failed.first()
            {
                st.flash(&format!(
                    "{} not done: {first}",
                    plural(u32::try_from(d.failed.len()).unwrap_or(u32::MAX), "file")
                ));
            }
            true
        }
        Err(e) => {
            st.flash(&e.text);
            false
        }
    }
}

/// Sends a write; `then` runs after it.
pub(super) fn send(url: &'static str, body: Option<Value>, then: impl FnOnce() + 'static) {
    let st = store();
    spawn_local(async move {
        write(st, url, &body).await;
        then();
    });
}

/// The running job and its Stop button (`stop`, its URL), then what it came to and what it
/// could not do, with a link to the trash when `to_trash`. The markup of Tags & names' card
/// (`tidy.rs`), which it must stay alike.
#[component]
pub(super) fn Job(
    job: Memo<WorkStatus>,
    rev: RwSignal<u32>,
    stop: &'static str,
    #[prop(optional)] to_trash: bool,
) -> impl IntoView {
    let st = store();
    let running = Memo::new(move |_| job.with(|s| s.running));
    let asked = RwSignal::new(false);
    Effect::new(move |was: Option<bool>| {
        let now = running.get();
        if was == Some(true) && !now {
            asked.set(false);
            bump(rev);
        }
        now
    });
    let stopping = move || asked.get() || job.with(|s| s.stopping);
    let stop = move |_| {
        asked.set(true);
        spawn_local(async move {
            if let Err(e) = http::post_empty(stop).await {
                st.flash(&e.text);
            }
        });
    };
    view! {
        <Show
            when=move || running.get()
            fallback=move || {
                move || {
                    let summary = job.with(|s| s.summary.clone());
                    (!summary.is_empty())
                        .then(|| {
                            view! {
                                <p class="job-end" role="status">
                                    {summary}
                                    {to_trash
                                        .then(|| {
                                            view! {
                                                " "
                                                <a class="link" href=Route::Trash.href()>
                                                    "Open the trash"
                                                </a>
                                            }
                                        })}
                                </p>
                            }
                        })
                }
            }
        >
            <section class="run-card" aria-label="Progress">
                <p class="job-head">
                    {move || {
                        job.with(|s| {
                            if s.stoppable {
                                format!("{} {} of {}\u{2026}", s.what, grouped(s.done), grouped(s.total))
                            } else {
                                format!("{}\u{2026}", s.what)
                            }
                        })
                    }}
                </p>
                <Show when=move || job.with(|s| s.stoppable)>
                    <button class="btn ghost" type="button" disabled=stopping on:click=stop>
                        "Stop"
                    </button>
                </Show>
                <progress
                    aria-label="Progress"
                    max=move || job.with(|s| s.total.max(1).to_string())
                    value=move || job.with(|s| s.stoppable.then(|| s.done.to_string()))
                ></progress>
                <p class="job-sub">
                    {move || {
                        if stopping() {
                            return "Stopping after this file\u{2026}".to_owned();
                        }
                        job.with(|s| {
                            let failed = (s.errors > 0).then(|| format!("{} failed", grouped(s.errors)));
                            [Some(s.current.clone()).filter(|c| !c.is_empty()), failed]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" \u{b7} ")
                        })
                    }}
                </p>
            </section>
        </Show>
        <Show when=move || !running.get() && job.with(|s| !s.failed.is_empty())>
            <ul class="job-errs" aria-label="Problems" tabindex="0">
                {move || {
                    job.with(|s| s.failed.clone())
                        .into_iter()
                        .map(|f| view! { <li class="err-msg path">{f}</li> })
                        .collect_view()
                }}
            </ul>
        </Show>
    }
}

/// One row of a [`Table`]: `key` is what the action gets (a path, an entry's id). A row is
/// drawn again only when something it shows changes.
#[derive(Clone, PartialEq, Eq, Hash)]
pub(super) struct Row {
    pub(super) key: String,
    pub(super) title: String,
    pub(super) artist: String,
    /// The second line: a path, or what an album holds.
    pub(super) under: String,
    pub(super) bytes: u64,
    pub(super) since_ms: u64,
}

/// What a [`Table`] says and does: its column heads, its empty and list labels, and its one
/// action, `verb`, run with the keys of the rows it is for.
#[derive(Clone, Copy)]
pub(super) struct Columns {
    pub(super) what: &'static str,
    pub(super) size: &'static str,
    pub(super) label: &'static str,
    pub(super) every: &'static str,
    pub(super) verb: &'static str,
}

/// Rows with tick boxes (Shift ticks a run), one action per row, and the same action for the
/// ticked rows above them. Flagged copies (Unflag) and the trash (Restore). The page owns
/// `picked`, and the table stays while the page reads its list again: ticks, focus and the
/// rows that did not change are kept, and a tick on a row that left is dropped.
#[component]
pub(super) fn Table(
    rows: Memo<Vec<Row>>,
    picked: RwSignal<Picked>,
    cols: Columns,
    writable: Signal<bool>,
    act: Callback<Vec<String>>,
) -> impl IntoView {
    let last = StoredValue::new(None::<String>);
    let keys =
        Memo::new(move |_| rows.with(|r| r.iter().map(|r| r.key.clone()).collect::<Vec<_>>()));
    Effect::new(move |_| {
        keys.with(|ids| {
            if picked.with_untracked(|p| p.0.iter().any(|k| !ids.contains(k))) {
                picked.update(|p| p.only(ids));
            }
        });
    });
    let all_on = move || {
        let n = keys.with(Vec::len);
        n > 0 && picked.with(|s| s.0.len() == n)
    };
    let chosen = Memo::new(move |_| picked.with(|s| s.0.len()));
    let chosen_bytes = move || {
        picked.with(|s| {
            rows.with(|r| {
                r.iter()
                    .filter(|r| s.has(&r.key))
                    .map(|r| r.bytes)
                    .sum::<u64>()
            })
        })
    };
    view! {
        <div class="ctbl-head pin">
            <input
                class="c-sel"
                type="checkbox"
                aria-label=cols.every
                prop:checked=all_on
                on:change=move |_| {
                    let on = all_on();
                    picked
                        .update(|s| {
                            s.0.clear();
                            if !on {
                                s.0.extend(keys.get_untracked());
                            }
                        });
                }
            />
            <Show
                when=move || { chosen.get() > 0 }
                fallback=move || view! { <span class="grow">{cols.what}</span> }
            >
                <span class="grow c-pick" role="region" aria-label="Selection">
                    <span>{move || format!("{} selected \u{b7} {}", chosen.get(), fmt_bytes(chosen_bytes()))}</span>
                    <button
                        class="btn"
                        type="button"
                        disabled=move || !writable.get()
                        on:click=move |_| {
                            let keys = picked.get_untracked().0;
                            picked.set(Picked::default());
                            act.run(keys);
                        }
                    >
                        {move || format!("{} {}", cols.verb, chosen.get())}
                    </button>
                    <button class="btn ghost" type="button" on:click=move |_| picked.set(Picked::default())>
                        "Clear"
                    </button>
                </span>
            </Show>
            <span>{cols.size}</span>
        </div>
        <ul class="ctbl lst" aria-label=cols.label>
            <For
                each=move || rows.get()
                key=Row::clone
                children=move |r| {
                    let key = r.key.clone();
                    let key2 = r.key.clone();
                    let key3 = r.key.clone();
                    let meta = [fmt_bytes(r.bytes), when(r.since_ms)]
                        .into_iter()
                        .filter(|t| !t.is_empty())
                        .collect::<Vec<_>>()
                        .join(" \u{b7} ");
                    view! {
                        <li>
                            <div class="ctr">
                                <input
                                    class="c-sel"
                                    type="checkbox"
                                    aria-label=format!("Select {}", if r.under.is_empty() { &r.title } else { &r.under })
                                    prop:checked=move || picked.with(|s| s.has(&key))
                                    on:click=move |e: MouseEvent| {
                                        keys.with_untracked(|ids| {
                                            picked.update(|s| last.update_value(|last| s.click(ids, last, &key2, e.shift_key())))
                                        })
                                    }
                                />
                                <span class="c-main">
                                    <span>
                                        {r.title.clone()}
                                        {(!r.artist.is_empty())
                                            .then(|| view! { <span class="muted">" \u{b7} " {r.artist.clone()}</span> })}
                                    </span>
                                    <small>{r.under.clone()}</small>
                                    <small class="c-found">{meta.clone()}</small>
                                </span>
                                <span class="c-meta">{meta}</span>
                                <span class="c-act">
                                    <button
                                        class="btn ghost"
                                        type="button"
                                        aria-label=format!("{} {}", cols.verb, r.title)
                                        disabled=move || !writable.get()
                                        on:click=move |_| act.run(vec![key3.clone()])
                                    >
                                        {cols.verb}
                                    </button>
                                </span>
                            </div>
                        </li>
                    }
                }
            />
        </ul>
    }
}

#[component]
pub(super) fn Confirm(ask: RwSignal<Option<Ask>>, rev: RwSignal<u32>) -> impl IntoView {
    let open = RwSignal::new(false);
    Effect::new(move |_| open.set(ask.with(Option::is_some)));
    Effect::new(move |_| {
        if !open.get() && ask.with_untracked(Option::is_some) {
            ask.set(None);
        }
    });
    let go = move || {
        let Some(a) = ask.get_untracked() else { return };
        ask.set(None);
        let st = store();
        spawn_local(async move {
            if write(st, a.url, &a.body).await
                && let Some((url, body)) = a.next
            {
                write(st, url, &Some(body)).await;
            }
            bump(rev);
        });
    };
    view! {
        <Sheet open=open title="Please confirm">
            {move || {
                ask.get()
                    .map(|a| {
                        view! {
                            <p>{a.text}</p>
                            <div class="btns">
                                <button class="btn ghost" type="button" on:click=move |_| ask.set(None)>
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shift_ticks_from_the_last_row_clicked_and_leaves_other_ticks_alone() {
        let ids: Vec<String> = "a b c d e f g".split(' ').map(str::to_owned).collect();
        let (mut p, mut last) = (Picked::default(), None);
        p.click(&ids, &mut last, "a", false);
        p.click(&ids, &mut last, "c", true);
        assert_eq!(p.0, ["a", "b", "c"]);
        p.click(&ids, &mut last, "e", false);
        p.click(&ids, &mut last, "g", true);
        assert_eq!(
            p.0,
            ["a", "b", "c", "e", "f", "g"],
            "d stays out: a gap between two runs"
        );
        p.click(&ids, &mut last, "b", false);
        assert!(!p.has("b") && p.has("a") && p.has("c"));
        p.click(&ids, &mut last, "a", true);
        assert!(p.has("b"), "upwards too");
        let mut q = Picked::default();
        q.click(&ids, &mut None, "d", true);
        assert_eq!(
            q.0,
            ["d"],
            "Shift with nothing clicked before is a plain click"
        );
    }
}
