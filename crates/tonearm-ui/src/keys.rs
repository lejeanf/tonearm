//! Space toggles playback even when a button has focus; see `ours` for what is left alone.

use leptos::ev;
use leptos::prelude::window_event_listener;
use tonearm_proto::Command;
use wasm_bindgen::JsCast;
use web_sys::{Element, KeyboardEvent};

use crate::ws::Conn;

const OWN_SPACE: &str = "input,textarea,select,dialog,[contenteditable]:not([contenteditable=false]),\
    [role=switch],[role=checkbox],[role=radio],[role=tab],[role=slider],[role=textbox],[role=combobox]";

pub fn is_toggle_key(key: &str, code: &str) -> bool {
    key == " " || key == "Spacebar" || code == "Space" || key == "MediaPlayPause"
}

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

pub fn install(conn: Conn) {
    // Handles dropped on purpose: the listeners live as long as the page.
    let _ = window_event_listener(ev::keydown, move |e: KeyboardEvent| {
        if !ours(&e) {
            return;
        }
        // Otherwise the focused button is pressed and the page scrolls.
        e.prevent_default();
        if !e.repeat() {
            conn.command(Command::Toggle, None);
        }
    });
    // Firefox presses a focused button on Space release, whatever keydown did.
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
