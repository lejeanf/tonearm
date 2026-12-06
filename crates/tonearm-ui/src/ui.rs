//! Small shared pieces: icons, the shared state, the bottom sheet, the knob and the
//! settings form controls. They are the real components later milestones keep.

use std::time::Duration;

use leptos::prelude::*;
use wasm_bindgen::JsCast;
use web_sys::{HtmlElement, KeyboardEvent, PointerEvent};

use crate::preview::{self, Automation, CoverState, Device};
use crate::route::Route;

/// Lucide icon from the `index.html` sprite. The href is built at runtime on purpose:
/// `view!` bakes literal-only elements into an HTML template, where the SVG `<use_>`
/// would be parsed as an unknown HTML element.
#[component]
pub fn Ic(n: &'static str) -> impl IntoView {
    let href = format!("#i-{n}");
    view! { <svg class="ic" aria-hidden="true"><use_ href=href></use_></svg> }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Playlist {
    pub id: u32,
    pub name: String,
    pub items: Vec<(u32, u8)>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RadioFav {
    pub id: u32,
    pub name: String,
    pub meta: String,
}

/// State that outlives a page: search text, local playlists, request flags, the toast.
#[derive(Clone, Copy)]
pub struct Store {
    /// The one Music search field; its meaning follows the segment.
    pub search: RwSignal<String>,
    pub radio_q: RwSignal<String>,
    pub radios: RwSignal<Vec<RadioFav>>,
    /// Settings > Advanced expanded. Not persisted: collapsed at every start.
    pub adv_open: RwSignal<bool>,
    pub devices: RwSignal<Vec<Device>>,
    /// Sample player state: (album, track no) pairs.
    pub now: RwSignal<Option<(u32, u8)>>,
    pub queue: RwSignal<Vec<(u32, u8)>>,
    pub history: RwSignal<Vec<(u32, u8)>>,
    pub playing: RwSignal<bool>,
    pub shuffle: RwSignal<bool>,
    /// 0 off, 1 all, 2 one.
    pub repeat: RwSignal<u8>,
    /// Seconds into the current track.
    pub pos: RwSignal<u16>,
    pub automations: RwSignal<Vec<Automation>>,
    pub playlists: RwSignal<Vec<Playlist>>,
    /// Bit `i` set = catalogue entry `i` was requested.
    pub requested: RwSignal<u32>,
    /// Albums requested one by one from the album picker, shown in "In progress".
    pub jobs: RwSignal<Vec<String>>,
    /// Albums whose cover was chosen in the finder this session (they count as having one).
    pub fixed: RwSignal<Vec<u32>>,
    /// Music root folder, last scan text and whether a (fake) scan is running.
    pub root: RwSignal<String>,
    /// Index into `preview::VERSIONS` of the installed (sample) version.
    pub installed: RwSignal<usize>,
    pub last_scan: RwSignal<String>,
    pub scanning: RwSignal<bool>,
    pub toast: RwSignal<Option<String>>,
    /// When set, the toast offers an Undo button that runs this.
    pub toast_undo: RwSignal<Option<Callback<()>>>,
}

impl Store {
    pub fn new() -> Self {
        let playlists = preview::playlist_seeds()
            .into_iter()
            .enumerate()
            .map(|(i, (name, items))| Playlist {
                id: i as u32,
                name: name.to_owned(),
                items,
            })
            .collect();
        Store {
            search: RwSignal::new(String::new()),
            radio_q: RwSignal::new(String::new()),
            radios: RwSignal::new(
                (0..8)
                    .map(|i| RadioFav {
                        id: i as u32,
                        name: preview::STATIONS[i].0.to_owned(),
                        meta: preview::station_meta(i),
                    })
                    .collect(),
            ),
            adv_open: RwSignal::new(false),
            now: RwSignal::new(Some((5, 1))),
            queue: RwSignal::new(
                preview::playlist_seeds()
                    .remove(1)
                    .1
                    .into_iter()
                    .take(12)
                    .collect(),
            ),
            history: RwSignal::new(
                preview::playlist_seeds()
                    .remove(2)
                    .1
                    .into_iter()
                    .take(8)
                    .collect(),
            ),
            playing: RwSignal::new(true),
            shuffle: RwSignal::new(false),
            repeat: RwSignal::new(0),
            pos: RwSignal::new(83),
            devices: RwSignal::new(preview::sample_devices()),
            automations: RwSignal::new(preview::sample_automations()),
            playlists: RwSignal::new(playlists),
            requested: RwSignal::new(0),
            jobs: RwSignal::new(Vec::new()),
            fixed: RwSignal::new(Vec::new()),
            root: RwSignal::new("/srv/music".to_owned()),
            installed: RwSignal::new(preview::INSTALLED),
            last_scan: RwSignal::new("Today 07:12 \u{b7} 14 s".to_owned()),
            scanning: RwSignal::new(false),
            toast: RwSignal::new(None),
            toast_undo: RwSignal::new(None),
        }
    }

    /// Fake scan: about two seconds, then the "last scan" text updates.
    pub fn rescan(&self) {
        if self.scanning.get_untracked() {
            return;
        }
        self.scanning.set(true);
        let (scanning, last) = (self.scanning, self.last_scan);
        set_timeout(
            move || {
                scanning.set(false);
                last.set("Just now \u{b7} 2 s".to_owned());
            },
            Duration::from_secs(2),
        );
    }

    /// Cover state of an album, taking covers chosen this session into account.
    pub fn cover_of(&self, id: u32, base: CoverState) -> CoverState {
        if self.fixed.with(|f| f.contains(&id)) {
            CoverState::Ok
        } else {
            base
        }
    }

    /// Short confirmation for buttons that have no backend yet.
    pub fn say(&self, msg: &str) {
        self.toast_undo.set(None);
        self.toast.set(Some(format!("{msg} (preview)")));
        let toast = self.toast;
        set_timeout(move || toast.set(None), Duration::from_secs(3));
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

    /// Move on to the next queued track (the current one goes to the history).
    pub fn advance(&self) {
        if let Some(n) = self.now.get_untracked() {
            self.history.update(|h| h.insert(0, n));
        }
        let next = self
            .queue
            .try_update(|q| {
                if q.is_empty() {
                    None
                } else {
                    Some(q.remove(0))
                }
            })
            .flatten();
        self.now.set(next);
        self.pos.set(0);
    }

    /// Play `queue[i]` now; everything before it moves to the history.
    pub fn play_from(&self, i: usize) {
        for _ in 0..=i {
            self.advance();
        }
        self.playing.set(true);
    }

    /// Restart the track, or step back to the last played one.
    pub fn previous(&self) {
        let last = self.history.with_untracked(|h| h.first().copied());
        if self.pos.get_untracked() > 3 || last.is_none() {
            self.pos.set(0);
        } else if let Some(l) = last {
            self.history.update(|h| {
                h.remove(0);
            });
            if let Some(n) = self.now.get_untracked() {
                self.queue.update(|q| q.insert(0, n));
            }
            self.now.set(Some(l));
            self.pos.set(0);
        }
    }

    pub fn playlist(&self, id: u32) -> Option<Playlist> {
        self.playlists
            .with(|v| v.iter().find(|p| p.id == id).cloned())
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
) -> impl IntoView {
    let class = if small { "cv sm" } else { "cv" };
    let tag = match state {
        CoverState::LowRes => Some("Low-res"),
        s if !s.has_image() => Some("No cover"),
        _ => None,
    }
    .filter(|_| badge);
    let badge = tag.map(|t| view! { <span class="badge">{t}</span> });
    if state.has_image() {
        let h = preview::hue(&title);
        let bg = format!(
            "linear-gradient(135deg,hsl({h} 40% 30%),hsl({} 45% 16%))",
            (h + 40) % 360
        );
        view! {
            <div class=class style:background=bg aria-hidden="true">
                <span>{preview::initials(&title)}</span>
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

/// The "Find cover" / "Replace cover" overlay button for a cover placeholder. It shows on hover
/// and focus (and always on touch screens, see the CSS); `label` adds the text for big covers.
pub fn cover_fix(
    id: u32,
    title: &str,
    state: CoverState,
    finder: RwSignal<Option<u32>>,
    label: bool,
) -> Option<impl IntoView + use<>> {
    let verb = match state {
        CoverState::Missing | CoverState::Wanted => "Find cover",
        CoverState::LowRes => "Replace cover",
        _ => return None,
    };
    let aria = format!("{verb} for {title}");
    Some(view! {
        <button
            class=if label { "cvfix lab" } else { "cvfix" }
            type="button"
            aria-label=aria
            title=verb
            on:click=move |_| finder.set(Some(id))
        >
            <Ic n="image-plus"/>
            {label.then(|| view! { <span>{verb}</span> })}
        </button>
    })
}

/// Initials on a colour derived from the name.
#[component]
pub fn Avatar(name: &'static str, #[prop(optional)] big: bool) -> impl IntoView {
    let bg = format!("hsl({} 35% 28%)", preview::hue(name));
    view! {
        <span class=if big { "av big" } else { "av" } style:background=bg aria-hidden="true">
            {preview::initials(name)}
        </span>
    }
}

// ---------------------------------------------------------------- knob

pub const KNOB_MIN: i32 = -60;
pub const KNOB_MAX: i32 = 0;
/// Pixels of drag for the whole range.
const KNOB_TRAVEL: f64 = 160.0;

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

fn norm(v: i32) -> f64 {
    f64::from(v - KNOB_MIN) / f64::from(KNOB_MAX - KNOB_MIN)
}

/// A rotary level control in the cuemix style: blue arc on a dark track, light needle.
/// Drag (vertical or horizontal) or use the keyboard.
#[component]
pub fn Knob(
    value: RwSignal<i32>,
    label: &'static str,
    #[prop(into)] disabled: Signal<bool>,
    /// Called with the new level on every change the user makes (not when `value` is set from
    /// outside, so a server update does not echo back).
    #[prop(optional)]
    on_input: Option<Callback<i32>>,
) -> impl IntoView {
    let drag = StoredValue::new(None::<(f64, f64, i32)>);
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
                drag.set_value(Some((
                    f64::from(e.client_x()),
                    f64::from(e.client_y()),
                    value.get_untracked(),
                )));
            }
            on:pointermove=move |e: PointerEvent| {
                if let Some((x0, y0, v0)) = drag.get_value() {
                    // Up or right is more, so a diagonal drag still moves smoothly.
                    let d = (f64::from(e.client_x()) - x0) + (y0 - f64::from(e.client_y()));
                    let span = f64::from(KNOB_MAX - KNOB_MIN);
                    set(v0 + (d / KNOB_TRAVEL * span).round() as i32);
                }
            }
            on:pointerup=move |_| drag.set_value(None)
            on:pointercancel=move |_| drag.set_value(None)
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
                <path class="arc" d=move || arc_path(0.0, norm(value.get()))></path>
                <line
                    class="needle"
                    x1="20"
                    y1="20"
                    x2=move || format!("{:.2}", arc_point(norm(value.get())).0)
                    y2=move || format!("{:.2}", arc_point(norm(value.get())).1)
                ></line>
            </svg>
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

/// A write-only secret: shows "Set" (or "Off · add key") and never the value.
#[component]
pub fn Secret(
    label: &'static str,
    #[prop(optional)] note: &'static str,
    #[prop(default = true)] set: bool,
) -> impl IntoView {
    let is_set = RwSignal::new(set);
    let editing = RwSignal::new(false);
    let text = RwSignal::new(String::new());
    view! {
        <div class="setrow col">
            <span>{label}</span>
            <div class="inline">
                {move || {
                    if editing.get() {
                        view! {
                            <input
                                class="inp"
                                type="password"
                                aria-label=format!("New {label}")
                                autocomplete="off"
                                prop:value=move || text.get()
                                on:input=move |e| text.set(event_target_value(&e))
                            />
                            <button
                                class="btn ghost"
                                type="button"
                                on:click=move |_| {
                                    if !text.get_untracked().is_empty() {
                                        is_set.set(true);
                                    }
                                    text.set(String::new());
                                    editing.set(false);
                                }
                            >
                                "Done"
                            </button>
                        }
                            .into_any()
                    } else {
                        view! {
                            <span class="val grow">
                                {move || {
                                    if is_set.get() {
                                        format!("Set{}", if note.is_empty() { String::new() } else { format!(" · {note}") })
                                    } else {
                                        "Off · add key".to_owned()
                                    }
                                }}
                            </span>
                            <button class="btn ghost" type="button" on:click=move |_| editing.set(true)>
                                {move || if is_set.get() { "Replace" } else { "Add key" }}
                            </button>
                        }
                            .into_any()
                    }
                }}
            </div>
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
        assert_eq!(clamp_db(-99), KNOB_MIN);
        assert_eq!(clamp_db(-18), -18);
    }

    #[test]
    fn arc_ends_where_the_value_says() {
        assert_eq!(norm(KNOB_MIN), 0.0);
        assert_eq!(norm(KNOB_MAX), 1.0);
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
