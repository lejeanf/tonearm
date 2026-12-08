//! Global keyboard shortcuts. Space (and the media play/pause key) toggles playback, like the
//! bar's play/pause button, wherever focus is: a button that happens to have focus (a station
//! row that was just tapped) is not pressed by it.
//!
//! Left alone: typing in a text field, a native select, a dialog or a switch/tab/slider (they
//! use Space themselves), any key with Ctrl, Alt, Meta or Shift held, and IME composition.
//! A held key toggles once: auto-repeats are swallowed, not acted on.

use leptos::ev;
use leptos::prelude::window_event_listener;
use tonearm_proto::Command;
use wasm_bindgen::JsCast;
use web_sys::{Element, KeyboardEvent};

use crate::ws::Conn;

/// Elements that use Space themselves (or are not part of the page: a dialog).
const OWN_SPACE: &str = "input,textarea,select,dialog,[contenteditable]:not([contenteditable=false]),\
    [role=switch],[role=checkbox],[role=radio],[role=tab],[role=slider],[role=textbox],[role=combobox]";

/// Which keys play or pause.
pub fn is_toggle_key(key: &str, code: &str) -> bool {
    key == " " || key == "Spacebar" || code == "Space" || key == "MediaPlayPause"
}

/// Whether the event is one of ours: a toggle key, nothing held, not typing somewhere.
fn ours(e: &KeyboardEvent) -> bool {
    if !is_toggle_key(&e.key(), &e.code())
        || e.ctrl_key()
        || e.alt_key()
        || e.meta_key()
        || e.shift_key()
        || e.is_composing()
    {
        return false;
    }
    let inside_own = e
        .target()
        .and_then(|t| t.dyn_into::<Element>().ok())
        .is_some_and(|el| el.closest(OWN_SPACE).ok().flatten().is_some());
    !inside_own
}

/// Listen for the shortcuts for as long as the page lives.
pub fn install(conn: Conn) {
    // The handles are dropped on purpose: the listeners live as long as the page.
    let _ = window_event_listener(ev::keydown, move |e: KeyboardEvent| {
        if !ours(&e) {
            return;
        }
        // Without this the focused button would be pressed and the page would scroll.
        e.prevent_default();
        if !e.repeat() {
            conn.command(Command::Toggle, None);
        }
    });
    // Firefox presses a focused button when Space is released, whatever keydown did.
    let _ = window_event_listener(ev::keyup, move |e: KeyboardEvent| {
        if ours(&e) {
            e.prevent_default();
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn space_and_the_media_key_toggle_and_letters_do_not() {
        assert!(is_toggle_key(" ", "Space"));
        assert!(is_toggle_key("Spacebar", ""));
        assert!(is_toggle_key("MediaPlayPause", "MediaPlayPause"));
        assert!(!is_toggle_key("Enter", "Enter"));
        assert!(!is_toggle_key("k", "KeyK"));
    }
}
// CI probe: an interface-only change.
