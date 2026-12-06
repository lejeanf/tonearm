//! Media Session: the lock screen, notification shade and headset buttons show what plays
//! and control it.
//!
//! The music plays on the server, not in the browser, and mobile browsers show media controls
//! only for a page that is playing media. So while MPD plays, the page loops a second of
//! silence (`/silence.wav`) in an `<audio>` element: that is what makes the controls appear
//! (the browser may refuse until the first tap on the page; the next tap retries).
//!
//! Written with `Reflect` calls instead of web-sys bindings: the Media Session types are still
//! behind web-sys's unstable-API flag.

use std::cell::{Cell, RefCell};

use js_sys::{Array, Function, Object, Reflect};
use leptos::prelude::GetUntracked as _;
use tonearm_proto::{Command, PlayState, Player};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::HtmlAudioElement;

use crate::ws::Conn;

/// How far the headset's skip-forward / skip-back buttons jump.
const SKIP_MS: u32 = 10_000;

thread_local! {
    /// Swallows the rejection of `play()` (one closure, not one per tap).
    static IGNORE: Closure<dyn FnMut(JsValue)> = Closure::new(|_| {});
    static AUDIO: RefCell<Option<HtmlAudioElement>> = const { RefCell::new(None) };
    /// The track whose metadata is on the lock screen.
    static SHOWN: Cell<Option<u32>> = const { Cell::new(None) };
    /// The silent loop should be running (MPD is playing).
    static WANT_AUDIO: Cell<bool> = const { Cell::new(false) };
}

fn session() -> Option<JsValue> {
    let nav = web_sys::window()?.navigator();
    let ms = Reflect::get(&nav, &JsValue::from_str("mediaSession")).ok()?;
    (!ms.is_undefined() && !ms.is_null()).then_some(ms)
}

fn call(obj: &JsValue, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let f: Function = Reflect::get(obj, &JsValue::from_str(name))
        .ok()?
        .dyn_into()
        .ok()?;
    let list = Array::new();
    for a in args {
        list.push(a);
    }
    Reflect::apply(&f, obj, &list).ok()
}

fn set(obj: &JsValue, key: &str, value: impl Into<JsValue>) {
    let _ = Reflect::set(obj, &JsValue::from_str(key), &value.into());
}

/// Wire the lock screen and headset buttons to the player. Call once.
pub fn install(conn: Conn) {
    if let Some(ms) = session() {
        let simple = |action: &'static str, cmd: Command| {
            let handler =
                Closure::<dyn FnMut(JsValue)>::new(move |_| conn.command(cmd.clone(), None));
            let _ = call(
                &ms,
                "setActionHandler",
                &[JsValue::from_str(action), handler.as_ref().clone()],
            );
            handler.forget();
        };
        simple("play", Command::Play);
        simple("pause", Command::Pause);
        simple("stop", Command::Pause);
        simple("previoustrack", Command::Previous);
        simple("nexttrack", Command::Next);

        let live = conn.live;
        let seek_to = Closure::<dyn FnMut(JsValue)>::new(move |details: JsValue| {
            let secs = Reflect::get(&details, &JsValue::from_str("seekTime"))
                .ok()
                .and_then(|v| v.as_f64())
                .filter(|s| s.is_finite() && *s >= 0.0);
            if let Some(s) = secs {
                conn.command(
                    Command::Seek {
                        ms: (s * 1000.0) as u32,
                    },
                    None,
                );
            }
        });
        let _ = call(
            &ms,
            "setActionHandler",
            &[JsValue::from_str("seekto"), seek_to.as_ref().clone()],
        );
        seek_to.forget();
        for (action, forward) in [("seekforward", true), ("seekbackward", false)] {
            let skip = Closure::<dyn FnMut(JsValue)>::new(move |_| {
                let now = live.elapsed_ms.get_untracked();
                let ms = if forward {
                    now.saturating_add(SKIP_MS)
                } else {
                    now.saturating_sub(SKIP_MS)
                };
                conn.command(Command::Seek { ms }, None);
            });
            let _ = call(
                &ms,
                "setActionHandler",
                &[JsValue::from_str(action), skip.as_ref().clone()],
            );
            skip.forget();
        }
    }
    // The first tap anywhere lets the browser start the silent loop it refused before.
    let tap = Closure::<dyn FnMut()>::new(kick);
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let _ = doc.add_event_listener_with_callback("pointerdown", tap.as_ref().unchecked_ref());
    }
    tap.forget();
}

/// Show `player` on the lock screen. Call when the player state changes.
pub fn update(player: &Player, mpd_up: bool) {
    let playing = mpd_up && player.state == PlayState::Play;
    set_audio(playing);
    let Some(ms) = session() else { return };
    let state = match (&player.current, player.state) {
        (None, _) => "none",
        (Some(_), PlayState::Play) if mpd_up => "playing",
        (Some(_), _) => "paused",
    };
    set(&ms, "playbackState", state);

    let Some(track) = &player.current else {
        SHOWN.set(None);
        set(&ms, "metadata", JsValue::NULL);
        return;
    };
    if SHOWN.get() != Some(track.id) {
        SHOWN.set(Some(track.id));
        let init = Object::new();
        set(&init, "title", track.title.as_str());
        set(&init, "artist", track.artist.as_str());
        set(&init, "album", track.album.as_str());
        let meta = Reflect::get(&js_sys::global(), &JsValue::from_str("MediaMetadata"))
            .ok()
            .and_then(|c| c.dyn_into::<Function>().ok())
            .and_then(|c| Reflect::construct(&c, &Array::of1(&init)).ok());
        if let Some(meta) = meta {
            set(&ms, "metadata", meta);
        }
    }
    if let (Some(d), Some(e)) = (track.duration_ms, player.elapsed_ms) {
        let pos = Object::new();
        set(&pos, "duration", f64::from(d) / 1000.0);
        set(&pos, "position", f64::from(e.min(d)) / 1000.0);
        set(&pos, "playbackRate", 1.0);
        // Throws when the numbers are inconsistent for a moment; the next event fixes it.
        let _ = call(&ms, "setPositionState", &[pos.into()]);
    }
}

fn audio() -> Option<HtmlAudioElement> {
    AUDIO.with(|a| {
        let mut a = a.borrow_mut();
        if a.is_none()
            && let Ok(el) = HtmlAudioElement::new_with_src("/silence.wav")
        {
            el.set_loop(true);
            el.set_volume(0.0);
            *a = Some(el);
        }
        a.clone()
    })
}

fn set_audio(on: bool) {
    WANT_AUDIO.set(on);
    if on {
        kick();
    } else if let Some(el) = audio() {
        let _ = el.pause();
    }
}

/// Start the silent loop when it is wanted and not running.
fn kick() {
    if !WANT_AUDIO.get() {
        return;
    }
    let Some(el) = audio() else { return };
    if !el.paused() {
        return;
    }
    if let Ok(promise) = el.play() {
        // Refused before the first tap: not an error worth a console line.
        IGNORE.with(|ignore| {
            let _ = promise.catch(ignore);
        });
    }
}
