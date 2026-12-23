use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::tidy::{Blocked, WorkStatus, grouped};

use crate::http;
use crate::route::Route;
use crate::ui::store;

#[component]
pub fn JobCard(
    status: Memo<WorkStatus>,
    stop: &'static str,
    #[prop(optional)] retry: Option<&'static str>,
    #[prop(optional)] on_retry: Option<Callback<bool>>,
    #[prop(optional)] line: Option<fn(&WorkStatus) -> String>,
    #[prop(optional)] head: Option<fn(&WorkStatus) -> String>,
    #[prop(optional)] body: Option<Callback<(), AnyView>>,
    #[prop(optional)] stopping: Option<fn(&WorkStatus) -> &'static str>,
    #[prop(optional)] held: Option<Callback<Blocked, AnyView>>,
    #[prop(optional)] trash_link: bool,
) -> impl IntoView {
    let line = line.unwrap_or(current_and_failed);
    let stopping_words = stopping.unwrap_or(after_this_file);
    let head = head.unwrap_or(what_and_counts);
    let st = store();
    let running = Memo::new(move |_| status.with(|s| s.running));
    let stoppable = Memo::new(move |_| status.with(|s| s.stoppable));
    let summary = Memo::new(move |_| status.with(|s| s.summary.clone()));
    let left = Memo::new(move |_| status.with(|s| s.retry));
    let failed = Memo::new(move |_| status.with(|s| s.failed.clone()));
    let blocked = Memo::new(move |_| {
        held.map(|_| status.with(|s| s.held.clone()))
            .unwrap_or_default()
    });
    let stop_clicked = RwSignal::new(false);
    let retry_clicked = RwSignal::new(false);
    Effect::new(move |_| {
        status.track();
        retry_clicked.set(false);
        if !running.get() {
            stop_clicked.set(false);
        }
    });
    let is_stopping = move || stop_clicked.get() || status.with(|s| s.stopping);
    let ask_stop = move |_| {
        stop_clicked.set(true);
        spawn_local(async move {
            if let Err(e) = http::post_empty(stop).await {
                stop_clicked.try_set(false);
                st.flash(&e.text);
            }
        });
    };
    let again = move |url: &'static str| {
        retry_clicked.set(true);
        if let Some(cb) = on_retry {
            cb.run(true);
        }
        spawn_local(async move {
            if let Err(e) = http::post_empty(url).await {
                retry_clicked.try_set(false);
                if let Some(cb) = on_retry {
                    cb.try_run(false);
                }
                st.flash(&e.text);
            }
        });
    };
    view! {
        <Show
            when=move || running.get()
            fallback=move || {
                move || {
                    let text = summary.get();
                    (!text.is_empty())
                        .then(|| {
                            view! {
                                <p class="job-end" role="status">
                                    {text}
                                    {trash_link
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
                    {move || status.with(head)}
                </p>
                <Show when=move || stoppable.get()>
                    <button class="btn ghost" type="button" disabled=is_stopping on:click=ask_stop>
                        "Stop"
                    </button>
                </Show>
                <progress
                    aria-label="Progress"
                    max=move || status.with(|s| s.total.max(1).to_string())
                    value=move || status.with(|s| (s.total > 0).then(|| s.done.to_string()))
                ></progress>
                <p class="job-sub">
                    {move || {
                        let asked = is_stopping();
                        status.with(|s| if asked { stopping_words(s).to_owned() } else { line(s) })
                    }}
                </p>
                {body.map(|body| body.run(()))}
            </section>
        </Show>
        {retry.map(|url| {
            view! {
                <Show when=move || !running.get() && (left.get() > 0)>
                    <button
                        class="btn sm job-retry"
                        type="button"
                        disabled=move || retry_clicked.get()
                        on:click=move |_| again(url)
                    >
                        {move || format!("Retry failed ({})", grouped(left.get()))}
                    </button>
                </Show>
            }
        })}
        <Show when=move || !running.get() && (failed.with(|f| !f.is_empty()) || blocked.with(|h| !h.is_empty()))>
            <ul class="job-errs" aria-label="Problems" tabindex="0">
                {move || {
                    held.map(|row| blocked.get().into_iter().map(|b| row.run(b)).collect_view())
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

fn what_and_counts(s: &WorkStatus) -> String {
    match (s.what.as_str(), s.total) {
        ("", _) => "Starting\u{2026}".to_owned(),
        (what, 0) => format!("{what}\u{2026}"),
        (what, total) => format!("{what} {} of {}\u{2026}", grouped(s.done), grouped(total)),
    }
}

fn current_and_failed(s: &WorkStatus) -> String {
    let failed = (s.errors > 0).then(|| format!("{} failed", grouped(s.errors)));
    [Some(s.current.clone()).filter(|c| !c.is_empty()), failed]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

fn after_this_file(_: &WorkStatus) -> &'static str {
    "Stopping after this file\u{2026}"
}

#[component]
pub fn StopSearch(
    #[prop(into)] stopping: Signal<bool>,
    on_stop: impl Fn() + 'static,
) -> impl IntoView {
    let asked = RwSignal::new(false);
    let ending = move || asked.get() || stopping.get();
    view! {
        <button
            class="btn ghost"
            type="button"
            disabled=ending
            on:click=move |_| {
                asked.set(true);
                on_stop();
            }
        >
            {move || if ending() { "Stopping\u{2026}" } else { "Stop" }}
        </button>
    }
}
