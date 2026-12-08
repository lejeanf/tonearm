//! The room: Monitors and Headphones, through the user's cuemix-web server.
//!
//! One long-lived WebSocket client mirrors the room controller's state (`/ws`, JSON events);
//! commands go out as short HTTP requests (`POST /api/v1/command`), which answer with the
//! real outcome, except the return level, which only exists on the WebSocket. Fades and the
//! speaker plug sequence run on the room controller, not here.
//!
//! Outbound traffic goes to the configured host only: no redirects are followed (neither
//! client does), every step has a time-out, and the address is validated before it is saved
//! (see [`crate::settings`]). No token is needed: the room controller accepts requests
//! without an `Origin` header (server-side clients) from an allowed host.
//!
//! Knob drags arrive as many [`RoomCmd::Set`]; [`Coalescer`] keeps the last value of a burst
//! and writes at most [`MIN_WRITE_INTERVAL`] apart, and every caller gets the real outcome.

use std::collections::{HashMap, VecDeque};
use std::fmt::Debug;
use std::hash::Hash;
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinSet;
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tonearm_proto::validate::is_forbidden_ip;
use tonearm_proto::{RoomChannel, RoomFade, RoomLevel, RoomState, setting};

use crate::room_meters::{Hub, Tap, Watch};
use crate::settings::{Settings, Values};

/// Two writes of the same knob are at least this far apart (about 20 a second).
pub const MIN_WRITE_INTERVAL: Duration = Duration::from_millis(50);
/// Connecting, one HTTP exchange, one WebSocket write.
const IO_TIMEOUT: Duration = Duration::from_secs(4);
/// The link is dropped when nothing (not even a pong) arrives for this long.
const IDLE_TIMEOUT: Duration = Duration::from_secs(45);
const PING_EVERY: Duration = Duration::from_secs(15);
/// Largest HTTP answer or WebSocket message read from the room controller. A full snapshot of
/// the mixer is a few hundred KiB.
const MAX_BYTES: usize = 4 * 1024 * 1024;
const MAX_HTTP_BYTES: usize = 256 * 1024;
const MIN_DB: i32 = -100;
/// How long a return-level write waits for an `error` event before it counts as accepted.
const ERROR_WAIT: Duration = Duration::from_millis(300);
/// What clients are told when the link is down. The detail (which step failed, what the
/// other end answered) goes to the log only: a saved address must not become a probe.
const UNREACHABLE: &str = "Can't reach it";

// ------------------------------------------------------------------ commands ---

/// What a client may ask of the room.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RoomCmd {
    Set { channel: RoomChannel, db: i32 },
    Power { channel: RoomChannel, on: bool },
    ReturnLevel { channel: RoomChannel, db: i32 },
}

type Reply = oneshot::Sender<Result<(), String>>;

struct Request {
    cmd: RoomCmd,
    reply: Reply,
}

/// The way in to the room, shared by every WebSocket session.
#[derive(Clone)]
pub struct Room {
    state: watch::Receiver<RoomState>,
    requests: mpsc::Sender<Request>,
    meters: Arc<Hub>,
}

impl Room {
    /// Starts the room link. It follows `settings` (`room.cuemix_url`) live.
    pub fn start(settings: Arc<Settings>) -> Self {
        let (state_tx, state) = watch::channel(RoomState::default());
        let (requests, rx) = mpsc::channel(1024);
        let meters = Hub::new();
        tokio::spawn(run(settings, state_tx, rx, meters.clone()));
        Self {
            state,
            requests,
            meters,
        }
    }

    /// Asks for the output meters until the returned guard is dropped. Nothing is read from
    /// the room controller's meter stream while nobody asked.
    pub fn watch_meters(&self) -> Watch {
        self.meters.watch()
    }

    pub fn current(&self) -> RoomState {
        self.state.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<RoomState> {
        self.state.clone()
    }

    /// Queues one command, in call order (a knob drag depends on it: the last value must be
    /// the last one queued), and returns where its real outcome will arrive (the text of an
    /// error is for the user). Nothing is awaited here, so callers can queue from a loop.
    pub fn submit(&self, cmd: RoomCmd) -> Result<Outcome, String> {
        if let RoomCmd::Set { db, .. } | RoomCmd::ReturnLevel { db, .. } = cmd
            && !(MIN_DB..=0).contains(&db)
        {
            return Err("The level must be between -100 and 0 dB".into());
        }
        {
            let s = self.state.borrow();
            if !s.configured {
                return Err("The room isn't set up yet".into());
            }
            if !s.connected {
                return Err("The room isn't reachable right now".into());
            }
        }
        let (reply, answer) = oneshot::channel();
        self.requests
            .try_send(Request { cmd, reply })
            .map_err(|_| "The room is busy, try again".to_owned())?;
        Ok(Outcome(answer))
    }

    /// [`Self::submit`] and wait for the outcome.
    pub async fn command(&self, cmd: RoomCmd) -> Result<(), String> {
        self.submit(cmd)?.wait().await
    }
}

/// The pending outcome of a queued command.
pub struct Outcome(oneshot::Receiver<Result<(), String>>);

impl Outcome {
    pub async fn wait(self) -> Result<(), String> {
        self.0
            .await
            .unwrap_or_else(|_| Err("The room link was interrupted".to_owned()))
    }
}

// ------------------------------------------------------------------ coalescing ---

/// Keeps the last value per key and releases it at most once per `interval`, one write in
/// flight per key. Everyone who asked for a value that was overtaken waits for the write of
/// the value that replaced it ("last value wins") and gets its outcome.
///
/// A key may name another that must be idle first (see [`Self::with_after`]): a power change
/// never overtakes a level write of the same channel.
pub struct Coalescer<K, W> {
    interval: Duration,
    after: fn(K) -> Option<K>,
    slots: HashMap<K, Slot<W>>,
}

struct Slot<W> {
    last_write: Option<Instant>,
    in_flight: bool,
    pending: Option<(i32, Vec<W>)>,
}

impl<K: Copy + Eq + Hash + Debug, W> Coalescer<K, W> {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            after: |_| None,
            slots: HashMap::new(),
        }
    }

    /// `after(k)` is the key whose pending and in-flight writes go before `k`'s.
    pub fn with_after(mut self, after: fn(K) -> Option<K>) -> Self {
        self.after = after;
        self
    }

    fn busy(&self, key: K) -> bool {
        self.slots
            .get(&key)
            .is_some_and(|s| s.in_flight || s.pending.is_some())
    }

    fn blocked(&self, key: K) -> bool {
        (self.after)(key).is_some_and(|k| self.busy(k))
    }

    /// Forgets that anything is in flight (their tasks are gone).
    pub fn release_all(&mut self) {
        for s in self.slots.values_mut() {
            s.in_flight = false;
        }
    }

    pub fn push(&mut self, key: K, value: i32, waiter: W) {
        let slot = self.slots.entry(key).or_insert(Slot {
            last_write: None,
            in_flight: false,
            pending: None,
        });
        match &mut slot.pending {
            Some((v, waiters)) => {
                *v = value;
                waiters.push(waiter);
            }
            None => slot.pending = Some((value, vec![waiter])),
        }
    }

    /// The writes to make now; each is marked in flight until [`Self::finished`].
    pub fn due(&mut self, now: Instant) -> Vec<(K, i32, Vec<W>)> {
        let keys: Vec<K> = self.slots.keys().copied().collect();
        let mut out = Vec::new();
        for key in keys {
            if self.blocked(key) {
                continue;
            }
            let interval = self.interval;
            let Some(slot) = self.slots.get_mut(&key) else {
                continue;
            };
            if slot.in_flight {
                continue;
            }
            let ready = slot
                .last_write
                .is_none_or(|t| now.duration_since(t) >= interval);
            if ready && let Some((v, waiters)) = slot.pending.take() {
                slot.in_flight = true;
                slot.last_write = Some(now);
                out.push((key, v, waiters));
            }
        }
        out
    }

    pub fn finished(&mut self, key: K) {
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.in_flight = false;
        }
    }

    /// When the next waiting write may go (`None`: nothing waits, or only behind a write in
    /// flight or an earlier key, whose end is an event of its own).
    pub fn next_due(&self) -> Option<Instant> {
        self.slots
            .iter()
            .filter(|(k, s)| !s.in_flight && s.pending.is_some() && !self.blocked(**k))
            .map(|(_, s)| {
                s.last_write
                    .map_or_else(Instant::now, |t| t + self.interval)
            })
            .min()
    }

    /// Everything waiting, for an orderly goodbye when the link ends.
    pub fn drain(&mut self) -> Vec<W> {
        self.slots
            .values_mut()
            .filter_map(|s| s.pending.take())
            .flat_map(|(_, w)| w)
            .collect()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slotted {
    Level(RoomChannel),
    Return(RoomChannel),
    /// 1 = on, 0 = off.
    Power(RoomChannel),
}

/// A power change waits for the level writes of its channel (so On never fades up from a
/// level that was asked for after it, nor Off from before).
fn after(key: Slotted) -> Option<Slotted> {
    match key {
        Slotted::Power(ch) => Some(Slotted::Level(ch)),
        _ => None,
    }
}

// ------------------------------------------------------------------ wire formats ---

/// What matters in a room-controller WebSocket event. Everything else (meters, labels,
/// presets, plug and OSC settings, ...) is ignored.
#[derive(Debug, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Snapshot {
        state: SnapshotState,
    },
    Changed {
        params: Vec<Param>,
    },
    Power {
        main: ChannelPower,
        phones: ChannelPower,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct SnapshotState {
    main: MainOut,
    control_room: ControlRoom,
}

#[derive(Debug, Deserialize)]
struct MainOut {
    db: f64,
}

#[derive(Debug, Deserialize)]
struct ControlRoom {
    phones_db: f64,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "param", rename_all = "snake_case")]
enum Param {
    MainVol {
        db: f64,
    },
    PhonesVol {
        db: f64,
    },
    #[serde(other)]
    Other,
}

#[derive(Debug, Deserialize)]
struct ChannelPower {
    on: bool,
    fading: Option<RoomFade>,
    #[serde(default)]
    return_db: Option<f64>,
}

/// `GET /api/v1/summary`, the part we use.
#[derive(Debug, Deserialize)]
struct Summary {
    version: String,
}

/// The text of the room controller's `error` event (its answer to a WebSocket command it
/// refused; it is sent to the requester only).
fn room_error(text: &str) -> Option<String> {
    #[derive(Deserialize)]
    struct E {
        message: String,
    }
    if !text.starts_with(r#"{"event":"error""#) {
        return None;
    }
    let e: E = serde_json::from_str(text).ok()?;
    Some(e.message.chars().take(200).collect())
}

/// Whole dB inside the room controller's range; `None` for NaN and infinities.
fn whole_db(v: f64) -> Option<i32> {
    v.is_finite().then(|| v.round().clamp(-100.0, 0.0) as i32)
}

/// The room as mirrored from the room controller's events.
#[derive(Debug, Default)]
struct Mirror {
    state: RoomState,
    have_snapshot: bool,
    have_power: bool,
    /// The last level each channel had while on and steady (main, phones): what an older room
    /// controller, which sends no `return_db`, leaves us to show while the channel is off.
    steady: [Option<i32>; 2],
}

impl Mirror {
    fn level_mut(&mut self, ch: RoomChannel) -> &mut RoomLevel {
        match ch {
            RoomChannel::Main => &mut self.state.main,
            RoomChannel::Phones => &mut self.state.phones,
        }
    }

    /// Keeps the level to return to: the room controller's `return_db` when it sends one,
    /// else the last steady level (on, not fading) from before the fade-out.
    fn remember_steady_levels(&mut self) {
        if !self.have_power {
            return;
        }
        for (i, ch) in [RoomChannel::Main, RoomChannel::Phones]
            .into_iter()
            .enumerate()
        {
            let steady = self.steady[i];
            let level = self.level_mut(ch);
            if level.on && level.fading.is_none() {
                let db = level.db;
                self.steady[i] = Some(db);
            } else if !level.on || level.fading == Some(RoomFade::Out) {
                level.return_db = level.return_db.or(steady);
            }
        }
    }

    /// Applies one text frame; false when it was not interesting or did not change anything.
    fn apply_text(&mut self, text: &str) -> bool {
        // Meters arrive many times a second and are never needed: skip them unparsed.
        if text.starts_with(r#"{"event":"meter"#) {
            return false;
        }
        let Ok(event) = serde_json::from_str::<Event>(text) else {
            return false;
        };
        let before = self.state.clone();
        match event {
            Event::Snapshot { state } => {
                if let Some(db) = whole_db(state.main.db) {
                    self.state.main.db = db;
                }
                if let Some(db) = whole_db(state.control_room.phones_db) {
                    self.state.phones.db = db;
                }
                self.have_snapshot = true;
            }
            Event::Changed { params } => {
                for p in params {
                    match p {
                        Param::MainVol { db } => {
                            if let Some(db) = whole_db(db) {
                                self.state.main.db = db;
                            }
                        }
                        Param::PhonesVol { db } => {
                            if let Some(db) = whole_db(db) {
                                self.state.phones.db = db;
                            }
                        }
                        Param::Other => {}
                    }
                }
            }
            Event::Power { main, phones } => {
                for (ch, p) in [(RoomChannel::Main, main), (RoomChannel::Phones, phones)] {
                    let level = self.level_mut(ch);
                    level.on = p.on;
                    level.fading = p.fading;
                    level.return_db = p.return_db.and_then(whole_db);
                }
                self.have_power = true;
            }
            Event::Other => return false,
        }
        self.remember_steady_levels();
        self.state.connected = self.have_snapshot && self.have_power;
        if self.state.connected {
            self.state.error = None;
        }
        self.state != before
    }
}

// ------------------------------------------------------------------ the link ---

/// `host:port` of a validated address (`http://host[:port]`), plus its `Host` header value.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    connect: String,
    host_header: String,
    /// May name this machine, link-local or multicast space (the operator's own address).
    allow_local: bool,
}

fn target_of(url: &str, allow_local: bool) -> Option<Target> {
    let authority = url.strip_prefix("http://")?;
    // A bracketed IPv6 literal contains ':' without a port.
    let has_port = if authority.starts_with('[') {
        authority.contains("]:")
    } else {
        authority.contains(':')
    };
    let connect = if has_port {
        authority.to_owned()
    } else {
        format!("{authority}:80")
    };
    Some(Target {
        connect,
        host_header: authority.to_owned(),
        allow_local,
    })
}

/// Resolves the host and connects to an address that is allowed (see
/// [`is_forbidden_ip`]): the check is on what the name resolves to, not only on how it was
/// written, and we connect to exactly the address that was checked.
async fn connect_tcp(target: &Target) -> Result<TcpStream, String> {
    let addrs = tokio::net::lookup_host(&target.connect)
        .await
        .map_err(|e| format!("can't resolve: {e}"))?;
    let addr = addrs
        .into_iter()
        .find(|a| target.allow_local || !is_forbidden_ip(a.ip()))
        .ok_or("the address is not allowed or does not resolve")?;
    TcpStream::connect(addr)
        .await
        .map_err(|e| format!("can't connect: {e}"))
}

/// One HTTP/1.1 exchange (`Connection: close`), whole, with time-outs and a size limit. No
/// redirects are followed: a 3xx is an error to the caller.
async fn http(
    target: &Target,
    method: &str,
    path: &str,
    json_body: Option<&str>,
) -> Result<(u16, Vec<u8>), String> {
    let exchange = async {
        let mut stream = connect_tcp(target).await?;
        let mut req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {}\r\nConnection: close\r\nAccept: application/json\r\nUser-Agent: tonearm\r\n",
            target.host_header
        );
        if let Some(b) = json_body {
            req.push_str(&format!(
                "Content-Type: application/json\r\nContent-Length: {}\r\n",
                b.len()
            ));
        }
        req.push_str("\r\n");
        if let Some(b) = json_body {
            req.push_str(b);
        }
        stream
            .write_all(req.as_bytes())
            .await
            .map_err(|e| format!("can't send: {e}"))?;
        let mut raw = Vec::new();
        stream
            .take(MAX_HTTP_BYTES as u64 + 1)
            .read_to_end(&mut raw)
            .await
            .map_err(|e| format!("can't read the answer: {e}"))?;
        if raw.len() > MAX_HTTP_BYTES {
            return Err("the answer is too large".to_owned());
        }
        parse_http_response(&raw)
    };
    tokio::time::timeout(IO_TIMEOUT, exchange)
        .await
        .unwrap_or_else(|_| Err("timed out".to_owned()))
}

/// Status and body of a complete HTTP/1.1 response (`Content-Length` or close-delimited; a
/// chunked body is decoded).
fn parse_http_response(raw: &[u8]) -> Result<(u16, Vec<u8>), String> {
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("not an HTTP answer")?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status: u16 = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or("not an HTTP answer")?;
    let body = &raw[split + 4..];
    let chunked = head
        .lines()
        .any(|l| l.to_ascii_lowercase().replace(' ', "") == "transfer-encoding:chunked");
    Ok((
        status,
        if chunked {
            dechunk(body).ok_or("a broken chunked answer")?
        } else {
            body.to_vec()
        },
    ))
}

fn dechunk(mut body: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    loop {
        let eol = body.windows(2).position(|w| w == b"\r\n")?;
        let size = usize::from_str_radix(
            std::str::from_utf8(&body[..eol])
                .ok()?
                .split(';')
                .next()?
                .trim(),
            16,
        )
        .ok()?;
        body = &body[eol + 2..];
        if size == 0 {
            return Some(out);
        }
        out.extend_from_slice(body.get(..size)?);
        body = body.get(size + 2..)?;
    }
}

/// The outcome of `POST /api/v1/command`: `{"ok":true}`, or `{"ok":false,"error":"..."}`.
async fn post_command(target: &Target, body: serde_json::Value) -> Result<(), String> {
    let (status, bytes) = http(target, "POST", "/api/v1/command", Some(&body.to_string())).await?;
    let answer: serde_json::Value = serde_json::from_slice(&bytes).unwrap_or_default();
    if status == 200 && answer["ok"] == true {
        return Ok(());
    }
    Err(answer["error"]
        .as_str()
        .map(|e| format!("The room said: {}", e.chars().take(200).collect::<String>()))
        .unwrap_or_else(|| format!("The room answered {status}")))
}

fn channel_name(ch: RoomChannel) -> &'static str {
    match ch {
        RoomChannel::Main => "main",
        RoomChannel::Phones => "phones",
    }
}

fn level_body(ch: RoomChannel, db: i32) -> serde_json::Value {
    let param = match ch {
        RoomChannel::Main => "main_vol",
        RoomChannel::Phones => "phones_vol",
    };
    serde_json::json!({"cmd": "set", "param": param, "db": db.clamp(MIN_DB, 0)})
}

fn power_body(ch: RoomChannel, on: bool) -> serde_json::Value {
    serde_json::json!({"cmd": "power", "channel": channel_name(ch), "on": on})
}

fn return_body(ch: RoomChannel, db: i32) -> String {
    serde_json::json!({"cmd": "set_return_level", "channel": channel_name(ch), "db": db.clamp(MIN_DB, 0)})
        .to_string()
}

/// Reconnect delay: 0.5 s doubling to 15 s, plus up to a quarter of jitter (`jitter` 0..1).
pub fn backoff(attempt: u32, jitter: f64) -> Duration {
    let base = (500u64 << attempt.min(5)).min(15_000);
    Duration::from_millis(base + (base as f64 * 0.25 * jitter.clamp(0.0, 1.0)) as u64)
}

fn jitter() -> f64 {
    let n = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos());
    f64::from(n % 1000) / 1000.0
}

type Completed = (Option<Slotted>, Result<(), String>, Vec<Reply>);

/// Why a link ended.
enum End {
    /// The address changed (or was cleared): reconnect at once.
    Settings,
    /// Could not connect, or the link broke.
    Lost { was_up: bool, why: String },
}

struct Run {
    settings: Arc<Settings>,
    settings_rx: watch::Receiver<Values>,
    state: watch::Sender<RoomState>,
    requests: mpsc::Receiver<Request>,
    meters: Arc<Hub>,
}

impl Run {
    fn publish(&self, f: impl FnOnce(&mut RoomState)) {
        self.state.send_if_modified(|s| {
            let before = s.clone();
            f(s);
            *s != before
        });
    }

    fn url(&self) -> String {
        self.settings.get(setting::ROOM_CUEMIX_URL)
    }

    /// Waits for `delay` or a settings change (true), rejecting commands meanwhile.
    async fn idle(&mut self, delay: Option<Duration>) -> bool {
        let sleep = async {
            match delay {
                Some(d) => tokio::time::sleep(d).await,
                None => std::future::pending().await,
            }
        };
        tokio::pin!(sleep);
        loop {
            tokio::select! {
                () = &mut sleep => return false,
                changed = self.settings_rx.changed() => return changed.is_ok(),
                req = self.requests.recv() => match req {
                    Some(r) => {
                        let _ = r.reply.send(Err("The room isn't reachable right now".into()));
                    }
                    None => std::future::pending().await,
                },
            }
        }
    }
}

async fn run(
    settings: Arc<Settings>,
    state: watch::Sender<RoomState>,
    requests: mpsc::Receiver<Request>,
    meters: Arc<Hub>,
) {
    let settings_rx = settings.subscribe();
    let mut me = Run {
        settings,
        settings_rx,
        state,
        requests,
        meters,
    };
    let mut attempt = 0u32;
    let mut reported = String::new();
    loop {
        me.settings_rx.borrow_and_update();
        let url = me.url();
        let Some(target) =
            target_of(&url, me.settings.local_allowed(&url)).filter(|_| !url.is_empty())
        else {
            me.publish(|s| *s = RoomState::default());
            attempt = 0;
            if !me.idle(None).await {
                return;
            }
            continue;
        };
        // The last error stays until a connection succeeds (no flicker between retries).
        me.publish(|s| {
            s.configured = true;
            s.connected = false;
        });
        match link(&mut me, &target).await {
            End::Settings => {
                attempt = 0;
                reported.clear();
                me.publish(|s| s.error = None);
            }
            End::Lost { was_up, why } => {
                if was_up {
                    attempt = 0;
                }
                if why != reported {
                    tracing::warn!(room = %url, "room link lost: {why}");
                    reported = why.clone();
                }
                me.publish(|s| {
                    s.connected = false;
                    s.error = Some(UNREACHABLE.to_owned());
                });
                let delay = backoff(attempt, jitter());
                attempt = attempt.saturating_add(1);
                if !me.idle(Some(delay)).await && me.settings_rx.has_changed().is_err() {
                    return;
                }
            }
        }
    }
}

/// One connection: the version, then the WebSocket until it ends.
async fn link(me: &mut Run, target: &Target) -> End {
    let lost = |was_up, why: String| End::Lost { was_up, why };

    // The version (and proof that the address is the room controller's HTTP API).
    let summary = tokio::select! {
        r = http(target, "GET", "/api/v1/summary", None) => r,
        changed = me.settings_rx.changed() => return if changed.is_ok() { End::Settings } else { lost(false, "stopped".into()) },
    };
    let version = match summary {
        Ok((200, body)) => match serde_json::from_slice::<Summary>(&body) {
            Ok(s) => Some(s.version.chars().take(40).collect::<String>()),
            Err(_) => return lost(false, "that address doesn't answer like the room".into()),
        },
        Ok((421, _)) => {
            return lost(
                false,
                "the room refused this host name (421); use its IP address".into(),
            );
        }
        Ok((status, _)) => return lost(false, format!("the room answered {status}")),
        Err(e) => return lost(false, e),
    };

    let config = WebSocketConfig::default()
        .max_message_size(Some(MAX_BYTES))
        .max_frame_size(Some(MAX_BYTES));
    let ws_url = format!("ws://{}/ws", target.host_header);
    let connect = tokio::time::timeout(IO_TIMEOUT, async {
        let stream = connect_tcp(target).await?;
        tokio_tungstenite::client_async_with_config(ws_url, stream, Some(config))
            .await
            .map(|(ws, _)| ws)
            .map_err(|e| format!("can't connect: {e}"))
    });
    let ws = tokio::select! {
        r = connect => match r {
            Ok(Ok(ws)) => ws,
            Ok(Err(e)) => return lost(false, e),
            Err(_) => return lost(false, "can't connect: timed out".into()),
        },
        changed = me.settings_rx.changed() => return if changed.is_ok() { End::Settings } else { lost(false, "stopped".into()) },
    };
    let (mut sink, mut stream) = ws.split();

    let mut mirror = Mirror {
        state: RoomState {
            configured: true,
            cuemix_version: version,
            ..RoomState::default()
        },
        ..Mirror::default()
    };
    // Keep the levels (and the last error) of the previous link until a fresh state arrives:
    // the card is disabled meanwhile.
    let old = me.state.borrow().clone();
    mirror.state.main = old.main;
    mirror.state.phones = old.phones;
    mirror.state.error = old.error;
    me.publish(|s| *s = mirror.state.clone());

    // At most four writes are ever in flight (one per key), so no flood of clients can open
    // more than four connections to the room controller.
    let mut coalescer: Coalescer<Slotted, Reply> =
        Coalescer::new(MIN_WRITE_INTERVAL).with_after(after);
    let mut tasks: JoinSet<Completed> = JoinSet::new();
    // Return-level writes wait briefly for an `error` event before they count as accepted.
    let mut awaiting: VecDeque<(Instant, Vec<Reply>)> = VecDeque::new();
    let mut ping = tokio::time::interval_at(Instant::now() + PING_EVERY, PING_EVERY);
    let mut last_rx = Instant::now();
    let mut was_up = false;
    let mut tap = Tap::default();

    let end = loop {
        let wake = coalescer.next_due();
        let flush = async {
            match wake {
                Some(t) => tokio::time::sleep_until(t).await,
                None => std::future::pending().await,
            }
        };
        let accepted = async {
            match awaiting.front() {
                Some((t, _)) => tokio::time::sleep_until(*t).await,
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            frame = stream.next() => {
                last_rx = Instant::now();
                match frame {
                    Some(Ok(Message::Text(text))) => {
                        if tap.handle(text.as_str(), &me.meters, Instant::now()) {
                            // A meter or patch frame: nothing for the mirror.
                        } else if let Some(message) = room_error(text.as_str()) {
                            tracing::warn!(%message, "the room refused a command");
                            if let Some((_, waiters)) = awaiting.pop_front() {
                                for w in waiters {
                                    let _ = w.send(Err(format!("The room said: {message}")));
                                }
                            }
                        } else if mirror.apply_text(text.as_str()) {
                            let s = mirror.state.clone();
                            if s.connected && !was_up {
                                was_up = true;
                                tracing::info!(version = ?s.cuemix_version, "room connected");
                            }
                            me.publish(|cur| *cur = s);
                        }
                    }
                    Some(Ok(Message::Close(_))) | None => break lost(was_up, "the room closed the link".into()),
                    Some(Ok(_)) => {}
                    Some(Err(e)) => break lost(was_up, format!("the link broke ({e})")),
                }
            }
            req = me.requests.recv() => {
                let Some(Request { cmd, reply }) = req else { break lost(was_up, "stopped".into()) };
                if !mirror.state.connected {
                    let _ = reply.send(Err("The room isn't reachable right now".into()));
                    continue;
                }
                match cmd {
                    RoomCmd::Set { channel, db } => coalescer.push(Slotted::Level(channel), db, reply),
                    RoomCmd::ReturnLevel { channel, db } => coalescer.push(Slotted::Return(channel), db, reply),
                    RoomCmd::Power { channel, on } => coalescer.push(Slotted::Power(channel), i32::from(on), reply),
                }
            }
            () = flush => {
                for (key, value, waiters) in coalescer.due(Instant::now()) {
                    let mut post = |body: serde_json::Value, waiters: Vec<Reply>| {
                        let target = target.clone();
                        tasks.spawn(async move { (Some(key), post_command(&target, body).await, waiters) });
                    };
                    match key {
                        Slotted::Level(ch) => post(level_body(ch, value), waiters),
                        Slotted::Power(ch) => post(power_body(ch, value != 0), waiters),
                        Slotted::Return(ch) => {
                            let sent = tokio::time::timeout(IO_TIMEOUT, sink.send(Message::text(return_body(ch, value))))
                                .await
                                .map_err(|_| "timed out".to_owned())
                                .and_then(|r| r.map_err(|e| e.to_string()));
                            coalescer.finished(key);
                            match sent {
                                Ok(()) => awaiting.push_back((Instant::now() + ERROR_WAIT, waiters)),
                                Err(e) => {
                                    tracing::warn!("room link write failed: {e}");
                                    for w in waiters {
                                        let _ = w.send(Err("The room link failed".to_owned()));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            () = accepted => {
                if let Some((_, waiters)) = awaiting.pop_front() {
                    for w in waiters {
                        let _ = w.send(Ok(()));
                    }
                }
            }
            Some(done) = tasks.join_next(), if !tasks.is_empty() => match done {
                Ok((key, result, waiters)) => {
                    if let Some(k) = key {
                        coalescer.finished(k);
                    }
                    for w in waiters {
                        let _ = w.send(result.clone());
                    }
                }
                // A task that died (aborted or panicked) must not keep its key busy for ever.
                Err(_) => coalescer.release_all(),
            },
            _ = ping.tick() => {
                if last_rx.elapsed() > IDLE_TIMEOUT {
                    break lost(was_up, "the room stopped answering".into());
                }
                if tokio::time::timeout(IO_TIMEOUT, sink.send(Message::Ping(Vec::new().into()))).await.map_or(true, |r| r.is_err()) {
                    break lost(was_up, "the link broke".into());
                }
            }
            changed = me.settings_rx.changed() => {
                break if changed.is_ok() { End::Settings } else { lost(was_up, "stopped".into()) };
            }
        }
    };

    for w in coalescer.drain() {
        let _ = w.send(Err("The room link was interrupted".into()));
    }
    for (_, waiters) in awaiting {
        for w in waiters {
            let _ = w.send(Ok(()));
        }
    }
    tasks.abort_all();
    me.meters.reset();
    let _ = tokio::time::timeout(Duration::from_secs(1), sink.close()).await;
    end
}

#[cfg(test)]
mod tests {
    use super::*;

    // Real frames of the room controller (cuemix-web 0.10.0), shortened where marked.
    const SNAPSHOT: &str = r#"{"event":"snapshot","state":{"schema_version":1,"topology":{"mixes":8},"main":{"db":-12.0},"control_room":{"dim":false,"mono":false,"speaker_b":false,"talkback":false,"phones_db":-30.0},"mixes":[]},"session":{"active_preset":null,"modified":false,"connection":"demo","device":null}}"#;
    const POWER_ON: &str = r#"{"event":"power","main":{"on":true,"fading":null,"plug":null,"return_db":null},"phones":{"on":true,"fading":null,"plug":null,"return_db":null}}"#;
    const POWER_OFF: &str = r#"{"event":"power","main":{"on":false,"fading":"out","plug":"warming","return_db":-18.0},"phones":{"on":true,"fading":"in","plug":null}}"#;
    const CHANGED: &str = r#"{"event":"changed","params":[{"param":"main_vol","db":-15.0},{"param":"dim","on":true},{"param":"phones_vol","db":-42.4}]}"#;

    #[test]
    fn the_mirror_follows_the_real_events() {
        let mut m = Mirror::default();
        assert!(m.apply_text(SNAPSHOT));
        // Connected only once the snapshot and the power state are both known.
        assert!(!m.state.connected);
        assert_eq!((m.state.main.db, m.state.phones.db), (-12, -30));
        assert!(m.apply_text(POWER_ON));
        assert!(m.state.connected);
        assert!(m.state.main.on && m.state.main.fading.is_none());

        assert!(m.apply_text(CHANGED));
        assert_eq!((m.state.main.db, m.state.phones.db), (-15, -42));
        // The same event again changes nothing.
        assert!(!m.apply_text(CHANGED));

        assert!(m.apply_text(POWER_OFF));
        assert!(!m.state.main.on);
        assert_eq!(m.state.main.fading, Some(RoomFade::Out));
        assert_eq!(m.state.main.return_db, Some(-18));
        // `return_db` may be missing (an older room controller).
        assert_eq!(m.state.phones.fading, Some(RoomFade::In));
        assert_eq!(m.state.phones.return_db, None);
    }

    #[test]
    fn an_off_channel_keeps_the_level_it_had_when_the_room_sends_no_return_level() {
        const FADING_OUT: &str = r#"{"event":"power","main":{"on":true,"fading":"out","plug":null},"phones":{"on":true,"fading":null,"plug":null}}"#;
        const OFF: &str = r#"{"event":"power","main":{"on":false,"fading":null,"plug":null},"phones":{"on":true,"fading":null,"plug":null}}"#;
        let mut m = Mirror::default();
        m.apply_text(SNAPSHOT);
        m.apply_text(POWER_ON);
        // The fade-out lowers the live level; the level before it stays the one to return to.
        assert!(m.apply_text(FADING_OUT));
        assert_eq!(m.state.main.return_db, Some(-12));
        assert!(m.apply_text(r#"{"event":"changed","params":[{"param":"main_vol","db":-60.0}]}"#));
        assert_eq!(m.state.main.db, -60);
        assert_eq!(m.state.main.return_db, Some(-12));
        assert!(m.apply_text(r#"{"event":"changed","params":[{"param":"main_vol","db":-100.0}]}"#));
        assert!(m.apply_text(OFF));
        assert_eq!((m.state.main.db, m.state.main.return_db), (-100, Some(-12)));
        // The other channel is untouched; On forgets the return level.
        assert_eq!(m.state.phones.return_db, None);
        assert!(m.apply_text(POWER_ON));
        assert_eq!(m.state.main.return_db, None);
        // A return level the room controller sends wins over the remembered one.
        assert!(m.apply_text(POWER_OFF));
        assert_eq!(m.state.main.return_db, Some(-18));
    }

    #[test]
    fn other_events_noise_and_odd_numbers_are_ignored() {
        let mut m = Mirror::default();
        for text in [
            r#"{"event":"meters","levels":[0.1,0.2]}"#,
            r#"{"event":"meter_raw","raw":[1,2]}"#,
            r#"{"event":"labels","a":1}"#,
            r#"{"event":"presets","names":[],"hidden":[]}"#,
            r#"{"event":"notice","level":"info","message":"x"}"#,
            r#"{"event":"error","message":"x"}"#,
            r#"{"event":"session","active_preset":null,"modified":false,"connection":"demo"}"#,
            r#"{"event":"changed","params":[{"param":"dim","on":true}]}"#,
            r#"{"event":"changed","params":[{"param":"main_vol"}]}"#,
            "not json",
            "{}",
            "[]",
        ] {
            assert!(!m.apply_text(text), "{text}");
        }
        assert_eq!(m.state, RoomState::default());
        // Out-of-range levels are clamped to the room controller's own range.
        assert!(m.apply_text(r#"{"event":"changed","params":[{"param":"main_vol","db":-250.0},{"param":"phones_vol","db":12.0}]}"#));
        assert_eq!((m.state.main.db, m.state.phones.db), (-100, 0));
    }

    #[test]
    fn the_room_controller_is_sent_its_own_json() {
        assert_eq!(
            level_body(RoomChannel::Main, -12),
            serde_json::json!({"cmd":"set","param":"main_vol","db":-12})
        );
        assert_eq!(
            level_body(RoomChannel::Phones, 7),
            serde_json::json!({"cmd":"set","param":"phones_vol","db":0})
        );
        assert_eq!(
            power_body(RoomChannel::Phones, true),
            serde_json::json!({"cmd":"power","channel":"phones","on":true})
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&return_body(RoomChannel::Main, -300))
                .unwrap(),
            serde_json::json!({"cmd":"set_return_level","channel":"main","db":-100})
        );
    }

    #[test]
    fn addresses_become_connect_targets() {
        let t = |u: &str| target_of(u, false).map(|t| (t.connect, t.host_header));
        assert_eq!(
            t("http://192.0.2.9:8080"),
            Some(("192.0.2.9:8080".into(), "192.0.2.9:8080".into()))
        );
        assert_eq!(
            t("http://cuemix.example.lan"),
            Some(("cuemix.example.lan:80".into(), "cuemix.example.lan".into()))
        );
        assert_eq!(
            t("http://[::1]:9"),
            Some(("[::1]:9".into(), "[::1]:9".into()))
        );
        assert_eq!(t("http://[::1]"), Some(("[::1]:80".into(), "[::1]".into())));
        assert_eq!(t("https://x"), None);
    }

    #[test]
    fn http_answers_are_parsed_with_bodies_and_chunks() {
        let ok = b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 11\r\n\r\n{\"ok\":true}";
        assert_eq!(
            parse_http_response(ok),
            Ok((200, b"{\"ok\":true}".to_vec()))
        );
        let chunked = b"HTTP/1.1 400 Bad Request\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n6\r\n world\r\n0\r\n\r\n";
        assert_eq!(
            parse_http_response(chunked),
            Ok((400, b"hello world".to_vec()))
        );
        assert!(parse_http_response(b"garbage").is_err());
        assert!(parse_http_response(b"HTTP/1.1 abc\r\n\r\n").is_err());
        assert!(
            parse_http_response(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n")
                .is_err()
        );
    }

    #[test]
    fn reconnect_delays_grow_then_cap() {
        let ms: Vec<u128> = (0..8).map(|a| backoff(a, 0.0).as_millis()).collect();
        assert_eq!(ms, [500, 1000, 2000, 4000, 8000, 15_000, 15_000, 15_000]);
        assert_eq!(backoff(0, 1.0).as_millis(), 625);
        assert_eq!(backoff(99, 9.0).as_millis(), 18_750);
    }

    #[test]
    fn a_burst_of_knob_values_becomes_one_write_with_the_last_value() {
        let t0 = Instant::now();
        let mut c: Coalescer<u8, u32> = Coalescer::new(Duration::from_millis(50));
        // The first value goes at once.
        c.push(1, -20, 1);
        assert_eq!(c.due(t0), vec![(1, -20, vec![1])]);
        // A burst while it is in flight, and after it has landed but within the interval.
        for (i, db) in [-21, -22, -23, -24].into_iter().enumerate() {
            c.push(1, db, 10 + i as u32);
        }
        assert!(c.due(t0 + Duration::from_millis(10)).is_empty());
        c.finished(1);
        assert!(c.due(t0 + Duration::from_millis(20)).is_empty());
        assert_eq!(c.next_due(), Some(t0 + Duration::from_millis(50)));
        // Last value wins; every asker is answered by that one write.
        assert_eq!(
            c.due(t0 + Duration::from_millis(50)),
            vec![(1, -24, vec![10, 11, 12, 13])]
        );
        assert!(c.due(t0 + Duration::from_secs(9)).is_empty());
        assert_eq!(c.next_due(), None);
    }

    #[test]
    fn at_most_twenty_writes_a_second_per_knob_and_knobs_are_independent() {
        let t0 = Instant::now();
        let mut c: Coalescer<u8, ()> = Coalescer::new(MIN_WRITE_INTERVAL);
        let mut writes = [0u32; 2];
        // A drag at 1 kHz for one second on key 0, a single move on key 1.
        c.push(1, -5, ());
        for ms in 0..1000u64 {
            c.push(0, -(ms as i32 % 60), ());
            for (k, _, _) in c.due(t0 + Duration::from_millis(ms)) {
                writes[usize::from(k)] += 1;
                c.finished(k);
            }
        }
        assert!(writes[0] <= 21, "{writes:?}");
        assert!(writes[0] >= 15, "{writes:?}");
        assert_eq!(writes[1], 1);
        // Nothing waiting is lost on a goodbye.
        c.drain();
        c.push(0, -1, ());
        c.push(0, -2, ());
        assert_eq!(c.drain().len(), 2);
    }

    #[test]
    fn a_power_change_waits_for_the_level_writes_of_its_channel() {
        let t0 = Instant::now();
        let ch = RoomChannel::Main;
        let mut c: Coalescer<Slotted, u32> = Coalescer::new(MIN_WRITE_INTERVAL).with_after(after);
        c.push(Slotted::Level(ch), -20, 1);
        c.push(Slotted::Power(ch), 0, 2);
        c.push(Slotted::Power(ch), 1, 3); // last wins
        c.push(Slotted::Power(RoomChannel::Phones), 0, 4); // another channel is free
        let mut first = c.due(t0);
        first.sort_by_key(|(_, _, w)| w[0]);
        assert_eq!(
            first,
            vec![
                (Slotted::Level(ch), -20, vec![1]),
                (Slotted::Power(RoomChannel::Phones), 0, vec![4])
            ]
        );
        // Still in flight: the power change waits, and nothing spins waiting for it.
        assert!(c.due(t0 + Duration::from_secs(1)).is_empty());
        assert_eq!(c.next_due(), None);
        c.finished(Slotted::Level(ch));
        assert_eq!(
            c.due(t0 + Duration::from_secs(1)),
            vec![(Slotted::Power(ch), 1, vec![2, 3])]
        );
    }

    #[test]
    fn a_dead_task_releases_its_keys() {
        let t0 = Instant::now();
        let mut c: Coalescer<u8, u32> = Coalescer::new(Duration::from_millis(1));
        c.push(1, 5, 1);
        assert_eq!(c.due(t0).len(), 1);
        c.push(1, 6, 2);
        assert!(c.due(t0 + Duration::from_secs(1)).is_empty());
        c.release_all();
        assert_eq!(c.due(t0 + Duration::from_secs(1)), vec![(1, 6, vec![2])]);
    }

    #[test]
    fn the_room_error_event_is_recognised() {
        assert_eq!(
            room_error(
                r#"{"event":"error","message":"return level must be between -100 and 0 dB"}"#
            )
            .as_deref(),
            Some("return level must be between -100 and 0 dB")
        );
        assert_eq!(
            room_error(r#"{"event":"notice","level":"info","message":"x"}"#),
            None
        );
        assert_eq!(room_error("{}"), None);
    }
}
