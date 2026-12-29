use std::cell::RefCell;
use std::collections::VecDeque;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::Value;
use tonearm_proto::tidy::Work;
use wasm_bindgen_futures::JsFuture;

use super::tidy::Writes;
use crate::http;
use crate::ui::bump;

pub(super) const POLL_MS: i32 = 300;

pub(super) async fn pause(ms: i32) {
    let wait = js_sys::Promise::new(&mut |done, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&done, ms);
    });
    let _ = JsFuture::from(wait).await;
}

async fn idle() -> Result<Work, String> {
    loop {
        let work = http::get::<Work>("/api/tidy/work").await;
        match work {
            Ok(work) if work.status.running => pause(POLL_MS).await,
            work => return work.map_err(|e| e.text),
        }
    }
}

pub(super) async fn written(w: Writes, url: &str, body: &Value) -> Result<(), String> {
    idle().await?;
    http::post(url, body).await.map_err(|e| e.text)?;
    pause(POLL_MS).await;
    let work = idle().await;
    bump(w.poll);
    work?.status.failed.into_iter().next().map_or(Ok(()), Err)
}

struct Task {
    w: Writes,
    url: String,
    body: Value,
    done: Box<dyn FnOnce(Result<(), String>)>,
}

thread_local! {
    static TASKS: RefCell<VecDeque<Task>> = const { RefCell::new(VecDeque::new()) };
    static BUSY: RefCell<bool> = const { RefCell::new(false) };
}

fn warn(e: web_sys::BeforeUnloadEvent) {
    e.prevent_default();
    e.set_return_value("Albums are still waiting to be written.");
}

pub(super) fn queue(
    w: Writes,
    url: String,
    body: Value,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    TASKS.with_borrow_mut(|q| {
        q.push_back(Task {
            w,
            url,
            body,
            done: Box::new(done),
        });
    });
    if BUSY.replace(true) {
        return;
    }
    let leaving = window_event_listener(leptos::ev::beforeunload, warn);
    spawn_local(async move {
        while let Some(t) = TASKS.with_borrow_mut(VecDeque::pop_front) {
            let how = written(t.w, &t.url, &t.body).await;
            (t.done)(how);
        }
        BUSY.set(false);
        leaving.remove();
    });
}
