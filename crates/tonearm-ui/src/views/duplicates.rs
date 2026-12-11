//! The Duplicates page (Music › Duplicates).

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use tonearm_proto::Command;
use tonearm_proto::duplicates::{DupCopy, DupDone, DupGroup, DupList, DupOverview, fmt_bytes};
use tonearm_proto::library::LibItem;
use tonearm_proto::tidy::{WorkStatus, grouped};

use super::seek::{SeekBar, Wave};
use crate::http;
use crate::live::{Live, fmt_ms};
use crate::ui::{Ic, Sheet, store};
use crate::ws::Conn;

const PAGE: usize = 100;
const POLL: Duration = Duration::from_millis(1500);

fn bump(s: RwSignal<u32>) {
    s.try_update(|t| *t = t.wrapping_add(1));
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The folder of a path, for a row's second line.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// "FLAC", "MP3 320 kbps": what a copy is, in a table cell.
fn quality(c: &DupCopy) -> String {
    if c.lossless || c.kbps == 0 {
        c.format.clone()
    } else {
        format!("{} {} kbps", c.format, c.kbps)
    }
}

/// When a copy was flagged or set aside: "Today 14:03", "3 Dec 09:12".
fn when(ms: u64) -> String {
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

/// The rows ticked in a table: paths in Flagged and Set aside, song ids in To review.
#[derive(Clone, Default)]
struct Picked(Vec<String>);

impl Picked {
    fn has(&self, path: &str) -> bool {
        self.0.iter().any(|p| p == path)
    }

    fn toggle(&mut self, path: &str) {
        match self.0.iter().position(|p| p == path) {
            Some(i) => {
                self.0.swap_remove(i);
            }
            None => self.0.push(path.to_owned()),
        }
    }
}

/// The songs in the order chosen: 0 by artist, 1 by album (the kept copy's), else as the
/// server sends them, the most certain first.
fn ordered(mut groups: Vec<DupGroup>, sort: usize) -> Vec<DupGroup> {
    let low = |t: &str| t.to_ascii_lowercase();
    match sort {
        0 => groups.sort_by_cached_key(|g| (low(&g.artist), low(album(g)), low(&g.title))),
        1 => groups.sort_by_cached_key(|g| (low(album(g)), low(&g.artist), low(&g.title))),
        _ => {}
    }
    groups
}

/// The album of the copy that is kept.
fn album(g: &DupGroup) -> &str {
    g.copies.get(g.keep).map_or("", |c| c.album.as_str())
}

#[derive(Clone)]
struct Ask {
    text: String,
    button: &'static str,
    url: &'static str,
    body: Option<Value>,
    /// A second write, sent when the first one went through.
    next: Option<(&'static str, Value)>,
}

/// Sends a write and says what failed; `then` runs after it.
fn send(url: &'static str, body: Option<Value>, then: impl FnOnce() + 'static) {
    send_from(store(), url, body, then);
}

/// [`send`] for a caller that is no longer in the page's scope (after an `await`), with the
/// store it took while it was.
fn send_from(
    st: crate::ui::Store,
    url: &'static str,
    body: Option<Value>,
    then: impl FnOnce() + 'static,
) {
    spawn_local(async move {
        let r = match &body {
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
                        plural(d.failed.len(), "file", "files")
                    ));
                }
            }
            Err(e) => st.flash(&e.text),
        }
        then();
    });
}

#[component]
pub fn Duplicates() -> impl IntoView {
    let tab = RwSignal::new(0usize);
    let rev = RwSignal::new(0u32);
    let data = RwSignal::new(None::<Result<DupOverview, String>>);
    let ask = RwSignal::new(None::<Ask>);
    let sel = RwSignal::new(None::<DupGroup>);
    let sort = RwSignal::new(0usize);
    let picked = RwSignal::new(Picked::default());
    expect_context::<Conn>().on_fixes_changed(move || bump(rev));
    Effect::new(move |_| {
        rev.get();
        spawn_local(async move {
            let r = http::get::<DupOverview>("/api/duplicates")
                .await
                .map_err(|e| e.text);
            let again = matches!(&r, Ok(o) if o.checking || !o.ready || o.job.running);
            if let Ok(o) = &r {
                picked.try_update(|p| p.0.retain(|id| o.groups.iter().any(|g| &g.id == id)));
            }
            if data.try_set(Some(r)).is_none() && again {
                set_timeout(move || bump(rev), POLL);
            }
        });
    });
    let writable = Signal::derive(move || {
        data.with(|d| matches!(d, Some(Ok(o)) if o.writable && !o.job.running))
    });
    let job = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => o.job.clone(),
            _ => WorkStatus::default(),
        })
    });
    let seg = move |i: usize, text: &'static str| {
        view! {
            <button type="button" aria-pressed=move || (tab.get() == i).to_string() on:click=move |_| tab.set(i)>
                {text}
            </button>
        }
    };
    view! {
        <div class="seg" role="group" aria-label="Show" style:--n="3" style:--i=move || tab.get().to_string()>
            {seg(0, "To review")}
            {seg(1, "Flagged")}
            {seg(2, "Set aside")}
        </div>
        {move || {
            data.with(|d| match d {
                Some(Ok(o)) if !o.writable => Some(view! { <p class="muted">{o.why.clone()}</p> }.into_any()),
                Some(Ok(_)) => {
                    Some(
                        view! {
                            <p class="muted">
                                "Flagged copies are hidden from the library. Exact copies are moved to a hidden folder and can be put back. Nothing is deleted until you empty it."
                            </p>
                        }
                            .into_any(),
                    )
                }
                _ => None,
            })
        }}
        <Job job=job rev=rev/>
        {move || match tab.get() {
            0 => view! { <Review data=data ask=ask sel=sel writable=writable sort=sort picked=picked/> }.into_any(),
            1 => view! { <Listed url="/api/duplicates/flagged" rev=rev ask=ask writable=writable/> }.into_any(),
            _ => view! { <Listed url="/api/duplicates/aside" rev=rev ask=ask writable=writable/> }.into_any(),
        }}
        <Compare sel=sel rev=rev writable=writable data=data sort=sort/>
        <Confirm ask=ask rev=rev/>
    }
}

#[component]
fn Review(
    data: RwSignal<Option<Result<DupOverview, String>>>,
    ask: RwSignal<Option<Ask>>,
    sel: RwSignal<Option<DupGroup>>,
    writable: Signal<bool>,
    sort: RwSignal<usize>,
    picked: RwSignal<Picked>,
) -> impl IntoView {
    let shown = RwSignal::new(PAGE);
    let all_on = move || {
        let n = data.with(|d| match d {
            Some(Ok(o)) => o.groups.len(),
            _ => 0,
        });
        picked.with(|p| p.0.len() == n)
    };
    let fix = move |_| {
        let (mut spare, mut bytes, mut flag, mut songs) = (Vec::new(), 0u64, Vec::new(), 0usize);
        data.with_untracked(|d| {
            let Some(Ok(o)) = d else { return };
            for g in o
                .groups
                .iter()
                .filter(|g| picked.with_untracked(|p| p.has(&g.id)))
            {
                songs += 1;
                for (i, c) in g.copies.iter().enumerate().filter(|(_, c)| !c.flagged) {
                    if c.spare {
                        bytes += c.bytes;
                        spare.push(c.path.clone());
                    } else if i != g.keep {
                        flag.push(c.path.clone());
                    }
                }
            }
        });
        let mut does = Vec::new();
        if !spare.is_empty() {
            does.push(format!(
                "{} moved to the hidden .tonearm-removed folder ({})",
                plural(spare.len(), "exact copy is", "exact copies are"),
                fmt_bytes(bytes),
            ));
        }
        if !flag.is_empty() {
            does.push(format!(
                "{} flagged and hidden from the library",
                plural(flag.len(), "other copy is", "other copies are"),
            ));
        }
        let aside = ("/api/duplicates/set-aside", json!({ "paths": spare }));
        let (first, next) = match (flag.is_empty(), spare.is_empty()) {
            (true, true) => return,
            (true, false) => (aside, None),
            (false, true) => (("/api/duplicates/flag", json!({ "paths": flag })), None),
            (false, false) => (
                ("/api/duplicates/flag", json!({ "paths": flag })),
                Some(aside),
            ),
        };
        ask.set(Some(Ask {
            text: format!(
                "Fix {}? {}. The copy chosen as best is kept. Nothing is deleted: Flagged and Set aside let you undo it.",
                plural(songs, "song", "songs"),
                does.join("; "),
            ),
            button: "Fix",
            url: first.0,
            body: Some(first.1),
            next,
        }));
    };
    let open = RwSignal::new(None::<String>);
    move || match data.get() {
        None => view! { <p class="muted" role="status">"Looking for duplicates…"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Some(Ok(o)) if !o.ready => {
            view! { <p class="muted" role="status">"Reading the library…"</p> }.into_any()
        }
        Some(Ok(o)) => {
            let more = o.groups.len().saturating_sub(shown.get());
            let groups = ordered(o.groups.clone(), sort.get());
            let spares = o.spares;
            let set_aside = Ask {
                text: format!(
                    "Move {} ({}) to the hidden .tonearm-removed folder? They leave the library; Set aside lets you put them back, or delete them for good.",
                    plural(spares as usize, "exact copy", "exact copies"),
                    fmt_bytes(o.spare_bytes),
                ),
                button: "Set aside",
                url: "/api/duplicates/set-aside",
                body: None,
                next: None,
            };
            view! {
                <h2 class="big-h">{plural(o.groups.len(), "song with copies", "songs with copies")}</h2>
                {o
                    .checking
                    .then(|| {
                        view! { <p role="status">{format!("Comparing the audio: {} of {} files", o.done, o.total)}</p> }
                    })}
                {(spares > 0)
                    .then(|| {
                        view! {
                            <button
                                class="btn"
                                type="button"
                                disabled=move || !writable.get()
                                on:click=move |_| ask.set(Some(set_aside.clone()))
                            >
                                {format!("Set aside {} ({})", plural(spares as usize, "exact copy", "exact copies"), fmt_bytes(o.spare_bytes))}
                            </button>
                        }
                    })}
                {o.groups.is_empty().then(|| view! { <p class="muted">"No duplicates found."</p> })}
                {(!o.groups.is_empty())
                    .then(|| {
                        view! {
                            <label class="dup-sort">
                                "Sort by "
                                <select
                                    class="inp"
                                    on:change=move |e| sort.set(event_target_value(&e).parse().unwrap_or(0))
                                    prop:value=move || sort.get().to_string()
                                >
                                    <option value="0">"Artist"</option>
                                    <option value="1">"Album"</option>
                                    <option value="2">"Most certain first"</option>
                                </select>
                            </label>
                            <div class="ctbl-head dup">
                                <input
                                    class="c-sel"
                                    type="checkbox"
                                    aria-label="Select every song listed"
                                    prop:checked=all_on
                                    on:change=move |_| {
                                        let on = all_on();
                                        picked
                                            .update(|p| {
                                                p.0.clear();
                                                if !on {
                                                    data.with_untracked(|d| {
                                                        if let Some(Ok(o)) = d {
                                                            p.0.extend(o.groups.iter().map(|g| g.id.clone()));
                                                        }
                                                    });
                                                }
                                            });
                                    }
                                />
                                <span class="grow">"Song"</span>
                                <span class="c-meta">"Kept"</span>
                                <span class="c-meta">"Goes"</span>
                                <span class="c-tog"></span>
                            </div>
                        }
                    })}
                <ul class="ctbl dup" aria-label="Songs with copies">
                    {groups.into_iter().take(shown.get()).map(|g| view! { <GroupRow g open sel picked/> }).collect_view()}
                </ul>
                {move || {
                    let n = picked.with(|p| p.0.len());
                    (n > 0)
                        .then(|| {
                            view! {
                                <div class="ctbl-bar" role="region" aria-label="Selection">
                                    <span class="grow">{format!("{n} selected")}</span>
                                    <button class="btn" type="button" disabled=move || !writable.get() on:click=fix>
                                        {format!("Fix {n}")}
                                    </button>
                                    <button class="btn ghost" type="button" on:click=move |_| picked.set(Picked::default())>
                                        "Clear"
                                    </button>
                                </div>
                            }
                        })
                }}
                {(more > 0)
                    .then(|| {
                        view! {
                            <button class="btn ghost" type="button" on:click=move |_| shown.update(|n| *n += PAGE)>
                                {format!("Show more ({more})")}
                            </button>
                        }
                    })}
            }
                .into_any()
        }
    }
}

/// One song of To review: the copy that is kept, the copies that go, and every copy with its
/// path when unfolded. The row itself opens Compare.
#[component]
fn GroupRow(
    g: DupGroup,
    open: RwSignal<Option<String>>,
    sel: RwSignal<Option<DupGroup>>,
    picked: RwSignal<Picked>,
) -> impl IntoView {
    let id = StoredValue::new(g.id.clone());
    let (tick, ticked) = (g.id.clone(), g.id.clone());
    let pick_label = format!("Select {}", g.title);
    let is_open =
        Memo::new(move |_| open.with(|o| id.with_value(|k| o.as_deref() == Some(k.as_str()))));
    let toggle = move |_| {
        open.update(|o| {
            *o = if is_open.get_untracked() {
                None
            } else {
                Some(id.get_value())
            }
        })
    };
    let live = g.copies.iter().filter(|c| !c.flagged).count();
    let what = [
        album(&g).to_owned(),
        plural(live, "copy", "copies"),
        g.reasons.first().cloned().unwrap_or_default(),
    ]
    .into_iter()
    .filter(|t| !t.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ");
    let kept = g
        .copies
        .get(g.keep)
        .map(|c| (quality(c), folder(&c.path).to_owned()));
    let spare: Vec<&DupCopy> = g.copies.iter().filter(|c| c.spare).collect();
    let other = g
        .copies
        .iter()
        .enumerate()
        .find(|(i, c)| *i != g.keep && !c.flagged && !c.spare);
    let goes = if let Some(first) = spare.first() {
        (
            format!(
                "{} \u{b7} {}",
                plural(spare.len(), "exact copy", "exact copies"),
                fmt_bytes(spare.iter().map(|c| c.bytes).sum()),
            ),
            folder(&first.path).to_owned(),
        )
    } else {
        (
            other.map_or_else(
                || "compare".to_owned(),
                |(_, c)| format!("compare: {}", quality(c)),
            ),
            other
                .map(|(_, c)| folder(&c.path).to_owned())
                .unwrap_or_default(),
        )
    };
    let phone = format!(
        "keeps {} \u{b7} {}",
        kept.as_ref().map(|k| k.0.clone()).unwrap_or_default(),
        goes.0,
    );
    let copies = g
        .copies
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let tag = if i == g.keep {
                "keep"
            } else if c.flagged {
                "flagged"
            } else if c.spare {
                "goes"
            } else {
                "compare"
            };
            (
                tag,
                c.path.clone(),
                format!("{} \u{b7} {}", quality(c), fmt_bytes(c.bytes)),
            )
        })
        .collect::<Vec<_>>();
    let title = g.title.clone();
    let artist = g.artist.clone();
    let label = format!("Copies of {}", g.title);
    view! {
        <li class:open=move || is_open.get()>
            <div class="ctr">
                <input
                    class="c-sel"
                    type="checkbox"
                    aria-label=pick_label
                    prop:checked=move || picked.with(|p| p.has(&ticked))
                    on:change=move |_| picked.update(|p| p.toggle(&tick))
                />
                <button class="c-main" type="button" on:click=move |_| sel.set(Some(g.clone()))>
                    <span>
                        {title}
                        {(!artist.is_empty()).then(|| view! { <span class="muted">" \u{b7} " {artist}</span> })}
                    </span>
                    <small>{what}</small>
                    <small class="c-found">{phone}</small>
                </button>
                <span class="c-meta two">
                    {kept.map(|(q, dir)| view! { <span>{q}</span> <small>{dir}</small> })}
                </span>
                <span class="c-meta two">
                    <span>{goes.0}</span>
                    <small>{goes.1}</small>
                </span>
                <button
                    class="c-tog"
                    type="button"
                    aria-label=label
                    aria-expanded=move || is_open.get().to_string()
                    on:click=toggle
                >
                    <Ic n="chevron-right"/>
                </button>
            </div>
            {move || {
                is_open
                    .get()
                    .then(|| {
                        view! {
                            <ul class="c-more copies">
                                {copies
                                    .clone()
                                    .into_iter()
                                    .map(|(tag, path, facts)| {
                                        view! {
                                            <li class=tag>
                                                <span class="c-tag">{tag}</span>
                                                <span class="path">{path}</span>
                                                <span class="muted">{facts}</span>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        }
                    })
            }}
        </li>
    }
}

/// The running set-aside or put-back and its Stop button, then what it came to and what it
/// could not do. The markup of Tags & names' card (`tidy.rs`), which it must stay alike.
#[component]
fn Job(job: Memo<WorkStatus>, rev: RwSignal<u32>) -> impl IntoView {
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
            if let Err(e) = http::post_empty("/api/duplicates/stop").await {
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
                    (!summary.is_empty()).then(|| view! { <p class="job-end" role="status">{summary}</p> })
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

/// One group's copies, side by side: the copy to keep, the others flagged.
#[component]
fn Compare(
    sel: RwSignal<Option<DupGroup>>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
    data: RwSignal<Option<Result<DupOverview, String>>>,
    sort: RwSignal<usize>,
) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let live = expect_context::<Live>();
    let open = RwSignal::new(false);
    let keep = RwSignal::new(0usize);
    let dragging = RwSignal::new(None::<u32>);
    let playing = Memo::new(move |_| {
        live.player
            .with(|p| p.current.as_ref().map(|t| t.uri.clone()))
    });
    let to_compare = move || {
        data.with_untracked(|d| match d {
            Some(Ok(o)) => ordered(o.groups.clone(), sort.get_untracked())
                .into_iter()
                .filter(|g| !g.all_same())
                .collect::<Vec<_>>(),
            _ => Vec::new(),
        })
    };
    let next = move || {
        let now = sel.with_untracked(|g| g.as_ref().map(|g| g.id.clone()));
        let queue = to_compare();
        let at = queue.iter().position(|g| Some(&g.id) == now.as_ref());
        sel.set(at.and_then(|i| queue.into_iter().nth(i + 1)));
    };
    Effect::new(move |_| {
        let g = sel.get();
        if let Some(g) = &g {
            keep.set(g.keep);
        }
        open.set(g.is_some());
    });
    Effect::new(move |_| {
        if !open.get() && sel.with_untracked(Option::is_some) {
            sel.set(None);
        }
    });
    let done = move || {
        next();
        bump(rev);
    };
    view! {
        <Sheet open=open title="Compare copies">
            {move || {
                sel.get()
                    .map(|g| {
                        let copies: Vec<(usize, tonearm_proto::duplicates::DupCopy)> = g
                            .copies
                            .iter()
                            .cloned()
                            .enumerate()
                            .filter(|(_, c)| !c.flagged)
                            .collect();
                        let paths: Vec<String> = copies.iter().map(|(_, c)| c.path.clone()).collect();
                        let id = g.id.clone();
                        let queue = to_compare();
                        let place = queue
                            .iter()
                            .position(|q| q.id == g.id)
                            .map(|i| (i + 1, queue.len()));
                        let group = StoredValue::new(paths.clone());
                        view! {
                            {place
                                .map(|(i, n)| {
                                    view! {
                                        <p class="dup-place">
                                            <span class="muted">{format!("{i} of {n} to compare")}</span>
                                            {(i < n)
                                                .then(|| {
                                                    view! {
                                                        <button class="btn ghost sm" type="button" on:click=move |_| next()>
                                                            "Skip"
                                                        </button>
                                                    }
                                                })}
                                        </p>
                                    }
                                })}
                            <p class="rt">{format!("{} \u{b7} {}", g.title, g.artist)}</p>
                            <p class="muted">{g.reasons.join(" \u{b7} ")}</p>
                            <p class="muted">{g.keep_why.clone()}</p>
                            <ul class="list dup">
                                {copies
                                    .into_iter()
                                    .map(|(i, c)| {
                                        let uri = c.path.clone();
                                        let (mine, dur) = (c.path.clone(), c.ms);
                                        let on = Memo::new(move |_| playing.with(|u| u.as_deref() == Some(mine.as_str())));
                                        let play = move |_| {
                                            let same_song = playing
                                                .with_untracked(|u| {
                                                    u.as_ref().is_some_and(|u| group.with_value(|g| g.contains(u)))
                                                });
                                            let at = live.elapsed_ms.get_untracked();
                                            let resume = (same_song && at > 0)
                                                .then(|| {
                                                    Callback::new(move |failed: Option<String>| {
                                                        if failed.is_none() {
                                                            conn.command(Command::Seek { ms: at }, None);
                                                        }
                                                    })
                                                });
                                            conn.command(
                                                Command::LibraryPlay {
                                                    item: LibItem::Track { uri: uri.clone() },
                                                    shuffle: false,
                                                    from: None,
                                                },
                                                resume,
                                            );
                                        };
                                        let mut facts = vec![c.format.clone(), fmt_ms(c.ms)];
                                        if c.bytes > 0 {
                                            facts.push(fmt_bytes(c.bytes));
                                        }
                                        if c.same > 0 {
                                            facts.push("same audio".to_owned());
                                        }
                                        view! {
                                            <li class="copy" class:on=move || on.get()>
                                                <label class="pick">
                                                    <input
                                                        type="radio"
                                                        name="keep"
                                                        prop:checked=move || keep.get() == i
                                                        on:change=move |_| keep.set(i)
                                                    />
                                                    <span class="rt">
                                                        {c.album.clone()}
                                                        <small>{facts.join(" \u{b7} ")}</small>
                                                        <small class="muted path">{folder(&c.path).to_owned()}</small>
                                                    </span>
                                                </label>
                                                <button class="btn ghost sm" type="button" aria-label=format!("Play the copy in {}", c.album) on:click=play>
                                                    <Ic n="play"/>
                                                </button>
                                                {
                                                    let uri = c.path.clone();
                                                    move || {
                                                        if on.get() {
                                                            view! {
                                                                <div class="dup-seek">
                                                                    <SeekBar dur=Some(dur) dragging=dragging live=live conn=conn/>
                                                                    <span class="p-time">
                                                                        <span>
                                                                            {move || fmt_ms(dragging.get().unwrap_or_else(|| live.elapsed_ms.get()))}
                                                                        </span>
                                                                        <span>{fmt_ms(dur)}</span>
                                                                    </span>
                                                                </div>
                                                            }
                                                                .into_any()
                                                        } else {
                                                            view! { <Wave uri=uri.clone()/> }.into_any()
                                                        }
                                                    }
                                                }
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                            <p class="muted">"Play plays the copy now in the room, from where the other copy was; drag its bar to hear another passage. The copy you keep stays; the others are flagged and hidden from the library."</p>
                            <div class="btns">
                                <button
                                    class="btn ghost"
                                    type="button"
                                    disabled=move || !writable.get()
                                    on:click=move |_| send("/api/duplicates/dismiss", Some(json!({ "id": id.clone() })), done)
                                >
                                    "Not duplicates"
                                </button>
                                <button
                                    class="btn"
                                    type="button"
                                    disabled=move || !writable.get()
                                    on:click=move |_| {
                                        let kept = g.copies.get(keep.get_untracked()).map(|c| c.path.clone());
                                        let others: Vec<String> = paths
                                            .iter()
                                            .filter(|p| Some(*p) != kept.as_ref())
                                            .cloned()
                                            .collect();
                                        send("/api/duplicates/flag", Some(json!({ "paths": others })), done);
                                    }
                                >
                                    "Keep this one, flag the others"
                                </button>
                            </div>
                        }
                    })
            }}
        </Sheet>
    }
}

/// The flagged copies (Unflag) or those set aside (Put back, Delete for good).
#[component]
fn Listed(
    url: &'static str,
    rev: RwSignal<u32>,
    ask: RwSignal<Option<Ask>>,
    writable: Signal<bool>,
) -> impl IntoView {
    let aside = url.ends_with("aside");
    let list = RwSignal::new(None::<Result<DupList, String>>);
    let selected = RwSignal::new(Picked::default());
    Effect::new(move |_| {
        rev.get();
        spawn_local(async move {
            let r = http::get::<DupList>(url).await.map_err(|e| e.text);
            if let Ok(l) = &r {
                selected.try_update(|s| s.0.retain(|p| l.items.iter().any(|i| &i.path == p)));
            }
            list.try_set(Some(r));
        });
    });
    let (verb, action) = if aside {
        ("Put back", "/api/duplicates/put-back")
    } else {
        ("Unflag", "/api/duplicates/unflag")
    };
    move || match list.get() {
        None => view! { <p class="muted" role="status">"Loading…"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Some(Ok(l)) if l.items.is_empty() => {
            let words = if aside {
                "Nothing is set aside."
            } else {
                "No copy is flagged."
            };
            view! { <p class="muted">{words}</p> }.into_any()
        }
        Some(Ok(l)) => {
            let n = l.items.len();
            let empty = Ask {
                text: format!(
                    "Delete {} ({}) for good? This cannot be undone.",
                    plural(n, "file set aside", "files set aside"),
                    fmt_bytes(l.bytes),
                ),
                button: "Delete for good",
                url: "/api/duplicates/empty",
                body: None,
                next: None,
            };
            view! {
                <h2 class="big-h">{format!("{} \u{b7} {}", plural(n, "copy", "copies"), fmt_bytes(l.bytes))}</h2>
                {aside
                    .then(|| {
                        view! {
                            <button
                                class="btn"
                                type="button"
                                disabled=move || !writable.get()
                                on:click=move |_| ask.set(Some(empty.clone()))
                            >
                                "Delete for good"
                            </button>
                        }
                    })}
                {
                    let all_on = move || selected.with(|s| s.0.len() == n);
                    let chosen = move || selected.with(|s| s.0.len());
                    let chosen_bytes = move || {
                        selected.with(|s| {
                            list.with_untracked(|l| match l {
                                Some(Ok(l)) => l.items.iter().filter(|i| s.has(&i.path)).map(|i| i.bytes).sum::<u64>(),
                                _ => 0,
                            })
                        })
                    };
                    view! {
                        <div class="ctbl-head">
                            <input
                                class="c-sel"
                                type="checkbox"
                                aria-label="Select every copy listed"
                                prop:checked=all_on
                                on:change=move |_| {
                                    let on = all_on();
                                    selected
                                        .update(|s| {
                                            s.0.clear();
                                            if !on {
                                                list.with_untracked(|l| {
                                                    if let Some(Ok(l)) = l {
                                                        s.0.extend(l.items.iter().map(|i| i.path.clone()));
                                                    }
                                                });
                                            }
                                        });
                                }
                            />
                            <span class="grow">{if aside { "Song \u{b7} where it was" } else { "Song \u{b7} file" }}</span>
                            <span>{if aside { "Size \u{b7} set aside" } else { "Size \u{b7} flagged" }}</span>
                        </div>
                        <ul class="ctbl lst" aria-label=if aside { "Copies set aside" } else { "Copies flagged" }>
                            {l
                                .items
                                .into_iter()
                                .map(|i| {
                                    let path = i.path.clone();
                                    let key = i.path.clone();
                                    let key2 = i.path.clone();
                                    let meta = [fmt_bytes(i.bytes), when(i.since_ms)]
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
                                                    aria-label=format!("Select {}", i.path)
                                                    prop:checked=move || selected.with(|s| s.has(&key))
                                                    on:change=move |_| {
                                                        selected.update(|s| s.toggle(&key2))
                                                    }
                                                />
                                                <span class="c-main">
                                                    <span>
                                                        {i.title.clone()}
                                                        {(!i.artist.is_empty())
                                                            .then(|| view! { <span class="muted">" \u{b7} " {i.artist.clone()}</span> })}
                                                    </span>
                                                    <small>{i.path.clone()}</small>
                                                    <small class="c-found">{meta.clone()}</small>
                                                </span>
                                                <span class="c-meta">{meta}</span>
                                                <span class="c-act">
                                                    <button
                                                        class="btn ghost"
                                                        type="button"
                                                        disabled=move || !writable.get()
                                                        on:click=move |_| {
                                                            send(action, Some(json!({ "paths": [path.clone()] })), move || bump(rev));
                                                        }
                                                    >
                                                        {verb}
                                                    </button>
                                                </span>
                                            </div>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                        {move || {
                            let n = chosen();
                            (n > 0)
                                .then(|| {
                                    view! {
                                        <div class="ctbl-bar" role="region" aria-label="Selection">
                                            <span class="grow">{format!("{n} selected \u{b7} {}", fmt_bytes(chosen_bytes()))}</span>
                                            <button
                                                class="btn"
                                                type="button"
                                                disabled=move || !writable.get()
                                                on:click=move |_| {
                                                    let paths = selected.get_untracked().0;
                                                    selected.set(Default::default());
                                                    send(action, Some(json!({ "paths": paths })), move || bump(rev));
                                                }
                                            >
                                                {format!("{verb} {n}")}
                                            </button>
                                            <button class="btn ghost" type="button" on:click=move |_| selected.set(Default::default())>
                                                "Clear"
                                            </button>
                                        </div>
                                    }
                                })
                        }}
                    }
                }
            }
                .into_any()
        }
    }
}

#[component]
fn Confirm(ask: RwSignal<Option<Ask>>, rev: RwSignal<u32>) -> impl IntoView {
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
        let Some((url, body)) = a.next else {
            return send(a.url, a.body, move || bump(rev));
        };
        let st = store();
        spawn_local(async move {
            let first = match &a.body {
                Some(b) => http::post(a.url, b).await,
                None => http::post_empty(a.url).await,
            };
            match first {
                Ok(_) => send_from(st, url, Some(body), move || bump(rev)),
                Err(e) => {
                    st.flash(&e.text);
                    bump(rev);
                }
            }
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
