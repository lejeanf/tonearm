use leptos::prelude::*;
use tonearm_proto::{METER_SILENCE, RoomFade, RoomLevel, RoomMeters, RoomState, setting};

use crate::perf;
use crate::ws::Conn;

/// An off channel (or one fading out) shows, and a drag sets, the level its next On returns
/// to; `prev` is what the knob showed until now, kept when no level is remembered.
pub fn shown_db(level: &RoomLevel, prev: i32) -> i32 {
    match (level.fading, level.on) {
        (Some(RoomFade::Out), _) => level.return_db.unwrap_or(prev),
        (None, false) => level.return_db.unwrap_or(level.db),
        (Some(RoomFade::In), _) => level.return_db.unwrap_or_else(|| prev.max(level.db)),
        (None, true) => level.db,
    }
}

/// Where the channel is heading, not where the fade is.
pub fn intent(level: &RoomLevel) -> bool {
    match level.fading {
        Some(RoomFade::In) => true,
        Some(RoomFade::Out) => false,
        None => level.on,
    }
}

pub fn greyed(level: &RoomLevel) -> bool {
    !intent(level)
}

pub fn drag_sets_return_level(level: &RoomLevel) -> bool {
    !intent(level)
}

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

pub fn status_short(room: &RoomState) -> &'static str {
    if !room.configured {
        "Not set up"
    } else if room.connected {
        "Connected"
    } else {
        "Not reachable"
    }
}

/// The server coalesces too.
const EVERY_MS: f64 = 60.0;

/// How long older echoes from the server are ignored after a dial was turned.
const HOLD_MS: u64 = 800;

/// Keeps a dial from being pulled back by older echoes while it is turned.
#[derive(Clone, Copy)]
pub struct Hold {
    held: RwSignal<bool>,
    grip: StoredValue<u32>,
}

impl Hold {
    pub fn new() -> Self {
        Self {
            held: RwSignal::new(false),
            grip: StoredValue::new(0),
        }
    }

    pub fn held(self) -> bool {
        self.held.get()
    }

    /// The dial was turned: held until it has been left alone for a moment.
    pub fn turned(self) {
        self.held.set(true);
        let n = self.grip.get_value().wrapping_add(1);
        self.grip.set_value(n);
        set_timeout(
            move || {
                if self.grip.try_get_value() == Some(n) {
                    self.held.try_set(false);
                }
            },
            std::time::Duration::from_millis(HOLD_MS),
        );
    }
}

/// Always ends on the last value.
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

/// The switch under Settings, Playback; on until the server says otherwise.
pub fn headphones_shown(conn: Conn) -> bool {
    conn.settings
        .with(|s| s.get(setting::ROOM_HEADPHONES).is_none_or(|v| v != "off"))
}

/// What the top of Settings shows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    /// The server has not said yet.
    Waiting,
    /// cuemix-web's two outputs, reachable or not: a hiccup does not change the page.
    Room,
    /// No cuemix-web: MPD's own volume.
    Volume,
}

pub fn card(known: bool, state: &RoomState) -> Card {
    if state.configured {
        Card::Room
    } else if known {
        Card::Volume
    } else {
        Card::Waiting
    }
}

/// The meter scale: -60 dBFS (empty) to 0, as in cuemix-web.
const METER_FLOOR_DB: f64 = -60.0;
/// How fast a bar falls, in scale units a second (instant attack).
const DECAY_PER_S: f64 = 1.2;
/// How long the peak mark stays before it falls.
const PEAK_HOLD_MS: f64 = 1500.0;

/// A meter byte (`-byte / 2` dBFS, 255 silence) as a position on the scale, 0..=1.
pub fn meter_pos(byte: u8) -> f64 {
    match RoomMeters::db(byte) {
        Some(db) => ((f64::from(db) - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0),
        None => 0.0,
    }
}

/// The four bytes of a reading in the order main L/R, phones L/R.
pub fn meter_bytes(m: &RoomMeters) -> [u8; 4] {
    [m.main[0], m.main[1], m.phones[0], m.phones[1]]
}

/// What a reading says while nothing is measured.
pub const QUIET: [u8; 4] = [METER_SILENCE; 4];

/// One bar: the shown level and its peak mark.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bar {
    pub level: f64,
    pub peak: f64,
    peak_at: f64,
}

impl Bar {
    /// Moves the bar towards `target` (0..=1) after `dt_ms`: up at once, down smoothly, the
    /// peak held for a while. `calm` (reduced motion) follows the target outright and shows
    /// no peak mark. True when something to draw changed.
    pub fn step(&mut self, target: f64, now_ms: f64, dt_ms: f64, calm: bool) -> bool {
        let before = *self;
        if calm {
            self.level = target;
            self.peak = 0.0;
        } else {
            let fall = DECAY_PER_S * dt_ms / 1000.0;
            self.level = if target >= self.level {
                target
            } else {
                target.max(self.level - fall)
            };
            if self.level >= self.peak {
                self.peak = self.level;
                self.peak_at = now_ms;
            } else if now_ms - self.peak_at > PEAK_HOLD_MS {
                self.peak = self.level.max(self.peak - fall);
            }
        }
        (self.level - before.level).abs() > 0.002 || (self.peak - before.peak).abs() > 0.002
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_room_that_was_never_configured_gives_the_plain_volume() {
        let none = RoomState::default();
        assert_eq!(card(false, &none), Card::Waiting);
        assert_eq!(card(true, &none), Card::Volume);
        let down = RoomState {
            configured: true,
            error: Some("Cannot connect".to_owned()),
            ..RoomState::default()
        };
        assert_eq!(card(true, &down), Card::Room);
        let up = RoomState {
            connected: true,
            ..down
        };
        assert_eq!(card(true, &up), Card::Room);
    }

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
        assert_eq!(shown_db(&off, -100), -24);
        assert!(drag_sets_return_level(&off));
        assert!(!intent(&off));
        assert!(greyed(&off));
        assert_eq!(shown_db(&level(-100, false, None, None), -18), -100);
        let on = level(-18, true, None, None);
        assert_eq!(shown_db(&on, -100), -18);
        assert!(!drag_sets_return_level(&on));
        assert!(intent(&on));
        assert!(!greyed(&on));
    }

    #[test]
    fn a_fade_out_shows_the_return_level_and_is_already_grey() {
        // The live level falls to the floor; the knob does not follow it down.
        for live in [-18, -40, -90] {
            let out = level(live, true, Some(RoomFade::Out), Some(-18));
            assert_eq!(shown_db(&out, -18), -18, "{live}");
            assert!(!intent(&out));
            assert!(greyed(&out));
            assert!(drag_sets_return_level(&out));
        }
        // The room controller sent no return level: the knob keeps what it showed.
        let out = level(-40, true, Some(RoomFade::Out), None);
        assert_eq!(shown_db(&out, -18), -18);
    }

    #[test]
    fn a_fade_in_rises_to_the_level_it_returns_to_without_a_dip() {
        let into = level(-60, false, Some(RoomFade::In), None);
        assert!(intent(&into));
        assert!(!greyed(&into));
        assert!(!drag_sets_return_level(&into));
        // Nothing remembered by the room: hold what was shown until the live level passes it.
        assert_eq!(shown_db(&into, -18), -18);
        assert_eq!(
            shown_db(&level(-12, true, Some(RoomFade::In), None), -18),
            -12
        );
        // Never remembered anything: follow the live level.
        assert_eq!(shown_db(&into, -100), -60);
        assert_eq!(
            shown_db(&level(-60, false, Some(RoomFade::In), Some(-24)), -100),
            -24
        );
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

    #[test]
    fn meter_bytes_map_onto_the_cuemix_scale() {
        assert_eq!(meter_pos(METER_SILENCE), 0.0);
        assert_eq!(meter_pos(0), 1.0);
        // -30 dBFS is half way up a -60..0 scale; below the floor is empty.
        assert!((meter_pos(60) - 0.5).abs() < 1e-9);
        assert_eq!(meter_pos(200), 0.0);
        let m = RoomMeters {
            main: [1, 2],
            phones: [3, 4],
        };
        assert_eq!(meter_bytes(&m), [1, 2, 3, 4]);
        assert_eq!(meter_bytes(&RoomMeters::default()), QUIET);
    }

    #[test]
    fn a_bar_attacks_at_once_falls_smoothly_and_holds_its_peak() {
        let mut b = Bar::default();
        assert!(b.step(0.8, 0.0, 16.0, false));
        assert_eq!((b.level, b.peak), (0.8, 0.8));
        // Silence: the bar falls 1.2 units a second, the peak stays.
        assert!(b.step(0.0, 100.0, 100.0, false));
        assert!((b.level - 0.68).abs() < 1e-9, "{}", b.level);
        assert_eq!(b.peak, 0.8);
        // A frame after the hold, the peak falls too, never below the bar.
        assert!(b.step(0.0, 1700.0, 100.0, false));
        assert!(b.peak < 0.8 && b.peak >= b.level);
        let mut t = 1700.0;
        while b.level > 0.0 || b.peak > 0.0 {
            t += 16.0;
            b.step(0.0, t, 16.0, false);
        }
        assert!(!b.step(0.0, t + 16.0, 16.0, false), "idle draws nothing");
        b.step(0.3, t + 40.0, 16.0, false);
        b.step(0.9, t + 56.0, 16.0, false);
        assert_eq!((b.level, b.peak), (0.9, 0.9));
    }

    #[test]
    fn reduced_motion_follows_the_level_without_peak_or_fall() {
        let mut b = Bar::default();
        b.step(0.7, 0.0, 16.0, true);
        assert_eq!((b.level, b.peak), (0.7, 0.0));
        b.step(0.1, 16.0, 16.0, true);
        assert_eq!(b.level, 0.1);
    }
}
