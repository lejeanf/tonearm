use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use wasm_bindgen::closure::Closure;
use web_sys::{
    HtmlElement, IntersectionObserver, IntersectionObserverEntry, KeyboardEvent, PointerEvent,
};

use tonearm_proto::playlist::AddSource;

use crate::route::Route;
use crate::ws::Conn;
use crate::{http, perf, room};

#[component]
pub fn Ic(n: &'static str) -> impl IntoView {
    let href = format!("#i-{n}");
    view! { <svg class="ic" aria-hidden="true"><use_ href=href></use_></svg> }
}

#[derive(Clone, Debug, PartialEq)]
pub struct AddTarget {
    pub label: String,
    pub add: AddSource,
}

#[derive(Clone, Copy)]
pub struct Store {
    pub search: RwSignal<String>,
    pub search_all: RwSignal<[String; 2]>,
    pub recent_shown: RwSignal<usize>,
    pub radio_q: RwSignal<String>,
    pub adv_open: RwSignal<bool>,
    pub add_open: RwSignal<bool>,
    pub add_target: RwSignal<Option<AddTarget>>,
    pub artist_title: RwSignal<String>,
    pub toast: RwSignal<Option<String>>,
    pub toast_undo: RwSignal<Option<Callback<()>>>,
    pub toast_n: RwSignal<u32>,
}

impl Store {
    pub fn new() -> Self {
        Store {
            search: RwSignal::new(String::new()),
            search_all: RwSignal::new(Default::default()),
            recent_shown: RwSignal::new(60),
            radio_q: RwSignal::new(String::new()),
            adv_open: RwSignal::new(false),
            add_open: RwSignal::new(false),
            add_target: RwSignal::new(None),
            artist_title: RwSignal::new(String::new()),
            toast: RwSignal::new(None),
            toast_undo: RwSignal::new(None),
            toast_n: RwSignal::new(0),
        }
    }

    fn show(&self, msg: String, undo: Option<Callback<()>>, secs: u64) {
        let n = self.toast_n.get_untracked().wrapping_add(1);
        self.toast_n.set(n);
        self.toast.set(Some(msg));
        self.toast_undo.set(undo);
        let (toast, slot, count) = (self.toast, self.toast_undo, self.toast_n);
        set_timeout(
            move || {
                if count.try_get_untracked() == Some(n) {
                    toast.set(None);
                    slot.set(None);
                }
            },
            Duration::from_secs(secs),
        );
    }

    pub fn flash(&self, msg: &str) {
        self.show(msg.to_owned(), None, 4);
    }

    pub fn tell(&self, msg: &str) {
        let mut c = msg.chars();
        let text = c
            .next()
            .map(|f| f.to_uppercase().chain(c).collect::<String>())
            .unwrap_or_default();
        self.flash(&text);
    }

    pub fn say_undo(&self, msg: &str, undo: Callback<()>) {
        self.show(msg.to_owned(), Some(undo), 6);
    }

    pub fn add_to_playlist(&self, target: AddTarget) {
        self.add_target.set(Some(target));
        self.add_open.set(true);
    }
}

pub fn bump(signal: RwSignal<u32>) {
    signal.try_update(|n| *n = n.wrapping_add(1));
}

#[derive(Clone, Copy)]
pub struct Counter(StoredValue<u32>);

impl Counter {
    pub fn new() -> Self {
        Counter(StoredValue::new(0))
    }

    pub fn take(self) -> u32 {
        let ticket = self.0.try_get_value().unwrap_or_default().wrapping_add(1);
        self.0.try_set_value(ticket);
        ticket
    }

    pub fn is_latest(self, ticket: u32) -> bool {
        self.0.try_get_value() == Some(ticket)
    }
}

thread_local! {
    static STORE: Cell<Option<Store>> = const { Cell::new(None) };
}

pub fn provide_store() -> Store {
    let store = Store::new();
    provide_context(store);
    STORE.set(Some(store));
    store
}

pub fn store() -> Store {
    use_context::<Store>()
        .or_else(|| STORE.get())
        .expect("the store is provided when the app starts")
}

pub fn go(route: Route) {
    if let Some(w) = web_sys::window() {
        let _ = w.location().set_hash(&route.href());
    }
}

#[component]
pub fn Sheet(
    open: RwSignal<bool>,
    #[prop(into)] title: Signal<String>,
    children: ChildrenFn,
) -> impl IntoView {
    let node = NodeRef::<leptos::html::Dialog>::new();
    Effect::new(move |_| {
        let want = open.get();
        if let Some(d) = node.get() {
            if want && !d.open() {
                let _ = d.show_modal();
            } else if !want && d.open() {
                d.close();
            }
        }
    });
    view! {
        <dialog
            node_ref=node
            class="sheet"
            aria-label=move || title.get()
            on:close=move |_| open.set(false)
            on:click=move |e| {
                if e.target() == e.current_target() {
                    open.set(false);
                }
            }
        >
            <div class="sheet-in">
                <div class="grab" aria-hidden="true"></div>
                <div class="sheet-head">
                    <h2>{move || title.get()}</h2>
                    <button
                        class="btn-ic"
                        type="button"
                        aria-label="Close"
                        on:click=move |_| open.set(false)
                    >
                        <Ic n="x"/>
                    </button>
                </div>
                {move || open.get().then(|| children())}
            </div>
        </dialog>
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverState {
    Ok,
    Missing,
    LowRes,
    Wanted,
    NoCover,
}

impl CoverState {
    pub fn has_image(self) -> bool {
        matches!(self, CoverState::Ok | CoverState::LowRes)
    }
}

pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

pub fn hue(name: &str) -> u32 {
    name.bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
        % 360
}

#[component]
pub fn CoverArt(
    #[prop(into)] title: String,
    state: CoverState,
    #[prop(optional)] badge: bool,
    #[prop(optional)] small: bool,
    #[prop(optional, into)] logo: String,
    #[prop(optional)] fill: bool,
    #[prop(optional)] initials: bool,
) -> impl IntoView {
    let class = match (small, fill) {
        (true, true) => "cv sm fill",
        (true, false) => "cv sm",
        (false, true) => "cv fill",
        (false, false) => "cv",
    };
    let loaded = RwSignal::new(false);
    let tag = match state {
        CoverState::LowRes => Some("Low-res"),
        s if !s.has_image() => Some("No cover"),
        _ => None,
    }
    .filter(|_| badge);
    let badge = tag.map(|t| view! { <span class="badge">{t}</span> });
    if state.has_image() || initials {
        let h = hue(&title);
        let bg = format!(
            "linear-gradient(135deg,hsl({h} 40% 30%),hsl({} 45% 16%))",
            (h + 40) % 360
        );
        view! {
            <div class=class style:background=bg aria-hidden="true">
                <span class:gone=move || loaded.get()>{self::initials(&title)}</span>
                {(!logo.is_empty()).then(|| view! { <Logo src=logo loaded/> })}
                {badge}
            </div>
        }
        .into_any()
    } else {
        view! {
            <div class=format!("{class} ph") aria-hidden="true">
                <Ic n="disc"/>
                {badge}
            </div>
        }
        .into_any()
    }
}

#[component]
pub fn Logo(src: String, loaded: RwSignal<bool>) -> impl IntoView {
    let img = NodeRef::<leptos::html::Img>::new();
    Effect::new(move |_| {
        if let Some(el) = img.get()
            && el.complete()
            && el.natural_width() > 0
        {
            loaded.set(true);
        }
    });
    view! {
        <img
            node_ref=img
            class="logo"
            class:on=move || loaded.get()
            src=src
            alt=""
            loading="lazy"
            decoding="async"
            on:load=move |_| loaded.set(true)
            on:error=move |_| loaded.set(false)
        />
    }
}

#[component]
pub fn Avatar(
    #[prop(into)] name: String,
    #[prop(optional)] big: bool,
    #[prop(optional, into)] src: String,
) -> impl IntoView {
    let bg = format!("hsl({} 35% 28%)", hue(&name));
    let loaded = RwSignal::new(false);
    view! {
        <span class=if big { "av big" } else { "av" } style:background=bg aria-hidden="true">
            {initials(&name)} {(!src.is_empty()).then(|| view! { <Logo src loaded/> })}
        </span>
    }
}

pub const KNOB_MIN: i32 = -100;
pub const KNOB_MAX: i32 = 0;
const KNOB_TRAVEL: f64 = 280.0;

const UNITY_POS: f64 = 0.75;
const MAX_DB: f64 = 12.0;

fn exponent() -> f64 {
    MAX_DB / 20.0 / (1.0 / UNITY_POS).log10()
}

fn sanitize(pos: f64) -> f64 {
    if pos.is_finite() {
        pos.clamp(0.0, 1.0)
    } else {
        0.0
    }
}

fn pos_to_db(pos: f64) -> f64 {
    let p = sanitize(pos);
    if p <= 0.0 {
        f64::NEG_INFINITY
    } else {
        20.0 * exponent() * (p / UNITY_POS).log10()
    }
}

fn db_to_pos(db: f64) -> f64 {
    if db.is_nan() || db == f64::NEG_INFINITY {
        return 0.0;
    }
    let d = db.min(MAX_DB);
    (UNITY_POS * 10f64.powf(d / (20.0 * exponent()))).clamp(0.0, 1.0)
}

fn trim_pos_to_db(pos: f64, floor_db: f64) -> f64 {
    pos_to_db(sanitize(pos) * UNITY_POS).max(floor_db)
}

fn trim_db_to_pos(db: f64) -> f64 {
    (db_to_pos(db.min(0.0)) / UNITY_POS).clamp(0.0, 1.0)
}

pub fn vol_to_norm(db: f64) -> f64 {
    let floor = f64::from(KNOB_MIN);
    if !db.is_finite() || db <= floor {
        return 0.0;
    }
    let p0 = trim_db_to_pos(floor);
    ((trim_db_to_pos(db) - p0) / (1.0 - p0)).clamp(0.0, 1.0)
}

pub fn vol_from_norm(n: f64) -> i32 {
    let floor = f64::from(KNOB_MIN);
    let c = if n.is_finite() {
        n.clamp(0.0, 1.0)
    } else {
        0.0
    };
    let db = if c <= 0.0 {
        floor
    } else {
        let p0 = trim_db_to_pos(floor);
        trim_pos_to_db(p0 + c * (1.0 - p0), floor).min(0.0)
    };
    clamp_db(db.round() as i32)
}

pub fn clamp_db(v: i32) -> i32 {
    v.clamp(KNOB_MIN, KNOB_MAX)
}

pub fn fmt_db(v: i32) -> String {
    if v < 0 {
        format!("\u{2212}{} dB", -v)
    } else {
        format!("{v} dB")
    }
}

fn arc_point(norm: f64) -> (f64, f64) {
    let a = (135.0 + 270.0 * norm).to_radians();
    (20.0 + 16.0 * a.cos(), 20.0 + 16.0 * a.sin())
}

fn arc_path(from: f64, to: f64) -> String {
    let (x0, y0) = arc_point(from);
    let (x1, y1) = arc_point(to);
    let large = u8::from((to - from) * 270.0 > 180.0);
    format!("M{x0:.2} {y0:.2}A16 16 0 {large} 1 {x1:.2} {y1:.2}")
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Scale {
    #[default]
    Db,
    Percent,
}

impl Scale {
    fn range(self) -> (i32, i32) {
        match self {
            Self::Db => (KNOB_MIN, KNOB_MAX),
            Self::Percent => (0, 100),
        }
    }

    fn norm(self, v: i32) -> f64 {
        match self {
            Self::Db => vol_to_norm(f64::from(v)),
            Self::Percent => f64::from(v.clamp(0, 100)) / 100.0,
        }
    }

    fn at(self, norm: f64) -> i32 {
        match self {
            Self::Db => vol_from_norm(norm),
            Self::Percent => (sanitize(norm) * 100.0).round() as i32,
        }
    }

    fn page(self) -> i32 {
        match self {
            Self::Db => 6,
            Self::Percent => 10,
        }
    }

    pub fn text(self, v: i32) -> String {
        match self {
            Self::Db => fmt_db(v),
            Self::Percent => format!("{v} %"),
        }
    }
}

#[derive(Clone, Copy)]
struct Drag {
    x: f64,
    y: f64,
    start: f64,
    axis: Option<bool>,
}

#[component]
pub fn Knob(
    value: RwSignal<i32>,
    label: &'static str,
    #[prop(into)] disabled: Signal<bool>,
    #[prop(optional, into)] grey: Signal<bool>,
    #[prop(optional)] scale: Scale,
    #[prop(optional)] on_input: Option<Callback<i32>>,
    #[prop(optional)] on_grip: Option<Callback<bool>>,
) -> impl IntoView {
    let drag = StoredValue::new(None::<Drag>);
    let grip = move |down: bool| {
        if let Some(f) = on_grip {
            f.run(down);
        }
    };
    let drag_norm = RwSignal::new(None::<f64>);
    let (min, max) = scale.range();
    let shown = move || drag_norm.get().unwrap_or_else(|| scale.norm(value.get()));
    let set = move |v: i32| {
        let v = v.clamp(min, max);
        if v != value.get_untracked() {
            value.set(v);
            if let Some(f) = on_input {
                f.run(v);
            }
        }
    };
    view! {
        <div
            class="dial"
            class:off=move || disabled.get()
            class:grey=move || grey.get()
            role="slider"
            tabindex=move || if disabled.get() { "-1" } else { "0" }
            aria-label=label
            aria-valuemin=min
            aria-valuemax=max
            aria-valuenow=move || value.get()
            aria-valuetext=move || scale.text(value.get())
            aria-disabled=move || disabled.get().then_some("true")
            on:pointerdown=move |e: PointerEvent| {
                if disabled.get_untracked() {
                    return;
                }
                if let Some(el) = e.current_target().and_then(|t| t.dyn_into::<HtmlElement>().ok()) {
                    let _ = el.set_pointer_capture(e.pointer_id());
                }
                let start = scale.norm(value.get_untracked());
                drag.set_value(Some(Drag {
                    x: f64::from(e.client_x()),
                    y: f64::from(e.client_y()),
                    start,
                    axis: None,
                }));
                drag_norm.set(Some(start));
                grip(true);
            }
            on:pointermove=move |e: PointerEvent| {
                let Some(mut d) = drag.get_value() else { return };
                let dx = f64::from(e.client_x()) - d.x;
                let dy = d.y - f64::from(e.client_y());
                let horizontal = match d.axis {
                    Some(h) => h,
                    None => {
                        if dx.abs().max(dy.abs()) <= 2.0 {
                            return;
                        }
                        let h = dx.abs() > dy.abs();
                        d.axis = Some(h);
                        drag.set_value(Some(d));
                        h
                    }
                };
                let delta = if horizontal { dx } else { dy };
                let n = (d.start + delta / KNOB_TRAVEL).clamp(0.0, 1.0);
                drag_norm.set(Some(n));
                set(scale.at(n));
            }
            on:pointerup=move |_| {
                drag.set_value(None);
                drag_norm.set(None);
                grip(false);
            }
            on:pointercancel=move |_| {
                drag.set_value(None);
                drag_norm.set(None);
                grip(false);
            }
            on:keydown=move |e: KeyboardEvent| {
                if disabled.get_untracked() {
                    return;
                }
                let v = value.get_untracked();
                let next = match e.key().as_str() {
                    "ArrowUp" | "ArrowRight" => v + 1,
                    "ArrowDown" | "ArrowLeft" => v - 1,
                    "PageUp" => v + scale.page(),
                    "PageDown" => v - scale.page(),
                    "Home" => min,
                    "End" => max,
                    _ => return,
                };
                e.prevent_default();
                set(next);
            }
        >
            <svg viewBox="0 0 40 40" aria-hidden="true">
                <path class="track" d=arc_path(0.0, 1.0)></path>
                <path class="arc" d=move || arc_path(0.0, shown())></path>
                <line
                    class="needle"
                    x1="20"
                    y1="20"
                    x2=move || format!("{:.2}", arc_point(shown()).0)
                    y2=move || format!("{:.2}", arc_point(shown()).1)
                ></line>
            </svg>
        </div>
    }
}

struct MeterLoop {
    conn: Conn,
    first: usize,
    els: [HtmlElement; 2],
    bars: [room::Bar; 2],
    last: f64,
    drawn: f64,
    calm: Option<web_sys::MediaQueryList>,
    seen: StoredValue<bool>,
    running: bool,
}

impl MeterLoop {
    fn tick(&mut self) {
        let now = perf::now();
        let dt = (now - self.last).clamp(0.0, 100.0);
        self.last = now;
        let calm = self
            .calm
            .as_ref()
            .is_some_and(web_sys::MediaQueryList::matches);
        if calm && now - self.drawn < 250.0 {
            return;
        }
        let bytes = if self.conn.room.with_untracked(|r| r.connected) {
            self.conn.meters.get_value()
        } else {
            room::QUIET
        };
        for i in 0..2 {
            let target = room::meter_pos(bytes[self.first + i]);
            let bar = &mut self.bars[i];
            if bar.step(target, now, dt, calm) {
                let style = self.els[i].style();
                let _ = style.set_property("--l", &format!("{:.3}", bar.level));
                let _ = style.set_property("--p", &format!("{:.3}", bar.peak));
                self.drawn = now;
            }
        }
    }
}

const METER_WAIT: Duration = Duration::from_millis(28);

fn meter_frame(state: Rc<RefCell<MeterLoop>>) {
    request_animation_frame(move || {
        if !state.borrow().seen.try_get_value().unwrap_or(false) {
            state.borrow_mut().running = false;
            return;
        }
        state.borrow_mut().tick();
        set_timeout(move || meter_frame(state), METER_WAIT);
    });
}

type MeterWatch = (IntersectionObserver, Closure<dyn FnMut(js_sys::Array)>);

#[component]
pub fn Meter(first: usize) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let left = NodeRef::<leptos::html::Span>::new();
    let right = NodeRef::<leptos::html::Span>::new();
    let seen = StoredValue::new(false);
    let watch = StoredValue::new_local(None::<MeterWatch>);
    on_cleanup(move || {
        watch.update_value(|w| {
            if let Some((observer, _)) = w.take() {
                observer.disconnect();
            }
        });
        if seen.get_value() {
            seen.set_value(false);
            conn.watch_meters(false);
        }
    });
    Effect::new(move |_| {
        let (Some(l), Some(r)) = (left.get(), right.get()) else {
            return;
        };
        let calm = web_sys::window().and_then(|w| {
            w.match_media("(prefers-reduced-motion: reduce)")
                .ok()
                .flatten()
        });
        let state = Rc::new(RefCell::new(MeterLoop {
            conn,
            first,
            els: [(*l).clone(), (*r).clone()],
            bars: [room::Bar::default(); 2],
            last: perf::now(),
            drawn: 0.0,
            calm,
            seen,
            running: false,
        }));
        let changed = Closure::new(move |entries: js_sys::Array| {
            let on = entries
                .pop()
                .unchecked_into::<IntersectionObserverEntry>()
                .is_intersecting();
            if seen.try_get_value().is_none_or(|was| was == on) {
                return;
            }
            seen.set_value(on);
            conn.watch_meters(on);
            if on && !state.borrow().running {
                state.borrow_mut().running = true;
                state.borrow_mut().last = perf::now();
                meter_frame(state.clone());
            }
        });
        if let Ok(observer) = IntersectionObserver::new(changed.as_ref().unchecked_ref()) {
            observer.observe(&l);
            watch.set_value(Some((observer, changed)));
        }
    });
    view! {
        <div class="mtr" aria-hidden="true">
            <span class="mbar" node_ref=left>
                <i></i>
                <b></b>
            </span>
            <span class="mbar" node_ref=right>
                <i></i>
                <b></b>
            </span>
        </div>
    }
}

pub type Answer = Box<dyn FnOnce(Result<(), String>)>;

pub fn echoed<T>(server: Memo<T>, send: impl Fn(T, Answer) + 'static) -> RwSignal<T>
where
    T: Clone + PartialEq + Send + Sync + 'static,
{
    let local = RwSignal::new(server.get_untracked());
    let known = StoredValue::new(server.get_untracked());
    let unanswered = StoredValue::new(0u32);
    Effect::new(move |_| {
        let value = server.get();
        if unanswered.get_value() == 0 {
            known.set_value(value.clone());
            local.set(value);
        }
    });
    Effect::new(move |_| {
        let want = local.get();
        if want == known.get_value() {
            return;
        }
        known.set_value(want.clone());
        unanswered.update_value(|n| *n += 1);
        send(
            want,
            Box::new(move |r| {
                unanswered.try_update_value(|n| *n -= 1);
                let Err(e) = r else { return };
                store().tell(&e);
                if unanswered.try_get_value() == Some(0)
                    && let Some(value) = server.try_get_untracked()
                {
                    known.try_set_value(value.clone());
                    local.try_set(value);
                }
            }),
        );
    });
    local
}

#[component]
pub fn Switch(on: RwSignal<bool>, #[prop(into)] label: Signal<String>) -> impl IntoView {
    view! {
        <button
            class="sw"
            type="button"
            role="switch"
            aria-label=move || label.get()
            aria-checked=move || if on.get() { "true" } else { "false" }
            on:click=move |_| on.update(|v| *v = !*v)
        >
            <i></i>
        </button>
    }
}

#[component]
pub fn Toggle(
    label: &'static str,
    on: RwSignal<bool>,
    #[prop(optional)] hint: &'static str,
    #[prop(optional, into)] disabled: Signal<bool>,
    #[prop(optional)] quiet: bool,
) -> impl IntoView {
    let saved = RwSignal::new(false);
    view! {
        <button
            class="setrow sw-row"
            type="button"
            disabled=move || disabled.get()
            role="switch"
            aria-checked=move || if on.get() { "true" } else { "false" }
            on:click=move |_| {
                on.update(|v| *v = !*v);
                if !quiet {
                    pulse(saved);
                }
            }
        >
            <span class="grow">
                {label}
                {(!hint.is_empty()).then(|| view! { <small>{hint}</small> })}
            </span>
            <Saved on=saved/>
            <span class="sw" aria-hidden="true"><i></i></span>
        </button>
    }
}

#[component]
pub fn Seg(
    label: &'static str,
    options: &'static [&'static str],
    value: RwSignal<usize>,
    #[prop(optional)] small: bool,
    #[prop(optional)] on_pick: Option<Callback<usize>>,
) -> impl IntoView {
    let class = if small { "seg four" } else { "seg" };
    view! {
        <div class=class role="group" aria-label=label style:--n=options.len().to_string() style:--i=move || value.get().to_string()>
            {options
                .iter()
                .enumerate()
                .map(|(i, o)| {
                    view! {
                        <button
                            type="button"
                            aria-pressed=move || if value.get() == i { "true" } else { "false" }
                            on:click=move |_| {
                                if value.get_untracked() != i {
                                    value.set(i);
                                    if let Some(picked) = on_pick {
                                        picked.run(i);
                                    }
                                }
                            }
                        >
                            {*o}
                        </button>
                    }
                })
                .collect_view()}
        </div>
    }
}

pub const LOADING: &str = "Loading\u{2026}";

pub fn loading(words: &'static str) -> AnyView {
    view! { <p class="muted pad" role="status">{words}</p> }.into_any()
}

pub fn failed(why: impl Into<String>) -> AnyView {
    let why = why.into();
    view! { <p class="err-msg pad" role="alert">{why}</p> }.into_any()
}

pub fn fetch_into<T>(slot: RwSignal<Option<Result<T, String>>>, url: impl Into<String>)
where
    T: serde::de::DeserializeOwned + Send + Sync + 'static,
{
    let url = url.into();
    leptos::task::spawn_local(async move {
        let got = http::get::<T>(&url).await.map_err(String::from);
        slot.try_set(Some(got));
    });
}

#[component]
pub fn Choice(
    label: &'static str,
    options: &'static [&'static str],
    value: RwSignal<usize>,
    #[prop(optional)] quiet: bool,
) -> impl IntoView {
    let saved = RwSignal::new(false);
    view! {
        <div class="setrow col">
            <span>{label}<Saved on=saved/></span>
            <Seg
                label=label
                options=options
                value=value
                on_pick=Callback::new(move |_| {
                    if !quiet {
                        pulse(saved);
                    }
                })
            />
        </div>
    }
}

pub fn pulse(on: RwSignal<bool>) {
    on.set(true);
    set_timeout(
        move || {
            on.try_set(false);
        },
        Duration::from_secs(1),
    );
}

#[component]
pub fn Saved(on: RwSignal<bool>) -> impl IntoView {
    view! {
        <span class="saved" class:show=move || on.get() aria-hidden="true"><Ic n="check"/></span>
        <span class="sr" role="status">{move || on.get().then_some("Saved")}</span>
    }
}

fn default_check(kind: &str, v: &str) -> Option<&'static str> {
    let l = v.to_lowercase();
    if v.is_empty() {
        Some("Can't be empty")
    } else if kind == "url"
        && !(l.starts_with("http://")
            || l.starts_with("https://")
            || v.contains(char::is_whitespace))
    {
        Some("Enter an address starting with http:// or https://")
    } else if kind == "url" && v.contains(char::is_whitespace) {
        Some("An address can't contain spaces")
    } else {
        None
    }
}

pub type Submit = Callback<(String, Callback<Result<(), String>>)>;

#[component]
pub fn Field(
    label: &'static str,
    value: RwSignal<String>,
    #[prop(default = "text")] kind: &'static str,
    #[prop(optional)] placeholder: &'static str,
    #[prop(optional)] check: Option<fn(&str) -> Option<&'static str>>,
    #[prop(optional)] submit: Option<Submit>,
) -> impl IntoView {
    let draft = RwSignal::new(value.get_untracked());
    let err = RwSignal::new(None::<String>);
    let saved = RwSignal::new(false);
    Effect::new(move |_| draft.set(value.get()));
    let commit = move || {
        let d = draft.get_untracked().trim().to_owned();
        let bad = check.map_or_else(|| default_check(kind, &d), |f| f(&d));
        if let Some(m) = bad {
            err.set(Some(m.to_owned()));
            draft.set(value.get_untracked());
        } else if d == value.get_untracked() {
            err.set(None);
            draft.set(d);
        } else if let Some(submit) = submit {
            err.set(None);
            let sent = d.clone();
            submit.run((
                d,
                Callback::new(move |r: Result<(), String>| match r {
                    Ok(()) => {
                        value.set(sent.clone());
                        draft.set(sent.clone());
                        pulse(saved);
                    }
                    Err(m) => {
                        err.set(Some(m));
                        draft.set(value.get_untracked());
                    }
                }),
            ));
        } else {
            err.set(None);
            value.set(d.clone());
            pulse(saved);
            draft.set(d);
        }
    };
    view! {
        <label class="setrow col">
            <span>{label}<Saved on=saved/></span>
            <input
                class="inp"
                type=kind
                placeholder=placeholder
                autocomplete="off"
                spellcheck="false"
                aria-invalid=move || if err.get().is_some() { "true" } else { "false" }
                prop:value=move || draft.get()
                on:input=move |e| {
                    draft.set(event_target_value(&e));
                    err.set(None);
                }
                on:change=move |_| commit()
            />
        </label>
        {move || err.get().map(|m| view! { <p class="err-msg setrow" role="alert">{m}</p> })}
    }
}

#[component]
pub fn Info(label: &'static str, #[prop(into)] value: Signal<String>) -> impl IntoView {
    view! {
        <div class="setrow">
            <span class="grow">{label}</span>
            <span class="val">{move || value.get()}</span>
        </div>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn initials_and_hues() {
        assert_eq!(initials("Blue Cairn"), "BC");
        assert_eq!(initials("Cedar & Salt"), "CS");
        assert_eq!(initials("Osier"), "O");
        assert_eq!(hue("Blue Cairn"), hue("Blue Cairn"));
    }

    #[test]
    fn db_formatting_uses_a_real_minus() {
        assert_eq!(fmt_db(-18), "\u{2212}18 dB");
        assert_eq!(fmt_db(0), "0 dB");
    }

    #[test]
    fn levels_are_clamped_to_the_range() {
        assert_eq!(clamp_db(5), 0);
        assert_eq!(clamp_db(-199), KNOB_MIN);
        assert_eq!(clamp_db(-18), -18);
    }

    #[test]
    fn volume_curve_matches_cuemix_web() {
        for (db, n) in [(-100.0, 0.0), (0.0, 1.0)] {
            assert!((vol_to_norm(db) - n).abs() < 1e-9, "{db} dB");
        }
        let mut last = -1.0;
        for db in -100..=0 {
            let n = vol_to_norm(f64::from(db));
            assert!(n > last || db == -100, "{db} dB");
            last = n;
        }
        assert!(vol_to_norm(-40.0) < 0.5);
        for db in -100..=0 {
            assert_eq!(vol_from_norm(vol_to_norm(f64::from(db))), db, "{db} dB");
        }
    }

    #[test]
    fn arc_ends_where_the_value_says() {
        assert_eq!(Scale::Db.norm(KNOB_MIN), 0.0);
        assert_eq!(Scale::Db.norm(KNOB_MAX), 1.0);
        assert_eq!(Scale::Db.norm(-180), 0.0);
        assert_eq!(Scale::Db.norm(6), 1.0);
        let (x, y) = arc_point(0.0);
        assert!(x < 20.0 && y > 20.0, "starts lower left");
        let (x, y) = arc_point(0.5);
        assert!(
            (x - 20.0).abs() < 1e-9 && y < 20.0,
            "half way is straight up"
        );
        assert!(
            arc_path(0.0, 0.8).contains(" 1 1 "),
            "over 180 degrees is a large arc"
        );
        assert!(arc_path(0.0, 0.3).contains(" 0 1 "));
    }

    #[test]
    fn an_older_ticket_is_stale_after_a_newer_one() {
        let owner = Owner::new();
        owner.set();
        let asked = Counter::new();
        let first = asked.take();
        assert!(asked.is_latest(first));
        let second = asked.take();
        assert!(!asked.is_latest(first));
        assert!(asked.is_latest(second));
    }
}
