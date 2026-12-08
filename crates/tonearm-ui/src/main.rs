//! Tonearm web interface: Leptos CSR, mounted over the static skeleton that
//! `index.html` paints before any WASM has loaded.

mod app;
mod auto;
mod http;
mod keys;
mod lazy;
mod library;
mod live;
mod media;
mod now_playing;
mod perf;
mod preview;
mod room;
mod route;
mod station;
mod ui;
mod views;
mod ws;

use leptos::mount::mount_to;
use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::HtmlElement;

fn main() {
    let Some(root) = document()
        .get_element_by_id("app")
        .and_then(|el| el.dyn_into::<HtmlElement>().ok())
    else {
        return;
    };

    // Clear and mount in the same task: the browser never paints the gap, and
    // the app renders into the same fixed boxes as the skeleton (no layout shift).
    perf::mark("ta:swap-start");
    root.set_inner_html("");
    mount_to(root, app::App).forget();
    perf::mark("ta:mounted");
    measure_swap();

    // Interactive = mounted and handlers attached, i.e. after the first frame.
    request_animation_frame(|| perf::mark("ta:interactive"));
}

fn measure_swap() {
    if let Some(p) = web_sys::window().and_then(|w| w.performance()) {
        let _ = p.measure_with_start_mark_and_end_mark("ta:swap", "ta:swap-start", "ta:mounted");
    }
}
