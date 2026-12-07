//! The automation state the server sends (devices, rules, last runs, live readings), and the
//! pure helpers that read it.

use std::collections::BTreeMap;

use leptos::prelude::*;
use tonearm_proto::automation::{
    AutomationState, Device, HISTORY_LEN, LastRun, Outcome, Reading, Readings, Rule,
};

/// Reactive copy of the server's automation state, fed by the socket.
#[derive(Clone, Copy)]
pub struct Autos {
    /// True once the server has sent the state at least once.
    pub loaded: RwSignal<bool>,
    pub devices: RwSignal<Vec<Device>>,
    pub rules: RwSignal<Vec<Rule>>,
    pub last_runs: RwSignal<Vec<LastRun>>,
    pub time_zone: RwSignal<String>,
    pub readings: RwSignal<Vec<Reading>>,
    /// Power per device, oldest first, at most [`HISTORY_LEN`] samples.
    pub history: RwSignal<BTreeMap<u32, Vec<Option<u32>>>>,
    /// A new automation that exists only in this page until it is saved (route id 0).
    pub draft: RwSignal<Option<Rule>>,
}

impl Autos {
    pub fn new() -> Self {
        Self {
            loaded: RwSignal::new(false),
            devices: RwSignal::new(Vec::new()),
            rules: RwSignal::new(Vec::new()),
            last_runs: RwSignal::new(Vec::new()),
            time_zone: RwSignal::new(String::new()),
            readings: RwSignal::new(Vec::new()),
            history: RwSignal::new(BTreeMap::new()),
            draft: RwSignal::new(None),
        }
    }

    pub fn set_state(self, s: AutomationState) {
        self.devices.set(s.devices);
        self.rules.set(s.rules);
        self.last_runs.set(s.last_runs);
        self.time_zone.set(s.time_zone);
        self.loaded.set(true);
    }

    pub fn set_readings(self, r: &Readings) {
        self.history.update(|h| apply_readings(h, r));
        self.readings.set(r.readings.clone());
    }

    pub fn reading(self, id: u32) -> Option<Reading> {
        self.readings
            .with(|v| v.iter().find(|r| r.id == id).cloned())
    }

    /// Watts now, `None` when the device is offline or unknown.
    pub fn watts(self, id: u32) -> Option<u32> {
        self.reading(id).filter(|r| r.online).and_then(|r| r.watts)
    }

    pub fn last_run(self, rule: u32) -> Option<LastRun> {
        self.last_runs
            .with(|v| v.iter().find(|r| r.rule == rule).cloned())
    }
}

/// The first message of a connection carries the past (it replaces what is kept); later ones
/// add one sample per device.
pub fn apply_readings(map: &mut BTreeMap<u32, Vec<Option<u32>>>, r: &Readings) {
    let first = !r.history.is_empty();
    for (i, rd) in r.readings.iter().enumerate() {
        let h = map.entry(rd.id).or_default();
        if first {
            *h = r.history.get(i).cloned().unwrap_or_default();
        } else {
            h.push(if rd.online { rd.watts } else { None });
        }
        if h.len() > HISTORY_LEN {
            h.drain(..h.len() - HISTORY_LEN);
        }
    }
    map.retain(|id, _| r.readings.iter().any(|x| x.id == *id));
}

/// (year, month 1-12, day) of a day count since 1970-01-01.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// "Today 07:42", "Yesterday 23:00", "3 Dec 08:15" or "3 Dec 2025 08:15". The offsets are
/// minutes east of UTC at `ts_ms` and at `now_ms`.
pub fn when_text(ts_ms: u64, now_ms: u64, ts_off: i32, now_off: i32) -> String {
    const DAY: i64 = 86_400_000;
    let local = ts_ms as i64 + i64::from(ts_off) * 60_000;
    let today = (now_ms as i64 + i64::from(now_off) * 60_000).div_euclid(DAY);
    let day = local.div_euclid(DAY);
    let mins = local.rem_euclid(DAY) / 60_000;
    let hm = format!("{:02}:{:02}", mins / 60, mins % 60);
    let (y, m, d) = civil(day);
    let (this_year, _, _) = civil(today);
    match today - day {
        0 => format!("Today {hm}"),
        1 => format!("Yesterday {hm}"),
        _ if y == this_year => format!("{d} {} {hm}", MONTHS[m as usize - 1]),
        _ => format!("{d} {} {y} {hm}", MONTHS[m as usize - 1]),
    }
}

/// The line under a rule: when it last fired and what came of it.
pub fn last_run_line(run: Option<&LastRun>, now_ms: u64, ts_off: i32, now_off: i32) -> String {
    let Some(r) = run else {
        return "Never run".to_owned();
    };
    let when = when_text(r.ts_ms, now_ms, ts_off, now_off);
    let why = |word: &str| match r.reason.as_deref().filter(|s| !s.is_empty()) {
        Some(reason) => format!("{when} \u{b7} {word}: {reason}"),
        None => format!("{when} \u{b7} {word}"),
    };
    match r.outcome {
        Outcome::Ran => format!("{when} \u{b7} ran"),
        Outcome::Skipped => why("skipped"),
        Outcome::Failed => why("failed"),
    }
}

/// Minutes east of UTC that the browser uses at `ms`.
pub fn browser_offset(ms: u64) -> i32 {
    let d = js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64));
    -(d.get_timezone_offset() as i32)
}

pub fn now_ms() -> u64 {
    js_sys::Date::now() as u64
}

/// The device a trigger reads, if it reads one.
pub fn trigger_device(t: &tonearm_proto::automation::Trigger) -> Option<u32> {
    use tonearm_proto::automation::Trigger::*;
    match t {
        PowerAbove { device, .. }
        | PowerBelow { device, .. }
        | SwitchOn { device }
        | SwitchOff { device } => Some(*device),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rd(id: u32, w: Option<u32>) -> Reading {
        Reading {
            id,
            online: w.is_some(),
            watts: w,
            output: None,
        }
    }

    #[test]
    fn history_comes_whole_then_grows_and_caps() {
        let mut m = BTreeMap::new();
        apply_readings(
            &mut m,
            &Readings {
                readings: vec![rd(1, Some(5)), rd(2, None)],
                history: vec![vec![Some(1), Some(2), Some(5)], vec![None]],
            },
        );
        assert_eq!(m[&1], [Some(1), Some(2), Some(5)]);
        assert_eq!(m[&2], [None]);
        apply_readings(
            &mut m,
            &Readings {
                readings: vec![rd(1, Some(7)), rd(2, None)],
                history: vec![],
            },
        );
        assert_eq!(m[&1], [Some(1), Some(2), Some(5), Some(7)]);
        assert_eq!(m[&2], [None, None]);
        for i in 0..HISTORY_LEN as u32 + 20 {
            apply_readings(
                &mut m,
                &Readings {
                    readings: vec![rd(1, Some(i))],
                    history: vec![],
                },
            );
        }
        assert_eq!(m[&1].len(), HISTORY_LEN);
        assert_eq!(m[&1].last(), Some(&Some(HISTORY_LEN as u32 + 19)));
        assert!(!m.contains_key(&2), "removed devices are forgotten");
    }

    // 2026-12-06 09:00 UTC
    const NOW: u64 = 1_796_547_600_000;
    const H: u64 = 3_600_000;

    fn run(ts: u64, outcome: Outcome, reason: Option<&str>) -> LastRun {
        LastRun {
            rule: 1,
            ts_ms: ts,
            outcome,
            reason: reason.map(str::to_owned),
        }
    }

    #[test]
    fn last_run_lines() {
        let line = |r: Option<&LastRun>, off| last_run_line(r, NOW, off, off);
        assert_eq!(line(None, 0), "Never run");
        let r = run(NOW - H, Outcome::Ran, None);
        assert_eq!(line(Some(&r), 0), "Today 08:00 \u{b7} ran");
        assert_eq!(line(Some(&r), 60), "Today 09:00 \u{b7} ran");
        let r = run(
            NOW - 10 * H,
            Outcome::Failed,
            Some("cuemix-web is unreachable"),
        );
        assert_eq!(
            line(Some(&r), 0),
            "Yesterday 23:00 \u{b7} failed: cuemix-web is unreachable"
        );
        let r = run(NOW - 30 * H, Outcome::Skipped, None);
        assert_eq!(line(Some(&r), 0), "Yesterday 03:00 \u{b7} skipped");
        let r = run(
            NOW - 20 * 24 * H,
            Outcome::Skipped,
            Some("already ran today at 07:42"),
        );
        assert_eq!(
            line(Some(&r), 0),
            "16 Nov 09:00 \u{b7} skipped: already ran today at 07:42"
        );
        let r = run(NOW - 400 * 24 * H, Outcome::Ran, None);
        assert_eq!(line(Some(&r), 0), "1 Nov 2025 09:00 \u{b7} ran");
    }

    #[test]
    fn midnight_depends_on_the_offset() {
        // 23:30 UTC the day before is already today at UTC+1.
        let ts = NOW - 9 * H - H / 2;
        assert_eq!(when_text(ts, NOW, 0, 0), "Yesterday 23:30");
        assert_eq!(when_text(ts, NOW, 60, 60), "Today 00:30");
    }
}
