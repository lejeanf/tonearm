//! Pictures fetched and decoded before they are shown: the rows ahead of a scroll or of the
//! alphabet rail, and the album covers of the artist under the pointer. See
//! docs/ARCHITECTURE.md, "Library scrolling".

use std::cell::RefCell;
use std::collections::{HashSet, VecDeque};
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use wasm_bindgen_futures::JsFuture;
use web_sys::HtmlImageElement;

/// Fetches at a time, so a prediction never holds up a picture that is on screen.
const IN_FLIGHT: usize = 3;
/// Predictions waiting; the oldest are dropped first.
const QUEUED: usize = 48;
/// Decoded pictures held, so the browser keeps them in memory.
const KEPT: usize = 240;

#[derive(Default)]
struct State {
    queue: VecDeque<String>,
    done: HashSet<String>,
    kept: VecDeque<HtmlImageElement>,
    busy: usize,
    waking: bool,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Replaces what was predicted before with `urls`, in order of need. Nothing when the browser
/// asks to save data.
pub fn predict(urls: impl IntoIterator<Item = String>) {
    if crate::lazy::save_data() {
        return;
    }
    STATE.with_borrow_mut(|s| {
        s.queue.clear();
        for u in urls {
            if !u.is_empty() && !s.done.contains(&u) && !s.queue.contains(&u) {
                s.queue.push_back(u);
            }
        }
        s.queue.truncate(QUEUED);
    });
    wake();
}

fn wake() {
    let start = STATE.with_borrow_mut(|s| !std::mem::replace(&mut s.waking, true));
    if !start {
        return;
    }
    let run = || {
        STATE.with_borrow_mut(|s| s.waking = false);
        pump();
    };
    if request_idle_callback_with_handle(run).is_err() {
        set_timeout(run, Duration::from_millis(50));
    }
}

fn pump() {
    loop {
        let next = STATE.with_borrow_mut(|s| {
            if s.busy >= IN_FLIGHT {
                return None;
            }
            let url = s.queue.pop_front()?;
            s.busy += 1;
            s.done.insert(url.clone());
            Some(url)
        });
        let Some(url) = next else { return };
        let Ok(img) = HtmlImageElement::new() else {
            STATE.with_borrow_mut(|s| s.busy -= 1);
            return;
        };
        img.set_decoding("async");
        img.set_src(&url);
        spawn_local(async move {
            let _ = JsFuture::from(img.decode()).await;
            STATE.with_borrow_mut(|s| {
                s.busy -= 1;
                s.kept.push_back(img);
                if s.kept.len() > KEPT {
                    s.kept.pop_front();
                }
            });
            wake();
        });
    }
}
