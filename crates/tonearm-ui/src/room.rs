//! The room card's logic that does not need the DOM: what a knob shows, what a button
//! means, the status text, and the throttle for knob drags.

use leptos::prelude::*;
use tonearm_proto::{RoomFade, RoomLevel, RoomState};

use crate::perf;

/// Where the knob points. An off channel shows the level its next On returns to (dragging it
/// changes that level); while a fade runs, or when on, the live level.
pub fn shown_db(level: &RoomLevel) -> i32 {
    if !level.on && level.fading.is_none() {
        level.return_db.unwrap_or(level.db)
    } else {
        level.db
    }
}

/// On or off as the user should see it: where the channel is heading.
pub fn intent(level: &RoomLevel) -> bool {
    match level.fading {
        Some(RoomFade::In) => true,
        Some(RoomFade::Out) => false,
        None => level.on,
    }
}

/// A drag on a channel that is off sets its return level instead of the live one.
pub fn drag_sets_return_level(level: &RoomLevel) -> bool {
    !level.on && level.fading.is_none()
}

/// One line for the Advanced page (and the Settings row).
pub fn status(room: &RoomState) -> String {
    if !room.configured {
        "Not set up".to_owned()
    } else if room.connected {
        "Connected".to_owned()
    } else {
        match &room.error {
            Some(e) => e.clone(),
            None => "Connecting\u{2026}".to_owned(),
        }
    }
}

/// The shortest status for a list row.
pub fn status_short(room: &RoomState) -> &'static str {
    if !room.configured {
        "Not set up"
    } else if room.connected {
        "Connected"
    } else {
        "Not reachable"
    }
}

/// Minimum time between two sends of a knob drag (the server coalesces too).
const EVERY_MS: f64 = 60.0;

/// Sends at most one value per [`EVERY_MS`], and always ends on the last one.
#[derive(Clone, Copy)]
pub struct Throttle {
    last: StoredValue<f64>,
    pending: StoredValue<Option<i32>>,
    armed: StoredValue<bool>,
}

impl Throttle {
    pub fn new() -> Self {
        Self {
            last: StoredValue::new(f64::NEG_INFINITY),
            pending: StoredValue::new(None),
            armed: StoredValue::new(false),
        }
    }

    pub fn push(self, v: i32, send: impl Fn(i32) + Copy + 'static) {
        let wait = EVERY_MS - (perf::now() - self.last.get_value());
        if wait <= 0.0 {
            self.last.set_value(perf::now());
            self.pending.set_value(None);
            send(v);
            return;
        }
        self.pending.set_value(Some(v));
        if !self.armed.get_value() {
            self.armed.set_value(true);
            set_timeout(
                move || {
                    self.armed.try_set_value(false);
                    if let Some(v) = self.pending.try_update_value(Option::take).flatten() {
                        self.last.try_set_value(perf::now());
                        send(v);
                    }
                },
                std::time::Duration::from_millis(wait.ceil() as u64),
            );
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn level(db: i32, on: bool, fading: Option<RoomFade>, ret: Option<i32>) -> RoomLevel {
        RoomLevel {
            db,
            on,
            fading,
            return_db: ret,
        }
    }

    #[test]
    fn an_off_channel_shows_and_drags_its_return_level() {
        let off = level(-100, false, None, Some(-24));
        assert_eq!(shown_db(&off), -24);
        assert!(drag_sets_return_level(&off));
        assert!(!intent(&off));
        // No remembered level: the knob rests at the bottom.
        assert_eq!(shown_db(&level(-100, false, None, None)), -100);
        // On: the live level, a drag sets it.
        let on = level(-18, true, None, None);
        assert_eq!(shown_db(&on), -18);
        assert!(!drag_sets_return_level(&on));
        assert!(intent(&on));
    }

    #[test]
    fn a_fade_shows_the_live_level_and_where_it_is_heading() {
        let out = level(-40, true, Some(RoomFade::Out), Some(-18));
        assert_eq!(shown_db(&out), -40);
        assert!(!intent(&out));
        assert!(!drag_sets_return_level(&out));
        let into = level(-60, false, Some(RoomFade::In), None);
        assert!(intent(&into));
        assert_eq!(shown_db(&into), -60);
    }

    #[test]
    fn the_status_says_what_to_do_or_what_is_wrong() {
        let mut r = RoomState::default();
        assert_eq!(status(&r), "Not set up");
        r.configured = true;
        assert_eq!(status(&r), "Connecting\u{2026}");
        r.error = Some("Can't reach it".into());
        assert_eq!(status(&r), "Can't reach it");
        assert_eq!(status_short(&r), "Not reachable");
        r.connected = true;
        assert_eq!(status(&r), "Connected");
    }
}
