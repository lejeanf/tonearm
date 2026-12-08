//! Small shared pieces: icons, the shared state, the bottom sheet, the knob and the
//! settings form controls. They are the real components later milestones keep.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent, PointerEvent};

use tonearm_proto::playlist::AddSource;

use crate::preview::{self, CoverState};
use crate::route::Route;
use crate::ws::Conn;
use crate::{perf, room};

/// Lucide icon from the `index.html` sprite. The href is built at runtime on purpose:
/// `view!` bakes literal-only elements into an HTML template, where the SVG `<use_>`
/// would be parsed as an unknown HTML element.
#[component]
pub fn Ic(n: &'static str) -> impl IntoView {
    let href = format!("#i-{n}");
    view! { <svg class="ic" aria-hidden="true"><use_ href=href></use_></svg> }
}

/// What the "Add to playlist" sheet adds.
#[derive(Clone, Debug, PartialEq)]
pub struct AddTarget {
    /// Shown under the sheet title ("Abbey Road").
    pub label: String,
    pub add: AddSource,
}

/// A sample playlist the automations preview names until M9 uses the real ones.
#[derive(Clone, Debug, PartialEq)]
pub struct Playlist {
    pub id: u32,
    pub name: String,
}

/// State that outlives a page: search text, sample automations, request flags, the toast.
#[derive(Clone, Copy)]
pub struct Store {
    /// The one Music search field; its meaning follows the segment.
    pub search: RwSignal<String>,
    pub radio_q: RwSignal<String>,
    /// Settings > Advanced expanded. Not persisted: collapsed at every start.
    pub adv_open: RwSignal<bool>,
    pub playlists: RwSignal<Vec<Playlist>>,
    /// The "Add to playlist" sheet (one for the whole app, opened from anywhere).
    pub add_open: RwSignal<bool>,
    pub add_target: RwSignal<Option<AddTarget>>,
    /// Name of the artist whose albums are being chosen (the page title).
    pub artist_title: RwSignal<String>,
    /// Music root folder, last scan text and whether a (fake) scan is running.
    pub root: RwSignal<String>,
    pub toast: RwSignal<Option<String>>,
    /// When set, the toast offers an Undo button that runs this.
    pub toast_undo: RwSignal<Option<Callback<()>>>,
}

impl Store {
    pub fn new() -> Self {
        Store {
            search: RwSignal::new(String::new()),
            radio_q: RwSignal::new(String::new()),
            adv_open: RwSignal::new(false),
            playlists: RwSignal::new(
                (0u32..)
                    .zip(preview::PLAYLIST_SEEDS)
                    .map(|(id, name)| Playlist {
                        id,
                        name: name.to_owned(),
                    })
                    .collect(),
            ),
            add_open: RwSignal::new(false),
            add_target: RwSignal::new(None),
            artist_title: RwSignal::new(String::new()),
            root: RwSignal::new("/srv/music".to_owned()),
            toast: RwSignal::new(None),
            toast_undo: RwSignal::new(None),
        }
    }

    /// Short confirmation for buttons that have no backend yet.
    pub fn say(&self, msg: &str) {
        self.toast_undo.set(None);
        self.toast.set(Some(format!("{msg} (preview)")));
        let toast = self.toast;
        set_timeout(move || toast.set(None), Duration::from_secs(3));
    }

    /// A short message that is not about sample data (real results and errors).
    pub fn flash(&self, msg: &str) {
        self.toast_undo.set(None);
        self.toast.set(Some(msg.to_owned()));
        let toast = self.toast;
        set_timeout(move || toast.set(None), Duration::from_secs(4));
    }

    /// [`Self::flash`] with the first letter capitalised, so server texts read like the rest.
    pub fn tell(&self, msg: &str) {
        let mut c = msg.chars();
        let text = c
            .next()
            .map(|f| f.to_uppercase().chain(c).collect::<String>())
            .unwrap_or_default();
        self.flash(&text);
    }

    /// Toast with an Undo button, kept a little longer.
    pub fn say_undo(&self, msg: &str, undo: Callback<()>) {
        self.toast.set(Some(msg.to_owned()));
        self.toast_undo.set(Some(undo));
        let (toast, slot) = (self.toast, self.toast_undo);
        set_timeout(
            move || {
                toast.set(None);
                slot.set(None);
            },
            Duration::from_secs(6),
        );
    }

    /// Open the "Add to playlist" sheet for `target`.
    pub fn add_to_playlist(&self, target: AddTarget) {
        self.add_target.set(Some(target));
        self.add_open.set(true);
    }
}

pub fn store() -> Store {
    expect_context::<Store>()
}

/// Navigate to a route (a hash change; the shell listens to it).
pub fn go(route: Route) {
    if let Some(w) = web_sys::window() {
        let _ = w.location().set_hash(&route.href());
    }
}

// ---------------------------------------------------------------- bottom sheet

/// A modal `<dialog>`: focus trap, Escape and the backdrop come from the browser. Its
/// content exists only while open, so state inside it resets on every open.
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
                // Only a click on the backdrop targets the dialog itself.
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

// ---------------------------------------------------------------- covers

/// CSS-only cover: a gradient with initials, or a dashed placeholder when the album has
/// no image. `badge` adds the small "No cover" / "Low-res" label.
#[component]
pub fn CoverArt(
    #[prop(into)] title: String,
    state: CoverState,
    #[prop(optional)] badge: bool,
    #[prop(optional)] small: bool,
    /// A picture served by this server (a station logo); empty for none. The initials show until it has
    /// loaded, and stay if it never does.
    #[prop(optional, into)]
    logo: String,
    /// The picture is an album cover: it fills the square (a logo sits on a light card).
    #[prop(optional)]
    fill: bool,
    /// A cover that is missing still shows the initials (library pages), not the dashed placeholder.
    #[prop(optional)]
    initials: bool,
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
        let h = preview::hue(&title);
        let bg = format!(
            "linear-gradient(135deg,hsl({h} 40% 30%),hsl({} 45% 16%))",
            (h + 40) % 360
        );
        view! {
            <div class=class style:background=bg aria-hidden="true">
                <span class:gone=move || loaded.get()>{preview::initials(&title)}</span>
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

/// A picture over its tile: invisible until it has loaded, so a missing one leaves what is
/// underneath (the initials) as it was. Not announced: the name next to it says it all.
#[component]
pub fn Logo(src: String, loaded: RwSignal<bool>) -> impl IntoView {
    // A list that is rebuilt in place keeps an `<img>` whose address did not change: it has
    // loaded already and fires no new `load`, so a fresh `loaded` asks the element itself.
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

/// Initials on a colour derived from the name, with the artist's picture over them once it
/// has loaded (`src` empty: initials only).
#[component]
pub fn Avatar(
    #[prop(into)] name: String,
    #[prop(optional)] big: bool,
    #[prop(optional, into)] src: String,
) -> impl IntoView {
    let bg = format!("hsl({} 35% 28%)", preview::hue(&name));
    let loaded = RwSignal::new(false);
    view! {
        <span class=if big { "av big" } else { "av" } style:background=bg aria-hidden="true">
            {preview::initials(&name)} {(!src.is_empty()).then(|| view! { <Logo src loaded/> })}
        </span>
    }
}

// ---------------------------------------------------------------- knob

/// The trim floor of cuemix-web (`TRIM_MIN_DB`): the start of the arc.
pub const KNOB_MIN: i32 = -100;
pub const KNOB_MAX: i32 = 0;
/// Pixels of drag for the whole range: cuemix-web uses 2.5 times the dial size.
const KNOB_TRAVEL: f64 = 280.0;

// The volume curve of cuemix-web's Monitor and Phones knobs, ported exactly from its
// `frontend/src/lib/fader.ts` (`volKnobToNorm` / `volKnobFromNorm`): the trim taper,
// stretched so the floor sits at the start of the arc. Most of the travel goes to the top
// 40 dB, where listening levels are.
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

/// Level in dB to the knob position 0..=1 (`volKnobToNorm`).
pub fn vol_to_norm(db: f64) -> f64 {
    let floor = f64::from(KNOB_MIN);
    if !db.is_finite() || db <= floor {
        return 0.0;
    }
    let p0 = trim_db_to_pos(floor);
    ((trim_db_to_pos(db) - p0) / (1.0 - p0)).clamp(0.0, 1.0)
}

/// Knob position to a whole-dB level (`volKnobFromNorm`, then the knob's 1 dB step).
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

/// "−18 dB" (a real minus sign).
pub fn fmt_db(v: i32) -> String {
    if v < 0 {
        format!("\u{2212}{} dB", -v)
    } else {
        format!("{v} dB")
    }
}

/// Point on the 270 degree arc (starting lower left) for a position 0..=1.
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

/// Where the arc ends for a level: always on the circle, whatever the server sends.
fn norm(v: i32) -> f64 {
    vol_to_norm(f64::from(v))
}

#[derive(Clone, Copy)]
struct Drag {
    x: f64,
    y: f64,
    start: f64,
    /// `Some(true)` once a horizontal drag is locked, `Some(false)` for vertical.
    axis: Option<bool>,
}

/// A rotary level control in the cuemix style: arc on a dark track, light needle.
/// Drag (vertical or horizontal) or use the keyboard.
#[component]
pub fn Knob(
    value: RwSignal<i32>,
    label: &'static str,
    #[prop(into)] disabled: Signal<bool>,
    /// Drawn grey (arc and needle): the channel is off, but the knob still sets its return level.
    #[prop(optional, into)]
    grey: Signal<bool>,
    /// Called with the new level on every change the user makes (not when `value` is set from
    /// outside, so a server update does not echo back).
    #[prop(optional)]
    on_input: Option<Callback<i32>>,
) -> impl IntoView {
    // A drag, as in cuemix-web: start point, start position, the axis that moved first
    // (locked for the whole drag), and the position being dragged.
    let drag = StoredValue::new(None::<Drag>);
    let drag_norm = RwSignal::new(None::<f64>);
    let shown = move || drag_norm.get().unwrap_or_else(|| norm(value.get()));
    let set = move |v: i32| {
        let v = clamp_db(v);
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
            aria-valuemin=KNOB_MIN
            aria-valuemax=KNOB_MAX
            aria-valuenow=move || value.get()
            aria-valuetext=move || fmt_db(value.get())
            aria-disabled=move || disabled.get().then_some("true")
            on:pointerdown=move |e: PointerEvent| {
                if disabled.get_untracked() {
                    return;
                }
                if let Some(el) = e.current_target().and_then(|t| t.dyn_into::<HtmlElement>().ok()) {
                    let _ = el.set_pointer_capture(e.pointer_id());
                }
                let start = norm(value.get_untracked());
                drag.set_value(Some(Drag {
                    x: f64::from(e.client_x()),
                    y: f64::from(e.client_y()),
                    start,
                    axis: None,
                }));
                drag_norm.set(Some(start));
            }
            on:pointermove=move |e: PointerEvent| {
                let Some(mut d) = drag.get_value() else { return };
                let dx = f64::from(e.client_x()) - d.x;
                let dy = d.y - f64::from(e.client_y());
                let horizontal = match d.axis {
                    Some(h) => h,
                    None => {
                        // Under 3 px is a tap; then the axis that moved more wins.
                        if dx.abs().max(dy.abs()) <= 2.0 {
                            return;
                        }
                        let h = dx.abs() > dy.abs();
                        d.axis = Some(h);
                        drag.set_value(Some(d));
                        h
                    }
                };
                // Up or right is more.
                let delta = if horizontal { dx } else { dy };
                let n = (d.start + delta / KNOB_TRAVEL).clamp(0.0, 1.0);
                drag_norm.set(Some(n));
                set(vol_from_norm(n));
            }
            on:pointerup=move |_| {
                drag.set_value(None);
                drag_norm.set(None);
            }
            on:pointercancel=move |_| {
                drag.set_value(None);
                drag_norm.set(None);
            }
            on:keydown=move |e: KeyboardEvent| {
                if disabled.get_untracked() {
                    return;
                }
                let v = value.get_untracked();
                let next = match e.key().as_str() {
                    "ArrowUp" | "ArrowRight" => v + 1,
                    "ArrowDown" | "ArrowLeft" => v - 1,
                    "PageUp" => v + 6,
                    "PageDown" => v - 6,
                    "Home" => KNOB_MIN,
                    "End" => KNOB_MAX,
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

// ---------------------------------------------------------------- meter

/// What the frame loop of one stereo meter needs.
struct MeterLoop {
    conn: Conn,
    /// Index of the left channel in [`Conn::meters`].
    first: usize,
    els: [HtmlElement; 2],
    bars: [room::Bar; 2],
    last: f64,
    drawn: f64,
    calm: Option<web_sys::MediaQueryList>,
    alive: StoredValue<bool>,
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
        // Reduced motion: a few coarse updates a second, no sweeping.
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
                // Through the CSSOM: the server's CSP refuses a `style` attribute.
                let style = self.els[i].style();
                let _ = style.set_property("--l", &format!("{:.3}", bar.level));
                let _ = style.set_property("--p", &format!("{:.3}", bar.peak));
                self.drawn = now;
            }
        }
    }
}

fn meter_frame(state: Rc<RefCell<MeterLoop>>) {
    request_animation_frame(move || {
        if !state.borrow().alive.try_get_value().unwrap_or(false) {
            return;
        }
        state.borrow_mut().tick();
        meter_frame(state);
    });
}

/// A thin stereo bar meter for two of the room's output levels (`first`: 0 Monitors, 2
/// Headphones). Two CSS-scaled bars, redrawn only when they move; the server streams the
/// levels only while a meter is on screen.
#[component]
pub fn Meter(first: usize) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let left = NodeRef::<leptos::html::Span>::new();
    let right = NodeRef::<leptos::html::Span>::new();
    let alive = StoredValue::new(true);
    conn.watch_meters(true);
    on_cleanup(move || {
        alive.set_value(false);
        conn.watch_meters(false);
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
        meter_frame(Rc::new(RefCell::new(MeterLoop {
            conn,
            first,
            els: [(*l).clone(), (*r).clone()],
            bars: [room::Bar::default(); 2],
            last: perf::now(),
            drawn: 0.0,
            calm,
            alive,
        })));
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

// ---------------------------------------------------------------- settings controls

/// A bare iOS-style switch.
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

/// A labelled on/off switch row (the whole row is the button).
#[component]
pub fn Toggle(
    label: &'static str,
    on: RwSignal<bool>,
    #[prop(optional)] hint: &'static str,
    #[prop(optional, into)] disabled: Signal<bool>,
    /// For options that are part of a form, not a stored setting: no "Saved" tick.
    #[prop(optional)]
    quiet: bool,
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

/// One choice out of a few, as a segmented row of buttons.
#[component]
pub fn Choice(
    label: &'static str,
    options: &'static [&'static str],
    value: RwSignal<usize>,
    /// A filter or form choice rather than a stored setting: no "Saved" tick.
    #[prop(optional)]
    quiet: bool,
) -> impl IntoView {
    let saved = RwSignal::new(false);
    view! {
        <div class="setrow col" role="group" aria-label=label>
            <span>{label}<Saved on=saved/></span>
            <div class="seg" style:--n=options.len().to_string() style:--i=move || value.get().to_string()>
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
                                        if !quiet {
                                            pulse(saved);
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
        </div>
    }
}

/// Turn the "Saved" tick on for about a second.
pub fn pulse(on: RwSignal<bool>) {
    on.set(true);
    set_timeout(
        move || {
            on.try_set(false);
        },
        Duration::from_secs(1),
    );
}

/// A small check that fades in next to a row after a setting is applied.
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

/// What a [`Field`] does with a valid new value when the value lives on the server: send it,
/// then call the given callback with the outcome (`Err` is the text to show).
pub type Submit = Callback<(String, Callback<Result<(), String>>)>;

/// A labelled text field. Like iOS settings it has no Save button: it applies on Enter or
/// when it loses focus, only if valid; otherwise it shows why and keeps the previous value.
/// With `submit`, "applies" means the server accepted it: the check shows then, and a refusal
/// is shown under the field.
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
    // A value that changes elsewhere (another device, the server) shows here too.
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

/// A read-only label/value row.
#[component]
pub fn Info(label: &'static str, #[prop(into)] value: Signal<String>) -> impl IntoView {
    view! {
        <div class="setrow">
            <span class="grow">{label}</span>
            <span class="val">{move || value.get()}</span>
        </div>
    }
}

/// Footer of every form page: forms are previews until M5.
#[cfg(test)]
mod tests {
    use super::*;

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

    /// Values of cuemix-web's `volKnobToNorm(db, -100)`, its source of truth.
    #[test]
    fn volume_curve_matches_cuemix_web() {
        for (db, n) in [(-100.0, 0.0), (0.0, 1.0)] {
            assert!((vol_to_norm(db) - n).abs() < 1e-9, "{db} dB");
        }
        // Monotonic, and most of the travel sits in the top 40 dB.
        let mut last = -1.0;
        for db in -100..=0 {
            let n = vol_to_norm(f64::from(db));
            assert!(n > last || db == -100, "{db} dB");
            last = n;
        }
        assert!(vol_to_norm(-40.0) < 0.5);
        // Round trip in whole dB.
        for db in -100..=0 {
            assert_eq!(vol_from_norm(vol_to_norm(f64::from(db))), db, "{db} dB");
        }
    }

    #[test]
    fn arc_ends_where_the_value_says() {
        assert_eq!(norm(KNOB_MIN), 0.0);
        assert_eq!(norm(KNOB_MAX), 1.0);
        // Below the floor (a fade passing through) and above 0 dB stay on the circle.
        assert_eq!(norm(-180), 0.0);
        assert_eq!(norm(6), 1.0);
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
}
