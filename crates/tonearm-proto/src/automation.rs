//! Automations (M9): Shelly devices, and rules made of one trigger, optional conditions and
//! ordered actions. The server runs them; the interface edits them and asks for dry runs.
//! The plain-English sentences live here so the editor, the dry run and the Activity log say
//! the same thing.

use serde::{Deserialize, Serialize};

/// Longest device or rule name.
pub const MAX_NAME: usize = 60;
/// Most devices, rules, conditions and actions the server keeps.
pub const MAX_DEVICES: usize = 16;
pub const MAX_RULES: usize = 32;
pub const MAX_STEPS: usize = 16;
/// Longest single `Wait` step, in seconds.
pub const MAX_WAIT_S: u32 = 3600;
/// Longest hold time of a power trigger, in seconds.
pub const MAX_HOLD_S: u32 = 3600;
/// Highest power threshold, in watts.
pub const MAX_WATTS: u32 = 10_000;
/// Power samples kept per device for the chart: 5 minutes at one every 2 s.
pub const HISTORY_LEN: usize = 150;

/// A Shelly Gen2+ device that reads power (Plug S, 1PM, 2PM, …), polled over HTTP RPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    /// 0 asks the server to pick one (a new device).
    pub id: u32,
    pub name: String,
    /// `host` or `host:port` on the local network, without a scheme.
    pub addr: String,
    /// The switch channel to read (`Switch.GetStatus?id=`): 0, or 1 on a 2PM's second output.
    #[serde(default)]
    pub channel: u8,
    /// What the device reported when it was last tested, for display only.
    #[serde(default)]
    pub model: String,
    /// A login password is saved for it (the password itself never leaves the server).
    #[serde(default)]
    pub has_password: bool,
}

/// A device password on its way to the server: never printed by `Debug`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Password(pub String);

impl std::fmt::Debug for Password {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Password(<redacted>)")
    }
}

/// Live state of one device.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub id: u32,
    pub online: bool,
    /// Whole watts, when online.
    #[serde(default)]
    pub watts: Option<u32>,
    /// The relay state, when online.
    #[serde(default)]
    pub output: Option<bool>,
}

/// Live readings, sent every time one changes. `history` (oldest first, one entry per device in
/// `readings` order, `None` where offline) is only filled in the first message of a connection;
/// later messages leave it empty and the interface appends.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Readings {
    pub readings: Vec<Reading>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub history: Vec<Vec<Option<u32>>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Days {
    Every,
    Weekdays,
    Weekends,
}

impl Days {
    pub const ALL: [Days; 3] = [Days::Every, Days::Weekdays, Days::Weekends];

    pub fn text(self) -> &'static str {
        match self {
            Days::Every => "every day",
            Days::Weekdays => "on weekdays",
            Days::Weekends => "on weekends",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Days::Every => "Every day",
            Days::Weekdays => "Weekdays",
            Days::Weekends => "Weekends",
        }
    }

    /// `weekday`: 1 = Monday … 7 = Sunday.
    pub fn includes(self, weekday: u8) -> bool {
        match self {
            Days::Every => true,
            Days::Weekdays => (1..=5).contains(&weekday),
            Days::Weekends => weekday >= 6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Trigger {
    /// The device reads more than `watts` for `secs` seconds.
    PowerAbove {
        device: u32,
        watts: u32,
        secs: u32,
    },
    /// The device reads less than `watts` for `secs` seconds.
    PowerBelow {
        device: u32,
        watts: u32,
        secs: u32,
    },
    SwitchOn {
        device: u32,
    },
    SwitchOff {
        device: u32,
    },
    /// `time` is `HH:MM`, server local time.
    At {
        time: String,
        days: Days,
    },
    PlaybackStarts,
    PlaybackStops,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Condition {
    /// From `from` (included) to `to` (excluded), `HH:MM`; wraps past midnight when `to` is
    /// earlier than `from`.
    Between {
        from: String,
        to: String,
    },
    Days {
        days: Days,
    },
    OncePerDay,
    NothingPlaying,
    MonitorsOff,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    /// Fades back to the level the monitors had when they were switched off.
    MonitorsOn,
    MonitorsOff,
    HeadphonesOn,
    HeadphonesOff,
    /// Whole dB, -100 to 0.
    MonitorVolume {
        db: i32,
    },
    /// A stored playlist, by name; replaces the queue.
    PlayPlaylist {
        name: String,
        shuffle: bool,
    },
    /// A radio favourite, by id.
    PlayRadio {
        station: u32,
    },
    Pause,
    Stop,
    Wait {
        secs: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rule {
    /// 0 asks the server to pick one (a new rule).
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,
    #[serde(default)]
    pub conditions: Vec<Condition>,
    #[serde(default)]
    pub actions: Vec<Action>,
}

/// What happened the last time a rule's trigger fired.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LastRun {
    pub rule: u32,
    /// Unix time, milliseconds.
    pub ts_ms: u64,
    pub outcome: Outcome,
    /// The reason of a skip or a failure, for the user.
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    Ran,
    Skipped,
    Failed,
}

/// Devices, rules and their last runs: sent after `Welcome` and after every change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AutomationState {
    pub devices: Vec<Device>,
    pub rules: Vec<Rule>,
    pub last_runs: Vec<LastRun>,
    /// The server's time zone (IANA name, or `UTC`), which every `HH:MM` is read in.
    pub time_zone: String,
}

/// The answer to a dry run: what would happen if the trigger fired now. Nothing is changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DryRun {
    /// The trigger and what it reads now, in words.
    pub trigger: String,
    pub checks: Vec<Check>,
    /// The steps in order, in words.
    pub steps: Vec<String>,
    /// Every condition passes.
    pub would_run: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    pub text: String,
    pub pass: bool,
    /// Why it fails, when it does.
    #[serde(default)]
    pub reason: Option<String>,
}

/// A device test: what the device answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tested {
    pub model: String,
    pub watts: u32,
    pub output: bool,
}

/// An answer that carries more than an `Ack`: sent just before the `Ack` of command `id`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AutomationReply {
    Saved { id: u32, saved: u32 },
    DryRun { id: u32, report: DryRun },
    Tested { id: u32, tested: Tested },
}

/// `HH:MM` → minutes after midnight.
pub fn parse_hhmm(s: &str) -> Option<u16> {
    let (h, m) = s.split_once(':')?;
    if h.len() != 2 || m.len() != 2 {
        return None;
    }
    let h: u16 = h.parse().ok()?;
    let m: u16 = m.parse().ok()?;
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Checks a rule before it is saved or run. The error is for the user.
pub fn validate_rule(r: &Rule, device_ids: &[u32]) -> Result<(), String> {
    let name = r.name.trim();
    if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control) {
        return Err(format!("The name must be 1 to {MAX_NAME} characters"));
    }
    if r.conditions.len() > MAX_STEPS || r.actions.len() > MAX_STEPS {
        return Err(format!(
            "At most {MAX_STEPS} conditions and {MAX_STEPS} actions"
        ));
    }
    let device = |id: &u32| {
        if device_ids.contains(id) {
            Ok(())
        } else {
            Err("Choose a device for the trigger".to_owned())
        }
    };
    match &r.trigger {
        Trigger::PowerAbove {
            device: d,
            watts,
            secs,
        }
        | Trigger::PowerBelow {
            device: d,
            watts,
            secs,
        } => {
            device(d)?;
            if *watts == 0 || *watts > MAX_WATTS {
                return Err(format!("The power must be 1 to {} W", fmt_w(MAX_WATTS)));
            }
            if *secs > MAX_HOLD_S {
                return Err(format!("The hold time must be at most {MAX_HOLD_S} s"));
            }
        }
        Trigger::SwitchOn { device: d } | Trigger::SwitchOff { device: d } => device(d)?,
        Trigger::At { time, .. } => {
            parse_hhmm(time).ok_or("The time must be HH:MM")?;
        }
        Trigger::PlaybackStarts | Trigger::PlaybackStops => {}
    }
    for c in &r.conditions {
        if let Condition::Between { from, to } = c {
            let (Some(a), Some(b)) = (parse_hhmm(from), parse_hhmm(to)) else {
                return Err("Times must be HH:MM".into());
            };
            if a == b {
                return Err("The start and end times must differ".into());
            }
        }
    }
    for a in &r.actions {
        match a {
            Action::MonitorVolume { db } if !(-100..=0).contains(db) => {
                return Err("The level must be between -100 and 0 dB".into());
            }
            Action::PlayPlaylist { name, .. }
                if name.trim().is_empty()
                    || name.len() > 255
                    || name.chars().any(|c| c.is_control() || c == '/') =>
            {
                return Err("Choose a playlist".into());
            }
            Action::Wait { secs } if *secs == 0 || *secs > MAX_WAIT_S => {
                return Err(format!("A wait must be 1 to {MAX_WAIT_S} s"));
            }
            _ => {}
        }
    }
    Ok(())
}

/// 1350 → "1,350".
pub fn fmt_w(w: u32) -> String {
    let s = w.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A threshold a bit under a measured peak, in steps of 50 W, so the rule fires reliably.
pub fn suggest_threshold(peak: u32) -> u32 {
    ((peak * 3 / 4) / 50 * 50).max(50)
}

/// The names a sentence needs.
pub struct Names<'a> {
    pub devices: &'a [Device],
    /// Radio favourites: (id, name).
    pub stations: &'a [(u32, String)],
}

impl Names<'_> {
    pub fn device(&self, id: u32) -> String {
        self.devices
            .iter()
            .find(|d| d.id == id)
            .map_or_else(|| "a removed device".into(), |d| d.name.clone())
    }

    pub fn station(&self, id: u32) -> String {
        self.stations
            .iter()
            .find(|s| s.0 == id)
            .map_or_else(|| "a removed station".into(), |s| s.1.clone())
    }
}

pub fn trigger_text(t: &Trigger, n: &Names) -> String {
    match t {
        Trigger::PowerAbove {
            device,
            watts,
            secs,
        } => format!(
            "{} uses more than {} W for {secs} s",
            n.device(*device),
            fmt_w(*watts)
        ),
        Trigger::PowerBelow {
            device,
            watts,
            secs,
        } => format!(
            "{} uses less than {} W for {secs} s",
            n.device(*device),
            fmt_w(*watts)
        ),
        Trigger::SwitchOn { device } => format!("{} turns on", n.device(*device)),
        Trigger::SwitchOff { device } => format!("{} turns off", n.device(*device)),
        Trigger::At { time, days } => format!("it is {time} {}", days.text()),
        Trigger::PlaybackStarts => "playback starts".into(),
        Trigger::PlaybackStops => "playback stops".into(),
    }
}

pub fn condition_text(c: &Condition) -> String {
    match c {
        Condition::Between { from, to } => format!("between {from} and {to}"),
        Condition::Days { days } => days.text().to_owned(),
        Condition::OncePerDay => "at most once a day".into(),
        Condition::NothingPlaying => "nothing is playing".into(),
        Condition::MonitorsOff => "the monitors are off".into(),
    }
}

pub fn action_text(a: &Action, n: &Names) -> String {
    match a {
        Action::MonitorsOn => "turn monitors on".into(),
        Action::MonitorsOff => "turn monitors off".into(),
        Action::HeadphonesOn => "turn headphones on".into(),
        Action::HeadphonesOff => "turn headphones off".into(),
        Action::MonitorVolume { db } => format!(
            "set monitor volume to {}{} dB",
            if *db < 0 { "\u{2212}" } else { "" },
            db.abs()
        ),
        Action::PlayPlaylist { name, shuffle } => {
            format!("play '{name}'{}", if *shuffle { " (shuffle)" } else { "" })
        }
        Action::PlayRadio { station } => format!("play radio '{}'", n.station(*station)),
        Action::Pause => "pause playback".into(),
        Action::Stop => "stop playback".into(),
        Action::Wait { secs } => format!("wait {secs} s"),
    }
}

/// The plain-English sentence shown on cards and at the top of the editor.
pub fn summary(r: &Rule, n: &Names) -> String {
    let mut s = format!("When {}", trigger_text(&r.trigger, n));
    for c in &r.conditions {
        match c {
            Condition::Between { from, to } => s.push_str(&format!(", between {from} and {to}")),
            Condition::Days { days } => {
                s.push(' ');
                s.push_str(days.text());
            }
            Condition::NothingPlaying => s.push_str(", if nothing is playing"),
            Condition::MonitorsOff => s.push_str(", if the monitors are off"),
            Condition::OncePerDay => {}
        }
    }
    s.push_str(" → ");
    if r.actions.is_empty() {
        s.push_str("do nothing");
    } else {
        let parts: Vec<String> = r.actions.iter().map(|x| action_text(x, n)).collect();
        s.push_str(&parts.join(", "));
    }
    s.push('.');
    if r.conditions.contains(&Condition::OncePerDay) {
        s.push_str(" At most once a day.");
    }
    s
}

/// Starting points offered by "New automation": (title, description).
pub const TEMPLATES: [(&str, &str); 4] = [
    (
        "Coffee → morning music",
        "When the coffee machine starts, turn the monitors on and play a playlist.",
    ),
    (
        "Bedtime",
        "At a time, turn the monitors off and stop the music.",
    ),
    (
        "Stop everything when leaving",
        "When a device turns off, stop playback and turn the outputs off.",
    ),
    ("Blank", "Start from nothing."),
];

/// Template `i` (see [`TEMPLATES`]) as a new rule (id 0, disabled until saved and switched on).
pub fn template(i: usize, device: u32, playlist: &str) -> Rule {
    let (name, trigger, conditions, actions) = match i {
        0 => (
            "Coffee → morning music",
            Trigger::PowerAbove {
                device,
                watts: 300,
                secs: 3,
            },
            vec![
                Condition::Between {
                    from: "07:30".into(),
                    to: "12:00".into(),
                },
                Condition::NothingPlaying,
                Condition::OncePerDay,
            ],
            vec![
                Action::MonitorsOn,
                Action::PlayPlaylist {
                    name: playlist.into(),
                    shuffle: true,
                },
            ],
        ),
        1 => (
            "Bedtime",
            Trigger::At {
                time: "23:00".into(),
                days: Days::Every,
            },
            vec![],
            vec![Action::MonitorsOff, Action::Wait { secs: 10 }, Action::Stop],
        ),
        2 => (
            "Stop everything when leaving",
            Trigger::SwitchOff { device },
            vec![],
            vec![Action::Stop, Action::MonitorsOff, Action::HeadphonesOff],
        ),
        _ => ("New automation", Trigger::PlaybackStarts, vec![], vec![]),
    };
    Rule {
        id: 0,
        name: name.into(),
        enabled: false,
        trigger,
        conditions,
        actions,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(id: u32) -> Device {
        Device {
            id,
            name: "Coffee machine".into(),
            addr: "192.0.2.40".into(),
            channel: 0,
            model: String::new(),
            has_password: false,
        }
    }

    #[test]
    fn hhmm_parses_only_real_times() {
        assert_eq!(parse_hhmm("07:30"), Some(450));
        assert_eq!(parse_hhmm("00:00"), Some(0));
        assert_eq!(parse_hhmm("23:59"), Some(1439));
        for bad in ["24:00", "7:30", "07:60", "07-30", "", "aa:bb", "07:30:00"] {
            assert_eq!(parse_hhmm(bad), None, "{bad}");
        }
    }

    #[test]
    fn weekdays_and_weekends_split_the_week() {
        assert!((1..=5).all(|d| Days::Weekdays.includes(d) && !Days::Weekends.includes(d)));
        assert!((6..=7).all(|d| Days::Weekends.includes(d) && !Days::Weekdays.includes(d)));
        assert!((1..=7).all(|d| Days::Every.includes(d)));
    }

    #[test]
    fn the_coffee_template_reads_as_the_plan_says() {
        let r = template(0, 3, "Morning");
        let n = Names {
            devices: &[dev(3)],
            stations: &[],
        };
        assert_eq!(
            summary(&r, &n),
            "When Coffee machine uses more than 300 W for 3 s, between 07:30 and 12:00, if \
             nothing is playing → turn monitors on, play 'Morning' (shuffle). At most once a day."
        );
        assert_eq!(validate_rule(&r, &[3]), Ok(()));
    }

    #[test]
    fn validation_refuses_what_cannot_run() {
        let ok = template(0, 1, "Morning");
        assert!(validate_rule(&ok, &[]).is_err(), "unknown device");
        let mut r = ok.clone();
        r.name = " ".into();
        assert!(validate_rule(&r, &[1]).is_err());
        let mut r = ok.clone();
        r.conditions = vec![Condition::Between {
            from: "08:00".into(),
            to: "08:00".into(),
        }];
        assert!(validate_rule(&r, &[1]).is_err());
        let mut r = ok.clone();
        r.actions = vec![Action::MonitorVolume { db: 3 }];
        assert!(validate_rule(&r, &[1]).is_err());
        let mut r = ok.clone();
        r.actions = vec![Action::PlayPlaylist {
            name: "../etc".into(),
            shuffle: false,
        }];
        assert!(validate_rule(&r, &[1]).is_err());
        let mut r = ok;
        r.actions = vec![Action::Wait { secs: 0 }];
        assert!(validate_rule(&r, &[1]).is_err());
    }

    #[test]
    fn wire_shape_is_externally_tagged() {
        let t = Trigger::PowerAbove {
            device: 1,
            watts: 300,
            secs: 3,
        };
        assert_eq!(
            serde_json::to_string(&t).unwrap(),
            r#"{"power_above":{"device":1,"watts":300,"secs":3}}"#
        );
        let a: Action = serde_json::from_str(r#"{"wait":{"secs":5}}"#).unwrap();
        assert_eq!(a, Action::Wait { secs: 5 });
        let c: Condition = serde_json::from_str(r#""once_per_day""#).unwrap();
        assert_eq!(c, Condition::OncePerDay);
    }

    #[test]
    fn passwords_never_print() {
        assert_eq!(
            format!("{:?}", Password("hunter2".into())),
            "Password(<redacted>)"
        );
    }

    #[test]
    fn thresholds_are_suggested_under_the_peak() {
        assert_eq!(suggest_threshold(1350), 1000);
        assert_eq!(suggest_threshold(20), 50);
    }
}
