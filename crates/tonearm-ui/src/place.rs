use std::cell::RefCell;
use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{Element, HtmlElement, ResizeObserver};

use crate::trail::{Anchor, Place};

const HOLD: Duration = Duration::from_secs(5);
const PROBE_STEP: f64 = 24.0;

struct Restore {
    place: Place,
    observer: ResizeObserver,
    end: Option<TimeoutHandle>,
    _on_resize: Closure<dyn FnMut()>,
}

thread_local! {
    static RESTORE: RefCell<Option<Restore>> = const { RefCell::new(None) };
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
    RESTORE.with_borrow(|r| r.as_ref().map(|r| r.place.clone()))
}

pub fn cancel() {
    if let Some(restore) = RESTORE.take() {
        restore.observer.disconnect();
        if let Some(end) = restore.end {
            end.clear();
        }
    }
}

pub fn restore(place: Place) {
    cancel();
    let Some(main) = document().get_element_by_id("main") else {
        return;
    };
    let target = place.clone();
    let on_resize = Closure::<dyn FnMut()>::new(move || apply(&target));
    let Ok(observer) = ResizeObserver::new(on_resize.as_ref().unchecked_ref()) else {
        return;
    };
    observer.observe(&main);
    let end = set_timeout_with_handle(cancel, HOLD).ok();
    RESTORE.set(Some(Restore {
        place,
        observer,
        end,
        _on_resize: on_resize,
    }));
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

fn apply(place: &Place) {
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
}
