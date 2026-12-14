use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde::Deserialize;
use tokio::sync::watch;
use tokio::time::Instant;
use tonearm_proto::{METER_SILENCE, RoomMeters};

pub const MIN_INTERVAL: Duration = Duration::from_millis(60);

const OWN_POINT: [usize; 4] = [46, 47, 64, 65];
const DEST: [usize; 4] = [38, 39, 42, 43];
const MAX_PATCH: usize = 256;
const MODEL_PREFIX: &str = "UL5";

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

    pub fn watching(&self) -> bool {
        self.watchers.load(Ordering::Relaxed) > 0
    }

    pub fn watch(self: &Arc<Self>) -> Watch {
        self.watchers.fetch_add(1, Ordering::Relaxed);
        Watch {
            hub: self.clone(),
            rx: self.tx.subscribe(),
        }
    }

    fn publish(&self, meters: RoomMeters) {
        self.tx.send_if_modified(|m| {
            let changed = *m != meters;
            *m = meters;
            changed
        });
    }

    pub fn reset(&self) {
        self.publish(RoomMeters::default());
    }
}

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

#[derive(Default)]
pub struct Tap {
    patch: Vec<u8>,
    unknown_model: bool,
    held: Option<[u8; 4]>,
    last_sent: Option<Instant>,
}

impl Tap {
    pub fn handle(&mut self, text: &str, hub: &Hub, now: Instant) -> bool {
        if text.starts_with(r#"{"event":"snapshot""#) || text.starts_with(r#"{"event":"session""#) {
            self.set_model(text, hub);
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
            text.starts_with(r#"{"event":"meter"#)
        }
    }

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

    fn points(&self) -> [usize; 4] {
        let mut out = OWN_POINT;
        for (point, dest) in out.iter_mut().zip(DEST) {
            if let Some(&src) = self.patch.get(dest) {
                *point = if src == METER_SILENCE {
                    usize::MAX
                } else {
                    usize::from(src)
                };
            }
        }
        out
    }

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
        assert!(tap.handle(
            &patch(&[(38, 46), (39, 47), (42, 46), (43, 47)]),
            &hub,
            Instant::now()
        ));
        let f = frame(70, &[(46, 30), (47, 32), (64, 4), (65, 4)]);
        tap.handle(&f, &hub, Instant::now());
        let m = *w.rx.borrow_and_update();
        assert_eq!((m.main, m.phones), ([30, 32], [30, 32]));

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
        let other = r#"{"event":"snapshot","state":{},"session":{"device":{"model":"828ES"}}}"#;
        assert!(!tap.handle(other, &hub, at(0)));
        tap.handle(&f, &hub, at(1));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
        assert!(!tap.handle(r#"{"event":"session","modified":true}"#, &hub, at(2)));
        tap.handle(&f, &hub, at(3));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
        let mk5 = r#"{"event":"session","device":{"model":"UL5E"}}"#;
        assert!(!tap.handle(mk5, &hub, at(4)));
        tap.handle(&f, &hub, at(5));
        assert_eq!(w.rx.borrow_and_update().main[0], 20);
        tap.handle(other, &hub, at(6));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
    }

    #[test]
    fn short_and_malformed_frames_are_survived() {
        let (hub, mut w, mut tap) = watched();
        let t0 = Instant::now();
        assert!(tap.handle(&frame(48, &[(46, 7), (47, 9)]), &hub, t0));
        let m = *w.rx.borrow_and_update();
        assert_eq!((m.main, m.phones), ([7, 9], [255, 255]));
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
        assert!(tap.handle(r#"{"event":"meter_raw","raw":[]}"#, &hub, later));
        assert_eq!(*w.rx.borrow_and_update(), RoomMeters::default());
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
        let mut updates = 0;
        for i in 0..30u64 {
            let byte = 40 + (i % 7) as u8;
            tap.handle(&frame(70, &[(46, byte)]), &hub, ms(i * 33));
            if w.rx.has_changed().unwrap() {
                updates += 1;
                w.rx.borrow_and_update();
            }
        }
        assert!((10..=17).contains(&updates), "{updates}");

        let (hub, mut w, mut tap) = watched();
        tap.handle(&frame(70, &[(46, 50)]), &hub, ms(0));
        w.rx.borrow_and_update();
        tap.handle(&frame(70, &[(46, 6)]), &hub, ms(20));
        tap.handle(&frame(70, &[(46, 60)]), &hub, ms(40));
        assert!(!w.rx.has_changed().unwrap());
        tap.handle(&frame(70, &[(46, 70)]), &hub, ms(70));
        assert_eq!(w.rx.borrow_and_update().main[0], 6);

        tap.handle(&frame(70, &[(46, 6)]), &hub, ms(200));
        w.rx.borrow_and_update();
        tap.handle(&frame(70, &[(46, 6)]), &hub, ms(300));
        assert!(!w.rx.has_changed().unwrap());
    }
}
