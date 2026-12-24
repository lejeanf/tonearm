use leptos::prelude::*;
use tonearm_proto::{METER_SILENCE, RoomFade, RoomLevel, RoomMeters, RoomState, setting};

use crate::perf;
use crate::ui::fmt_db;
use crate::ws::Conn;

pub fn shown_db(level: &RoomLevel) -> i32 {
    if greyed(level) {
        level.return_db.unwrap_or(level.db)
    } else {
        level.db
    }
}

pub fn intent(level: &RoomLevel) -> bool {
    match level.fading {
        Some(RoomFade::In) => true,
        Some(RoomFade::Out) => false,
        None => level.on,
    }
}

pub fn greyed(level: &RoomLevel) -> bool {
    level.fading.is_none() && !level.on
}

pub fn returns_to(greyed: bool, db: i32) -> Option<String> {
    (greyed && db > FLOOR_DB).then(|| format!("returns to {}", fmt_db(db)))
}

pub fn drag_sets_return_level(level: &RoomLevel) -> bool {
    greyed(level)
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

const FLOOR_DB: i32 = -100;

const EVERY_MS: f64 = 60.0;

const HOLD_MS: u64 = 800;

#[derive(Debug, Clone, Copy, Default)]
pub struct Grip {
    down: bool,
    unanswered: u32,
    settling: bool,
    change: u32,
}

impl Grip {
    pub fn held(self) -> bool {
        self.down || self.unanswered > 0 || self.settling
    }

    pub fn press(&mut self) {
        self.down = true;
    }

    pub fn lift(&mut self) {
        self.down = false;
    }

    pub fn sent(&mut self) {
        self.unanswered += 1;
    }

    pub fn answered(&mut self) {
        self.unanswered = self.unanswered.saturating_sub(1);
    }

    pub fn touched(&mut self) -> u32 {
        self.settling = true;
        self.change = self.change.wrapping_add(1);
        self.change
    }

    pub fn settled(&mut self, change: u32) {
        if change == self.change {
            self.settling = false;
        }
    }
}

#[derive(Clone, Copy)]
pub struct Hold {
    held: RwSignal<bool>,
    grip: StoredValue<Grip>,
}

impl Hold {
    pub fn new() -> Self {
        Self {
            held: RwSignal::new(false),
            grip: StoredValue::new(Grip::default()),
        }
    }

    pub fn held(self) -> bool {
        self.held.get()
    }

    fn change<R>(self, f: impl FnOnce(&mut Grip) -> R) -> Option<R> {
        let out = self.grip.try_update_value(f)?;
        let held = self.grip.try_get_value()?.held();
        if self.held.try_get_untracked()? != held {
            self.held.try_set(held);
        }
        Some(out)
    }

    fn settle_later(self) {
        if let Some(change) = self.change(Grip::touched) {
            set_timeout(
                move || {
                    self.change(|g| g.settled(change));
                },
                std::time::Duration::from_millis(HOLD_MS),
            );
        }
    }

    pub fn turned(self) {
        self.settle_later();
    }

    pub fn grip(self, down: bool) {
        if down {
            self.change(Grip::press);
        } else {
            self.settle_later();
            self.change(Grip::lift);
        }
    }

    pub fn sent(self) {
        self.change(Grip::sent);
    }

    pub fn answered(self) {
        self.settle_later();
        self.change(Grip::answered);
    }
}

#[derive(Clone, Copy)]
pub struct Throttle {
    last: StoredValue<f64>,
    pending: StoredValue<Option<i32>>,
    armed: StoredValue<bool>,
    send: Callback<i32>,
}

impl Throttle {
    pub fn new(send: Callback<i32>) -> Self {
        let me = Self {
            last: StoredValue::new(f64::NEG_INFINITY),
            pending: StoredValue::new(None),
            armed: StoredValue::new(false),
            send,
        };
        let hidden = window_event_listener_untyped("visibilitychange", move |_| {
            if document().hidden() {
                me.flush();
            }
        });
        on_cleanup(move || {
            me.flush();
            hidden.remove();
        });
        me
    }

    pub fn flush(self) {
        if let Some(v) = self.pending.try_update_value(Option::take).flatten() {
            self.last.try_set_value(perf::now());
            self.send.try_run(v);
        }
    }

    pub fn push(self, v: i32) {
        let wait = EVERY_MS - (perf::now() - self.last.get_value());
        if wait <= 0.0 {
            self.last.set_value(perf::now());
            self.pending.set_value(None);
            self.send.run(v);
            return;
        }
        self.pending.set_value(Some(v));
        if !self.armed.get_value() {
            self.armed.set_value(true);
            set_timeout(
                move || {
                    self.armed.try_set_value(false);
                    self.flush();
                },
                std::time::Duration::from_millis(wait.ceil() as u64),
            );
        }
    }
}

pub fn headphones_shown(conn: Conn) -> bool {
    conn.settings
        .with(|s| s.get(setting::ROOM_HEADPHONES).is_none_or(|v| v != "off"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Card {
    Waiting,
    Room,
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

const METER_FLOOR_DB: f64 = -60.0;
const DECAY_PER_S: f64 = 1.2;
const PEAK_HOLD_MS: f64 = 1500.0;

pub fn meter_pos(byte: u8) -> f64 {
    match RoomMeters::db(byte) {
        Some(db) => ((f64::from(db) - METER_FLOOR_DB) / -METER_FLOOR_DB).clamp(0.0, 1.0),
        None => 0.0,
    }
}

pub fn meter_bytes(m: &RoomMeters) -> [u8; 4] {
    [m.main[0], m.main[1], m.phones[0], m.phones[1]]
}

pub const QUIET: [u8; 4] = [METER_SILENCE; 4];

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Bar {
    pub level: f64,
    pub peak: f64,
    peak_at: f64,
}

impl Bar {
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
    fn a_dial_is_held_while_touched_or_unanswered_and_a_moment_after() {
        let mut g = Grip::default();
        assert!(!g.held());
        g.press();
        let first = g.touched();
        g.settled(first);
        assert!(g.held(), "a resting finger keeps it");
        g.sent();
        g.sent();
        g.lift();
        assert!(g.held(), "writes are on their way");
        g.answered();
        assert!(g.held());
        g.answered();
        assert!(!g.held());
        let old = g.touched();
        let last = g.touched();
        g.settled(old);
        assert!(g.held(), "an older timer does not release it");
        g.settled(last);
        assert!(!g.held());
        g.answered();
        assert!(!g.held());
    }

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
        assert_eq!(shown_db(&off), -24);
        assert!(drag_sets_return_level(&off));
        assert!(!intent(&off));
        assert!(greyed(&off));
        assert_eq!(shown_db(&level(-100, false, None, None)), -100);
        let on = level(-18, true, None, None);
        assert_eq!(shown_db(&on), -18);
        assert!(!drag_sets_return_level(&on));
        assert!(intent(&on));
        assert!(!greyed(&on));
    }

    #[test]
    fn only_an_off_channel_with_a_level_says_what_it_returns_to() {
        assert_eq!(
            returns_to(true, -18),
            Some("returns to \u{2212}18 dB".to_owned())
        );
        assert_eq!(returns_to(false, -18), None);
        assert_eq!(returns_to(true, -100), None);
    }

    #[test]
    fn a_fade_out_shows_the_live_level_and_greys_only_once_off() {
        for (live, on) in [(-18, true), (-40, true), (-99, true), (-100, false)] {
            let out = level(live, on, Some(RoomFade::Out), Some(-18));
            assert_eq!(shown_db(&out), live);
            assert!(!intent(&out), "{live}");
            assert!(!greyed(&out), "grey during a fade at {live}");
            assert!(!drag_sets_return_level(&out), "{live}");
        }
    }

    #[test]
    fn a_fade_in_shows_the_live_level_from_the_bottom() {
        for (live, on) in [(-100, false), (-60, true), (-18, true)] {
            let into = level(live, on, Some(RoomFade::In), Some(-18));
            assert_eq!(shown_db(&into), live);
            assert!(intent(&into), "{live}");
            assert!(!greyed(&into), "{live}");
            assert!(!drag_sets_return_level(&into), "{live}");
        }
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
        assert!(b.step(0.0, 100.0, 100.0, false));
        assert!((b.level - 0.68).abs() < 1e-9, "{}", b.level);
        assert_eq!(b.peak, 0.8);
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
