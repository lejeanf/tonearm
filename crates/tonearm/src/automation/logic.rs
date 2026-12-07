//! The rule logic, free of I/O: when a trigger fires, and whether a rule's conditions let it
//! run. Times are local wall-clock minutes; instants are monotonic.

use std::time::{Duration, Instant};

use tonearm_proto::automation::{Check, Condition, Days, parse_hhmm};

/// A local wall-clock moment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Local {
    /// Days since 1970-01-01 in the local calendar (only compared for equality).
    pub day: i32,
    /// 1 = Monday … 7 = Sunday.
    pub weekday: u8,
    /// Minutes after local midnight.
    pub minute: u16,
}

/// What the conditions are checked against.
#[derive(Debug, Clone, Copy)]
pub struct Ctx {
    pub now: Local,
    pub playing: bool,
    pub monitors_on: bool,
    /// The last run that completed today or earlier, in local time.
    pub last_ok: Option<Local>,
}

pub fn hhmm(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

const WEEKDAYS: [&str; 7] = [
    "Monday",
    "Tuesday",
    "Wednesday",
    "Thursday",
    "Friday",
    "Saturday",
    "Sunday",
];

/// Whether `minute` is in `[from, to)`, wrapping past midnight when `to < from`.
pub fn in_window(minute: u16, from: u16, to: u16) -> bool {
    if from <= to {
        (from..to).contains(&minute)
    } else {
        minute >= from || minute < to
    }
}

/// `Ok` when `c` holds, else the reason it doesn't (for the user and the Activity log).
pub fn check(c: &Condition, ctx: &Ctx) -> Result<(), String> {
    match c {
        Condition::Between { from, to } => {
            let (Some(a), Some(b)) = (parse_hhmm(from), parse_hhmm(to)) else {
                return Err("the time window is not valid".into());
            };
            if in_window(ctx.now.minute, a, b) {
                Ok(())
            } else {
                Err(format!(
                    "it is {}, outside {from}\u{2013}{to}",
                    hhmm(ctx.now.minute)
                ))
            }
        }
        Condition::Days { days } => {
            if days.includes(ctx.now.weekday) {
                Ok(())
            } else {
                let name = WEEKDAYS[usize::from(ctx.now.weekday.clamp(1, 7) - 1)];
                Err(match days {
                    Days::Weekdays => format!("today is {name}, not a weekday"),
                    _ => format!("today is {name}, not a weekend day"),
                })
            }
        }
        Condition::OncePerDay => match ctx.last_ok {
            Some(l) if l.day == ctx.now.day => {
                Err(format!("it already ran today at {}", hhmm(l.minute)))
            }
            _ => Ok(()),
        },
        Condition::NothingPlaying => {
            if ctx.playing {
                Err("something is already playing".into())
            } else {
                Ok(())
            }
        }
        Condition::MonitorsOff => {
            if ctx.monitors_on {
                Err("the monitors are already on".into())
            } else {
                Ok(())
            }
        }
    }
}

/// Every condition, in order, with its outcome (the dry run shows them all).
pub fn check_all(conditions: &[Condition], ctx: &Ctx) -> Vec<Check> {
    conditions
        .iter()
        .map(|c| {
            let r = check(c, ctx);
            Check {
                text: tonearm_proto::automation::condition_text(c),
                pass: r.is_ok(),
                reason: r.err(),
            }
        })
        .collect()
}

/// The first failing condition's reason, if any.
pub fn first_failure(conditions: &[Condition], ctx: &Ctx) -> Option<String> {
    conditions.iter().find_map(|c| check(c, ctx).err())
}

/// A power trigger: fires once when the reading stays past `watts` for `hold`, then waits
/// to be re-armed by the reading staying clearly on the other side (half the threshold for
/// "above", one and a half times it for "below") for `rearm`. It starts disarmed, so a device
/// already past the threshold when Tonearm starts (or the rule is saved) does not fire.
#[derive(Debug, Clone)]
pub struct PowerWatch {
    above: bool,
    watts: f64,
    hold: Duration,
    rearm: Duration,
    past_since: Option<Instant>,
    back_since: Option<Instant>,
    armed: bool,
}

impl PowerWatch {
    pub fn new(above: bool, watts: u32, hold: Duration, rearm: Duration) -> Self {
        Self {
            above,
            watts: f64::from(watts),
            hold,
            rearm,
            past_since: None,
            back_since: None,
            armed: false,
        }
    }

    /// Feeds one reading (`None`: the device didn't answer). True when the trigger fires.
    pub fn feed(&mut self, watts: Option<f64>, now: Instant) -> bool {
        let Some(w) = watts else {
            self.past_since = None;
            self.back_since = None;
            return false;
        };
        let past = if self.above {
            w > self.watts
        } else {
            w < self.watts
        };
        let back = if self.above {
            w < self.watts / 2.0
        } else {
            w > self.watts * 1.5
        };
        if back {
            let since = *self.back_since.get_or_insert(now);
            if now.duration_since(since) >= self.rearm {
                self.armed = true;
            }
        } else {
            self.back_since = None;
        }
        if !past {
            self.past_since = None;
            return false;
        }
        let since = *self.past_since.get_or_insert(now);
        if self.armed && now.duration_since(since) >= self.hold {
            self.armed = false;
            return true;
        }
        false
    }
}

/// A relay trigger: fires on a change to `on`, never on the first reading.
#[derive(Debug, Clone)]
pub struct SwitchWatch {
    on: bool,
    last: Option<bool>,
}

impl SwitchWatch {
    pub fn new(on: bool) -> Self {
        Self { on, last: None }
    }

    pub fn feed(&mut self, output: Option<bool>) -> bool {
        let Some(o) = output else { return false };
        let fired = self.last.is_some_and(|l| l != o) && o == self.on;
        self.last = Some(o);
        fired
    }
}

/// A time trigger: fires once in the matching minute on a matching day.
#[derive(Debug, Clone)]
pub struct TimeWatch {
    minute: Option<u16>,
    days: Days,
    fired: Option<(i32, u16)>,
}

impl TimeWatch {
    pub fn new(time: &str, days: Days) -> Self {
        Self {
            minute: parse_hhmm(time),
            days,
            fired: None,
        }
    }

    pub fn feed(&mut self, now: Local) -> bool {
        let key = (now.day, now.minute);
        if self.minute == Some(now.minute)
            && self.days.includes(now.weekday)
            && self.fired != Some(key)
        {
            self.fired = Some(key);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn at(day: i32, weekday: u8, h: u16, m: u16) -> Local {
        Local {
            day,
            weekday,
            minute: h * 60 + m,
        }
    }

    fn ctx(now: Local) -> Ctx {
        Ctx {
            now,
            playing: false,
            monitors_on: false,
            last_ok: None,
        }
    }

    fn between(from: &str, to: &str) -> Condition {
        Condition::Between {
            from: from.into(),
            to: to.into(),
        }
    }

    #[test]
    fn the_morning_window_opens_at_0730_and_closes_at_noon() {
        let w = between("07:30", "12:00");
        assert_eq!(
            check(&w, &ctx(at(1, 1, 7, 29))),
            Err("it is 07:29, outside 07:30\u{2013}12:00".into())
        );
        assert_eq!(check(&w, &ctx(at(1, 1, 7, 30))), Ok(()));
        assert_eq!(check(&w, &ctx(at(1, 1, 11, 59))), Ok(()));
        assert!(check(&w, &ctx(at(1, 1, 12, 0))).is_err());
    }

    #[test]
    fn a_window_can_wrap_past_midnight() {
        assert!(in_window(23 * 60, 22 * 60, 2 * 60));
        assert!(in_window(60, 22 * 60, 2 * 60));
        assert!(!in_window(2 * 60, 22 * 60, 2 * 60));
        assert!(!in_window(12 * 60, 22 * 60, 2 * 60));
    }

    #[test]
    fn once_a_day_skips_a_second_brew_and_resets_tomorrow() {
        let mut c = ctx(at(10, 3, 9, 15));
        assert_eq!(check(&Condition::OncePerDay, &c), Ok(()));
        c.last_ok = Some(at(10, 3, 7, 42));
        assert_eq!(
            check(&Condition::OncePerDay, &c),
            Err("it already ran today at 07:42".into())
        );
        c.now = at(11, 4, 7, 31);
        assert_eq!(check(&Condition::OncePerDay, &c), Ok(()));
    }

    #[test]
    fn days_say_which_day_it_is() {
        let c = ctx(at(1, 6, 9, 0));
        assert_eq!(
            check(
                &Condition::Days {
                    days: Days::Weekdays
                },
                &c
            ),
            Err("today is Saturday, not a weekday".into())
        );
        assert_eq!(
            check(
                &Condition::Days {
                    days: Days::Weekends
                },
                &c
            ),
            Ok(())
        );
    }

    #[test]
    fn playing_and_monitor_conditions_follow_the_room_and_player() {
        let mut c = ctx(at(1, 1, 8, 0));
        c.playing = true;
        c.monitors_on = true;
        assert!(check(&Condition::NothingPlaying, &c).is_err());
        assert!(check(&Condition::MonitorsOff, &c).is_err());
        let all = check_all(&[Condition::OncePerDay, Condition::NothingPlaying], &c);
        assert!(all[0].pass && !all[1].pass);
        assert_eq!(
            first_failure(&[Condition::OncePerDay, Condition::NothingPlaying], &c),
            Some("something is already playing".into())
        );
    }

    fn secs(t0: Instant, s: u64) -> Instant {
        t0 + Duration::from_secs(s)
    }

    #[test]
    fn power_above_fires_after_the_hold_time_once_until_rearmed() {
        let t0 = Instant::now();
        let mut w = PowerWatch::new(true, 300, Duration::from_secs(3), Duration::from_secs(30));
        // Idle long enough to arm.
        assert!(!w.feed(Some(2.0), t0));
        assert!(!w.feed(Some(2.0), secs(t0, 30)));
        // A short spike does not count.
        assert!(!w.feed(Some(1400.0), secs(t0, 32)));
        assert!(!w.feed(Some(3.0), secs(t0, 33)));
        // A brew: fires once the hold time has passed.
        assert!(!w.feed(Some(1400.0), secs(t0, 40)));
        assert!(!w.feed(Some(1380.0), secs(t0, 42)));
        assert!(w.feed(Some(1390.0), secs(t0, 43)));
        assert!(!w.feed(Some(1390.0), secs(t0, 60)));
        // A heater pause shorter than the re-arm time does not re-arm.
        assert!(!w.feed(Some(3.0), secs(t0, 62)));
        assert!(!w.feed(Some(1400.0), secs(t0, 70)));
        assert!(!w.feed(Some(1400.0), secs(t0, 80)));
        // Back to idle for the re-arm time: the next brew fires again.
        assert!(!w.feed(Some(3.0), secs(t0, 100)));
        assert!(!w.feed(Some(3.0), secs(t0, 130)));
        assert!(!w.feed(Some(1400.0), secs(t0, 140)));
        assert!(w.feed(Some(1400.0), secs(t0, 143)));
    }

    #[test]
    fn a_device_already_on_at_start_does_not_fire() {
        let t0 = Instant::now();
        let mut w = PowerWatch::new(true, 300, Duration::from_secs(3), Duration::from_secs(30));
        for s in 0..100 {
            assert!(!w.feed(Some(1400.0), secs(t0, s)));
        }
    }

    #[test]
    fn an_offline_reading_breaks_the_hold() {
        let t0 = Instant::now();
        let mut w = PowerWatch::new(true, 300, Duration::from_secs(3), Duration::ZERO);
        w.feed(Some(0.0), t0);
        assert!(!w.feed(Some(900.0), secs(t0, 1)));
        assert!(!w.feed(None, secs(t0, 2)));
        assert!(!w.feed(Some(900.0), secs(t0, 3)));
        assert!(!w.feed(Some(900.0), secs(t0, 5)));
        assert!(w.feed(Some(900.0), secs(t0, 6)));
    }

    #[test]
    fn power_below_fires_when_the_amp_goes_quiet() {
        let t0 = Instant::now();
        let mut w = PowerWatch::new(false, 5, Duration::from_secs(60), Duration::ZERO);
        assert!(!w.feed(Some(1.0), t0), "quiet at start: not armed");
        assert!(!w.feed(Some(40.0), secs(t0, 1)));
        assert!(!w.feed(Some(1.0), secs(t0, 2)));
        assert!(!w.feed(Some(1.0), secs(t0, 61)));
        assert!(w.feed(Some(1.0), secs(t0, 62)));
    }

    #[test]
    fn switches_fire_on_change_only() {
        let mut on = SwitchWatch::new(true);
        assert!(!on.feed(Some(true)), "first reading");
        assert!(!on.feed(Some(false)));
        assert!(!on.feed(None));
        assert!(on.feed(Some(true)));
        assert!(!on.feed(Some(true)));
    }

    #[test]
    fn a_time_trigger_fires_once_in_its_minute_on_its_days() {
        let mut t = TimeWatch::new("23:00", Days::Weekdays);
        assert!(!t.feed(at(1, 1, 22, 59)));
        assert!(t.feed(at(1, 1, 23, 0)));
        assert!(!t.feed(at(1, 1, 23, 0)), "same minute again");
        assert!(t.feed(at(2, 2, 23, 0)));
        assert!(!t.feed(at(6, 6, 23, 0)), "Saturday");
    }
}
