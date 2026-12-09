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
mod preload;
mod preview;
mod room;
mod route;
mod station;
mod trail;
mod ui;
mod views;
mod ws;

use std::time::Duration;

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

    // The skeleton stays until the opening page's code is here, so nothing is painted half built.
    wasm_bindgen_futures::spawn_local(async move {
        lazy::load_for(app::current_route()).await;

        // Clear and mount in the same task so the browser never paints the gap.
        perf::mark("ta:swap-start");
        root.set_inner_html("");
        mount_to(root, app::App).forget();
        perf::mark("ta:mounted");
        measure_swap();

        // Interactive means after the first frame.
        request_animation_frame(|| {
            perf::mark("ta:interactive");
            set_timeout(lazy::prefetch, Duration::ZERO);
        });
    });
}

fn measure_swap() {
    if let Some(p) = web_sys::window().and_then(|w| w.performance()) {
        let _ = p.measure_with_start_mark_and_end_mark("ta:swap", "ta:swap-start", "ta:mounted");
    }
}
