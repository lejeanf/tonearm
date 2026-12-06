//! `performance.mark` helpers. The budget harness in `e2e/` reads these marks:
//! `ta:skeleton` (set by the inline script), `ta:mounted` and `ta:interactive`.

pub fn mark(name: &str) {
    if let Some(p) = web_sys::window().and_then(|w| w.performance()) {
        // A failing mark must never break the app.
        let _ = p.mark(name);
    }
}

pub fn now() -> f64 {
    web_sys::window()
        .and_then(|w| w.performance())
        .map_or(0.0, |p| p.now())
}
