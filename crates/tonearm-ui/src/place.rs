use std::cell::{Cell, RefCell};

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement};

use crate::perf;
use crate::trail::{Anchor, Place};

const HOLD_MS: f64 = 5_000.0;
const PROBE_STEP: f64 = 24.0;

thread_local! {
    static RUN: Cell<u32> = const { Cell::new(0) };
    static PENDING: RefCell<Option<Place>> = const { RefCell::new(None) };
}

fn shell() -> Option<HtmlElement> {
    document()
        .query_selector(".shell")
        .ok()
        .flatten()
        .and_then(|e| e.dyn_into().ok())
}

fn under_sticky(frame_top: f64) -> f64 {
    document()
        .query_selector(".msticky")
        .ok()
        .flatten()
        .map_or(frame_top, |e| e.get_bounding_client_rect().bottom())
}

fn anchor_in(shell: &HtmlElement) -> Option<Anchor> {
    let frame = shell.get_bounding_client_rect();
    let under = under_sticky(frame.top());
    let mut y = under + 1.0;
    while y < frame.bottom() {
        for at in [0.2, 0.5, 0.8] {
            let x = frame.left() + frame.width() * at;
            let link = document()
                .element_from_point(x as f32, y as f32)
                .and_then(|e| e.closest("#main a[href]").ok().flatten())
                .filter(|a| a.get_bounding_client_rect().top() >= under);
            if let Some(link) = link
                && let Some(href) = link.get_attribute("href")
            {
                return Some(Anchor {
                    href,
                    top: link.get_bounding_client_rect().top() - frame.top(),
                });
            }
        }
        y += PROBE_STEP;
    }
    None
}

pub fn read() -> Option<Place> {
    let shell = shell()?;
    let y = shell.scroll_top();
    let anchor = (y > 0).then(|| anchor_in(&shell)).flatten();
    Some(Place { y, anchor })
}

pub fn pending() -> Option<Place> {
    PENDING.with_borrow(Clone::clone)
}

pub fn cancel() {
    RUN.set(RUN.get().wrapping_add(1));
    PENDING.set(None);
}

pub fn restore(place: Place) {
    cancel();
    PENDING.set(Some(place.clone()));
    step(place, RUN.get(), perf::now());
}

pub fn stop_on_input() {
    let _ = window_event_listener(leptos::ev::pointerdown, |_| cancel());
    let _ = window_event_listener(leptos::ev::wheel, |_| cancel());
    let _ = window_event_listener(leptos::ev::touchstart, |_| cancel());
    let _ = window_event_listener(leptos::ev::keydown, |_| cancel());
}

fn drawn(shell: &HtmlElement, anchor: &Anchor, y: i32) -> Option<Element> {
    let found = shell
        .query_selector_all(&format!("#main a[href=\"{}\"]", anchor.href))
        .ok()?;
    let top = shell.get_bounding_client_rect().top();
    let was = f64::from(y) + anchor.top;
    let far = |e: &Element| {
        (e.get_bounding_client_rect().top() - top + f64::from(shell.scroll_top()) - was).abs()
    };
    (0..found.length())
        .filter_map(|i| found.item(i)?.dyn_into::<Element>().ok())
        .filter(|e| {
            e.get_bounding_client_rect().height() > 0.0
                && e.closest(".msticky").ok().flatten().is_none()
        })
        .min_by(|a, b| far(a).total_cmp(&far(b)))
}

fn step(place: Place, run: u32, since: f64) {
    request_animation_frame(move || {
        if RUN.get() != run {
            return;
        }
        let Some(shell) = shell() else {
            return;
        };
        let link = place
            .anchor
            .as_ref()
            .and_then(|a| drawn(&shell, a, place.y));
        let target = match (&link, &place.anchor) {
            (Some(link), Some(a)) => {
                let off = link.get_bounding_client_rect().top()
                    - shell.get_bounding_client_rect().top()
                    - a.top;
                shell.scroll_top() + off.round() as i32
            }
            _ => place.y,
        };
        if shell.scroll_top() != target {
            shell.set_scroll_top(target);
        }
        if perf::now() - since > HOLD_MS {
            PENDING.set(None);
            return;
        }
        step(place, run, since);
    });
}
