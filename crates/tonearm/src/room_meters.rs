//! The room's output meters, from the room controller's `meter_raw` frames.
//!
//! The controller relays the interface's meter bank about 30 times a second: one byte per point
//! of its patch bus, the level being `-byte / 2` dBFS and 255 silence. Four points matter (Main
//! and Phones, left and right), and which ones depends on the patch (`patch` events): an output
//! is metered at the source patched to its destination, as in cuemix-web, so Phones follow
//! Main unless they were patched elsewhere. The point numbers are the UltraLite-mk5's: an
//! interface that reports another model gets silent meters rather than someone else's signal.
//!
//! The hot path allocates nothing and parses nothing when nobody watches: a frame is scanned
//! once for the four bytes needed, and only while at least one client asked for meters
//! ([`Hub::watch`]). Results go out at most every [`MIN_INTERVAL`], each holding the loudest
//! value seen since the last, so a short peak is not lost to the rate limit.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::watch;
use tokio::time::Instant;
use tonearm_proto::{METER_SILENCE, RoomMeters};

/// Meter updates are at least this far apart (about 16 a second).
pub const MIN_INTERVAL: Duration = Duration::from_millis(60);

/// Each output's own processing point on the patch bus: Main L/R, Phones L/R.
const OWN_POINT: [usize; 4] = [46, 47, 64, 65];
/// Each output's destination in the device's patch table (Main 38/39, Phones 42/43).
const DEST: [usize; 4] = [38, 39, 42, 43];
/// The largest patch table accepted (the device's has a few dozen entries).
const MAX_PATCH: usize = 256;
/// Models (by prefix) whose patch bus is laid out as above.
const MODEL_PREFIX: &str = "UL5";

/// Who wants meters, and the latest ones.
pub struct Hub {
    watchers: AtomicUsize,
    tx: watch::Sender<RoomMeters>,
}

impl Hub {
    pub fn new() -> Arc<Self> {
        Arc::new(Self {
            watchers: AtomicUsize::new(0),
            tx: watch::channel(RoomMeters::default()).0,
        })
    }

    /// At least one client asked for meters.
    pub fn watching(&self) -> bool {
        self.watchers.load(Ordering::Relaxed) > 0
    }

    /// Starts watching; dropping the [`Watch`] (for example when its connection ends) stops it.
    pub fn watch(self: &Arc<Self>) -> Watch {
        self.watchers.fetch_add(1, Ordering::Relaxed);
        Watch {
            hub: self.clone(),
            rx: self.tx.subscribe(),
        }
    }

    /// Sends the meters to the watchers, if they changed.
    fn publish(&self, meters: RoomMeters) {
        self.tx.send_if_modified(|m| {
            let changed = *m != meters;
            *m = meters;
            changed
        });
    }

    /// Back to silence (the link ended, or nobody watches any more).
    pub fn reset(&self) {
        self.publish(RoomMeters::default());
    }
}

/// One client's interest in meters.
pub struct Watch {
    hub: Arc<Hub>,
    pub rx: watch::Receiver<RoomMeters>,
}

impl Drop for Watch {
    fn drop(&mut self) {
        if self.hub.watchers.fetch_sub(1, Ordering::Relaxed) == 1 {
            self.hub.reset();
        }
    }
}

#[derive(Deserialize)]
struct PatchEvent {
    sources: Vec<u16>,
}

/// The model in a `snapshot` (`session.device`) or `session` (`device`) event.
#[derive(Deserialize)]
struct ModelEvent {
    session: Option<WithDevice>,
    device: Option<Device>,
}

#[derive(Deserialize)]
struct WithDevice {
    device: Option<Device>,
}

#[derive(Deserialize)]
struct Device {
    model: String,
}

/// Reads the room controller's meter and patch frames.
#[derive(Default)]
pub struct Tap {
    /// Source point per destination; empty while unknown.
    patch: Vec<u8>,
    /// The interface is a model whose points are not known.
    unknown_model: bool,
    /// The loudest byte of each output since the last update.
    held: Option<[u8; 4]>,
    last_sent: Option<Instant>,
}

impl Tap {
    /// Handles a text frame if it is a meter or patch one (true), updating `hub` when due.
    pub fn handle(&mut self, text: &str, hub: &Hub, now: Instant) -> bool {
        if text.starts_with(r#"{"event":"snapshot""#) || text.starts_with(r#"{"event":"session""#) {
            self.set_model(text, hub);
            // The mirror reads these too.
            false
        } else if text.starts_with(r#"{"event":"meter_raw""#) {
            if hub.watching()
                && !self.unknown_model
                && let Some(bytes) = self.read(text)
            {
                self.hold(bytes, hub, now);
            }
            true
        } else if text.starts_with(r#"{"event":"patch""#) {
            self.set_patch(text);
            true
        } else {
            // `meters` (the decoded older form) is not needed either.
            text.starts_with(r#"{"event":"meter"#)
        }
    }

    /// An event that names no device leaves things as they were.
    fn set_model(&mut self, text: &str, hub: &Hub) {
        let model = serde_json::from_str::<ModelEvent>(text)
            .ok()
            .and_then(|e| e.session.and_then(|s| s.device).or(e.device));
        if let Some(d) = model {
            self.unknown_model = !d.model.starts_with(MODEL_PREFIX);
            if self.unknown_model {
                self.held = None;
                hub.reset();
            }
        }
    }

    /// The patch table; anything unusable counts as unknown (each output's own point).
    fn set_patch(&mut self, text: &str) {
        self.patch = serde_json::from_str::<PatchEvent>(text)
            .ok()
            .filter(|p| p.sources.len() <= MAX_PATCH)
            .and_then(|p| {
                p.sources
                    .into_iter()
                    .map(|s| u8::try_from(s).ok())
                    .collect()
            })
            .unwrap_or_default();
    }

    /// The raw points to read: the patched source of each output, or its own point.
    fn points(&self) -> [usize; 4] {
        let mut out = OWN_POINT;
        for (point, dest) in out.iter_mut().zip(DEST) {
            if let Some(&src) = self.patch.get(dest) {
                // 255: nothing is patched there, so it is silent.
                *point = if src == METER_SILENCE {
                    usize::MAX
                } else {
                    usize::from(src)
                };
            }
        }
        out
    }

    /// The four bytes of a `meter_raw` frame (`None` when it is malformed). Points past the
    /// end of a short frame are silent.
    fn read(&self, text: &str) -> Option<[u8; 4]> {
        let want = self.points();
        let last = want.iter().copied().filter(|&p| p != usize::MAX).max();
        let (_, list) = text.split_once(r#""raw":["#)?;
        let mut out = [METER_SILENCE; 4];
        let mut index = 0usize;
        let mut number: Option<u32> = None;
        for b in list.bytes() {
            match b {
                b'0'..=b'9' => {
                    let v = number.unwrap_or(0) * 10 + u32::from(b - b'0');
                    if v > 255 {
                        return None;
                    }
                    number = Some(v);
                }
                b',' | b']' => {
                    let Some(v) = number.take() else {
                        // Only an empty list may have nothing before the bracket.
                        return (b == b']' && index == 0).then_some(out);
                    };
                    for (o, w) in out.iter_mut().zip(want) {
                        if w == index {
                            *o = v as u8;
                        }
                    }
                    index += 1;
                    if b == b']' || last.is_none_or(|l| index > l) {
                        return Some(out);
                    }
                }
                b' ' => {}
                _ => return None,
            }
        }
        None
    }

    fn hold(&mut self, bytes: [u8; 4], hub: &Hub, now: Instant) {
        let mut held = self.held.unwrap_or([METER_SILENCE; 4]);
        for (h, b) in held.iter_mut().zip(bytes) {
            // A smaller byte is louder.
            *h = (*h).min(b);
        }
        if self
            .last_sent
            .is_some_and(|t| now.duration_since(t) < MIN_INTERVAL)
        {
            self.held = Some(held);
            return;
        }
        self.held = None;
        self.last_sent = Some(now);
        hub.publish(RoomMeters {
            main: [held[0], held[1]],
            phones: [held[2], held[3]],
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A frame of `len` points, silent except for the given (point, byte) pairs.
    fn frame(len: usize, set: &[(usize, u8)]) -> String {
        let mut raw = vec![255u8; len];
        for &(i, b) in set {
            raw[i] = b;
        }
        let list: Vec<String> = raw.iter().map(u8::to_string).collect();
        format!(r#"{{"event":"meter_raw","raw":[{}]}}"#, list.join(","))
    }

    fn patch(entries: &[(usize, u16)]) -> String {
        let mut sources = [255u16; 46];
        for &(i, s) in entries {
            sources[i] = s;
        }
        let list: Vec<String> = sources.iter().map(u16::to_string).collect();
        format!(r#"{{"event":"patch","sources":[{}]}}"#, list.join(","))
    }

    fn watched() -> (Arc<Hub>, Watch, Tap) {
        let hub = Hub::new();
        let watch = hub.watch();
        (hub, watch, Tap::default())
    }

    #[test]
    fn the_four_output_points_are_read_from_a_frame() {
        let (hub, mut w, mut tap) = watched();
        let t0 = Instant::now();
        let f = frame(70, &[(46, 20), (47, 26), (64, 80), (65, 0), (10, 1)]);
        assert!(tap.handle(&f, &hub, t0));
        assert!(w.rx.has_changed().unwrap());
        let m = *w.rx.borrow_and_update();
        assert_eq!((m.main, m.phones), ([20, 26], [80, 0]));
        assert_eq!(RoomMeters::db(m.main[0]), Some(-10.0));
    }

    #[test]
    fn an_output_follows_the_source_patched_to_its_destination() {
        let (hub, mut w, mut tap) = watched();
        // Phones follow Main (the default): destinations 42/43 take points 46/47.
        assert!(tap.handle(
            &patch(&[(38, 46), (39, 47), (42, 46), (43, 47)]),
            &hub,
            Instant::now()
        ));
        let f = frame(70, &[(46, 30), (47, 32), (64, 4), (65, 4)]);
        tap.handle(&f, &hub, Instant::now());
        let m = *w.rx.borrow_and_update();
        assert_eq!((m.main, m.phones), ([30, 32], [30, 32]));

        // Phones patched to their own mix (points 64/65), Main to nothing.
        let mut tap = Tap::default();
        tap.handle(
            &patch(&[(38, 255), (39, 255), (42, 64), (43, 65)]),
            &hub,
            Instant::now(),
        );
        tap.handle(&f, &hub, Instant::now() + Duration::from_secs(1));
        let m = *w.rx.borrow_and_update();
        assert_eq!((m.main, m.phones), ([255, 255], [4, 4]));
    }

    #[test]
    fn an_unusable_patch_means_each_outputs_own_point() {
        let (hub, mut w, mut tap) = watched();
        tap.handle(&patch(&[(38, 46), (42, 46)]), &hub, Instant::now());
        // Too short a table, a value over 255, junk, or an empty list: unknown.
        for bad in [
            r#"{"event":"patch","sources":[1,2,3]}"#,
            r#"{"event":"patch","sources":[1,2,300]}"#,
            r#"{"event":"patch","sources":"x"}"#,
            r#"{"event":"patch","sources":[]}"#,
            r#"{"event":"patch"}"#,
        ] {
            tap.handle(&patch(&[(38, 46), (42, 46)]), &hub, Instant::now());
            assert!(tap.handle(bad, &hub, Instant::now()), "{bad}");
            assert!(tap.patch.is_empty() || tap.patch.len() == 3, "{bad}");
            if tap.patch.len() == 3 {
                // Entries missing from a short table are not patched: own points.
                assert_eq!(tap.points(), OWN_POINT);
            }
        }
        let mut tap = Tap::default();
        tap.handle(&frame(70, &[(64, 12)]), &hub, Instant::now());
        assert_eq!(w.rx.borrow_and_update().phones[0], 12);
    }

    #[test]
    fn an_interface_of_another_model_stays_silent() {
        let (hub, mut w, mut tap) = watched();
        let t0 = Instant::now();
        let at = |s| t0 + Duration::from_secs(s);
        let f = frame(70, &[(46, 20)]);
        // The mirror still gets these events (`false`).
        let other = r#"{"event":"snapshot","state":{},"session":{"device":{"model":"828ES"}}}"#;
        assert!(!tap.handle(other, &hub, at(0)));
        tap.handle(&f, &hub, at(1));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
        // No device named (demo, offline): nothing changes.
        assert!(!tap.handle(r#"{"event":"session","modified":true}"#, &hub, at(2)));
        tap.handle(&f, &hub, at(3));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
        let mk5 = r#"{"event":"session","device":{"model":"UL5E"}}"#;
        assert!(!tap.handle(mk5, &hub, at(4)));
        tap.handle(&f, &hub, at(5));
        assert_eq!(w.rx.borrow_and_update().main[0], 20);
        // Swapped while playing: the bars empty at once.
        tap.handle(other, &hub, at(6));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
    }

    #[test]
    fn short_and_malformed_frames_are_survived() {
        let (hub, mut w, mut tap) = watched();
        let t0 = Instant::now();
        // Shorter than the points needed: the rest is silent.
        assert!(tap.handle(&frame(48, &[(46, 7), (47, 9)]), &hub, t0));
        let m = *w.rx.borrow_and_update();
        assert_eq!((m.main, m.phones), ([7, 9], [255, 255]));
        // Never panics, never publishes.
        let later = t0 + Duration::from_secs(10);
        for bad in [
            r#"{"event":"meter_raw"}"#,
            r#"{"event":"meter_raw","raw":"x"}"#,
            r#"{"event":"meter_raw","raw":[1,2"#,
            r#"{"event":"meter_raw","raw":[1,,2]}"#,
            r#"{"event":"meter_raw","raw":[1,2,-3]}"#,
            r#"{"event":"meter_raw","raw":[300]}"#,
            r#"{"event":"meter_raw","raw":[99999999999999999999]}"#,
            r#"{"event":"meter_raw","raw":[1.5]}"#,
            r#"{"event":"meter_raw","raw":[null]}"#,
            r#"{"event":"meter_raw","raw":[,]}"#,
        ] {
            assert!(tap.handle(bad, &hub, later), "{bad}");
            assert!(!w.rx.has_changed().unwrap(), "{bad}");
        }
        // An empty list is a silent frame.
        assert!(tap.handle(r#"{"event":"meter_raw","raw":[]}"#, &hub, later));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
        // Other events are not ours.
        assert!(tap.handle(r#"{"event":"meters","levels":[0.1]}"#, &hub, later));
        assert!(!tap.handle(r#"{"event":"power"}"#, &hub, later));
        assert!(!tap.handle("not json", &hub, later));
    }

    #[test]
    fn nothing_is_read_while_nobody_watches() {
        let hub = Hub::new();
        let mut tap = Tap::default();
        let f = frame(70, &[(46, 20)]);
        assert!(tap.handle(&f, &hub, Instant::now()));
        assert!(tap.held.is_none() && tap.last_sent.is_none());
        // The first watcher starts it, the last one leaving stops it and silences the meters.
        let w = hub.watch();
        let second = hub.watch();
        tap.handle(&f, &hub, Instant::now());
        assert_eq!(w.rx.borrow().main[0], 20);
        drop(second);
        assert!(hub.watching());
        drop(w);
        assert!(!hub.watching());
        let w = hub.watch();
        assert_eq!(*w.rx.borrow(), RoomMeters::default());
    }

    #[test]
    fn updates_are_rate_limited_keep_the_peak_and_only_send_changes() {
        let (hub, mut w, mut tap) = watched();
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        // 30 frames a second for a second: at most 17 updates.
        let mut updates = 0;
        for i in 0..30u64 {
            // The level alternates, so every update differs from the one before.
            let byte = 40 + (i % 7) as u8;
            tap.handle(&frame(70, &[(46, byte)]), &hub, ms(i * 33));
            if w.rx.has_changed().unwrap() {
                updates += 1;
                w.rx.borrow_and_update();
            }
        }
        assert!((10..=17).contains(&updates), "{updates}");

        // A short peak inside the interval is held until the next update.
        let (hub, mut w, mut tap) = watched();
        tap.handle(&frame(70, &[(46, 50)]), &hub, ms(0));
        w.rx.borrow_and_update();
        tap.handle(&frame(70, &[(46, 6)]), &hub, ms(20));
        tap.handle(&frame(70, &[(46, 60)]), &hub, ms(40));
        assert!(!w.rx.has_changed().unwrap());
        tap.handle(&frame(70, &[(46, 70)]), &hub, ms(70));
        assert_eq!(w.rx.borrow_and_update().main[0], 6);

        // The same level again is not sent.
        tap.handle(&frame(70, &[(46, 6)]), &hub, ms(200));
        w.rx.borrow_and_update();
        tap.handle(&frame(70, &[(46, 6)]), &hub, ms(300));
        assert!(!w.rx.has_changed().unwrap());
    }
}
