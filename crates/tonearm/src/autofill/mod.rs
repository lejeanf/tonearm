mod hearing;
mod mood;
pub mod pick;
mod plays;
mod state;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};

use tokio::sync::broadcast::error::RecvError;
use tokio::sync::{mpsc, oneshot, watch};
use tonearm_proto::keep_playing::{Quiet, Suggested};
use tonearm_proto::{
    HeadphonesState, KeepAct, KeepPlaying as View, PlayState, Player, Queue, Rating, ServerMsg,
    Severity, Single, Source, Track, setting,
};

use self::pick::{Ask, Known, Prepared, TooFew};
use self::plays::{Listening, Log, Memory, Play};
pub use self::state::FILE_NAME;
use self::state::{Hold, Kept, Saved};
use crate::automation::Clock;
use crate::engine::{self, activity::NewEntry};
use crate::library;
use crate::library::model::Index;
use crate::map::Map;
use crate::mpd::protocol::{Status, quote};
use crate::mpd::{Lease, MpdError};
use crate::ratings::Ratings;
use crate::room::Room;
use crate::settings::Settings;

const AWAY_MS: u64 = 3 * 3600 * 1000;
const BATCH: usize = 10;
const LOW: usize = 3;
const PLAYED_KEPT: usize = 50;
const MAX_FAILURES: u8 = 3;
const SKIPS_TO_DROP: u8 = 2;
const PLAYED_AT_LEAST: Duration = Duration::from_secs(2);
const UNDO_FOR: Duration = Duration::from_secs(60);
const START_LIMIT: Duration = Duration::from_secs(10);
const LISTENED_ELSEWHERE: [&str; 4] = ["httpd", "recorder", "shout", "snapcast"];
const NO_PLAYER: &str = "The player is not available";

pub struct Config {
    pub player: Option<engine::Handle>,
    pub library: Option<library::Handle>,
    pub ratings: Arc<Ratings>,
    pub settings: Arc<Settings>,
    pub room: Room,
    pub headphones: watch::Receiver<HeadphonesState>,
    pub clock: Arc<dyn Clock>,
    pub map: Map,
    pub state_dir: Option<PathBuf>,
}

enum Msg {
    Touch,
    Skipped(u32),
    Removed(u32),
    Starting,
    Started { ok: bool, rule: bool },
    Act(KeepAct, oneshot::Sender<Result<(), String>>),
}

#[derive(Clone)]
pub struct KeepPlaying {
    tx: Option<mpsc::Sender<Msg>>,
    view: Arc<watch::Sender<View>>,
    player: Option<engine::Handle>,
}

impl KeepPlaying {
    pub fn start(cfg: Config) -> Self {
        let on = cfg.settings.get(setting::PLAYBACK_KEEP_PLAYING) == "on";
        let by_album = by_album(&cfg.settings);
        let first = View {
            on,
            ..View::default()
        };
        let view = Arc::new(watch::channel(first).0);
        let (Some(player), Some(library)) = (cfg.player, cfg.library) else {
            return Self {
                tx: None,
                view,
                player: None,
            };
        };
        let heard = Some(player.clone());
        let (log, memory) = Log::open(cfg.state_dir.as_deref());
        let path = cfg.state_dir.map(|d| d.join(FILE_NAME));
        let mut saved: Saved = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        if saved.touched_ms == 0 {
            saved.touched_ms = cfg.clock.now_ms();
        }
        let (tx, rx) = mpsc::channel(64);
        let keeper = Keeper {
            player,
            library,
            ratings: cfg.ratings,
            settings: cfg.settings,
            room: cfg.room,
            headphones: cfg.headphones,
            clock: cfg.clock,
            map: cfg.map,
            path,
            written: saved.clone(),
            st: saved,
            view: view.clone(),
            known: HashSet::new(),
            relink: true,
            wait: 0,
            starting: None,
            current: None,
            skipped: None,
            had_songs: false,
            random: false,
            by_album,
            touches: 0,
            explained: 0,
            failures: 0,
            stuck: false,
            skipped_disliked: None,
            undo: None,
            restore: None,
            behind: false,
            ready: None,
            few: Weak::new(),
            log,
            memory,
            listening: None,
            last: None,
            heard: Vec::new(),
        };
        tokio::spawn(keeper.run(rx));
        Self {
            tx: Some(tx),
            view,
            player: heard,
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<View> {
        self.view.subscribe()
    }

    fn tell(&self, msg: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.try_send(msg);
        }
    }

    pub fn touch(&self) {
        self.tell(Msg::Touch);
    }

    pub fn skipped(&self) {
        if let Some(id) = self.player.as_ref().and_then(engine::Handle::playing_id) {
            self.tell(Msg::Skipped(id));
        }
    }

    pub fn removed(&self, id: u32) {
        self.tell(Msg::Removed(id));
    }

    pub async fn playing<T, E>(
        &self,
        by_rule: bool,
        start: impl Future<Output = Result<T, E>>,
    ) -> Result<T, E> {
        self.send(Msg::Starting).await;
        let result = start.await;
        let ok = result.is_ok();
        self.send(Msg::Started { ok, rule: by_rule }).await;
        result
    }

    async fn send(&self, msg: Msg) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(msg).await;
        }
    }

    pub async fn act(&self, act: KeepAct) -> Result<(), String> {
        let tx = self.tx.as_ref().ok_or(NO_PLAYER)?;
        let (reply, answer) = oneshot::channel();
        tx.send(Msg::Act(act, reply)).await.map_err(|_| NO_PLAYER)?;
        answer.await.map_err(|_| NO_PLAYER)?
    }
}

struct Current {
    id: u32,
    ours: bool,
    since: Instant,
}

#[derive(Clone)]
struct Ready {
    of: Weak<Index>,
    songs: Arc<Prepared>,
    known: Arc<Known>,
    map: u64,
}

impl Ready {
    fn new(before: Option<Self>, index: &Arc<Index>, map: &Map) -> Self {
        let of = Arc::downgrade(index);
        let changed = map.changed();
        let before = before.filter(|r| r.of.ptr_eq(&of));
        if let Some(r) = before.as_ref().filter(|r| r.map == changed) {
            return r.clone();
        }
        let songs = before.map_or_else(|| Arc::new(Prepared::new(index)), |r| r.songs);
        let known = Arc::new(Known::new(&songs, index, &map.ties(index), &map.sounds()));
        Self {
            of,
            songs,
            known,
            map: changed,
        }
    }
}

struct Undo {
    songs: Vec<Kept>,
    at: Instant,
    turned_off: bool,
}

struct Keeper {
    player: engine::Handle,
    library: library::Handle,
    ratings: Arc<Ratings>,
    settings: Arc<Settings>,
    room: Room,
    headphones: watch::Receiver<HeadphonesState>,
    clock: Arc<dyn Clock>,
    map: Map,
    path: Option<PathBuf>,
    st: Saved,
    written: Saved,
    view: Arc<watch::Sender<View>>,
    known: HashSet<u32>,
    relink: bool,
    wait: u32,
    starting: Option<Instant>,
    current: Option<Current>,
    skipped: Option<u32>,
    had_songs: bool,
    random: bool,
    by_album: bool,
    touches: u64,
    explained: u64,
    failures: u8,
    stuck: bool,
    skipped_disliked: Option<u32>,
    undo: Option<Undo>,
    restore: Option<Vec<Kept>>,
    behind: bool,
    ready: Option<Ready>,
    few: Weak<Index>,
    log: Log,
    memory: Memory,
    listening: Option<Listening>,
    last: Option<String>,
    heard: Vec<Play>,
}

struct Now<'a> {
    p: &'a Player,
    q: &'a Queue,
    at: HashMap<u32, usize>,
}

impl<'a> Now<'a> {
    fn new(p: &'a Player, q: &'a Queue) -> Self {
        let at = q
            .tracks
            .iter()
            .enumerate()
            .map(|(i, t)| (t.id, i))
            .collect();
        Self { p, q, at }
    }

    fn first_ahead(&self) -> usize {
        self.p.position.map_or(0, |i| i as usize + 1)
    }

    fn is_still(&self, st: &Status) -> bool {
        st.playlist == self.q.version && st.song_id == self.p.current.as_ref().map(|t| t.id)
    }

    fn is_ahead(&self, k: &Kept) -> bool {
        if self.p.options.random || self.p.position.is_none() {
            !k.played
        } else {
            self.at.get(&k.id).is_some_and(|i| *i >= self.first_ahead())
        }
    }

    fn uris(&self, from: usize) -> impl Iterator<Item = String> + '_ {
        self.q.tracks.iter().skip(from).map(|t| t.uri.clone())
    }
}

fn by_album(settings: &Settings) -> bool {
    settings.get(setting::PLAYBACK_KEEP_PLAYING_MODE) == "albums"
}

fn is_stream(uri: &str) -> bool {
    uri.contains("://")
}

impl Keeper {
    async fn run(mut self, mut rx: mpsc::Receiver<Msg>) {
        let mut settings = self.settings.subscribe();
        let mut rated = self.ratings.subscribe();
        let mut room = self.room.subscribe();
        let mut scanned = self.library.subscribe();
        loop {
            let Some((snap, mut live)) = self.player.subscribe().await else {
                return;
            };
            let (mut p, mut q, mut up) = (snap.player, snap.queue, snap.mpd.connected);
            loop {
                if let Some(l) = &mut self.listening {
                    l.runs(p.state == PlayState::Play, Instant::now());
                }
                if up {
                    self.step(&p, &q).await;
                } else {
                    (self.relink, self.wait) = (true, 0);
                }
                self.publish();
                self.save().await;
                tokio::select! {
                    biased;
                    msg = rx.recv() => match msg {
                        Some(Msg::Act(act, reply)) => {
                            let done = self.act(act, &p, &q).await;
                            if up {
                                self.step(&p, &q).await;
                            }
                            self.publish();
                            let _ = reply.send(done);
                        }
                        Some(msg) => self.hear(msg).await,
                        None => return,
                    },
                    r = scanned.changed() => if r.is_err() { return },
                    r = settings.changed() => if r.is_err() { return },
                    r = rated.changed() => if r.is_err() { return },
                    r = room.changed() => if r.is_err() { return },
                    msg = live.recv() => match msg {
                        Ok(ServerMsg::Patch(patch)) => {
                            if let Some(np) = patch.player {
                                p = np;
                            }
                            if let Some(m) = patch.mpd {
                                up = m.connected;
                            }
                            if let Some(qp) = &patch.queue
                                && !q.apply(qp)
                            {
                                break;
                            }
                        }
                        Ok(ServerMsg::Snapshot(s)) => {
                            (p, q, up) = (s.player, s.queue, s.mpd.connected);
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => return,
                    },
                }
            }
        }
    }

    async fn hear(&mut self, msg: Msg) {
        match msg {
            Msg::Touch => self.touched(),
            Msg::Skipped(id) => {
                if self.skipped.replace(id) == Some(id) {
                    return;
                }
                let song = self.st.songs.iter().find(|k| k.id == id);
                let artist = song.and_then(|k| self.artist_of(&k.uri));
                if let Some(artist) = artist {
                    *self.st.skips.entry(artist).or_default() += 1;
                }
            }
            Msg::Removed(id) => {
                if let Some(k) = self.st.songs.iter().find(|k| k.id == id) {
                    self.st.refused.push(k.uri.clone());
                }
            }
            Msg::Starting => self.starting = Some(Instant::now()),
            Msg::Started { ok, rule } => {
                self.starting = None;
                if ok {
                    self.new_queue(rule).await;
                }
            }
            Msg::Act(..) => {}
        }
    }

    fn touched(&mut self) {
        self.st.touched_ms = self.clock.now_ms();
        self.touches += 1;
        self.stuck = false;
        self.failures = 0;
    }

    async fn new_queue(&mut self, rule: bool) {
        self.st.new_queue(rule.then_some(Hold::Automation));
        self.st.songs.clear();
        self.relink = true;
        self.few = Weak::new();
        self.undo = None;
        self.restore = None;
        self.explained = self.touches;
        self.current = None;
        self.stopped_listening();
        self.skipped = None;
        if let Ok(st) = status(&mut self.player.client().lease().await).await {
            self.wait = st.playlist;
        }
    }

    fn artist_of(&self, uri: &str) -> Option<String> {
        let ready = self.ready.as_ref()?;
        ready.songs.artist_of(&self.library.index(), uri)
    }

    async fn act(&mut self, act: KeepAct, p: &Player, q: &Queue) -> Result<(), String> {
        let switch = |on: &str| self.settings.set(setting::PLAYBACK_KEEP_PLAYING, on);
        match act {
            KeepAct::On => {
                switch("on")?;
                self.st.hold = None;
            }
            KeepAct::Off | KeepAct::NotThisTime => {
                let turned_off = act == KeepAct::Off;
                if turned_off {
                    switch("off")?;
                } else {
                    self.st.hold = Some(Hold::ThisQueue);
                }
                let now = Now::new(p, q);
                let mut songs = self.restore.take().unwrap_or_default();
                let waiting: HashSet<u32> = songs.iter().map(|k| k.id).collect();
                let ahead = |k: &&Kept| now.is_ahead(k) || !now.at.contains_key(&k.id);
                let more = self.st.songs.iter().filter(ahead);
                songs.extend(more.filter(|k| !waiting.contains(&k.id)).cloned());
                self.undo = Some(Undo {
                    songs,
                    at: Instant::now(),
                    turned_off,
                });
            }
            KeepAct::Undo => {
                let undo = self
                    .undo
                    .take()
                    .filter(|u| u.at.elapsed() < UNDO_FOR)
                    .ok_or("It is too late to undo that")?;
                if undo.turned_off {
                    switch("on")?;
                } else {
                    self.st.hold = None;
                }
                if p.state == PlayState::Play && !undo.songs.is_empty() {
                    self.restore = Some(undo.songs);
                }
            }
        }
        Ok(())
    }

    fn publish(&self) {
        let on = self.settings.get(setting::PLAYBACK_KEEP_PLAYING) == "on";
        let songs = self.st.songs.iter().map(|k| Suggested {
            id: k.id,
            why: k.why.clone(),
        });
        let next = View {
            on,
            quiet: self.st.quiet.filter(|_| on),
            songs: songs.collect(),
        };
        self.view.send_if_modified(|v| {
            let differs = *v != next;
            if differs {
                *v = next;
            }
            differs
        });
    }

    async fn save(&mut self) {
        for play in std::mem::take(&mut self.heard) {
            self.log.add(play).await;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.st.same_as(&self.written) {
            return;
        }
        self.written = self.st.clone();
        let data = self.st.clone();
        let done =
            tokio::task::spawn_blocking(move || crate::fsutil::save_json(&path, &data, 0o600));
        if let Ok(Err(e)) = done.await {
            tracing::warn!(error = %e, "cannot save {FILE_NAME}");
        }
    }

    async fn step(&mut self, p: &Player, q: &Queue) {
        if self.starting.is_some_and(|t| t.elapsed() < START_LIMIT) || q.version < self.wait {
            return;
        }
        let now = Now::new(p, q);
        self.follow(&now);
        if self.stuck && self.any_ahead(&now) {
            self.drop_ahead(&now).await;
            self.behind = false;
            return;
        }
        let known = self.known.clone();
        let modes = (self.random, self.by_album);
        let seen = (self.touches, self.skipped_disliked);
        if self.settle(&now).await {
            if std::mem::take(&mut self.behind) {
                self.known = known;
                (self.random, self.by_album) = modes;
                (self.touches, self.skipped_disliked) = seen;
            }
            return;
        }
        self.st.quiet = self.asked_for_quiet(&now);
        if self.st.quiet.is_none()
            && p.state == PlayState::Play
            && self.settings.get(setting::PLAYBACK_KEEP_PLAYING) == "on"
        {
            let still = |k: &Kept| self.st.songs.iter().any(|s| s.id == k.id);
            let gone = self.restore.take().map(|mut songs| {
                songs.retain(|k| !still(k));
                songs
            });
            match gone.filter(|songs| !songs.is_empty()) {
                Some(songs) => {
                    if !self.add(&songs, &now).await {
                        self.restore = Some(songs);
                    }
                }
                None => self.st.quiet = self.fill(&now).await,
            }
        }
    }

    fn any_ahead(&self, now: &Now<'_>) -> bool {
        self.st.songs.iter().any(|k| now.is_ahead(k))
    }

    fn follow(&mut self, now: &Now<'_>) {
        if self.relink {
            self.st.relink(now.q);
            self.known = now.at.keys().copied().collect();
            self.random = now.p.options.random;
            self.current = None;
            self.relink = false;
        }
        self.st.songs.retain(|k| now.at.contains_key(&k.id));
        self.st.songs.sort_by_key(|k| now.at.get(&k.id).copied());
        if now.q.tracks.is_empty() && self.had_songs {
            self.st.hold = None;
        }
        self.had_songs = !now.q.tracks.is_empty();
        let current = now.p.current.as_ref();
        let playing = current.filter(|_| now.p.state != PlayState::Stop);
        if playing.map(|t| t.id) == self.current.as_ref().map(|c| c.id) {
            return;
        }
        self.stopped_listening();
        if let Some(last) = self.current.take() {
            self.skipped = self.skipped.filter(|id| *id != last.id);
            if last.since.elapsed() >= PLAYED_AT_LEAST {
                (self.failures, self.explained) = (0, self.touches);
            } else if self.explained < self.touches {
                self.explained += 1;
            } else if last.ours {
                self.failures += 1;
            }
        }
        if self.failures >= MAX_FAILURES && !self.stuck {
            self.stuck = true;
            self.report("Keep playing stopped: three suggested songs in a row did not play.");
        }
        let Some(playing) = playing else { return };
        let upto = now.first_ahead();
        for k in &mut self.st.songs {
            let passed = !now.p.options.random && now.at.get(&k.id).is_some_and(|i| *i < upto);
            k.played |= k.id == playing.id || passed;
        }
        let ours = self.st.songs.iter().any(|k| k.id == playing.id);
        if !ours && !is_stream(&playing.uri) {
            self.st.chose(&playing.uri);
        }
        self.listens(playing, now.p.state == PlayState::Play);
        self.current = Some(Current {
            id: playing.id,
            ours,
            since: Instant::now(),
        });
    }

    fn listens(&mut self, playing: &Track, is_on: bool) {
        let uri = playing.uri.as_str();
        if is_stream(uri) || tonearm_proto::podcasts::is_podcast_uri(uri) {
            return;
        }
        let index = self.library.index();
        let (artist, title) = match index.track(uri) {
            Some((al, t)) if t.artist.trim().is_empty() => (&al.artist_name, &t.title),
            Some((_, t)) => (&t.artist, &t.title),
            None => (&playing.artist, &playing.title),
        };
        let suggested = self.st.songs.iter().find(|k| k.id == playing.id);
        let mut one = Listening::new(
            playing.id,
            uri.to_owned(),
            artist.clone(),
            title.clone(),
            playing.duration_ms.unwrap_or(0),
        );
        one.ours = suggested.is_some();
        one.why = suggested.map(|k| k.why.clone());
        one.after = self.last.replace(uri.to_owned());
        one.runs(is_on, Instant::now());
        self.listening = Some(one);
    }

    fn stopped_listening(&mut self) {
        let Some(l) = self.listening.take() else {
            return;
        };
        let skipped = self.skipped == Some(l.id);
        let play = l.ended(skipped, Instant::now(), self.clock.now_ms());
        self.memory.note(&play);
        self.heard.push(play);
    }

    fn report(&self, message: &str) {
        let player = self.player.clone();
        let entry = NewEntry::new(Severity::Warn, Source::Mpd, "keep_playing.stopped", message);
        tokio::spawn(async move { player.log(entry).await });
    }

    async fn settle(&mut self, now: &Now<'_>) -> bool {
        let options = &now.p.options;
        let shuffled = options.random && !self.random;
        self.random = options.random;
        let by_album = by_album(&self.settings);
        let other_mode = std::mem::replace(&mut self.by_album, by_album) != by_album;
        if other_mode {
            self.few = Weak::new();
        }
        let ours: HashSet<u32> = self.st.songs.iter().map(|k| k.id).collect();
        let first = self
            .st
            .songs
            .iter()
            .filter(|k| now.is_ahead(k))
            .filter_map(|k| now.at.get(&k.id).copied())
            .min();
        let known = std::mem::replace(&mut self.known, now.at.keys().copied().collect());
        let last_new = now
            .at
            .iter()
            .filter(|(id, _)| !known.contains(id) && !ours.contains(id))
            .map(|(_, i)| *i)
            .max();
        if last_new.is_some() {
            self.touched();
        }
        let Some(first) = first else { return false };
        let on = self.settings.get(setting::PLAYBACK_KEEP_PLAYING) == "on";
        let looped = options.repeat && options.single == Single::Off;
        if !on
            || self.st.hold.is_some()
            || looped
            || shuffled
            || other_mode
            || options.random && last_new.is_some()
        {
            self.drop_ahead(now).await;
            return true;
        }
        let from = now.first_ahead().saturating_sub(1);
        let yours: HashSet<&str> = now
            .q
            .tracks
            .iter()
            .skip(from)
            .filter(|t| !options.random && !ours.contains(&t.id))
            .map(|t| t.uri.as_str())
            .collect();
        let ahead = self.st.songs.iter().filter(|k| now.is_ahead(k));
        let (twice, others): (Vec<&Kept>, Vec<&Kept>) =
            ahead.partition(|k| yours.contains(k.uri.as_str()));
        let mut lines = deletes(&twice.iter().map(|k| k.id).collect::<Vec<_>>());
        if last_new.is_some_and(|i| i > first) {
            let end = now.q.tracks.len() - 1 - twice.len();
            lines.extend(others.iter().map(|k| format!("moveid {} {end}", k.id)));
        }
        if !lines.is_empty() {
            self.edit(lines, now).await;
            return true;
        }
        let after_yours = now
            .q
            .tracks
            .iter()
            .rposition(|t| !ours.contains(&t.id))
            .map_or(0, |i| i + 1);
        self.st
            .songs
            .retain(|k| !now.is_ahead(k) || now.at.get(&k.id).is_some_and(|i| *i >= after_yours));
        self.drop_unwanted(now).await
    }

    async fn drop_unwanted(&mut self, now: &Now<'_>) -> bool {
        let taste = self.ratings.taste();
        let disliked = |k: &Kept| taste.rating(&k.uri) == Some(Rating::Dislike);
        let gone: Vec<u32> = self
            .st
            .songs
            .iter()
            .filter(|k| now.is_ahead(k) && disliked(k))
            .map(|k| k.id)
            .collect();
        if !gone.is_empty() {
            self.edit(deletes(&gone), now).await;
            return true;
        }
        let playing = self.current.as_ref().map(|c| c.id);
        let next = self.st.songs.iter().find(|k| Some(k.id) == playing);
        if let Some(k) = next.filter(|k| disliked(k))
            && now.p.state == PlayState::Play
            && !now.p.options.random
            && self.skipped_disliked != Some(k.id)
        {
            self.skipped_disliked = Some(k.id);
            self.touches += 1;
            self.edit(vec!["next".to_owned()], now).await;
            return true;
        }
        let played: Vec<u32> = self
            .st
            .songs
            .iter()
            .filter(|k| !now.is_ahead(k) && Some(k.id) != playing)
            .map(|k| k.id)
            .collect();
        if played.len() > PLAYED_KEPT {
            self.edit(deletes(&played[..played.len() - PLAYED_KEPT]), now)
                .await;
            return true;
        }
        false
    }

    async fn drop_ahead(&mut self, now: &Now<'_>) {
        let ahead = self.st.songs.iter().filter(|k| now.is_ahead(k));
        let ids: Vec<u32> = ahead.map(|k| k.id).collect();
        self.edit(deletes(&ids), now).await;
    }

    async fn edit(&mut self, lines: Vec<String>, now: &Now<'_>) {
        let mut lease = self.player.client().lease().await;
        let Ok(before) = status(&mut lease).await else {
            self.behind = true;
            return;
        };
        if !now.is_still(&before) {
            self.behind = true;
            return;
        }
        for line in &lines {
            match lease.command(line).await {
                Ok(_) | Err(MpdError::Ack(_)) => {}
                Err(e) => {
                    tracing::warn!(error = %e, "cannot change the queue");
                    return;
                }
            }
        }
        if let Ok(st) = status(&mut lease).await {
            self.wait = st.playlist;
        }
    }

    fn asked_for_quiet(&self, now: &Now<'_>) -> Option<Quiet> {
        let options = &now.p.options;
        let from = now.first_ahead().saturating_sub(1);
        match self.st.hold {
            _ if now.q.tracks.is_empty() => None,
            Some(Hold::ThisQueue) => Some(Quiet::ThisQueue),
            Some(Hold::Automation) => Some(Quiet::Automation),
            None if options.repeat || options.single != Single::Off => Some(Quiet::Repeat),
            None if now
                .q
                .tracks
                .iter()
                .skip(from)
                .any(|t| tonearm_proto::podcasts::is_podcast_uri(&t.uri)) =>
            {
                Some(Quiet::Podcast)
            }
            None if now.q.tracks.iter().skip(from).any(|t| is_stream(&t.uri)) => {
                Some(Quiet::Stream)
            }
            None => None,
        }
    }

    async fn is_due(&self, now: &Now<'_>) -> bool {
        if now.p.options.random {
            return self.player.has_next().await == Some(false);
        }
        let left = now.q.tracks.len().saturating_sub(now.first_ahead());
        if self.any_ahead(now) {
            left < LOW
        } else {
            left <= 1
        }
    }

    async fn fill(&mut self, now: &Now<'_>) -> Option<Quiet> {
        if now.p.current.is_none() || !self.is_due(now).await {
            return None;
        }
        if self.stuck {
            return Some(Quiet::Unplayable);
        }
        if self.clock.now_ms().saturating_sub(self.st.touched_ms) >= AWAY_MS {
            return Some(Quiet::Away);
        }
        if self.room_is_off() && !self.listened_elsewhere().await {
            return Some(Quiet::RoomOff);
        }
        let index = self.library.index();
        if index.built_ms == 0 {
            return None;
        }
        let this = Arc::downgrade(&index);
        if self.few.ptr_eq(&this) {
            return Some(Quiet::FewSongs);
        }
        match self.pick(index, now).await {
            Ok(songs) if songs.is_empty() => {
                self.few = this;
                Some(Quiet::FewSongs)
            }
            Err(TooFew) => {
                self.few = this;
                Some(Quiet::FewSongs)
            }
            Ok(songs) => {
                self.add(&songs, now).await;
                self.stuck.then_some(Quiet::Unplayable)
            }
        }
    }

    fn room_is_off(&self) -> bool {
        let own = *self.headphones.borrow();
        let room = self.room.current();
        room.configured && room.connected && !room.main.on && !room.phones.on && !can_be_heard(own)
    }

    async fn listened_elsewhere(&self) -> bool {
        let Ok(r) = self.player.client().run("outputs").await else {
            return false;
        };
        let mut plugin = "";
        r.pairs.iter().any(|(k, v)| {
            if k == "plugin" {
                plugin = v;
            }
            k == "outputenabled" && v == "1" && LISTENED_ELSEWHERE.contains(&plugin)
        })
    }

    async fn pick(&mut self, index: Arc<Index>, now: &Now<'_>) -> Result<Vec<Kept>, TooFew> {
        let (ready, map) = (self.ready.clone(), self.map.clone());
        let random = now.p.options.random;
        let ahead_from = if random { 0 } else { now.first_ahead() };
        let ahead = self.st.songs.iter().filter(|k| now.is_ahead(k)).count();
        let taste = self.ratings.taste();
        let current = now.p.current.iter().map(|t| t.uri.clone());
        let mut seeds = self.st.recent.clone();
        seeds.extend(
            self.st
                .songs
                .iter()
                .filter(|k| !k.liked && taste.rating(&k.uri) == Some(Rating::Like))
                .map(|k| k.uri.clone()),
        );
        if !random {
            let ours: HashSet<&str> = self.st.songs.iter().map(|k| k.uri.as_str()).collect();
            seeds.extend(now.uris(ahead_from).filter(|u| !ours.contains(u.as_str())));
        }
        if seeds.is_empty() {
            seeds.extend(current.clone());
        }
        let mut never: Vec<String> = self.st.refused.clone();
        never.extend(current.clone());
        let mut lately = self.st.offered.clone();
        if random {
            lately.splice(0..0, now.uris(0));
        } else {
            never.extend(now.uris(ahead_from));
            lately.splice(0..0, now.uris(0).take(ahead_from));
        }
        let before: Vec<String> = if random {
            let from = self.st.offered.len().saturating_sub(pick::ARTIST_APART - 2);
            let offered = self.st.offered[from..].iter().cloned();
            offered.chain(current).collect()
        } else {
            let from = now.q.tracks.len().saturating_sub(pick::ARTIST_APART - 1);
            now.uris(from).collect()
        };
        let skips = self.st.skips.iter().filter(|(_, n)| **n >= SKIPS_TO_DROP);
        let dropped: HashSet<String> = skips.map(|(artist, _)| artist.clone()).collect();
        let (played, by_album) = (self.st.played, self.by_album);
        let heard = self.st.albums.clone();
        let remembered = self.memory.weights(self.clock.now_ms());
        let picked = tokio::task::spawn_blocking(move || {
            let ready = Ready::new(ready, &index, &map);
            map.ask_first(
                seeds
                    .iter()
                    .filter_map(|u| ready.songs.artist_of(&index, u)),
            );
            let ask = Ask {
                seeds: &seeds,
                before: &before,
                never: &never,
                lately: &lately,
                dropped: &dropped,
                taste: &taste,
                seed: crate::util::seed(),
                want: BATCH.saturating_sub(ahead),
                played,
                remembered: &remembered,
                known: &ready.known,
            };
            let picks = if by_album {
                pick::pick_album(&ready.songs, &index, &ask, &heard)
            } else {
                pick::pick(&ready.songs, &index, &ask)
            };
            let picks = picks.map(|picks| {
                picks
                    .into_iter()
                    .map(|p| Kept {
                        id: 0,
                        liked: taste.rating(&p.uri) == Some(Rating::Like),
                        why: p.why.text(),
                        uri: p.uri,
                        played: false,
                    })
                    .collect()
            });
            (ready, picks)
        })
        .await;
        let Ok((ready, picks)) = picked else {
            return Err(TooFew);
        };
        self.ready = Some(ready);
        picks
    }

    async fn add(&mut self, songs: &[Kept], now: &Now<'_>) -> bool {
        let mut lease = self.player.client().lease().await;
        let Ok(before) = status(&mut lease).await else {
            return false;
        };
        if !now.is_still(&before) || before.state != PlayState::Play {
            return false;
        }
        let (mut added, mut refused) = (Vec::new(), 0);
        for mut song in songs.iter().cloned() {
            let Ok(uri) = quote(&song.uri) else { continue };
            self.st.offer(&song.uri);
            if self.by_album
                && let Some((al, _)) = self.library.index().track(&song.uri)
            {
                self.st.heard_album(al.id);
            }
            match lease.command(&format!("addid {uri}")).await {
                Ok(r) => {
                    if let Some(id) = r.get("Id").and_then(|id| id.parse().ok()) {
                        song.id = id;
                        added.push(song);
                    }
                }
                Err(MpdError::Ack(e)) => {
                    tracing::info!(song = %song.uri, error = %e.message, "a suggestion was refused");
                    refused += 1;
                    if refused == MAX_FAILURES && added.is_empty() {
                        break;
                    }
                }
                Err(_) => break,
            }
        }
        let Ok(mut after) = status(&mut lease).await else {
            self.st.played += added.len();
            self.st.songs.extend(added);
            return true;
        };
        let ours = |id: &u32| added.iter().any(|k| k.id == *id);
        let still_there = after.playlist_length as usize == now.q.tracks.len() + added.len()
            && after.state != PlayState::Stop
            && after
                .song_id
                .is_some_and(|id| now.at.contains_key(&id) || ours(&id));
        if still_there {
            self.st.played += added.len();
            self.st.songs.extend(added);
        } else {
            let ids: Vec<u32> = added.iter().map(|k| k.id).collect();
            for line in deletes(&ids) {
                let _ = lease.command(&line).await;
            }
            if let Ok(st) = status(&mut lease).await {
                after = st;
            }
        }
        self.wait = after.playlist;
        if refused >= MAX_FAILURES && !self.any_ahead_of(&after) {
            self.stuck = true;
            self.report("Keep playing stopped: the player refused three songs in a row.");
        }
        true
    }

    fn any_ahead_of(&self, st: &Status) -> bool {
        self.st
            .songs
            .iter()
            .any(|k| !k.played && Some(k.id) != st.song_id)
    }
}

fn can_be_heard(own: HeadphonesState) -> bool {
    own.available && !own.muted && own.volume > 0
}

fn deletes(ids: &[u32]) -> Vec<String> {
    ids.iter().map(|id| format!("deleteid {id}")).collect()
}

async fn status(lease: &mut Lease) -> Result<Status, MpdError> {
    Ok(Status::parse(&lease.command("status").await?)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn own_headphones_are_heard_when_there_unmuted_and_up() {
        let own = |available, muted, volume| HeadphonesState {
            available,
            volume,
            muted,
        };
        assert!(can_be_heard(own(true, false, 1)));
        assert!(!can_be_heard(own(true, false, 0)));
        assert!(!can_be_heard(own(true, true, 40)));
        assert!(!can_be_heard(own(false, false, 40)));
    }
}
