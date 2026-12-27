use leptos::prelude::*;
use std::fmt::Write as _;
use tonearm_proto::Command;
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, KeyboardEvent, MouseEvent, PointerEvent, Response};

use crate::live::{Live, fmt_ms};
use crate::ws::Conn;

const BAR_PX: f64 = 3.0;
const STEP_MS: u32 = 5_000;
const END_MARGIN_MS: u32 = 1_000;
const TRIES: u32 = 12;
const SLIDE_PX: f64 = 8.0;
const OFF_PX: f64 = 64.0;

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

const WAVE_BARS: usize = 120;

#[derive(Clone, Copy)]
pub struct WaveSeek {
    pub on: Signal<bool>,
    pub dur: u32,
    pub dragging: RwSignal<Option<u32>>,
    pub live: Live,
    pub conn: Conn,
}

#[component]
pub fn Wave(uri: String, seek: WaveSeek) -> impl IntoView {
    let WaveSeek {
        on,
        dur,
        dragging,
        live,
        conn,
    } = seek;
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
    on_cleanup(move || {
        if on.try_get_untracked() == Some(true) {
            let _ = dragging.try_set(None);
        }
    });
    let last = dur.saturating_sub(END_MARGIN_MS);
    let now = move || {
        dragging
            .get()
            .unwrap_or_else(|| live.elapsed_ms.get())
            .min(dur)
    };
    let scrub = Scrub::new(
        Signal::derive(move || on.get().then_some(dur).filter(|d| *d > 0)),
        dragging,
        conn,
    );
    let said = move |text: &dyn Fn() -> String| on.get().then(text);
    view! {
        <div
            class="wave-seek"
            class:on=move || on.get()
            role=move || on.get().then_some("slider")
            tabindex=move || on.get().then_some("0")
            aria-label=move || on.get().then_some("Seek")
            aria-valuemin=move || on.get().then_some("0")
            aria-valuemax=move || said(&|| (dur / 1000).to_string())
            aria-valuenow=move || said(&|| (now() / 1000).to_string())
            aria-valuetext=move || said(&|| format!("{} of {}", fmt_ms(now()), fmt_ms(dur)))
            style:--p=move || {
                let at = if on.get() { now() } else { 0 };
                format!("{}%", u64::from(at) * 100 / u64::from(dur.max(1)))
            }
            on:pointerdown=move |e: PointerEvent| scrub.down(&e, true)
            on:pointermove=move |e: PointerEvent| scrub.moved(&e)
            on:pointerup=move |e: PointerEvent| scrub.up(&e)
            on:pointercancel=move |_| scrub.cancel()
            on:keydown=move |e: KeyboardEvent| {
                if !on.get_untracked() {
                    return;
                }
                let at = now();
                let to = match e.key().as_str() {
                    "ArrowLeft" | "ArrowDown" => at.saturating_sub(STEP_MS),
                    "ArrowRight" | "ArrowUp" => at.saturating_add(STEP_MS),
                    "Home" => 0,
                    "End" => last,
                    _ => return,
                };
                e.prevent_default();
                conn.command(Command::Seek { ms: to.min(last) }, None);
            }
        >
            {move || {
                peaks
                    .with(|p| {
                        let bars = WAVE_BARS.min(p.len());
                        (bars > 0)
                            .then(|| {
                                let d = bars_path(p, bars);
                                let frame = format!("0 0 {} 48", bars * 4);
                                view! {
                                    <svg class="wave" viewBox=frame.clone() preserveAspectRatio="none" aria-hidden="true">
                                        <path d=d.clone()></path>
                                    </svg>
                                    <svg class="wave played" viewBox=frame preserveAspectRatio="none" aria-hidden="true">
                                        <path d=d></path>
                                    </svg>
                                }
                            })
                    })
            }}
            <i class="thumb"></i>
        </div>
    }
}

#[derive(Clone, Copy)]
struct Press {
    id: i32,
    x: f64,
    y: f64,
    left: f64,
    width: f64,
    dur: u32,
    sliding: bool,
}

impl Press {
    fn at(self, x: f64, y: f64) -> Option<u32> {
        let along = ((x - self.left) / self.width).clamp(0.0, 1.0);
        ((y - self.y).abs() <= OFF_PX).then_some((along * f64::from(self.dur)) as u32)
    }
}

#[derive(Clone, Copy)]
pub struct Scrub {
    dur: Signal<Option<u32>>,
    dragging: RwSignal<Option<u32>>,
    conn: Conn,
    press: StoredValue<Option<Press>>,
    latest: StoredValue<(f64, f64)>,
    queued: StoredValue<bool>,
    swallow: StoredValue<bool>,
}

impl Scrub {
    pub fn new(dur: Signal<Option<u32>>, dragging: RwSignal<Option<u32>>, conn: Conn) -> Self {
        let scrub = Self {
            dur,
            dragging,
            conn,
            press: StoredValue::new(None),
            latest: StoredValue::new((0.0, 0.0)),
            queued: StoredValue::new(false),
            swallow: StoredValue::new(false),
        };
        let escape = window_event_listener(leptos::ev::keydown, move |e: KeyboardEvent| {
            if e.key() == "Escape" && scrub.press.get_value().is_some_and(|p| p.sliding) {
                e.prevent_default();
                scrub.swallow.set_value(true);
                scrub.cancel();
            }
        });
        on_cleanup(move || escape.remove());
        scrub
    }

    pub fn down(self, e: &PointerEvent, at_once: bool) {
        self.swallow.set_value(false);
        let Some(dur) = self.dur.get_untracked().filter(|d| *d > 0) else {
            return;
        };
        let Some(el) = e
            .current_target()
            .and_then(|t| t.dyn_into::<Element>().ok())
        else {
            return;
        };
        let on_slider = e
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .is_some_and(|t| t.closest("[role=slider]").ok().flatten().is_some());
        if e.button() != 0 || (!at_once && on_slider) {
            return;
        }
        let rect = el.get_bounding_client_rect();
        if rect.width() <= 0.0 {
            return;
        }
        let press = Press {
            id: e.pointer_id(),
            x: f64::from(e.client_x()),
            y: f64::from(e.client_y()),
            left: rect.left(),
            width: rect.width(),
            dur,
            sliding: at_once,
        };
        self.press.set_value(Some(press));
        if at_once {
            e.prevent_default();
            let _ = el.set_pointer_capture(press.id);
            self.dragging.set(press.at(press.x, press.y));
        }
    }

    pub fn moved(self, e: &PointerEvent) {
        let Some(mut press) = self.press.get_value().filter(|p| p.id == e.pointer_id()) else {
            return;
        };
        let (x, y) = (f64::from(e.client_x()), f64::from(e.client_y()));
        if !press.sliding {
            let (dx, dy) = ((x - press.x).abs(), (y - press.y).abs());
            if e.buttons() == 0 || (dy > SLIDE_PX && dy >= dx) {
                self.press.set_value(None);
                return;
            }
            if dx <= SLIDE_PX || dx <= dy {
                return;
            }
            press.sliding = true;
            self.press.set_value(Some(press));
            if let Some(el) = e
                .current_target()
                .and_then(|t| t.dyn_into::<Element>().ok())
            {
                let _ = el.set_pointer_capture(press.id);
            }
        }
        self.latest.set_value((x, y));
        if !self.queued.get_value() {
            self.queued.set_value(true);
            request_animation_frame(move || {
                let _ = self.queued.try_set_value(false);
                let Some(press) = self.press.try_get_value().flatten() else {
                    return;
                };
                if self.dur.try_get_untracked().flatten() == Some(press.dur) {
                    let (x, y) = self.latest.get_value();
                    self.dragging.set(press.at(x, y));
                }
            });
        }
    }

    pub fn up(self, e: &PointerEvent) {
        let Some(press) = self.press.get_value().filter(|p| p.id == e.pointer_id()) else {
            return;
        };
        self.press.set_value(None);
        if !press.sliding {
            return;
        }
        self.swallow.set_value(true);
        self.dragging.set(None);
        if let Some(el) = e
            .current_target()
            .and_then(|t| t.dyn_into::<Element>().ok())
        {
            crate::keys::release_focus(&el);
        }
        if self.dur.get_untracked() != Some(press.dur) {
            return;
        }
        if let Some(ms) = press.at(f64::from(e.client_x()), f64::from(e.client_y())) {
            let ms = ms.min(press.dur.saturating_sub(END_MARGIN_MS));
            self.conn.command(Command::Seek { ms }, None);
        }
    }

    pub fn cancel(self) {
        self.press.set_value(None);
        self.dragging.set(None);
    }

    pub fn click(self, e: &MouseEvent) {
        if self.swallow.get_value() && e.detail() > 0 {
            e.prevent_default();
            e.stop_propagation();
        }
    }
}

#[derive(Clone, Copy)]
pub struct Peaks(pub ReadSignal<Vec<u8>>);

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
    let room = RwSignal::new(0usize);
    let bars = Memo::new(move |_| room.get().min(peaks.with(Vec::len)));
    let d = Memo::new(move |_| peaks.with(|p| bars_path(p, bars.get())));
    let node = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if dragging.get().is_some()
            && let Some(el) = node.get_untracked()
        {
            room.set((el.get_bounding_client_rect().width() / BAR_PX) as usize);
        }
    });
    let scrub = Scrub::new(Signal::stored(Some(dur)), dragging, conn);
    let wave = move |class: &'static str| {
        view! {
            <svg class=class viewBox=move || format!("0 0 {} 48", bars.get() * 4) preserveAspectRatio="none" aria-hidden="true">
                <path d=move || d.get()></path>
            </svg>
        }
    };
    view! {
        <div
            node_ref=node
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
            on:pointerdown=move |e: PointerEvent| scrub.down(&e, true)
            on:pointermove=move |e: PointerEvent| scrub.moved(&e)
            on:pointerup=move |e: PointerEvent| scrub.up(&e)
            on:pointercancel=move |_| scrub.cancel()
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
