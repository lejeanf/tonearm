use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::tidy::{BatchInfo, LogLine, LogResult, RunLog, WorkStatus, grouped};

use super::tidy::{Writes, state_of};
use super::tidy_changes::BatchDetail;
use crate::auto::{browser_offset, now_ms, when_text};
use crate::http;

const ROWS: usize = 500;
const ASK_EVERY_MS: u64 = 1000;

pub(super) fn head(s: &WorkStatus) -> String {
    let (done, total) = (grouped(s.done), grouped(s.total));
    match (s.what.as_str(), s.total) {
        ("", _) => "Starting\u{2026}".to_owned(),
        (what, 0) => format!("{what}\u{2026}"),
        ("Preparing", _) => "Preparing\u{2026}".to_owned(),
        ("Finishing earlier writes", _) => "Finishing earlier writes\u{2026}".to_owned(),
        ("Renaming", t) => format!(
            "Renaming \u{b7} {}%",
            u64::from(s.done) * 100 / u64::from(t)
        ),
        ("Writing tags", _) if s.albums_total > 1 => format!(
            "Fixing album {} of {} \u{b7} {done} of {total} tracks",
            grouped((s.albums_done + 1).min(s.albums_total)),
            grouped(s.albums_total),
        ),
        ("Writing tags", _) => format!("Writing tags {done} of {total} tracks"),
        (what, _) => format!("{what} {done} of {total}\u{2026}"),
    }
}

pub(super) fn line(s: &WorkStatus) -> String {
    match s.what.as_str() {
        "Preparing" | "Renaming" => String::new(),
        "Writing tags" if s.albums_total > 1 => s.current_album.clone(),
        _ => s.current.clone(),
    }
}

fn time_left(since_ms: u64, first: u32, now: u64, done: u32, total: u32) -> Option<String> {
    let elapsed = now.saturating_sub(since_ms);
    let gained = done.saturating_sub(first);
    if elapsed < 5000 || gained < 10 {
        return None;
    }
    let secs = elapsed * u64::from(total.saturating_sub(done)) / u64::from(gained) / 1000;
    Some(match secs {
        0..60 => "less than a minute".to_owned(),
        s => format!("about {} min", (s + 30) / 60),
    })
}

fn clock(ms: u64, offset_mins: i32) -> String {
    let local = ms.saturating_add_signed(i64::from(offset_mins) * 60_000);
    let secs = local / 1000 % 86_400;
    format!("{:02}:{:02}:{:02}", secs / 3600, secs / 60 % 60, secs % 60)
}

fn name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, file)| file)
}

fn outcome(l: &LogLine) -> (&'static str, String) {
    match l.result {
        LogResult::Moved => ("ok", "moved".to_owned()),
        LogResult::Written => ("ok", "written".to_owned()),
        LogResult::Left => ("dim", format!("left alone: {}", l.why)),
        LogResult::Failed => ("bad", format!("failed: {}", l.why)),
    }
}

fn entry(l: LogLine) -> impl IntoView {
    let what = match l.album.as_str() {
        "" => name(&l.file).to_owned(),
        album => format!("{album}, {}", name(&l.file)),
    };
    let (tone, result) = outcome(&l);
    view! {
        <li>
            <time>{clock(l.at_ms, browser_offset(l.at_ms))}</time>
            <span>{what}</span>
            <em class=tone>{result}</em>
        </li>
    }
}

fn change(b: BatchInfo) -> impl IntoView {
    let now = now_ms();
    let when = when_text(b.id, now, browser_offset(b.id), browser_offset(now));
    let id = b.id;
    let open = RwSignal::new(false);
    view! {
        <li class="earlier">
            <time>{when}</time>
            <button class="link" type="button" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                {b.label.clone()}
            </button>
            <em class="dim">{state_of(&b)}</em>
            <Show when=move || open.get()>
                <div class="earlier-detail">
                    <BatchDetail id=id/>
                </div>
            </Show>
        </li>
    }
}

#[component]
pub(super) fn Run(w: Writes) -> impl IntoView {
    let status = w.status;
    let what = Memo::new(move |_| status.with(|s| s.what.clone()));
    let renaming = Memo::new(move |_| what.with(|w| w == "Renaming"));
    let logged = Memo::new(move |_| {
        what.with(|w| matches!(w.as_str(), "Renaming" | "Writing tags" | "Undoing"))
    });
    let open = RwSignal::new(false);
    view! {
        <div class="run-body">
            <Show when=move || renaming.get()>
                <Counts w=w/>
            </Show>
            <Show when=move || logged.get() || open.get()>
                <button class="link" type="button" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                    {move || if open.get() { "Hide log" } else { "Show log" }}
                </button>
            </Show>
            <Show when=move || open.get()>
                <Log w=w/>
            </Show>
        </div>
    }
}

#[component]
pub(super) fn Earlier(w: Writes) -> impl IntoView {
    let open = RwSignal::new(false);
    view! {
        <section class="run-earlier" aria-label="Earlier changes">
            <button class="link" type="button" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                {move || if open.get() { "Hide log" } else { "Show log" }}
            </button>
            <Show when=move || open.get()>
                <Log w=w/>
            </Show>
        </section>
    }
}

#[component]
fn Counts(w: Writes) -> impl IntoView {
    let status = w.status;
    let since = StoredValue::new((now_ms(), status.with_untracked(|s| s.done)));
    let left = Memo::new(move |_| {
        status.with(|s| {
            let (at, first) = since.get_value();
            time_left(at, first, now_ms(), s.done, s.total)
        })
    });
    let count = move |label: &'static str, tone: &'static str, value: Signal<String>| {
        view! {
            <div class="count">
                <dd class=tone>{move || value.get()}</dd>
                <dt>{label}</dt>
            </div>
        }
    };
    view! {
        <dl class="run-counts">
            {count(
                "files renamed",
                "",
                Signal::derive(move || {
                    status.with(|s| format!("{} / {}", grouped(s.done), grouped(s.total)))
                }),
            )}
            {count("moved", "ok", Signal::derive(move || status.with(|s| grouped(s.moved))))}
            {count("failed", "bad", Signal::derive(move || status.with(|s| grouped(s.errors))))}
            {count("time left", "", Signal::derive(move || left.get().unwrap_or_else(|| "\u{2014}".into())))}
        </dl>
        <p class="run-now">
            <span>{move || status.with(|s| s.current_album.clone())}</span>
            <span>
                {move || {
                    status.with(|s| {
                        (!s.current_to.is_empty())
                            .then(|| format!("{} \u{2192} {}", name(&s.current), s.current_to))
                    })
                }}
            </span>
        </p>
    }
}

#[component]
fn Log(w: Writes) -> impl IntoView {
    let lines = RwSignal::new(Vec::<LogLine>::new());
    let run = StoredValue::new(0u64);
    let asked_at = StoredValue::new(0u64);
    let waiting = StoredValue::new(false);
    let fetch = move || {
        asked_at.set_value(now_ms());
        let after = lines.try_with_untracked(|l| l.last().map(|l| l.n));
        spawn_local(async move {
            let url = format!("/api/tidy/log?after={}", after.flatten().unwrap_or(0));
            let Ok(new) = http::get::<RunLog>(&url).await else {
                return;
            };
            let same = run.try_get_value() == Some(new.run);
            run.try_set_value(new.run);
            lines.try_update(|l| {
                if !same {
                    l.clear();
                }
                let last = l.last().map_or(0, |l| l.n);
                l.extend(new.lines.into_iter().filter(|x| x.n > last));
                l.drain(..l.len().saturating_sub(ROWS));
            });
        });
    };
    let done = Memo::new(move |_| w.status.with(|s| s.done));
    Effect::new(move |_| {
        done.get();
        if waiting.get_value() {
            return;
        }
        let since = now_ms().saturating_sub(asked_at.get_value());
        if since >= ASK_EVERY_MS {
            fetch();
            return;
        }
        waiting.set_value(true);
        set_timeout(
            move || {
                if waiting.try_set_value(false).is_none() {
                    fetch();
                }
            },
            Duration::from_millis(ASK_EVERY_MS - since),
        );
    });
    let older = RwSignal::new(Vec::<BatchInfo>::new());
    let more = RwSignal::new(true);
    let recent = Memo::new(move |_| {
        w.work
            .with(|o| o.as_ref().map(|o| o.batches.clone()).unwrap_or_default())
    });
    let ask_older = move |_| {
        let last = older
            .with_untracked(|o| o.last().map(|b| b.id))
            .or_else(|| recent.with_untracked(|r| r.last().map(|b| b.id)));
        let Some(before) = last else {
            return;
        };
        spawn_local(async move {
            let url = format!("/api/tidy/batches?before={before}");
            if let Ok(new) = http::get::<Vec<BatchInfo>>(&url).await {
                more.try_set(!new.is_empty());
                older.try_update(|o| o.extend(new));
            }
        });
    };
    view! {
        <ul class="run-log" aria-label="Log" tabindex="0">
            {move || lines.get().into_iter().rev().map(entry).collect_view()}
            <For
                each=move || { recent.get().into_iter().chain(older.get()).collect::<Vec<_>>() }
                key=|b| (b.id, b.undone, b.unfinished)
                children=change
            />
            <Show when=move || more.get() && recent.with(|r| !r.is_empty())>
                <li>
                    <button class="link" type="button" on:click=ask_older>"Older"</button>
                </li>
            </Show>
        </ul>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(what: &str, done: u32, total: u32) -> WorkStatus {
        WorkStatus {
            running: true,
            what: what.into(),
            done,
            total,
            current: "A/B/01.flac".into(),
            current_album: "A \u{b7} B".into(),
            ..WorkStatus::default()
        }
    }

    #[test]
    fn a_job_that_waits_for_earlier_writes_says_so_without_a_count() {
        assert_eq!(
            head(&at("Finishing earlier writes", 0, 4)),
            "Finishing earlier writes\u{2026}"
        );
    }

    #[test]
    fn the_card_counts_albums_and_tracks_for_a_bulk_fix_only() {
        let bulk = WorkStatus {
            albums_done: 4,
            albums_total: 12,
            ..at("Writing tags", 56, 143)
        };
        assert_eq!(head(&bulk), "Fixing album 5 of 12 \u{b7} 56 of 143 tracks");
        assert_eq!(line(&bulk), "A \u{b7} B");
        let last = WorkStatus {
            albums_done: 12,
            ..bulk.clone()
        };
        assert!(head(&last).starts_with("Fixing album 12 of 12"));
        let one = WorkStatus {
            albums_total: 1,
            ..at("Writing tags", 3, 14)
        };
        assert_eq!(head(&one), "Writing tags 3 of 14 tracks");
        assert_eq!(line(&one), "A/B/01.flac");
    }

    #[test]
    fn a_rename_shows_a_share_and_the_steps_around_it_only_their_name() {
        assert_eq!(head(&at("Renaming", 312, 1204)), "Renaming \u{b7} 25%");
        assert_eq!(head(&at("Preparing", 1, 3)), "Preparing\u{2026}");
        assert_eq!(head(&at("Undoing", 1, 3)), "Undoing 1 of 3\u{2026}");
        assert_eq!(head(&at("", 0, 0)), "Starting\u{2026}");
        assert_eq!(line(&at("Renaming", 1, 3)), "");
    }

    #[test]
    fn time_left_waits_for_five_seconds_and_ten_files() {
        assert_eq!(time_left(0, 0, 4999, 100, 1000), None);
        assert_eq!(time_left(0, 90, 60_000, 99, 1000), None);
        assert_eq!(
            time_left(1000, 10, 11_000, 110, 2110).as_deref(),
            Some("about 3 min")
        );
        assert_eq!(
            time_left(0, 0, 10_000, 100, 200).as_deref(),
            Some("less than a minute")
        );
    }

    #[test]
    fn a_line_tells_its_time_and_what_became_of_the_file() {
        assert_eq!(clock(52_327_000, 0), "14:32:07");
        assert_eq!(clock(52_327_000, 120), "16:32:07");
        let line = LogLine {
            n: 1,
            at_ms: 0,
            album: String::new(),
            file: "A/B/07 Night Bus.mp3".into(),
            to: String::new(),
            result: LogResult::Failed,
            why: "file in use".into(),
        };
        assert_eq!(outcome(&line), ("bad", "failed: file in use".to_owned()));
        assert_eq!(name(&line.file), "07 Night Bus.mp3");
    }
}
