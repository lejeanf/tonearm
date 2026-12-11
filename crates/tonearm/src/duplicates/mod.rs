//! The duplicate finder; see docs/ARCHITECTURE.md, "Duplicates".

pub mod audio;
pub mod detect;
pub mod norm;
pub mod rank;
pub mod store;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tonearm_proto::duplicates::{
    DupCopy, DupDone, DupGroup, DupItem, DupList, DupOverview, sort_groups,
};

use tonearm_proto::tidy::{WorkStatus, grouped};
use tonearm_proto::{Severity, Source};

use self::detect::RawGroup;
use self::store::{Entry, List, Store};
use crate::engine::activity::{MAX_ITEMS, NewEntry};
use crate::library::{self, model::Index};
use crate::tidy::files;

/// The folder, at the top of the music folder, that copies are set aside in.
pub const ASIDE_DIR: &str = ".tonearm-removed";
pub const MAX_PER_REQUEST: usize = 200;

pub struct Config {
    /// `None`: nothing to look through.
    pub library: Option<library::Handle>,
    pub music_root: PathBuf,
    pub state_dir: Option<PathBuf>,
    /// Asked to rescan after files moved; `None` in tests without MPD.
    pub mpd: Option<crate::mpd::Client>,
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
    /// One write at a time.
    writing: tokio::sync::Mutex<()>,
    /// The one job (a set-aside or a put-back) and what the last one came to.
    job: Mutex<WorkStatus>,
    stop: AtomicBool,
    /// Rung when the songs to review may have changed.
    bell: crate::fixes::Bell,
    activity: Option<crate::engine::Handle>,
    /// The first files the running job has moved, for its Activity entry.
    moved: Mutex<Vec<String>>,
}

/// Held by the job's task: when it ends, however it ends, the job no longer runs.
struct Running(Arc<Duplicates>);

impl Drop for Running {
    fn drop(&mut self) {
        let mut job = lock(&self.0.job);
        if job.running {
            job.running = false;
            job.stopping = false;
            job.current.clear();
            "Interrupted".clone_into(&mut job.summary);
        }
    }
}

/// Paces the saving of `duplicates.json` while files move one by one: the lists change in
/// memory with each file, the file is written at most once a second or every
/// [`Saved::EVERY`] files, and when this is dropped (the end, a stop, a panic).
struct Saved<'a> {
    store: &'a Store,
    pending: u32,
    since: std::time::Instant,
}

impl<'a> Saved<'a> {
    const EVERY: u32 = 500;
    const AT_MOST: std::time::Duration = std::time::Duration::from_secs(1);

    fn new(store: &'a Store) -> Self {
        Self {
            store,
            pending: 0,
            since: std::time::Instant::now(),
        }
    }

    fn changed(&mut self) {
        self.pending += 1;
        if self.pending >= Self::EVERY || self.since.elapsed() >= Self::AT_MOST {
            self.write();
        }
    }

    fn write(&mut self) {
        self.store.flush();
        self.pending = 0;
        self.since = std::time::Instant::now();
    }
}

impl Drop for Saved<'_> {
    fn drop(&mut self) {
        if self.pending > 0 {
            self.write();
        }
    }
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

/// Removes the empty folders from `dir` up to, not including, `stop`.
fn prune(mut dir: &Path, stop: &Path) {
    while dir != stop && dir.starts_with(stop) {
        if std::fs::remove_dir(dir).is_err() {
            return;
        }
        let Some(up) = dir.parent() else { return };
        dir = up;
    }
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
            moved: Mutex::new(Vec::new()),
            detected: Mutex::new(None),
            check: Mutex::new(Check::default()),
            hidden: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            job: Mutex::new(WorkStatus::default()),
            stop: AtomicBool::new(false),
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

    /// Marks the one job as started. `Err` while a job runs.
    fn begin(self: &Arc<Self>, what: &str, total: usize) -> Result<Running, DupError> {
        let mut job = lock(&self.job);
        if job.running {
            return Err(refuse(format!(
                "\"{}\" is still running: wait for it, or stop it",
                job.what
            )));
        }
        *job = WorkStatus {
            running: true,
            what: what.to_owned(),
            total: count(total),
            stoppable: true,
            ..WorkStatus::default()
        };
        self.stop.store(false, Ordering::SeqCst);
        lock(&self.moved).clear();
        Ok(Running(self.clone()))
    }

    /// Before each file of the job: says which file it is on, unless it was asked to stop.
    fn stop_asked(&self, path: &str) -> bool {
        if self.stop.load(Ordering::SeqCst) {
            return true;
        }
        path.clone_into(&mut lock(&self.job).current);
        false
    }

    fn stepped(&self, path: &str, r: Result<(), String>) {
        let mut job = lock(&self.job);
        job.done += 1;
        match r {
            Ok(()) => {
                job.moved += 1;
                let mut moved = lock(&self.moved);
                if moved.len() < MAX_ITEMS {
                    moved.push(path.to_owned());
                }
            }
            Err(why) => {
                job.errors += 1;
                job.failed.push(format!("{path}: {why}"));
            }
        }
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

    /// The end of the job: the library follows, then the status says what happened.
    async fn finish(&self, code: &'static str, did: &str) {
        self.apply_hidden();
        self.bell.ring();
        let moved = {
            let mut job = lock(&self.job);
            job.current.clear();
            job.stoppable = false;
            job.moved
        };
        let rescan = if moved > 0 {
            "Updating the library".clone_into(&mut lock(&self.job).what);
            self.rescan().await
        } else {
            None
        };
        let (summary, total, failed) = {
            let mut job = lock(&self.job);
            if let Some(why) = rescan {
                job.failed.push(why);
            }
            let files = if moved == 1 { "file" } else { "files" };
            let mut summary = format!("{did} {} {files}", grouped(moved));
            if job.done < job.total {
                summary.push_str(&format!(
                    ", stopped before the other {}",
                    grouped(job.total - job.done)
                ));
            }
            if job.errors > 0 {
                summary.push_str(&format!(", {} failed", grouped(job.errors)));
            }
            job.summary.clone_from(&summary);
            job.stopping = false;
            (summary, job.total, job.failed.clone())
        };
        if total > 0 {
            let first = lock(&self.moved).clone();
            self.log(code, &summary, first, moved as usize, &failed)
                .await;
        }
        lock(&self.job).running = false;
        self.bell.ring();
    }

    /// The set-aside or put-back that runs, or what the last one came to.
    pub fn job(&self) -> WorkStatus {
        lock(&self.job).clone()
    }

    /// Asks the running job to stop after the file it is on.
    pub fn stop(&self) {
        let mut job = lock(&self.job);
        if job.running && job.stoppable {
            job.stopping = true;
            self.stop.store(true, Ordering::SeqCst);
        }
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

    /// Starts moving exact copies into [`ASIDE_DIR`]; every path must be a spare copy now. No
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
        self.room_for(paths.len())?;
        let running = self.begin("Setting aside", paths.len())?;
        let started = lock(&self.job).clone();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.writing.lock().await;
            let it = me.clone();
            let moves = tokio::task::spawn_blocking(move || {
                if let Err(full) = it.room_for(paths.len()) {
                    lock(&it.job).failed.push(full.0);
                    return;
                }
                let spare = it.spare();
                let mut saved = Saved::new(&it.store);
                for p in &paths {
                    if it.stop_asked(p) {
                        break;
                    }
                    let r = if spare.contains(p) {
                        let bytes = audio::stamp(&it.root.join(p)).map_or(0, |s| s.1);
                        it.move_one(p, it.entry(p, bytes), &mut saved)
                    } else {
                        Err("no longer an exact copy of one that is kept".to_owned())
                    };
                    it.stepped(p, r);
                }
            });
            if moves.await.is_err() {
                lock(&me.job)
                    .failed
                    .push("the move was interrupted".to_owned());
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
        let me = self.clone();
        let (mut done, moved) = tokio::task::spawn_blocking(move || {
            me.room_for(paths.len())?;
            let mut done = DupDone::default();
            let mut moved = Vec::new();
            let mut saved = Saved::new(&me.store);
            for p in &paths {
                let bytes = audio::stamp(&me.root.join(p)).map_or(0, |s| s.1);
                let entry = index.track(p).map(|(album, track)| Entry {
                    since_ms: now_ms(),
                    title: track.title.clone(),
                    artist: detect::effective_artist(album, track),
                    album: album.title.clone(),
                    bytes,
                });
                match me.move_one(p, entry, &mut saved) {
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

    /// `Err` when the set-aside list cannot take `more` entries: asked before the first move,
    /// so that no file is moved and then left unlisted.
    fn room_for(&self, more: usize) -> Result<(), DupError> {
        if self.store.room(List::Aside) < more {
            return Err(refuse(
                "too many copies are set aside: empty the list first",
            ));
        }
        Ok(())
    }

    /// Moves one file into [`ASIDE_DIR`], then lists it as set aside: at once in memory, in
    /// `duplicates.json` when `saved` says so. Never overwrites. Every set-aside goes through
    /// here.
    fn move_one(
        &self,
        path: &str,
        entry: Option<Entry>,
        saved: &mut Saved<'_>,
    ) -> Result<(), String> {
        let from = self.root.join(path);
        let to = self.root.join(ASIDE_DIR).join(path);
        if to.exists() {
            return Err("a copy of the same name is already set aside".to_owned());
        }
        to.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::rename(&from, &to))
            .map_err(files::words)?;
        self.store.remove_unsaved(List::Flagged, &[path.to_owned()]);
        let listed = match entry {
            Some(e) => self
                .store
                .add_unsaved(List::Aside, vec![(path.to_owned(), e)])
                .map(|_| ())
                .map_err(|why| format!("moved, but not listed: {why}")),
            None => Ok(()),
        };
        saved.changed();
        listed
    }

    /// Starts moving copies set aside back to where they were. Answers with the job as
    /// started.
    pub async fn put_back(self: &Arc<Self>, paths: Vec<String>) -> Result<WorkStatus, DupError> {
        self.check_request(&paths)?;
        let running = self.begin("Putting back", paths.len())?;
        let started = lock(&self.job).clone();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.writing.lock().await;
            let it = me.clone();
            let moves = tokio::task::spawn_blocking(move || {
                let listed = it.store.all(List::Aside);
                let aside = it.root.join(ASIDE_DIR);
                let mut saved = Saved::new(&it.store);
                for p in &paths {
                    if it.stop_asked(p) {
                        break;
                    }
                    let from = aside.join(p);
                    let to = it.root.join(p);
                    let r = if !listed.contains_key(p) {
                        Err("not listed as set aside".to_owned())
                    } else if to.exists() {
                        Err("a file is there again: move it away first".to_owned())
                    } else {
                        to.parent()
                            .map_or(Ok(()), std::fs::create_dir_all)
                            .and_then(|()| std::fs::rename(&from, &to))
                            .map_err(files::words)
                    };
                    if r.is_ok() {
                        if let Some(dir) = from.parent() {
                            prune(dir, &aside);
                        }
                        it.store
                            .remove_unsaved(List::Aside, std::slice::from_ref(p));
                        saved.changed();
                    }
                    it.stepped(p, r);
                }
            });
            if moves.await.is_err() {
                lock(&me.job)
                    .failed
                    .push("the move was interrupted".to_owned());
            }
            me.finish("duplicates.put_back", "Put back").await;
        });
        Ok(started)
    }

    /// Deletes the copies set aside, for good. Only files listed as set aside, inside
    /// [`ASIDE_DIR`], are deleted.
    pub async fn empty(self: &Arc<Self>) -> Result<DupDone, DupError> {
        self.writable().map_err(refuse)?;
        let _w = self.writing.lock().await;
        let me = self.clone();
        let (done, gone) = tokio::task::spawn_blocking(move || {
            let aside = me.root.join(ASIDE_DIR);
            let mut done = DupDone::default();
            let mut gone = Vec::new();
            for p in me.store.all(List::Aside).into_keys().filter(|p| plain(p)) {
                let file = aside.join(&p);
                match std::fs::remove_file(&file) {
                    Ok(()) => done.done += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        done.failed.push(format!("{p}: {}", files::words(e)));
                        continue;
                    }
                }
                if let Some(dir) = file.parent() {
                    prune(dir, &aside);
                }
                gone.push(p);
            }
            me.store.remove(List::Aside, &gone);
            let _ = std::fs::remove_dir(&aside);
            (done, gone)
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))?;
        if !gone.is_empty() || !done.failed.is_empty() {
            let n = done.done as usize;
            let message = format!("Deleted {n} set-aside {} for good", copies(n));
            let total = gone.len();
            self.log("duplicates.empty", &message, gone, total, &done.failed)
                .await;
        }
        Ok(done)
    }

    pub fn list(&self, which: List) -> DupList {
        let mut items: Vec<DupItem> = self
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
            .collect();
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
        let d = Duplicates::new(Config {
            library: None,
            music_root: dir.join("music"),
            state_dir: Some(dir.join("state")),
            mpd: None,
            activity: None,
        });
        (d, dir)
    }

    fn set_aside_by_hand(d: &Duplicates, path: &str, with_file: bool) {
        let file = d.root.join(ASIDE_DIR).join(path);
        if with_file {
            std::fs::create_dir_all(file.parent().expect("a parent")).expect("a folder");
            std::fs::write(&file, b"audio").expect("a file");
        }
        let entry = Entry {
            since_ms: 1,
            title: path.to_owned(),
            artist: String::new(),
            album: String::new(),
            bytes: 5,
        };
        d.store
            .add(List::Aside, vec![(path.to_owned(), entry)])
            .expect("room");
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
        std::fs::create_dir_all(&d.root).expect("a music folder");
        set_aside_by_hand(&d, "A/1.flac", true);
        set_aside_by_hand(&d, "A/2.flac", true);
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
        assert_eq!(d.store.all(List::Aside).len(), 2, "still listed");
        assert!(d.root.join(ASIDE_DIR).join("A/1.flac").exists());

        d.put_back(paths).await.expect("starts again");
        let job = finished(&d).await;
        assert_eq!((job.summary.as_str(), job.moved), ("Put back 2 files", 2));
        assert!(d.root.join("A/1.flac").exists() && d.root.join("A/2.flac").exists());
        assert!(d.store.all(List::Aside).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_that_fails_is_reported_and_the_others_still_move() {
        let (d, dir) = rig("fail");
        std::fs::create_dir_all(&d.root).expect("a music folder");
        set_aside_by_hand(&d, "A/gone.flac", false);
        set_aside_by_hand(&d, "A/there.flac", true);
        d.put_back(vec![
            "A/gone.flac".into(),
            "A/there.flac".into(),
            "A/never-listed.flac".into(),
        ])
        .await
        .expect("starts");
        let job = finished(&d).await;
        assert_eq!(job.summary, "Put back 1 file, 2 failed");
        assert_eq!((job.done, job.moved, job.errors), (3, 1, 2));
        assert!(job.failed[0].starts_with("A/gone.flac: "), "{job:?}");
        assert!(d.root.join("A/there.flac").exists());
        assert_eq!(
            d.store.all(List::Aside).into_keys().collect::<Vec<_>>(),
            ["A/gone.flac"],
            "what did not move stays listed"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_file_is_listed_as_soon_as_it_is_moved_and_never_past_the_room_left() {
        let (d, dir) = rig("one");
        std::fs::create_dir_all(d.root.join("A")).expect("a folder");
        std::fs::write(d.root.join("A/1.flac"), b"audio").expect("a file");
        let entry = Entry {
            since_ms: 1,
            title: "One".into(),
            artist: String::new(),
            album: String::new(),
            bytes: 5,
        };
        let state = dir.join("state");
        let mut saved = Saved::new(&d.store);
        d.move_one("A/1.flac", Some(entry.clone()), &mut saved)
            .expect("moves");
        assert!(d.store.all(List::Aside).contains_key("A/1.flac"));
        assert!(
            Store::open(Some(&state)).all(List::Aside).is_empty(),
            "the file is written once a second at most"
        );
        std::fs::write(d.root.join("A/1.flac"), b"again").expect("a file");
        assert!(
            d.move_one("A/1.flac", Some(entry), &mut saved).is_err(),
            "never over a copy already set aside"
        );
        assert!(d.root.join("A/1.flac").exists());
        drop(saved);
        assert!(
            Store::open(Some(&state))
                .all(List::Aside)
                .contains_key("A/1.flac"),
            "and whenever the moving ends"
        );
        assert!(d.room_for(store::MAX_ENTRIES - 1).is_ok());
        assert!(
            d.room_for(store::MAX_ENTRIES).is_err(),
            "asked before any move"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_job_that_is_dropped_no_longer_runs() {
        let (d, _dir) = rig("drop");
        let running = d.begin("Setting aside", 3).expect("starts");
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
