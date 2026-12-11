//! The duplicate finder; see docs/ARCHITECTURE.md, "Duplicates".

pub mod audio;
pub mod detect;
pub mod norm;
pub mod rank;
pub mod store;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tonearm_proto::duplicates::{
    DupCopy, DupDone, DupGroup, DupItem, DupList, DupOverview, sort_groups,
};

use tonearm_proto::tidy::WorkStatus;
use tonearm_proto::{Severity, Source};

use self::detect::RawGroup;
use self::store::{Entry, List, Store};
use crate::engine::activity::NewEntry;
use crate::library::{self, model::Index};
use crate::tidy::files;
use crate::trash::{Bin, Saved, Song};

const SETTING_ASIDE: &str = "Setting aside";
const PUTTING_BACK: &str = "Putting back";

/// The folder copies were set aside in before they went to the trash (docs/ARCHITECTURE.md,
/// "Trash").
pub const ASIDE_DIR: &str = ".tonearm-removed";
/// How the trash knows the songs this page sent.
const FROM: &str = "duplicates";
/// The songs "Find the rest of an album" sent.
const FROM_REQUESTS: &str = "requests";
/// What Duplicates lists as set aside, puts back and empties.
const MINE: [&str; 2] = [FROM, FROM_REQUESTS];
pub const MAX_PER_REQUEST: usize = 200;

pub struct Config {
    /// `None`: nothing to look through.
    pub library: Option<library::Handle>,
    pub music_root: PathBuf,
    pub state_dir: Option<PathBuf>,
    /// Asked to rescan after files moved; `None` in tests without MPD.
    pub mpd: Option<crate::mpd::Client>,
    /// Where copies go, and the one job that moves them.
    pub trash: Arc<Bin>,
    pub activity: Option<crate::engine::Handle>,
}

/// A refusal, in words, for the HTTP layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupError(pub String);

impl std::fmt::Display for DupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DupError {}

fn refuse(why: impl Into<String>) -> DupError {
    DupError(why.into())
}

#[derive(Clone)]
struct Detected {
    index: Arc<Index>,
    groups: Arc<Vec<RawGroup>>,
}

#[derive(Default)]
struct Check {
    running: bool,
    done: u32,
    total: u32,
}

pub struct Duplicates {
    library: Option<library::Handle>,
    root: PathBuf,
    state_dir: Option<PathBuf>,
    mpd: Option<crate::mpd::Client>,
    store: Store,
    detected: Mutex<Option<Detected>>,
    audio: Mutex<audio::Cache>,
    check: Mutex<Check>,
    hidden: Mutex<Option<Arc<HashSet<String>>>>,
    /// One write at a time. Taken before `trash.writing`, never after it.
    writing: tokio::sync::Mutex<()>,
    trash: Arc<Bin>,
    /// Rung when the songs to review may have changed.
    bell: crate::fixes::Bell,
    activity: Option<crate::engine::Handle>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn id_of(paths: &[String]) -> String {
    let mut h = Sha256::new();
    for p in paths {
        h.update(p.as_bytes());
        h.update([0]);
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

fn copies(n: usize) -> &'static str {
    if n == 1 { "copy" } else { "copies" }
}

/// A path as MPD knows it: relative, without `..` or empty parts.
fn plain(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

impl Duplicates {
    /// Builds the finder and starts following the library.
    pub fn start(cfg: Config) -> Arc<Self> {
        let me = Self::new(cfg);
        let weak = Arc::downgrade(&me);
        let mut rx = me.library.as_ref().map(library::Handle::subscribe);
        tokio::spawn(async move {
            loop {
                let Some(me) = weak.upgrade() else { return };
                me.refresh().await;
                drop(me);
                match rx.as_mut() {
                    Some(r) => {
                        if r.changed().await.is_err() {
                            return;
                        }
                    }
                    None => return,
                }
            }
        });
        me
    }

    /// Builds the finder without background work (tests call [`Self::refresh`]).
    pub fn new(cfg: Config) -> Arc<Self> {
        let me = Arc::new(Self {
            store: Store::open(cfg.state_dir.as_deref()),
            audio: Mutex::new(audio::Cache::load(cfg.state_dir.as_deref())),
            library: cfg.library,
            root: cfg.music_root,
            state_dir: cfg.state_dir,
            mpd: cfg.mpd,
            activity: cfg.activity,
            detected: Mutex::new(None),
            check: Mutex::new(Check::default()),
            hidden: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            trash: cfg.trash,
            bell: crate::fixes::Bell::default(),
        });
        me.apply_hidden();
        me
    }

    /// Looks through the library again when it changed, then compares the audio of the
    /// copies not compared yet.
    pub async fn refresh(self: &Arc<Self>) {
        let Some(lib) = &self.library else { return };
        let raw = lib.raw_index();
        if raw.built_ms == 0 {
            return;
        }
        let stale = lock(&self.detected)
            .as_ref()
            .is_none_or(|d| !Arc::ptr_eq(&d.index, &raw));
        if stale {
            let index = raw.clone();
            let Ok(groups) = tokio::task::spawn_blocking(move || detect::detect(&index)).await
            else {
                return;
            };
            tracing::info!(
                groups = groups.len(),
                "duplicates: looked through the library"
            );
            *lock(&self.detected) = Some(Detected {
                index: raw,
                groups: Arc::new(groups),
            });
        }
        self.apply_hidden();
        self.bell.ring();
        self.compare_audio().await;
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u32> {
        self.bell.subscribe()
    }

    /// How many songs [`Self::groups`] lists, without reading a file.
    pub fn to_review(&self) -> u32 {
        self.to_review_where(|_| true)
    }

    /// [`Self::to_review`] for the groups that hold one of `paths`.
    pub fn to_review_among(&self, paths: &HashSet<String>) -> u32 {
        self.to_review_where(|g| g.paths.iter().any(|p| paths.contains(p)))
    }

    /// Groups with at least two copies that are not flagged, not dismissed: To review.
    fn to_review_where(&self, also: impl Fn(&RawGroup) -> bool) -> u32 {
        let Some(det) = lock(&self.detected).clone() else {
            return 0;
        };
        let flagged = self.store.all(List::Flagged);
        let dismissed = self.store.dismissed();
        let n = det
            .groups
            .iter()
            .filter(|g| g.paths.iter().filter(|p| !flagged.contains_key(*p)).count() >= 2)
            .filter(|g| !dismissed.contains(&id_of(&g.paths)))
            .filter(|g| also(g))
            .count();
        count(n)
    }

    /// Whether the copies were looked for since the start.
    pub fn looked(&self) -> bool {
        lock(&self.detected).is_some()
    }

    fn apply_hidden(&self) {
        let Some(lib) = &self.library else { return };
        let set: HashSet<String> = self.store.all(List::Flagged).into_keys().collect();
        let mut applied = lock(&self.hidden);
        if applied.as_deref() != Some(&set) {
            let set = Arc::new(set);
            lib.set_hidden(set.clone());
            *applied = Some(set);
        }
    }

    /// Reads, one file at a time, the copies whose audio key is not known yet.
    async fn compare_audio(self: &Arc<Self>) {
        let Some(det) = lock(&self.detected).clone() else {
            return;
        };
        let me = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let paths: Vec<String> = {
                let mut seen = HashSet::new();
                det.groups
                    .iter()
                    .flat_map(|g| g.paths.iter())
                    .filter(|p| seen.insert(p.as_str()))
                    .cloned()
                    .collect()
            };
            let mut todo = Vec::new();
            {
                let mut cache = lock(&me.audio);
                let all: HashSet<&str> = paths.iter().map(String::as_str).collect();
                cache.retain(|p| all.contains(p));
                for p in &paths {
                    if let Some(at) = audio::stamp(&me.root.join(p))
                        && cache.get(p, at).is_none()
                    {
                        todo.push((p.clone(), at));
                    }
                }
            }
            {
                let mut c = lock(&me.check);
                c.total = count(paths.len());
                c.done = count(paths.len() - todo.len());
                c.running = !todo.is_empty();
            }
            for (p, at) in &todo {
                match audio::key(&me.root.join(p)) {
                    Ok(k) => lock(&me.audio).put(p.clone(), *at, k),
                    Err(e) => tracing::debug!(path = %p, error = %e, "duplicates: cannot read"),
                }
                lock(&me.check).done += 1;
            }
            lock(&me.check).running = false;
            if !todo.is_empty()
                && let Some(dir) = &me.state_dir
                && let Err(e) = lock(&me.audio).save(dir)
            {
                tracing::warn!(error = %e, "duplicates: cannot save the audio keys");
            }
        })
        .await;
    }

    fn writable(&self) -> Result<(), String> {
        files::writable(&self.root)
    }

    fn view(
        &self,
        g: &RawGroup,
        index: &Index,
        flagged: &HashSet<String>,
        audio: &audio::Cache,
    ) -> Option<DupGroup> {
        let mut copies = Vec::with_capacity(g.paths.len());
        let mut facts = Vec::with_capacity(g.paths.len());
        let mut who = Vec::with_capacity(g.paths.len());
        let mut keys = Vec::with_capacity(g.paths.len());
        for p in &g.paths {
            let (album, track) = index.track(p)?;
            let (rate, bits) = rank::rate_bits(&track.fmt);
            let lossless = rank::is_lossless(&rank::extension(p), bits);
            let at = audio::stamp(&self.root.join(p));
            let bytes = at.map_or(0, |s| s.1);
            let kbps = if track.ms > 0 {
                u32::try_from(bytes.saturating_mul(8) / u64::from(track.ms)).unwrap_or(u32::MAX)
            } else {
                0
            };
            let numbers: Vec<(u16, u16)> = album.tracks.iter().map(|t| (t.disc, t.no)).collect();
            let complete = rank::is_complete(&numbers);
            let tracks = u16::try_from(album.tracks.len()).unwrap_or(u16::MAX);
            keys.push(at.and_then(|at| audio.get(p, at)).map(str::to_owned));
            copies.push(DupCopy {
                path: p.clone(),
                album: album.title.clone(),
                album_id: album.id,
                format: library::model::describe_format(p, &track.fmt),
                lossless,
                kbps,
                ms: track.ms,
                bytes,
                flagged: flagged.contains(p),
                same: 0,
                spare: false,
            });
            facts.push(rank::Facts {
                path: p.clone(),
                lossless,
                rate,
                bits,
                kbps,
                album_complete: complete,
                album_tracks: tracks,
                primary: rank::is_primary(p),
            });
            who.push((detect::effective_artist(album, track), track.title.clone()));
        }
        let open: Vec<usize> = (0..copies.len()).filter(|&i| !copies[i].flagged).collect();
        if open.len() < 2 {
            return None;
        }
        let pick = |among: &[usize]| {
            let f: Vec<rank::Facts> = among.iter().map(|&i| facts[i].clone()).collect();
            let (best, why) = rank::choose(&f);
            (among[best], why)
        };
        let (keep, keep_why) = pick(&open);
        // Open copies by audio key; a key two or more share is a set of exact copies.
        let mut sets: Vec<(String, Vec<usize>)> = Vec::new();
        for &i in &open {
            let Some(k) = &keys[i] else { continue };
            match sets.iter_mut().find(|(key, _)| key == k) {
                Some((_, members)) => members.push(i),
                None => sets.push((k.clone(), vec![i])),
            }
        }
        let mut n = 0;
        for (_, members) in sets.iter().filter(|(_, m)| m.len() > 1) {
            n += 1;
            let kept = if members.contains(&keep) {
                keep
            } else {
                pick(members).0
            };
            for &i in members {
                copies[i].same = n;
                copies[i].spare = i != kept;
            }
        }
        let wasted = open
            .iter()
            .filter(|&&i| i != keep)
            .map(|&i| copies[i].bytes)
            .sum();
        let (artist, title) = who[keep].clone();
        Some(DupGroup {
            id: id_of(&g.paths),
            artist,
            title,
            confidence: g.confidence,
            reasons: g.reasons.clone(),
            copies,
            keep,
            keep_why,
            wasted,
        })
    }

    /// The groups to review, best first (reads the size of every member).
    pub fn groups(&self) -> Vec<DupGroup> {
        let Some(det) = lock(&self.detected).clone() else {
            return Vec::new();
        };
        let flagged: HashSet<String> = self.store.all(List::Flagged).into_keys().collect();
        let dismissed = self.store.dismissed();
        let audio = lock(&self.audio);
        let mut groups: Vec<DupGroup> = det
            .groups
            .iter()
            .filter_map(|g| self.view(g, &det.index, &flagged, &audio))
            .filter(|g| !dismissed.contains(&g.id))
            .collect();
        sort_groups(&mut groups);
        groups
    }

    pub async fn overview(self: &Arc<Self>) -> DupOverview {
        let me = self.clone();
        let groups = tokio::task::spawn_blocking(move || me.groups())
            .await
            .unwrap_or_default();
        let spare: Vec<&DupCopy> = groups
            .iter()
            .flat_map(|g| g.copies.iter())
            .filter(|c| c.spare)
            .collect();
        let why = self.writable().err().unwrap_or_default();
        let c = lock(&self.check);
        DupOverview {
            ready: lock(&self.detected).is_some(),
            checking: c.running,
            done: c.done,
            total: c.total,
            writable: why.is_empty(),
            why,
            spares: count(spare.len()),
            spare_bytes: spare.iter().map(|c| c.bytes).sum(),
            job: self.job(),
            groups,
        }
    }

    fn entry(&self, path: &str, bytes: u64) -> Option<Entry> {
        let det = lock(&self.detected).clone()?;
        let (album, track) = det.index.track(path)?;
        Some(Entry {
            since_ms: now_ms(),
            title: track.title.clone(),
            artist: detect::effective_artist(album, track),
            album: album.title.clone(),
            bytes,
        })
    }

    fn check_request(&self, paths: &[String]) -> Result<(), DupError> {
        if paths.is_empty() || paths.len() > MAX_PER_REQUEST {
            return Err(refuse(format!(
                "send between 1 and {MAX_PER_REQUEST} paths at a time"
            )));
        }
        if let Some(bad) = paths.iter().find(|p| !plain(p)) {
            return Err(refuse(format!("{bad:?} is not a path in the music folder")));
        }
        self.writable().map_err(refuse)
    }

    /// Flags copies: the library hides them. Each group keeps at least one copy.
    pub async fn flag(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let _w = self.writing.lock().await;
        let me = self.clone();
        let done = tokio::task::spawn_blocking(move || {
            let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
            let groups = me.groups();
            let mut known = HashSet::new();
            for g in &groups {
                let open: Vec<&DupCopy> = g.copies.iter().filter(|c| !c.flagged).collect();
                known.extend(open.iter().map(|c| c.path.as_str()));
                if open.iter().all(|c| wanted.contains(c.path.as_str())) {
                    return Err(refuse(
                        "keep at least one copy of each song: choose the one to keep",
                    ));
                }
            }
            if let Some(bad) = paths.iter().find(|p| !known.contains(p.as_str())) {
                return Err(refuse(format!("{bad:?} is not a copy to review")));
            }
            let entries: Vec<(String, Entry)> = paths
                .iter()
                .filter_map(|p| {
                    let bytes = audio::stamp(&me.root.join(p)).map_or(0, |s| s.1);
                    Some((p.clone(), me.entry(p, bytes)?))
                })
                .collect();
            let flagged = entries
                .iter()
                .map(|e: &(String, Entry)| e.0.clone())
                .collect();
            me.store
                .add(List::Flagged, entries)
                .map(|n| (n, flagged))
                .map_err(refuse)
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))??;
        let (n, flagged): (usize, Vec<String>) = done;
        self.apply_hidden();
        self.bell.ring();
        if n > 0 {
            let message = format!("Flagged {n} {} as duplicates", copies(n));
            self.log("duplicates.flag", &message, flagged, n, &[]).await;
        }
        Ok(DupDone {
            done: count(n),
            failed: Vec::new(),
        })
    }

    pub async fn unflag(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let _w = self.writing.lock().await;
        let listed = self.store.all(List::Flagged);
        let n = self.store.remove(List::Flagged, &paths);
        self.apply_hidden();
        self.bell.ring();
        if n > 0 {
            let gone = paths
                .into_iter()
                .filter(|p| listed.contains_key(p))
                .collect();
            let message = format!("Unflagged {n} {}", copies(n));
            self.log("duplicates.unflag", &message, gone, n, &[]).await;
        }
        Ok(DupDone {
            done: count(n),
            failed: Vec::new(),
        })
    }

    /// "Not duplicates": the group is no longer listed (until its copies change).
    pub async fn dismiss(&self, id: &str) -> Result<(), DupError> {
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(refuse("not a group"));
        }
        self.writable().map_err(refuse)?;
        let _w = self.writing.lock().await;
        self.store.dismiss(id).map_err(refuse)?;
        self.bell.ring();
        Ok(())
    }

    async fn rescan(&self) -> Option<String> {
        let client = self.mpd.as_ref()?;
        crate::tidy::sync::rescan(client)
            .await
            .err()
            .map(|e| format!("MPD did not rescan: {e}"))
    }

    /// One entry in the Activity log, with the files it is about: `items` may be the first of
    /// `total`.
    async fn log(
        &self,
        code: &'static str,
        message: &str,
        items: Vec<String>,
        total: usize,
        failed: &[String],
    ) {
        let Some(activity) = &self.activity else {
            return;
        };
        let severity = if failed.is_empty() {
            Severity::Info
        } else {
            Severity::Warn
        };
        let entry = NewEntry::new(severity, Source::Library, code, message)
            .items(items, total)
            .failed(failed);
        activity.log(entry).await;
    }

    /// The end of a job: the library follows, the status says what happened, and the
    /// Activity log has it before the job stops running.
    async fn finish(&self, code: &'static str, did: &str) {
        self.apply_hidden();
        self.bell.ring();
        let rescan = if self.trash.wind_down() > 0 {
            self.rescan().await
        } else {
            None
        };
        let end = self.trash.ending(did, ("file", "files"), rescan);
        if end.total > 0 {
            self.log(code, &end.summary, end.items, end.moved, &end.failed)
                .await;
        }
        self.trash.end();
        self.bell.ring();
    }

    /// The job that runs, or what the last set-aside or put-back came to.
    pub fn job(&self) -> WorkStatus {
        self.trash.job_of(&[SETTING_ASIDE, PUTTING_BACK])
    }

    /// Asks the running job to stop after the file it is on.
    pub fn stop(&self) {
        self.trash.stop();
    }

    /// The exact copies that can be set aside now.
    fn spare(&self) -> HashSet<String> {
        self.groups()
            .into_iter()
            .flat_map(|g| g.copies.into_iter())
            .filter(|c| c.spare)
            .map(|c| c.path)
            .collect()
    }

    /// Starts moving exact copies to the trash; every path must be a spare copy now. No
    /// path: every spare copy. Answers with the job as started; [`Self::overview`] follows it.
    pub async fn set_aside(self: &Arc<Self>, paths: Vec<String>) -> Result<WorkStatus, DupError> {
        if paths.is_empty() {
            self.writable().map_err(refuse)?;
        } else {
            self.check_request(&paths)?;
        }
        let me = self.clone();
        let paths = tokio::task::spawn_blocking(move || {
            let spare = me.spare();
            let paths: Vec<String> = if paths.is_empty() {
                let mut all: Vec<String> = spare.into_iter().collect();
                all.sort();
                all
            } else if let Some(bad) = paths.iter().find(|p| !spare.contains(*p)) {
                return Err(refuse(format!(
                    "{bad:?} is not an exact copy of one that is kept"
                )));
            } else {
                paths
            };
            Ok(paths)
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))??;
        self.trash.room_for(paths.len()).map_err(refuse)?;
        let running = self
            .trash
            .begin(SETTING_ASIDE, paths.len())
            .map_err(refuse)?;
        let started = self.trash.job();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.writing.lock().await;
            let _t = me.trash.writing.lock().await;
            let it = me.clone();
            let moves = tokio::task::spawn_blocking(move || {
                if let Err(full) = it.trash.room_for(paths.len()) {
                    it.trash.failed(full);
                    return;
                }
                let spare = it.spare();
                let flush = || it.store.flush();
                let mut saved = Saved::new(&it.trash, Some(&flush));
                for p in &paths {
                    if it.trash.stop_asked(p) {
                        break;
                    }
                    let r = if spare.contains(p) {
                        let bytes = audio::stamp(&it.root.join(p)).map_or(0, |s| s.1);
                        it.move_one(p, it.entry(p, bytes), FROM, &mut saved)
                    } else {
                        Err("no longer an exact copy of one that is kept".to_owned())
                    };
                    it.trash.stepped(p, r);
                }
            });
            if moves.await.is_err() {
                me.trash.failed("the move was interrupted".to_owned());
            }
            me.finish("duplicates.set_aside", "Set aside").await;
        });
        Ok(started)
    }

    /// Sets aside the earlier copies of tracks that a requested album has now brought in
    /// complete (Requests, "Find the rest of an album"). Unlike [`Self::set_aside`] the copies
    /// need not hold the same audio: the caller has matched them to the new album's tracks.
    /// Each path must be a track of the library. Waits behind a running job.
    pub async fn set_aside_replaced(
        self: &Arc<Self>,
        paths: Vec<String>,
    ) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let index = self
            .library
            .as_ref()
            .map(library::Handle::raw_index)
            .ok_or_else(|| refuse("the library is not running"))?;
        if let Some(bad) = paths.iter().find(|p| index.track(p).is_none()) {
            return Err(refuse(format!("{bad:?} is not a track of the library")));
        }
        let _w = self.writing.lock().await;
        let _t = self.trash.writing.lock().await;
        let me = self.clone();
        let (mut done, moved) = tokio::task::spawn_blocking(move || {
            me.trash.room_for(paths.len()).map_err(refuse)?;
            let mut done = DupDone::default();
            let mut moved = Vec::new();
            let flush = || me.store.flush();
            let mut saved = Saved::new(&me.trash, Some(&flush));
            for p in &paths {
                let bytes = audio::stamp(&me.root.join(p)).map_or(0, |s| s.1);
                let entry = index.track(p).map(|(album, track)| Entry {
                    since_ms: now_ms(),
                    title: track.title.clone(),
                    artist: detect::effective_artist(album, track),
                    album: album.title.clone(),
                    bytes,
                });
                match me.move_one(p, entry, FROM_REQUESTS, &mut saved) {
                    Ok(()) => {
                        done.done += 1;
                        moved.push(p.clone());
                    }
                    Err(why) => done.failed.push(format!("{p}: {why}")),
                }
            }
            Ok::<_, DupError>((done, moved))
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))??;
        self.apply_hidden();
        self.bell.ring();
        if done.done > 0
            && let Some(why) = self.rescan().await
        {
            done.failed.push(why);
        }
        if done.done > 0 || !done.failed.is_empty() {
            let message = format!(
                "Set aside {} {} replaced by a complete album",
                done.done,
                copies(done.done as usize)
            );
            let total = moved.len();
            self.log("duplicates.set_aside", &message, moved, total, &done.failed)
                .await;
        }
        Ok(done)
    }

    /// Moves one file to the trash, then takes it off Flagged. Every set-aside goes through
    /// here.
    fn move_one(
        &self,
        path: &str,
        entry: Option<Entry>,
        from: &'static str,
        saved: &mut Saved<'_>,
    ) -> Result<(), String> {
        let e = entry.unwrap_or_default();
        self.trash.move_song(
            path,
            Song {
                title: e.title,
                artist: e.artist,
                album: e.album,
                bytes: e.bytes,
                since_ms: if e.since_ms == 0 {
                    now_ms()
                } else {
                    e.since_ms
                },
                from,
            },
            saved,
        )?;
        self.store.remove_unsaved(List::Flagged, &[path.to_owned()]);
        Ok(())
    }

    /// Starts moving copies set aside from the trash back to where they were. Answers with
    /// the job as started.
    pub async fn put_back(self: &Arc<Self>, paths: Vec<String>) -> Result<WorkStatus, DupError> {
        self.check_request(&paths)?;
        let running = self
            .trash
            .begin(PUTTING_BACK, paths.len())
            .map_err(refuse)?;
        let started = self.trash.job();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.writing.lock().await;
            let _t = me.trash.writing.lock().await;
            let it = me.clone();
            let moves = tokio::task::spawn_blocking(move || {
                let mut saved = Saved::new(&it.trash, None);
                for p in &paths {
                    if it.trash.stop_asked(p) {
                        break;
                    }
                    let r = match it.trash.song_id(p, &MINE) {
                        Some(id) => it.trash.restore_song(id, &mut saved),
                        None => Err("not listed as set aside".to_owned()),
                    };
                    it.trash.stepped(p, r);
                }
            });
            if moves.await.is_err() {
                me.trash.failed("the move was interrupted".to_owned());
            }
            me.finish("duplicates.put_back", "Put back").await;
        });
        Ok(started)
    }

    /// Deletes the copies set aside, for good: only what the trash lists as sent from here.
    pub async fn empty(self: &Arc<Self>) -> Result<DupDone, DupError> {
        self.writable().map_err(refuse)?;
        let _w = self.writing.lock().await;
        let _t = self.trash.writing.lock().await;
        let (gone, failed) = self.trash.empty_songs(&MINE).await.map_err(refuse)?;
        let n = gone.len();
        if n > 0 || !failed.is_empty() {
            let message = format!("Deleted {n} set-aside {} for good", copies(n));
            self.log("duplicates.empty", &message, gone, n, &failed)
                .await;
        }
        Ok(DupDone {
            done: count(n),
            failed,
        })
    }

    /// What was set aside before the shared trash, for its one-time move (trash::migrate).
    pub(crate) fn old_aside(&self) -> std::collections::BTreeMap<String, Entry> {
        self.store.all(List::Aside)
    }

    pub(crate) fn forget_old_aside(&self, paths: &[String]) {
        self.store.remove_unsaved(List::Aside, paths);
    }

    pub(crate) fn save_lists(&self) {
        self.store.flush();
    }

    pub(crate) fn music_root(&self) -> &std::path::Path {
        &self.root
    }

    /// Taken before the trash's own lock, never after it.
    pub(crate) fn writing(&self) -> &tokio::sync::Mutex<()> {
        &self.writing
    }

    pub fn list(&self, which: List) -> DupList {
        let mut items: Vec<DupItem> = match which {
            List::Aside => self.trash.songs(&MINE),
            List::Flagged => self
                .store
                .all(which)
                .into_iter()
                .map(|(path, e)| DupItem {
                    path,
                    title: e.title,
                    artist: e.artist,
                    album: e.album,
                    bytes: e.bytes,
                    since_ms: e.since_ms,
                })
                .collect(),
        };
        items.sort_by(|a, b| {
            let k = |i: &DupItem| (tonearm_proto::library::fold(&i.artist), i.album.clone());
            k(a).cmp(&k(b)).then_with(|| a.path.cmp(&b.path))
        });
        DupList {
            bytes: items.iter().map(|i| i.bytes).sum(),
            items,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths_are_taken() {
        assert!(plain("A/B/01.flac"));
        for bad in ["", "/etc/passwd", "A/../B", "./a", "A//B", "A\\B", "A/"] {
            assert!(!plain(bad), "{bad}");
        }
    }

    fn rig(tag: &str) -> (Arc<Duplicates>, PathBuf) {
        let dir = std::env::temp_dir().join(format!("tonearm-dupjob-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state")).expect("a state folder");
        std::fs::create_dir_all(dir.join("music")).expect("a music folder");
        let d = Duplicates::new(Config {
            library: None,
            music_root: dir.join("music"),
            state_dir: Some(dir.join("state")),
            mpd: None,
            trash: Bin::open(dir.join("music"), Some(&dir.join("state"))),
            activity: None,
        });
        (d, dir)
    }

    fn entry(title: &str) -> Entry {
        Entry {
            since_ms: 1,
            title: title.to_owned(),
            artist: String::new(),
            album: String::new(),
            bytes: 5,
        }
    }

    /// A copy moved to the trash the way a set-aside does it.
    fn set_aside_by_hand(d: &Duplicates, path: &str) {
        let file = d.root.join(path);
        std::fs::create_dir_all(file.parent().expect("a parent")).expect("a folder");
        std::fs::write(&file, b"audio").expect("a file");
        let mut saved = Saved::new(&d.trash, None);
        d.move_one(path, Some(entry(path)), FROM, &mut saved)
            .expect("moves");
    }

    fn aside(d: &Duplicates) -> Vec<String> {
        d.list(List::Aside)
            .items
            .into_iter()
            .map(|i| i.path)
            .collect()
    }

    async fn finished(d: &Duplicates) -> WorkStatus {
        for _ in 0..500 {
            let job = d.job();
            if !job.running {
                return job;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("the job never ended: {:?}", d.job());
    }

    #[tokio::test]
    async fn one_job_at_a_time_and_a_stop_leaves_every_file_where_the_list_says() {
        let (d, dir) = rig("stop");
        set_aside_by_hand(&d, "A/1.flac");
        set_aside_by_hand(&d, "A/2.flac");
        let paths = vec!["A/1.flac".to_owned(), "A/2.flac".to_owned()];

        let held = d.writing.lock().await;
        let started = d.put_back(paths.clone()).await.expect("starts");
        assert!(started.running && started.stoppable, "{started:?}");
        assert_eq!((started.total, started.done), (2, 0));
        assert!(
            d.put_back(paths.clone()).await.is_err(),
            "one job at a time"
        );
        assert!(d.set_aside(Vec::new()).await.is_err(), "whichever started");
        d.stop();
        assert!(d.job().stopping);
        drop(held);

        let job = finished(&d).await;
        assert_eq!(job.summary, "Put back 0 files, stopped before the other 2");
        assert!(!job.stopping && job.failed.is_empty(), "{job:?}");
        assert_eq!(aside(&d).len(), 2, "still listed");
        assert!(!d.root.join("A/1.flac").exists());

        d.put_back(paths).await.expect("starts again");
        let job = finished(&d).await;
        assert_eq!((job.summary.as_str(), job.moved), ("Put back 2 files", 2));
        assert!(d.root.join("A/1.flac").exists() && d.root.join("A/2.flac").exists());
        assert!(aside(&d).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_that_fails_is_reported_and_the_others_still_move() {
        let (d, dir) = rig("fail");
        set_aside_by_hand(&d, "A/taken.flac");
        set_aside_by_hand(&d, "A/there.flac");
        std::fs::write(d.root.join("A/taken.flac"), b"a new one").expect("a file");
        d.put_back(vec![
            "A/taken.flac".into(),
            "A/there.flac".into(),
            "A/never-listed.flac".into(),
        ])
        .await
        .expect("starts");
        let job = finished(&d).await;
        assert_eq!(job.summary, "Put back 1 file, 2 failed");
        assert_eq!((job.done, job.moved, job.errors), (3, 1, 2));
        assert!(job.failed[0].starts_with("A/taken.flac: "), "{job:?}");
        assert!(d.root.join("A/there.flac").exists());
        assert_eq!(
            std::fs::read(d.root.join("A/taken.flac")).expect("a file"),
            b"a new one",
            "never over a file that is there again"
        );
        assert_eq!(
            aside(&d),
            ["A/taken.flac"],
            "what did not move stays listed"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_is_listed_as_soon_as_it_is_moved_and_saved_once_a_second_at_most() {
        let (d, dir) = rig("one");
        std::fs::create_dir_all(d.root.join("A")).expect("a folder");
        std::fs::write(d.root.join("A/1.flac"), b"audio").expect("a file");
        d.store
            .add(List::Flagged, vec![("A/1.flac".into(), entry("One"))])
            .expect("room");
        let state = dir.join("state");
        let reopened = || Bin::open(d.root.clone(), Some(&state)).list().items.len();
        let flush = || d.store.flush();
        let mut saved = Saved::new(&d.trash, Some(&flush));
        d.move_one("A/1.flac", Some(entry("One")), FROM, &mut saved)
            .expect("moves");
        assert_eq!(aside(&d), ["A/1.flac"]);
        assert_eq!(reopened(), 0, "the file is written once a second at most");
        std::fs::write(d.root.join("A/1.flac"), b"again").expect("a file");
        d.move_one("A/1.flac", Some(entry("One")), FROM, &mut saved)
            .expect("a second copy of the same name gets its own place");
        drop(saved);
        assert_eq!(reopened(), 2, "and whenever the moving ends");
        assert!(
            Store::open(Some(&state)).all(List::Flagged).is_empty(),
            "taken off Flagged, saved with it"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_job_that_is_dropped_no_longer_runs() {
        let (d, _dir) = rig("drop");
        let running = d.trash.begin("Setting aside", 3).expect("starts");
        assert!(d.job().running);
        drop(running);
        let job = d.job();
        assert!(!job.running, "{job:?}");
        assert_eq!(job.summary, "Interrupted");
    }

    #[test]
    fn group_ids_are_short_hex() {
        let id = id_of(&["a".into(), "b".into()]);
        assert_eq!(id.len(), 16);
        assert_ne!(id, id_of(&["a".into(), "c".into()]));
    }
}
