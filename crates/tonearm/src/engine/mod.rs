//! One actor mirrors MPD, fans patches out to WebSocket clients and runs their commands.
// See docs/ARCHITECTURE.md, "Player engine".

pub mod activity;
pub mod state;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tokio::sync::{broadcast, mpsc, oneshot};
use tonearm_proto::{
    Command, Patch, PlayState, ServerMsg, Severity, Single, Snapshot, Source, Track,
};

use self::activity::{ActivityLog, NewEntry};
use self::state::{Mirror, NeedFull, QueueInput, activity_patch};
use crate::mpd::protocol::{Status, Subsystem, parse_songs, quote};
use crate::mpd::{Client, IdleEvent, MpdError, spawn_idle};

const SNAPSHOT_ACTIVITY: usize = 50;
/// Patches buffered per client; a client that falls further behind gets a new snapshot.
const FANOUT_CAPACITY: usize = 128;
const FLUSH_EVERY: Duration = Duration::from_secs(2);
/// Wait before trying again after a refresh failed on a live idle connection.
const REFRESH_RETRY: Duration = Duration::from_secs(1);
/// Where unmuting goes when nothing says what the level was.
const UNMUTE_PERCENT: u8 = 25;
/// Previous restarts the track when it is further along than this.
const RESTART_AFTER_MS: u32 = 3000;
const MAX_CROSSFADE_S: u32 = 60;

enum Req {
    Subscribe(oneshot::Sender<(Snapshot, broadcast::Receiver<ServerMsg>)>),
    Player(oneshot::Sender<PlayerView>),
    Log(NewEntry),
    /// A volume or mute command; the answer is the MPD lines it takes.
    Audio(Command, oneshot::Sender<Vec<String>>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PlayerView {
    pub state: PlayState,
    pub elapsed_ms: u32,
}

pub struct EngineConfig {
    pub client: Client,
    /// Where the Activity log is saved; `None` keeps it in memory only.
    pub state_dir: Option<PathBuf>,
}

#[derive(Clone)]
pub struct Handle {
    tx: mpsc::Sender<Req>,
    client: Client,
    connected: Arc<AtomicBool>,
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Handle").finish_non_exhaustive()
    }
}

pub fn spawn(cfg: EngineConfig) -> Handle {
    let (tx, rx) = mpsc::channel(64);
    let connected = Arc::new(AtomicBool::new(false));
    let idle = spawn_idle(cfg.client.clone());
    let (fanout, _) = broadcast::channel(FANOUT_CAPACITY);
    let log = cfg
        .state_dir
        .as_deref()
        .map_or_else(ActivityLog::new, activity::load);
    let actor = Actor {
        client: cfg.client.clone(),
        mirror: Mirror::new(Instant::now()),
        log,
        fanout,
        state_dir: cfg.state_dir,
        connected: connected.clone(),
        have_queue: false,
        needs_refresh: false,
        ever_connected: false,
        was_down: false,
        last_error: None,
    };
    tokio::spawn(actor.run(rx, idle));
    Handle {
        tx,
        client: cfg.client,
        connected,
    }
}

impl Handle {
    pub fn mpd_connected(&self) -> bool {
        self.connected.load(Ordering::Relaxed)
    }

    /// The state now, and everything that changes after it. `None` when the engine has stopped.
    pub async fn subscribe(&self) -> Option<(Snapshot, broadcast::Receiver<ServerMsg>)> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Req::Subscribe(tx)).await.ok()?;
        rx.await.ok()
    }

    async fn view(&self) -> Option<PlayerView> {
        let (tx, rx) = oneshot::channel();
        self.tx.send(Req::Player(tx)).await.ok()?;
        rx.await.ok()
    }

    pub async fn log(&self, entry: NewEntry) {
        let _ = self.tx.send(Req::Log(entry)).await;
    }

    /// Replaces the queue with one stream address and plays it (a radio station).
    pub async fn play_stream(&self, url: &str) -> Result<(), String> {
        if !self.mpd_connected() {
            return Err("The player is not connected".into());
        }
        let add = format!("add {}", quote(url).map_err(|_| "Invalid stream address")?);
        let result = async {
            let mut lease = self.client.lease().await;
            lease.command("clear").await?;
            lease.command(&add).await?;
            lease.command("play").await?;
            Ok::<(), MpdError>(())
        }
        .await;
        result.map_err(|e| user_message(&e))
    }

    /// The names of MPD's enabled outputs, empty when it cannot be asked.
    pub async fn outputs(&self) -> Vec<String> {
        if !self.mpd_connected() {
            return Vec::new();
        }
        let Ok(r) = self.client.lease().await.command("outputs").await else {
            return Vec::new();
        };
        let mut names = Vec::new();
        let mut name = "";
        for (k, v) in &r.pairs {
            match k.as_str() {
                "outputname" => name = v,
                "outputenabled" if v == "1" => names.push(name.to_owned()),
                _ => {}
            }
        }
        names
    }

    /// Runs already-quoted MPD command lines as one atomic list; an empty list does nothing.
    pub async fn run_list(&self, lines: &[String]) -> Result<(), MpdError> {
        if lines.is_empty() {
            return Ok(());
        }
        if !self.mpd_connected() {
            return Err(MpdError::Closed);
        }
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        self.client
            .lease()
            .await
            .command_list(&refs)
            .await
            .map(|_| ())
    }

    /// Run a client's command. The error text is for the user (it goes into the `Ack`).
    pub async fn command(&self, cmd: &Command) -> Result<(), String> {
        if !self.mpd_connected() {
            return Err("The player is not connected".into());
        }
        let needs_view = matches!(
            cmd,
            Command::Play | Command::Toggle | Command::Previous | Command::Pause
        );
        let view = if needs_view {
            self.view().await.ok_or("The player is not running")?
        } else {
            PlayerView {
                state: PlayState::Stop,
                elapsed_ms: 0,
            }
        };
        let lines = if matches!(cmd, Command::SetVolume { .. } | Command::SetMute { .. }) {
            let (tx, rx) = oneshot::channel();
            self.tx
                .send(Req::Audio(cmd.clone(), tx))
                .await
                .map_err(|_| "The player is not running")?;
            rx.await.map_err(|_| "The player is not running")?
        } else {
            plan(cmd, view)?
        };
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let result = async {
            let mut lease = self.client.lease().await;
            for line in &refs {
                lease.command(line).await?;
            }
            Ok::<(), MpdError>(())
        }
        .await;
        match result {
            Ok(()) => Ok(()),
            Err(e) => {
                let text = user_message(&e);
                if matches!(e, MpdError::Ack(_)) {
                    let _ = self
                        .tx
                        .send(Req::Log(
                            NewEntry::new(
                                Severity::Warn,
                                Source::Mpd,
                                "mpd.command_failed",
                                &format!("The player refused a command: {text}"),
                            )
                            .detail(&format!("{cmd:?}")),
                        ))
                        .await;
                }
                Err(text)
            }
        }
    }
}

pub fn user_message(e: &MpdError) -> String {
    match e {
        MpdError::Ack(a) => {
            let m = a.message.trim();
            if m.is_empty() {
                "The player refused the command".to_owned()
            } else {
                m.to_owned()
            }
        }
        _ => "The player is not reachable".to_owned(),
    }
}

fn plan(cmd: &Command, view: PlayerView) -> Result<Vec<String>, String> {
    Ok(match cmd {
        Command::Ping => vec![],
        Command::Play => match view.state {
            PlayState::Pause => vec!["pause 0".into()],
            PlayState::Play => vec![],
            PlayState::Stop => vec!["play".into()],
        },
        Command::Pause => match view.state {
            PlayState::Play => vec!["pause 1".into()],
            _ => vec![],
        },
        Command::Toggle => match view.state {
            PlayState::Play => vec!["pause 1".into()],
            PlayState::Pause => vec!["pause 0".into()],
            PlayState::Stop => vec!["play".into()],
        },
        Command::Next => vec!["next".into()],
        Command::Previous => {
            if view.state != PlayState::Stop && view.elapsed_ms > RESTART_AFTER_MS {
                vec!["seekcur 0".into()]
            } else {
                vec!["previous".into()]
            }
        }
        Command::Seek { ms } => vec![format!("seekcur {}.{:03}", ms / 1000, ms % 1000)],
        Command::PlayFrom { id } => vec![format!("playid {id}")],
        Command::QueueMove { id, to } => vec![format!("moveid {id} {to}")],
        Command::QueueRemove { id } => vec![format!("deleteid {id}")],
        Command::QueueClear => vec!["clear".into()],
        Command::QueueSave { name } => {
            let name = tonearm_proto::playlist::clean_name(name).map_err(str::to_owned)?;
            vec![format!(
                "save {}",
                quote(&name).map_err(|_| "Invalid playlist name".to_owned())?
            )]
        }
        Command::SetOptions {
            repeat,
            random,
            single,
            consume,
            crossfade_s,
        } => {
            let flag = |b: bool| u8::from(b);
            let mut v = Vec::new();
            if let Some(b) = repeat {
                v.push(format!("repeat {}", flag(*b)));
            }
            if let Some(b) = random {
                v.push(format!("random {}", flag(*b)));
            }
            if let Some(s) = single {
                v.push(format!(
                    "single {}",
                    match s {
                        Single::Off => "0",
                        Single::On => "1",
                        Single::Oneshot => "oneshot",
                    }
                ));
            }
            if let Some(b) = consume {
                v.push(format!("consume {}", flag(*b)));
            }
            if let Some(s) = crossfade_s {
                if *s > MAX_CROSSFADE_S {
                    return Err(format!("Crossfade is at most {MAX_CROSSFADE_S} seconds"));
                }
                v.push(format!("crossfade {s}"));
            }
            v
        }
        #[allow(unreachable_patterns)]
        _ => return Err("This command is not available yet".into()),
    })
}

struct Actor {
    client: Client,
    mirror: Mirror,
    log: ActivityLog,
    fanout: broadcast::Sender<ServerMsg>,
    state_dir: Option<PathBuf>,
    connected: Arc<AtomicBool>,
    /// The mirror holds a queue read from MPD (so `plchanges` has a base).
    have_queue: bool,
    needs_refresh: bool,
    ever_connected: bool,
    was_down: bool,
    /// The last playback error MPD reported, so each is logged once.
    last_error: Option<String>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<Req>, mut idle: mpsc::Receiver<IdleEvent>) {
        let mut flush = tokio::time::interval(FLUSH_EVERY);
        let mut retry = tokio::time::interval(REFRESH_RETRY);
        loop {
            tokio::select! {
                req = rx.recv() => match req {
                    Some(r) => self.on_request(r),
                    None => break,
                },
                ev = idle.recv() => match ev {
                    Some(e) => self.on_idle(e).await,
                    None => break,
                },
                _ = flush.tick() => self.flush().await,
                _ = retry.tick() => {
                    if self.needs_refresh && self.mirror.mpd.connected {
                        self.refresh(false).await;
                    }
                }
            }
        }
        self.flush().await;
    }

    /// The MPD lines for an audio command. Muting lives here: MPD has no mute.
    fn audio_command(&mut self, cmd: &Command) -> Vec<String> {
        let audio = &mut self.mirror.audio;
        match *cmd {
            Command::SetVolume { percent } if audio.muted_from.is_some() => {
                audio.muted_from = Some(percent.min(100));
                let audio = Some(audio.clone());
                self.send(Patch {
                    audio,
                    ..Patch::default()
                });
                Vec::new()
            }
            Command::SetVolume { percent } => vec![format!("setvol {}", percent.min(100))],
            Command::SetMute { on: true } => match audio.volume {
                Some(v) if v > 0 => {
                    audio.muted_from = Some(v);
                    vec!["setvol 0".into()]
                }
                _ => Vec::new(),
            },
            Command::SetMute { on: false } if audio.volume == Some(0) => {
                let back = audio.muted_from.filter(|v| *v > 0);
                vec![format!("setvol {}", back.unwrap_or(UNMUTE_PERCENT))]
            }
            _ => Vec::new(),
        }
    }

    fn on_request(&mut self, req: Req) {
        match req {
            Req::Audio(cmd, reply) => {
                let _ = reply.send(self.audio_command(&cmd));
            }
            Req::Subscribe(reply) => {
                let snap = self.mirror.snapshot(self.log.latest(SNAPSHOT_ACTIVITY));
                let _ = reply.send((snap, self.fanout.subscribe()));
            }
            Req::Player(reply) => {
                let view = PlayerView {
                    state: self.mirror.player.state,
                    elapsed_ms: self.mirror.elapsed_now_ms(Instant::now()).unwrap_or(0),
                };
                let _ = reply.send(view);
            }
            Req::Log(entry) => {
                let e = self.log.record(entry, now_ms());
                self.send(activity_patch(e));
            }
        }
    }

    async fn on_idle(&mut self, ev: IdleEvent) {
        match ev {
            IdleEvent::Connected => {
                self.refresh(true).await;
            }
            IdleEvent::Changed(subs) => {
                let relevant = subs.iter().any(|s| {
                    matches!(
                        s,
                        Subsystem::Player
                            | Subsystem::Playlist
                            | Subsystem::Options
                            | Subsystem::Mixer
                    )
                });
                if relevant {
                    self.refresh(false).await;
                }
            }
            IdleEvent::Disconnected(reason) => {
                tracing::warn!(%reason, "lost the connection to MPD");
                self.go_down(
                    NewEntry::new(
                        Severity::Warn,
                        Source::Mpd,
                        "mpd.disconnected",
                        "Lost the connection to the player. Reconnecting.",
                    )
                    .detail(&reason)
                    .retriable(),
                );
            }
            IdleEvent::Unreachable(reason) => {
                tracing::warn!(%reason, "cannot reach MPD");
                self.go_down(
                    NewEntry::new(
                        Severity::Warn,
                        Source::Mpd,
                        "mpd.unreachable",
                        "Cannot reach the player. Retrying.",
                    )
                    .detail(&reason)
                    .retriable(),
                );
            }
        }
    }

    fn go_down(&mut self, entry: NewEntry) {
        self.connected.store(false, Ordering::Relaxed);
        self.needs_refresh = false;
        self.was_down = true;
        let mut patch = Patch {
            mpd: self.mirror.set_connected(false),
            ..Patch::default()
        };
        patch.activity.push(self.log.record(entry, now_ms()));
        self.send(patch);
    }

    /// Read MPD and send what changed. `full`: read the whole queue (after a reconnect).
    async fn refresh(&mut self, full: bool) {
        match self.read(full).await {
            Ok(patch) => {
                self.needs_refresh = false;
                self.send(patch);
            }
            Err(e) => {
                tracing::warn!(error = %e, "cannot read the player state");
                self.needs_refresh = true;
                let entry = self.log.record(
                    NewEntry::new(
                        Severity::Warn,
                        Source::Mpd,
                        "mpd.read_failed",
                        "Could not read the player state. Retrying.",
                    )
                    .detail(&e.to_string())
                    .retriable(),
                    now_ms(),
                );
                self.send(activity_patch(entry));
            }
        }
    }

    async fn read(&mut self, full: bool) -> Result<Patch, MpdError> {
        let mut lease = self.client.lease().await;
        let mut want_full = full || !self.have_queue;
        // A delta that does not fit is retried once as a full read.
        for _ in 0..2 {
            let (status, input) = if want_full {
                let parts = lease.command_list(&["status", "playlistinfo"]).await?;
                let (Some(s), Some(q)) = (parts.first(), parts.get(1)) else {
                    return Err(MpdError::Closed);
                };
                (
                    Status::parse(s)?,
                    QueueInput::Full(tracks(&parse_songs(q)?)),
                )
            } else {
                let since = format!("plchanges {}", self.mirror.queue.version);
                let parts = lease.command_list(&["status", &since]).await?;
                let (Some(s), Some(q)) = (parts.first(), parts.get(1)) else {
                    return Err(MpdError::Closed);
                };
                let changes = parse_songs(q)?
                    .into_iter()
                    .filter_map(|s| Some((s.pos?, s.to_track()?)))
                    .collect();
                (Status::parse(s)?, QueueInput::Delta(changes))
            };
            let before = self.mirror.clone();
            let queue_patch = match self.mirror.apply_queue(&status, input) {
                Ok(p) => p,
                Err(NeedFull) => {
                    self.mirror = before;
                    want_full = true;
                    continue;
                }
            };
            let current = match self.mirror.current_track(&status) {
                Ok(c) => c,
                Err(NeedFull) => self.current_song(&mut lease).await?,
            };
            self.have_queue = true;
            let mut patch = Patch {
                queue: queue_patch,
                player: self.mirror.apply_player(&status, current, Instant::now()),
                audio: self.mirror.apply_audio(status.volume),
                ..Patch::default()
            };
            self.note_connected(&mut patch);
            self.note_playback_error(&status, &mut patch);
            return Ok(patch);
        }
        Err(MpdError::Proto(
            crate::mpd::protocol::ProtoError::Unexpected(
                "the queue does not match its length".into(),
            ),
        ))
    }

    async fn current_song(&self, lease: &mut crate::mpd::Lease) -> Result<Option<Track>, MpdError> {
        let r = lease.command("currentsong").await?;
        Ok(parse_songs(&r)?.first().and_then(|s| s.to_track()))
    }

    fn note_connected(&mut self, patch: &mut Patch) {
        if let Some(m) = self.mirror.set_connected(true) {
            self.connected.store(true, Ordering::Relaxed);
            patch.mpd = Some(m);
            let (code, message) = if self.was_down {
                ("mpd.reconnected", "The player is back.")
            } else {
                ("mpd.connected", "Connected to the player.")
            };
            tracing::info!(%message, "MPD");
            // Only a return after an outage is worth an entry; the first connection is not news.
            if self.was_down || !self.ever_connected {
                let e = self.log.record(
                    NewEntry::new(Severity::Info, Source::Mpd, code, message),
                    now_ms(),
                );
                patch.activity.push(e);
            }
            self.ever_connected = true;
            self.was_down = false;
        }
    }

    fn note_playback_error(&mut self, status: &Status, patch: &mut Patch) {
        if status.error != self.last_error {
            if let Some(text) = &status.error {
                let e = self.log.record(
                    NewEntry::new(
                        Severity::Error,
                        Source::Mpd,
                        "mpd.playback_error",
                        "The player could not play.",
                    )
                    .detail(text)
                    .retriable(),
                    now_ms(),
                );
                patch.activity.push(e);
            }
            self.last_error.clone_from(&status.error);
        }
    }

    fn send(&self, patch: Patch) {
        if patch.is_empty() {
            return;
        }
        // No receivers is normal (nobody has the page open).
        let _ = self.fanout.send(ServerMsg::Patch(patch));
    }

    async fn flush(&mut self) {
        let (Some(dir), Some(json)) = (self.state_dir.clone(), self.log.take_dirty_json()) else {
            return;
        };
        let result = tokio::task::spawn_blocking(move || activity::save(&dir, &json)).await;
        match result {
            Ok(Ok(())) => {}
            Ok(Err(e)) => tracing::warn!(error = %e, "cannot save the Activity log"),
            Err(e) => tracing::warn!(error = %e, "saving the Activity log failed"),
        }
    }
}

fn tracks(songs: &[crate::mpd::protocol::Song]) -> Vec<Track> {
    songs.iter().filter_map(|s| s.to_track()).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(state: PlayState, elapsed_ms: u32) -> PlayerView {
        PlayerView { state, elapsed_ms }
    }

    fn lines(cmd: Command, v: PlayerView) -> Vec<String> {
        plan(&cmd, v).unwrap()
    }

    #[test]
    fn play_pause_and_toggle_follow_the_state() {
        let stopped = view(PlayState::Stop, 0);
        let playing = view(PlayState::Play, 5000);
        let paused = view(PlayState::Pause, 5000);
        assert_eq!(lines(Command::Play, stopped), ["play"]);
        assert_eq!(lines(Command::Play, paused), ["pause 0"]);
        assert!(lines(Command::Play, playing).is_empty());
        assert_eq!(lines(Command::Pause, playing), ["pause 1"]);
        assert!(lines(Command::Pause, paused).is_empty());
        assert_eq!(lines(Command::Toggle, playing), ["pause 1"]);
        assert_eq!(lines(Command::Toggle, paused), ["pause 0"]);
        assert_eq!(lines(Command::Toggle, stopped), ["play"]);
    }

    #[test]
    fn previous_restarts_a_track_that_is_well_under_way() {
        assert_eq!(
            lines(Command::Previous, view(PlayState::Play, 10_000)),
            ["seekcur 0"]
        );
        assert_eq!(
            lines(Command::Previous, view(PlayState::Play, 1000)),
            ["previous"]
        );
        assert_eq!(
            lines(Command::Previous, view(PlayState::Stop, 0)),
            ["previous"]
        );
        assert_eq!(
            lines(Command::Previous, view(PlayState::Pause, 4000)),
            ["seekcur 0"]
        );
    }

    #[test]
    fn queue_commands_use_song_ids() {
        let v = view(PlayState::Stop, 0);
        assert_eq!(lines(Command::Seek { ms: 61_050 }, v), ["seekcur 61.050"]);
        assert_eq!(lines(Command::PlayFrom { id: 7 }, v), ["playid 7"]);
        assert_eq!(
            lines(Command::QueueMove { id: 7, to: 2 }, v),
            ["moveid 7 2"]
        );
        assert_eq!(lines(Command::QueueRemove { id: 7 }, v), ["deleteid 7"]);
        assert_eq!(lines(Command::QueueClear, v), ["clear"]);
    }

    #[test]
    fn playlist_names_are_checked_and_quoted() {
        let v = view(PlayState::Stop, 0);
        assert_eq!(
            lines(
                Command::QueueSave {
                    name: "  Morning \"mix\" ".into()
                },
                v
            ),
            [r#"save "Morning \"mix\"""#]
        );
        for bad in ["", "   ", "a/b", "line\nbreak", &"x".repeat(101)] {
            assert!(
                plan(&Command::QueueSave { name: bad.into() }, v).is_err(),
                "{bad:?}"
            );
        }
    }

    #[test]
    fn options_change_only_what_is_given() {
        let v = view(PlayState::Stop, 0);
        let cmd = Command::SetOptions {
            repeat: Some(true),
            random: None,
            single: Some(Single::Oneshot),
            consume: Some(false),
            crossfade_s: Some(3),
        };
        assert_eq!(
            lines(cmd, v),
            ["repeat 1", "single oneshot", "consume 0", "crossfade 3"]
        );
        let none = Command::SetOptions {
            repeat: None,
            random: None,
            single: None,
            consume: None,
            crossfade_s: None,
        };
        assert!(lines(none, v).is_empty());
        let long = Command::SetOptions {
            repeat: None,
            random: None,
            single: None,
            consume: None,
            crossfade_s: Some(61),
        };
        assert!(plan(&long, v).is_err());
    }

    #[test]
    fn acks_become_plain_messages() {
        let ack = MpdError::Ack(crate::mpd::protocol::AckError {
            code: 50,
            list_num: 0,
            command: "playid".into(),
            message: "No such song".into(),
        });
        assert_eq!(user_message(&ack), "No such song");
        assert_eq!(
            user_message(&MpdError::Timeout),
            "The player is not reachable"
        );
    }
}
