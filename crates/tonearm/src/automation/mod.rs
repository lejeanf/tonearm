//! Automations (PLAN §9): Shelly devices polled every 2 s, rules fired by their triggers,
//! checked against their conditions and run one at a time. Every run and every skip, with its
//! reason, goes to the Activity log.

pub mod logic;
pub mod shelly;
pub mod store;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::sync::{mpsc, watch};
use tonearm_proto::automation::{
    Action, AutomationState, Device, DryRun, HISTORY_LEN, LastRun, Names, Outcome, Reading,
    Readings, Rule, Tested, Trigger, action_text, fmt_w, trigger_text,
};
use tonearm_proto::{Command, PlayState, RoomChannel, ServerMsg, Severity, Source};

use crate::engine::{self, activity::NewEntry};
use crate::radio::RadioStore;
use crate::room::{Room, RoomCmd};
use crate::secrets::{Secret, Secrets};
use logic::{Ctx, Local, PowerWatch, SwitchWatch, TimeWatch};
use store::Store;

/// Consecutive failed reads before a device counts as offline (and the log says so).
const OFFLINE_AFTER: u32 = 3;
/// How long after a run a playback change is still put down to the run itself.
const OWN_CHANGE_GRACE: Duration = Duration::from_secs(3);

/// Wall-clock time, local calendar and time zone; replaced in tests.
pub trait Clock: Send + Sync {
    fn now_ms(&self) -> u64;
    fn local(&self, ts_ms: u64) -> Local;
    fn zone(&self) -> String;
}

/// The system clock in the system time zone (`/etc/localtime`, or `TZ`).
pub struct SystemClock {
    tz: jiff::tz::TimeZone,
}

impl SystemClock {
    pub fn new() -> Self {
        Self {
            tz: jiff::tz::TimeZone::system(),
        }
    }
}

impl Default for SystemClock {
    fn default() -> Self {
        Self::new()
    }
}

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or(0)
    }

    fn local(&self, ts_ms: u64) -> Local {
        let ts = jiff::Timestamp::from_millisecond(i64::try_from(ts_ms).unwrap_or(0))
            .unwrap_or(jiff::Timestamp::UNIX_EPOCH);
        let z = ts.to_zoned(self.tz.clone());
        let epoch = jiff::civil::date(1970, 1, 1);
        Local {
            day: z
                .date()
                .since(epoch)
                .map(|s| s.get_days())
                .unwrap_or_default(),
            weekday: u8::try_from(z.weekday().to_monday_one_offset()).unwrap_or(1),
            minute: u16::try_from(i32::from(z.hour()) * 60 + i32::from(z.minute())).unwrap_or(0),
        }
    }

    fn zone(&self) -> String {
        self.tz.iana_name().unwrap_or("UTC").to_owned()
    }
}

/// A clock fixed at a set time, in UTC (tests).
#[derive(Debug, Default)]
pub struct FixedClock(std::sync::atomic::AtomicU64);

impl FixedClock {
    pub fn at(ts_ms: u64) -> Arc<Self> {
        Arc::new(Self(std::sync::atomic::AtomicU64::new(ts_ms)))
    }

    pub fn set(&self, ts_ms: u64) {
        self.0.store(ts_ms, std::sync::atomic::Ordering::Relaxed);
    }
}

impl Clock for FixedClock {
    fn now_ms(&self) -> u64 {
        self.0.load(std::sync::atomic::Ordering::Relaxed)
    }

    fn local(&self, ts_ms: u64) -> Local {
        let day = i32::try_from(ts_ms / 86_400_000).unwrap_or(0);
        Local {
            day,
            // 1970-01-01 was a Thursday.
            weekday: u8::try_from((day + 3).rem_euclid(7) + 1).unwrap_or(1),
            minute: u16::try_from(ts_ms % 86_400_000 / 60_000).unwrap_or(0),
        }
    }

    fn zone(&self) -> String {
        "UTC".into()
    }
}

/// A clock handed in by the configuration (tests).
#[derive(Clone)]
pub struct ClockRef(pub Arc<dyn Clock>);

impl std::fmt::Debug for ClockRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("ClockRef")
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// Between two reads of every device.
    pub poll: Duration,
    /// How long a power reading must stay clearly back before the trigger can fire again.
    pub rearm: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            rearm: Duration::from_secs(30),
        }
    }
}

pub struct Config {
    pub state_dir: Option<PathBuf>,
    pub room: Room,
    pub player: Option<engine::Handle>,
    pub radios: Arc<RadioStore>,
    pub secrets: Option<Arc<Mutex<Secrets>>>,
    pub clock: Arc<dyn Clock>,
    pub timing: Timing,
    pub policy: shelly::Policy,
}

/// Live readings and their history, in device order.
#[derive(Debug, Clone, Default)]
pub struct Live {
    pub readings: Vec<Reading>,
    history: Vec<VecDeque<Option<u32>>>,
}

impl Live {
    /// The message for a new client, with the history.
    pub fn with_history(&self) -> Readings {
        Readings {
            readings: self.readings.clone(),
            history: self
                .history
                .iter()
                .map(|h| h.iter().copied().collect())
                .collect(),
        }
    }
}

struct Shared {
    cfg: Config,
    store: Mutex<Store>,
    state: watch::Sender<AutomationState>,
    live: watch::Sender<Arc<Live>>,
    /// Rule changes, so the runner rebuilds its triggers.
    rules: watch::Sender<u64>,
    fire: mpsc::Sender<Fire>,
    playing: watch::Sender<bool>,
    /// Until when playback changes are the runner's own doing.
    quiet_until: Mutex<Option<Instant>>,
}

struct Fire {
    rule: u32,
    /// What fired it, for the log.
    cause: String,
}

/// The way in to automations, shared by every WebSocket session.
#[derive(Clone)]
pub struct Automations(Arc<Shared>);

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn secret_name(device: u32) -> String {
    format!("shelly_{device}")
}

impl Automations {
    /// Starts the device poller and the rule runner.
    pub fn start(cfg: Config) -> Self {
        let store = Store::open(cfg.state_dir.as_deref());
        let (state, _) = watch::channel(AutomationState::default());
        let (live, _) = watch::channel(Arc::new(Live::default()));
        let (rules, _) = watch::channel(0);
        let (fire, fire_rx) = mpsc::channel(32);
        let (playing, _) = watch::channel(false);
        let me = Self(Arc::new(Shared {
            cfg,
            store: Mutex::new(store),
            state,
            live,
            rules,
            fire,
            playing,
            quiet_until: Mutex::new(None),
        }));
        me.publish();
        tokio::spawn(follow_player(me.clone()));
        tokio::spawn(poll(me.clone()));
        tokio::spawn(execute(me.clone(), fire_rx));
        me
    }

    pub fn subscribe(&self) -> watch::Receiver<AutomationState> {
        self.0.state.subscribe()
    }

    pub fn subscribe_live(&self) -> watch::Receiver<Arc<Live>> {
        self.0.live.subscribe()
    }

    fn publish(&self) {
        let st = {
            let s = lock(&self.0.store);
            AutomationState {
                devices: s.devices().to_vec(),
                rules: s.rules().to_vec(),
                last_runs: s.last_runs().to_vec(),
                time_zone: self.0.cfg.clock.zone(),
            }
        };
        self.0.state.send_replace(st);
    }

    fn rules_changed(&self) {
        self.0.rules.send_modify(|n| *n += 1);
        self.publish();
    }

    fn password(&self, device: u32) -> Option<String> {
        let secrets = self.0.cfg.secrets.as_ref()?;
        lock(secrets)
            .get(&secret_name(device))
            .map(|s| s.expose().to_owned())
    }

    /// Adds (`id` 0) or changes a device. `password`: `None` keeps, `Some("")` removes.
    pub fn save_device(&self, device: Device, password: Option<String>) -> Result<u32, String> {
        let had = device.id != 0 && self.password(device.id).is_some();
        let has = match &password {
            None => had,
            Some(p) => !p.is_empty(),
        };
        if password.as_deref().is_some_and(|p| p.len() > 128) {
            return Err("The password is too long".into());
        }
        if has && password.is_some() && self.0.cfg.secrets.is_none() {
            return Err("Passwords can't be saved on this server".into());
        }
        let id = lock(&self.0.store).put_device(device, has)?;
        if let (Some(p), Some(secrets)) = (password, &self.0.cfg.secrets) {
            let mut s = lock(secrets);
            let r = if p.is_empty() {
                s.remove(&secret_name(id))
            } else {
                s.set(&secret_name(id), Secret::new(p))
            };
            r.map_err(|e| {
                tracing::warn!(error = %e, "cannot save the device password");
                "The password can't be saved".to_owned()
            })?;
        }
        self.rules_changed();
        Ok(id)
    }

    pub fn remove_device(&self, id: u32) -> Result<(), String> {
        lock(&self.0.store).remove_device(id)?;
        if let Some(secrets) = &self.0.cfg.secrets {
            let _ = lock(secrets).remove(&secret_name(id));
        }
        self.rules_changed();
        Ok(())
    }

    /// Reads a device once: its model and power.
    pub async fn test_device(
        &self,
        addr: &str,
        channel: u8,
        password: Option<String>,
        existing: Option<u32>,
    ) -> Result<Tested, String> {
        let a = shelly::Addr::parse(addr)?;
        if channel > 3 {
            return Err("Choose channel 1 to 4".into());
        }
        let password = password.or_else(|| existing.and_then(|id| self.password(id)));
        let policy = self.0.cfg.policy;
        let status = shelly::status(&a, channel, password.as_deref(), policy)
            .await
            .map_err(|e| {
                tracing::info!(addr, detail = %e.detail, "device test failed");
                e.user
            })?;
        let model = shelly::model(&a, password.as_deref(), policy)
            .await
            .unwrap_or_else(|_| "Shelly".into());
        Ok(Tested {
            model,
            watts: watts(status.watts),
            output: status.output.unwrap_or(false),
        })
    }

    pub fn save_rule(&self, rule: Rule) -> Result<u32, String> {
        let id = lock(&self.0.store).put_rule(rule)?;
        self.rules_changed();
        Ok(id)
    }

    pub fn remove_rule(&self, id: u32) -> Result<(), String> {
        lock(&self.0.store).remove_rule(id)?;
        self.rules_changed();
        Ok(())
    }

    pub fn enable_rule(&self, id: u32, on: bool) -> Result<(), String> {
        lock(&self.0.store).enable_rule(id, on)?;
        self.rules_changed();
        Ok(())
    }

    fn ctx(&self, rule: u32) -> Ctx {
        let clock = &self.0.cfg.clock;
        let last_ok = lock(&self.0.store).last_ok(rule);
        Ctx {
            now: clock.local(clock.now_ms()),
            playing: *self.0.playing.borrow(),
            monitors_on: self.0.cfg.room.current().main.on,
            last_ok: last_ok.map(|t| clock.local(t)),
        }
    }

    fn names(&self) -> (Vec<Device>, Vec<(u32, String)>) {
        let devices = lock(&self.0.store).devices().to_vec();
        let stations = self
            .0
            .cfg
            .radios
            .list()
            .into_iter()
            .map(|s| (s.id, s.station.name))
            .collect();
        (devices, stations)
    }

    fn reading(&self, device: u32) -> Option<Reading> {
        self.0
            .live
            .borrow()
            .readings
            .iter()
            .find(|r| r.id == device)
            .cloned()
    }

    /// What `rule` would do if its trigger fired now. Changes nothing.
    pub async fn dry_run(&self, rule: &Rule) -> Result<DryRun, String> {
        let (devices, stations) = self.names();
        let ids: Vec<u32> = devices.iter().map(|d| d.id).collect();
        tonearm_proto::automation::validate_rule(rule, &ids)?;
        let n = Names {
            devices: &devices,
            stations: &stations,
        };
        let mut trigger = trigger_text(&rule.trigger, &n);
        if let Trigger::PowerAbove { device, .. }
        | Trigger::PowerBelow { device, .. }
        | Trigger::SwitchOn { device }
        | Trigger::SwitchOff { device } = rule.trigger
        {
            let now = match self.reading(device) {
                Some(Reading {
                    online: true,
                    watts: Some(w),
                    output,
                    ..
                }) => match (rule.trigger.clone(), output) {
                    (Trigger::SwitchOn { .. } | Trigger::SwitchOff { .. }, Some(o)) => {
                        format!("it is {} now", if o { "on" } else { "off" })
                    }
                    _ => format!("it reads {} W now", fmt_w(w)),
                },
                Some(Reading { online: false, .. }) => "it isn't answering now".into(),
                _ => "no reading yet".into(),
            };
            trigger = format!("{trigger} ({now})");
        }
        let ctx = self.ctx(rule.id);
        let checks = logic::check_all(&rule.conditions, &ctx);
        let would_run = checks.iter().all(|c| c.pass);
        let room = self.0.cfg.room.current();
        let mut steps = Vec::new();
        for a in &rule.actions {
            let mut text = action_text(a, &n);
            let problem = match a {
                Action::MonitorsOn
                | Action::MonitorsOff
                | Action::HeadphonesOn
                | Action::HeadphonesOff
                | Action::MonitorVolume { .. } => {
                    (!(room.configured && room.connected)).then_some("the room isn't reachable now")
                }
                Action::PlayPlaylist { name, .. } => match &self.0.cfg.player {
                    None => Some("the player isn't available"),
                    Some(p) => match playlist_exists(p, name).await {
                        Ok(true) => None,
                        Ok(false) => Some("there is no playlist with that name"),
                        Err(_) => Some("the player isn't connected"),
                    },
                },
                Action::PlayRadio { station } => {
                    if self.0.cfg.radios.get(*station).is_none() {
                        Some("that station is not in your favourites")
                    } else {
                        None
                    }
                }
                _ => None,
            };
            if let Some(p) = problem {
                text = format!("{text} \u{2014} {p}");
            }
            steps.push(text);
        }
        Ok(DryRun {
            trigger,
            checks,
            steps,
            would_run,
        })
    }

    async fn log(&self, entry: NewEntry) {
        match &self.0.cfg.player {
            Some(p) => p.log(entry).await,
            None => tracing::info!(code = entry.code, "{}", entry.message),
        }
    }

    /// Checks and runs one fired rule.
    async fn run(&self, fire: Fire) {
        let Some(rule) = lock(&self.0.store).rule(fire.rule).cloned() else {
            return;
        };
        if !rule.enabled {
            return;
        }
        let clock = self.0.cfg.clock.clone();
        let ctx = self.ctx(rule.id);
        let started = clock.now_ms();
        let title = format!("\u{201c}{}\u{201d}", rule.name);
        if let Some(reason) = logic::first_failure(&rule.conditions, &ctx) {
            self.log(
                NewEntry::new(
                    Severity::Info,
                    Source::Automation,
                    "automation.skipped",
                    &format!("{title} skipped: {reason}"),
                )
                .detail(&fire.cause),
            )
            .await;
            lock(&self.0.store).record(LastRun {
                rule: rule.id,
                ts_ms: started,
                outcome: Outcome::Skipped,
                reason: Some(reason),
            });
            self.publish();
            return;
        }
        let (devices, stations) = self.names();
        let n = Names {
            devices: &devices,
            stations: &stations,
        };
        let mut failures = Vec::new();
        for a in &rule.actions {
            self.hush();
            if let Err(e) = self.act(a).await {
                failures.push(format!("{}: {e}", action_text(a, &n)));
            }
        }
        self.hush();
        let done: Vec<String> = rule.actions.iter().map(|a| action_text(a, &n)).collect();
        let (outcome, entry) = if failures.is_empty() {
            (
                Outcome::Ran,
                NewEntry::new(
                    Severity::Info,
                    Source::Automation,
                    "automation.ran",
                    &format!("{title} ran: {}", done.join(", ")),
                ),
            )
        } else {
            (
                Outcome::Failed,
                NewEntry::new(
                    Severity::Warn,
                    Source::Automation,
                    "automation.failed",
                    &format!("{title} didn't finish: {}", failures.join("; ")),
                )
                .retriable(),
            )
        };
        self.log(entry.detail(&fire.cause)).await;
        lock(&self.0.store).record(LastRun {
            rule: rule.id,
            ts_ms: started,
            outcome,
            reason: (!failures.is_empty()).then(|| failures.join("; ")),
        });
        self.publish();
    }

    fn hush(&self) {
        *lock(&self.0.quiet_until) = Some(Instant::now() + OWN_CHANGE_GRACE);
    }

    fn hushed(&self) -> bool {
        lock(&self.0.quiet_until).is_some_and(|t| Instant::now() < t)
    }

    async fn act(&self, a: &Action) -> Result<(), String> {
        let room = |cmd| self.0.cfg.room.command(cmd);
        let player = || {
            self.0
                .cfg
                .player
                .as_ref()
                .ok_or_else(|| "the player is not available".to_owned())
        };
        let mpd = |e: crate::mpd::MpdError| engine::user_message(&e);
        match a {
            Action::MonitorsOn => {
                room(RoomCmd::Power {
                    channel: RoomChannel::Main,
                    on: true,
                })
                .await
            }
            Action::MonitorsOff => {
                room(RoomCmd::Power {
                    channel: RoomChannel::Main,
                    on: false,
                })
                .await
            }
            Action::HeadphonesOn => {
                room(RoomCmd::Power {
                    channel: RoomChannel::Phones,
                    on: true,
                })
                .await
            }
            Action::HeadphonesOff => {
                room(RoomCmd::Power {
                    channel: RoomChannel::Phones,
                    on: false,
                })
                .await
            }
            Action::MonitorVolume { db } => {
                room(RoomCmd::Set {
                    channel: RoomChannel::Main,
                    db: *db,
                })
                .await
            }
            Action::PlayPlaylist { name, shuffle } => {
                let p = player()?;
                if !playlist_exists(p, name).await.map_err(mpd)? {
                    return Err(format!("there is no playlist named \u{201c}{name}\u{201d}"));
                }
                let q = crate::mpd::protocol::quote(name).map_err(|_| "invalid playlist name")?;
                let mut lines = vec!["clear".to_owned(), format!("load {q}")];
                if *shuffle {
                    lines.push("shuffle".into());
                }
                lines.push("play".into());
                p.run_list(&lines).await.map_err(mpd)
            }
            Action::PlayRadio { station } => {
                let s = self
                    .0
                    .cfg
                    .radios
                    .get(*station)
                    .ok_or("that station is not in your favourites any more")?;
                let url = s
                    .station
                    .streams
                    .first()
                    .ok_or("the station has no stream address")?;
                player()?.play_stream(url).await
            }
            Action::Pause => player()?.command(&Command::Pause).await,
            Action::Stop => player()?.run_list(&["stop".to_owned()]).await.map_err(mpd),
            Action::Wait { secs } => {
                tokio::time::sleep(Duration::from_secs(u64::from(*secs))).await;
                Ok(())
            }
        }
    }
}

fn watts(w: f64) -> u32 {
    // Saturating float-to-int conversion; readings are finite and non-negative.
    w.round().clamp(0.0, f64::from(u32::MAX)) as u32
}

/// Whether a stored playlist `name` exists (MPD refuses `listplaylist` for an unknown one).
async fn playlist_exists(p: &engine::Handle, name: &str) -> Result<bool, crate::mpd::MpdError> {
    let Ok(q) = crate::mpd::protocol::quote(name) else {
        return Ok(false);
    };
    match p.run_list(&[format!("listplaylist {q}")]).await {
        Ok(()) => Ok(true),
        Err(crate::mpd::MpdError::Ack(_)) => Ok(false),
        Err(e) => Err(e),
    }
}

/// Keeps `playing` in step with the player, and fires playback triggers.
async fn follow_player(me: Automations) {
    let Some(player) = me.0.cfg.player.clone() else {
        return;
    };
    let set = |state: PlayState| {
        let now = state == PlayState::Play;
        let before = me.0.playing.send_replace(now);
        if before != now && !me.hushed() {
            let started = now;
            let rules: Vec<u32> = lock(&me.0.store)
                .rules()
                .iter()
                .filter(|r| {
                    r.enabled
                        && matches!(
                            (&r.trigger, started),
                            (Trigger::PlaybackStarts, true) | (Trigger::PlaybackStops, false)
                        )
                })
                .map(|r| r.id)
                .collect();
            for rule in rules {
                let cause = if started {
                    "Playback started"
                } else {
                    "Playback stopped"
                };
                let _ = me.0.fire.try_send(Fire {
                    rule,
                    cause: cause.into(),
                });
            }
        }
    };
    loop {
        let Some((snapshot, mut rx)) = player.subscribe().await else {
            tokio::time::sleep(Duration::from_secs(2)).await;
            continue;
        };
        // The first state is where we are, not a change.
        me.0.playing
            .send_replace(snapshot.player.state == PlayState::Play);
        loop {
            match rx.recv().await {
                Ok(ServerMsg::Patch(p)) => {
                    if let Some(pl) = p.player {
                        set(pl.state);
                    }
                }
                Ok(ServerMsg::Snapshot(s)) => set(s.player.state),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
    }
}

/// One rule's trigger state.
enum Watch {
    Power(u32, PowerWatch),
    Switch(u32, SwitchWatch),
    Time(TimeWatch),
    None,
}

fn watch_for(r: &Rule, t: Timing) -> Watch {
    let hold = |s: u32| Duration::from_secs(u64::from(s));
    match &r.trigger {
        Trigger::PowerAbove {
            device,
            watts,
            secs,
        } => Watch::Power(*device, PowerWatch::new(true, *watts, hold(*secs), t.rearm)),
        Trigger::PowerBelow {
            device,
            watts,
            secs,
        } => Watch::Power(
            *device,
            PowerWatch::new(false, *watts, hold(*secs), t.rearm),
        ),
        Trigger::SwitchOn { device } => Watch::Switch(*device, SwitchWatch::new(true)),
        Trigger::SwitchOff { device } => Watch::Switch(*device, SwitchWatch::new(false)),
        Trigger::At { time, days } => Watch::Time(TimeWatch::new(time, *days)),
        Trigger::PlaybackStarts | Trigger::PlaybackStops => Watch::None,
    }
}

/// Reads every device, keeps the history, and feeds the triggers.
async fn poll(me: Automations) {
    let timing = me.0.cfg.timing;
    let mut tick = tokio::time::interval(timing.poll);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut rules_rx = me.0.rules.subscribe();
    let mut watches: HashMap<u32, (Rule, Watch)> = HashMap::new();
    let mut fails: HashMap<u32, u32> = HashMap::new();
    let mut history: HashMap<u32, VecDeque<Option<u32>>> = HashMap::new();
    loop {
        tokio::select! {
            _ = tick.tick() => {}
            r = rules_rx.changed() => {
                if r.is_err() { return; }
            }
        }
        let (devices, rules) = {
            let s = lock(&me.0.store);
            (s.devices().to_vec(), s.rules().to_vec())
        };
        // Keep the state of unchanged rules (a hold in progress survives an unrelated edit).
        let mut next = HashMap::new();
        for r in rules.iter().filter(|r| r.enabled) {
            let w = match watches.remove(&r.id) {
                Some((old, w)) if old == *r => w,
                _ => watch_for(r, timing),
            };
            next.insert(r.id, (r.clone(), w));
        }
        watches = next;
        if rules_rx.has_changed().unwrap_or(false) {
            continue;
        }
        let reads = futures_util::future::join_all(devices.iter().map(|d| {
            let pw = me.password(d.id);
            let policy = me.0.cfg.policy;
            async move {
                match shelly::Addr::parse(&d.addr) {
                    Ok(a) => shelly::status(&a, d.channel, pw.as_deref(), policy).await,
                    Err(e) => Err(shelly::ReadError {
                        user: e.clone(),
                        detail: e,
                    }),
                }
            }
        }))
        .await;
        let now = Instant::now();
        let mut readings = Vec::with_capacity(devices.len());
        for (d, read) in devices.iter().zip(reads) {
            let n = fails.entry(d.id).or_default();
            let reading = match &read {
                Ok(s) => {
                    if *n >= OFFLINE_AFTER {
                        me.log(NewEntry::new(
                            Severity::Info,
                            Source::Shelly,
                            "shelly.back",
                            &format!("{} is answering again", d.name),
                        ))
                        .await;
                    }
                    *n = 0;
                    Reading {
                        id: d.id,
                        online: true,
                        watts: Some(watts(s.watts)),
                        output: s.output,
                    }
                }
                Err(e) => {
                    *n += 1;
                    if *n == OFFLINE_AFTER {
                        tracing::info!(device = d.id, detail = %e.detail, "device not answering");
                        me.log(
                            NewEntry::new(
                                Severity::Warn,
                                Source::Shelly,
                                "shelly.offline",
                                &format!("{} isn't answering: {}", d.name, e.user),
                            )
                            .retriable(),
                        )
                        .await;
                    }
                    Reading {
                        id: d.id,
                        online: *n < OFFLINE_AFTER,
                        watts: None,
                        output: None,
                    }
                }
            };
            let h = history.entry(d.id).or_default();
            h.push_back(reading.watts);
            while h.len() > HISTORY_LEN {
                h.pop_front();
            }
            for (rule, w) in watches.values_mut() {
                let fired = match w {
                    Watch::Power(dev, pw) if *dev == d.id => {
                        pw.feed(read.as_ref().ok().map(|s| s.watts), now)
                    }
                    Watch::Switch(dev, sw) if *dev == d.id => {
                        sw.feed(read.as_ref().ok().and_then(|s| s.output))
                    }
                    _ => false,
                };
                if fired {
                    let what = reading
                        .watts
                        .map(|w| format!(" (reading {} W)", fmt_w(w)))
                        .unwrap_or_default();
                    let n = Names {
                        devices: &devices,
                        stations: &[],
                    };
                    let _ = me.0.fire.try_send(Fire {
                        rule: rule.id,
                        cause: format!("Trigger: {}{what}", trigger_text(&rule.trigger, &n)),
                    });
                }
            }
            readings.push(reading);
        }
        fails.retain(|id, _| devices.iter().any(|d| d.id == *id));
        history.retain(|id, _| devices.iter().any(|d| d.id == *id));
        let local = me.0.cfg.clock.local(me.0.cfg.clock.now_ms());
        for (rule, w) in watches.values_mut() {
            if let Watch::Time(t) = w
                && t.feed(local)
            {
                let _ = me.0.fire.try_send(Fire {
                    rule: rule.id,
                    cause: format!("Trigger: it is {}", logic::hhmm(local.minute)),
                });
            }
        }
        let live = Live {
            history: devices
                .iter()
                .map(|d| history.get(&d.id).cloned().unwrap_or_default())
                .collect(),
            readings,
        };
        me.0.live.send_if_modified(|cur| {
            let changed = cur.readings != live.readings;
            *cur = Arc::new(live);
            changed
        });
    }
}

/// Runs fired rules one at a time, in order.
async fn execute(me: Automations, mut rx: mpsc::Receiver<Fire>) {
    while let Some(fire) = rx.recv().await {
        me.run(fire).await;
    }
}
