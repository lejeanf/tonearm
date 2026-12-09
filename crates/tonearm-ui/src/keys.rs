//! Space toggles playback even when a button has focus (see `ours` for what is left alone),
//! and a mouse or finger leaves no focus ring behind (docs/ARCHITECTURE.md).

use std::sync::atomic::{AtomicBool, Ordering};

use leptos::ev;
use leptos::prelude::{document, window_event_listener};
use tonearm_proto::Command;
use wasm_bindgen::JsCast;
use web_sys::{Element, HtmlElement, KeyboardEvent, MouseEvent};

use crate::ws::Conn;

const OWN_SPACE: &str = "input,textarea,select,dialog,[contenteditable]:not([contenteditable=false]),\
    [role=switch],[role=checkbox],[role=radio],[role=tab],[role=slider],[role=textbox],[role=combobox]";

static KEYBOARD: AtomicBool = AtomicBool::new(false);

/// Whether a key, not a pointer, was used last.
pub fn keyboard() -> bool {
    KEYBOARD.load(Ordering::Relaxed)
}

/// Takes the focus off a button or link a pointer pressed: the next key press would draw a
/// ring around it. Inside a dialog the focus stays on the dialog, so Escape still reaches it.
pub fn release_focus(within: &Element) {
    let Some(active) = document().active_element() else {
        return;
    };
    if !within.contains(Some(&active)) || !active.matches("button,a,summary").unwrap_or(false) {
        return;
    }
    let dialog = active.closest("dialog,[role=dialog]").ok().flatten();
    if let Ok(el) = active.dyn_into::<HtmlElement>() {
        let _ = el.blur();
    }
    if let Some(Ok(d)) = dialog.map(Element::dyn_into::<HtmlElement>) {
        let _ = d.focus();
    }
}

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
    let _ = window_event_listener(ev::pointerdown, |_| {
        KEYBOARD.store(false, Ordering::Relaxed)
    });
    let _ = window_event_listener(ev::click, |e: MouseEvent| {
        // A click made with the keyboard has no detail.
        if e.detail() > 0
            && let Some(el) = e.target().and_then(|t| t.dyn_into::<Element>().ok())
            && let Ok(Some(pressed)) = el.closest("button,a,summary")
        {
            release_focus(&pressed);
        }
    });
    let _ = window_event_listener(ev::keydown, move |e: KeyboardEvent| {
        KEYBOARD.store(true, Ordering::Relaxed);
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
