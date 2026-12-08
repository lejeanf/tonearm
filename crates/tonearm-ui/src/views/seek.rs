//! The seek slider of the full player and the now-playing bar (docs/ARCHITECTURE.md).

use leptos::prelude::*;
use std::fmt::Write as _;
use tonearm_proto::Command;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, KeyboardEvent, PointerEvent, Response};

use crate::live::{Live, fmt_ms};
use crate::ws::Conn;

/// Width of one bar and its gap on screen.
const BAR_PX: f64 = 3.0;
const STEP_MS: u32 = 5_000;
/// A seek never lands closer to the end than this: the end itself starts the next track.
const END_MARGIN_MS: u32 = 1_000;
/// Asks for a waveform that is still being computed, every 2 s, this many times.
const TRIES: u32 = 12;

/// `bars` (at most one per peak) as one path: vertical strokes 4 units apart, mirrored around
/// the middle of a 48-unit box, each the loudest of its slice of the envelope.
fn bars_path(peaks: &[u8], bars: usize) -> String {
    let n = peaks.len();
    let mut d = String::with_capacity(bars * 12);
    for i in 0..bars {
        let lo = i * n / bars;
        let hi = (i + 1) * n / bars;
        let top = peaks[lo..hi].iter().copied().max().unwrap_or(0);
        let h = 4 + usize::from(top) * 42 / 255;
        let _ = write!(d, "M{} {}v{}", i * 4 + 2, (48 - h) / 2, h);
    }
    d
}

enum Fetched {
    Ready(Vec<u8>),
    Wait,
    Gone,
}

async fn fetch(uri: &str) -> Fetched {
    let Some(window) = web_sys::window() else {
        return Fetched::Gone;
    };
    let url = format!(
        "/api/waveform?uri={}",
        String::from(js_sys::encode_uri_component(uri))
    );
    let Ok(resp) = JsFuture::from(window.fetch_with_str(&url)).await else {
        return Fetched::Gone;
    };
    let Ok(resp) = resp.dyn_into::<Response>() else {
        return Fetched::Gone;
    };
    match resp.status() {
        200 => {
            let Ok(promise) = resp.array_buffer() else {
                return Fetched::Gone;
            };
            match JsFuture::from(promise).await {
                Ok(buf) => Fetched::Ready(js_sys::Uint8Array::new(&buf).to_vec()),
                Err(_) => Fetched::Gone,
            }
        }
        202 | 503 => Fetched::Wait,
        _ => Fetched::Gone,
    }
}

async fn pause(ms: i32) {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, ms);
        }
    });
    let _ = JsFuture::from(promise).await;
}

/// The envelope of the current library track, empty while there is none (a stream, a format
/// the server cannot decode, or not yet computed). Fetched again when the track changes.
pub fn use_waveform(live: Live) -> ReadSignal<Vec<u8>> {
    let (peaks, set_peaks) = signal(Vec::<u8>::new());
    let track = Memo::new(move |_| {
        live.player.with(|p| {
            p.current
                .as_ref()
                .filter(|t| t.duration_ms.is_some() && !t.uri.contains("://"))
                .map(|t| t.uri.clone())
        })
    });
    let epoch = StoredValue::new(0u32);
    Effect::new(move |_| {
        let uri = track.get();
        set_peaks.set(Vec::new());
        let mine = epoch.try_update_value(|e| {
            *e += 1;
            *e
        });
        let Some(uri) = uri else { return };
        wasm_bindgen_futures::spawn_local(async move {
            for _ in 0..TRIES {
                match fetch(&uri).await {
                    Fetched::Ready(bytes) => {
                        if epoch.try_get_value() == mine {
                            let _ = set_peaks.try_set(bytes);
                        }
                        return;
                    }
                    Fetched::Gone => return,
                    Fetched::Wait => pause(2000).await,
                }
                if epoch.try_get_value() != mine {
                    return;
                }
            }
        });
    });
    peaks
}

/// Bars in a [`Wave`].
const WAVE_BARS: usize = 120;

/// The waveform of one library file, to compare copies; empty while it is computed or when
/// the server cannot decode it.
#[component]
pub fn Wave(uri: String) -> impl IntoView {
    let (peaks, set_peaks) = signal(Vec::<u8>::new());
    wasm_bindgen_futures::spawn_local(async move {
        for _ in 0..TRIES {
            match fetch(&uri).await {
                Fetched::Ready(bytes) => {
                    let _ = set_peaks.try_set(bytes);
                    return;
                }
                Fetched::Gone => return,
                Fetched::Wait => pause(2000).await,
            }
        }
    });
    move || {
        peaks.with(|p| {
            let bars = WAVE_BARS.min(p.len());
            (bars > 0).then(|| {
                view! {
                    <svg class="wave" viewBox=format!("0 0 {} 48", bars * 4) preserveAspectRatio="none" aria-hidden="true">
                        <path d=bars_path(p, bars)></path>
                    </svg>
                }
            })
        })
    }
}

fn fraction(e: &PointerEvent) -> f64 {
    let Some(el) = e
        .current_target()
        .and_then(|t| t.dyn_into::<Element>().ok())
    else {
        return 0.0;
    };
    let r = el.get_bounding_client_rect();
    if r.width() <= 0.0 {
        return 0.0;
    }
    ((f64::from(e.client_x()) - r.left()) / r.width()).clamp(0.0, 1.0)
}

#[derive(Clone, Copy)]
pub struct Peaks(pub ReadSignal<Vec<u8>>);

/// The slider. A track without a duration (a radio stream) has none.
#[component]
pub fn SeekBar(
    dur: Option<u32>,
    dragging: RwSignal<Option<u32>>,
    live: Live,
    conn: Conn,
    #[prop(optional)] mini: bool,
) -> impl IntoView {
    let Some(dur) = dur.filter(|d| *d > 0) else {
        return ().into_any();
    };
    let Peaks(peaks) = expect_context::<Peaks>();
    on_cleanup(move || {
        let _ = dragging.try_set(None);
    });
    let last = dur.saturating_sub(END_MARGIN_MS);
    let now = move || {
        dragging
            .get()
            .unwrap_or_else(|| live.elapsed_ms.get())
            .min(dur)
    };
    let commit = move |ms: u32| conn.command(Command::Seek { ms: ms.min(last) }, None);
    // As many bars as the slider has room for, known once it is touched.
    let room = RwSignal::new(0usize);
    let bars = Memo::new(move |_| room.get().min(peaks.with(Vec::len)));
    let d = Memo::new(move |_| peaks.with(|p| bars_path(p, bars.get())));
    let wave = move |class: &'static str| {
        view! {
            <svg class=class viewBox=move || format!("0 0 {} 48", bars.get() * 4) preserveAspectRatio="none" aria-hidden="true">
                <path d=move || d.get()></path>
            </svg>
        }
    };
    view! {
        <div
            class="seek"
            class:mini=mini
            class:wf=move || peaks.with(|p| !p.is_empty())
            class:drag=move || dragging.get().is_some()
            role="slider"
            tabindex="0"
            aria-label="Seek"
            aria-valuemin="0"
            aria-valuemax=dur / 1000
            aria-valuenow=move || now() / 1000
            aria-valuetext=move || format!("{} of {}", fmt_ms(now()), fmt_ms(dur))
            style:--p=move || format!("{}%", u64::from(now()) * 100 / u64::from(dur))
            on:pointerdown=move |e: PointerEvent| {
                if e.button() != 0 {
                    return;
                }
                // A pointer must not take the focus: Space would stop meaning play/pause.
                e.prevent_default();
                if let Some(el) = e.current_target().and_then(|t| t.dyn_into::<Element>().ok()) {
                    let _ = el.set_pointer_capture(e.pointer_id());
                    room.set((el.get_bounding_client_rect().width() / BAR_PX) as usize);
                }
                dragging.set(Some((fraction(&e) * f64::from(dur)) as u32));
            }
            on:pointermove=move |e: PointerEvent| {
                if dragging.get_untracked().is_some() {
                    dragging.set(Some((fraction(&e) * f64::from(dur)) as u32));
                }
            }
            on:pointerup=move |_| {
                if let Some(ms) = dragging.get_untracked() {
                    dragging.set(None);
                    commit(ms);
                }
            }
            on:pointercancel=move |_| dragging.set(None)
            on:keydown=move |e: KeyboardEvent| {
                let at = now();
                let to = match e.key().as_str() {
                    "ArrowLeft" | "ArrowDown" => at.saturating_sub(STEP_MS),
                    "ArrowRight" | "ArrowUp" => at.saturating_add(STEP_MS),
                    "Home" => 0,
                    "End" => last,
                    _ => return,
                };
                e.prevent_default();
                commit(to);
            }
        >
            {wave("wv")}
            {wave("wv on")}
            <i class="thumb"></i>
            {move || {
                dragging
                    .get()
                    .map(|ms| view! { <span class="seek-tip" aria-hidden="true">{fmt_ms(ms)}</span> })
            }}
        </div>
    }
    .into_any()
}
