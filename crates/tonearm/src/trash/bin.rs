//! The trash folder and its list: what is in [`TRASH_DIR`], and the one way files move in
//! and out (docs/ARCHITECTURE.md, "Trash").

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tonearm_proto::Rating;
use tonearm_proto::duplicates::DupItem;
use tonearm_proto::ratings::{TrashGhost, TrashItem, TrashKind, TrashList};
use tonearm_proto::tidy::{WorkStatus, grouped};

use crate::engine::activity::MAX_ITEMS;
use crate::library::model::parent;
use crate::tidy::files;

pub const TRASH_DIR: &str = ".tonearm-trash";
pub const FILE_NAME: &str = "trash.json";
/// Entries the list holds at most: a move that would pass it is refused before it starts.
pub const MAX_ENTRIES: usize = 100_000;
/// Files counted in one unlisted folder at most, and folders deep.
const GHOST_FILES: usize = 100_000;
const GHOST_DEPTH: usize = 32;
const VERSION: u32 = 2;

/// What an entry holds: an album, all or nothing, or one song.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum Kind {
    #[default]
    Album,
    Song,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    pub id: u64,
    #[serde(default)]
    pub kind: Kind,
    /// Which page sent a song: "duplicates" or "requests".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    pub since_ms: u64,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    pub files: u32,
    pub bytes: u64,
    /// What was moved, relative to the music root.
    pub units: Vec<String>,
    /// The Lidarr album that was unmonitored.
    #[serde(default)]
    pub lidarr: Option<i64>,
    /// The album's rating before it was removed.
    #[serde(default)]
    pub rating: Option<Rating>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Store {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub next: u64,
    #[serde(default)]
    pub entries: Vec<Entry>,
}

/// A song moved in on its own, as [`Bin::move_song`] takes it.
pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub bytes: u64,
    pub since_ms: u64,
    pub from: &'static str,
}

/// What an album removal moves, as [`Bin::move_album`] takes it.
pub(super) struct Album<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub files: u32,
    pub bytes: u64,
    pub units: Vec<String>,
    pub lidarr: Option<i64>,
    pub rating: Option<Rating>,
}

pub struct Bin {
    root: PathBuf,
    path: Option<PathBuf>,
    store: Mutex<Store>,
    /// One change at a time. Callers that also hold another lock take that one first.
    pub writing: tokio::sync::Mutex<()>,
    /// The one job (moving songs in or out) and what the last one came to.
    job: Mutex<WorkStatus>,
    /// What the last job was started as: its `what` becomes "Updating the library" at the end.
    began: Mutex<String>,
    /// The first files the running job has moved, for its Activity entry.
    moved: Mutex<Vec<String>>,
    stop: AtomicBool,
    /// Files the one-time move left in the old set-aside folder (trash::migrate).
    left_behind: AtomicUsize,
}

/// Held by a job's task: when it ends, however it ends, the job no longer runs.
pub struct Running(Arc<Bin>);

/// What a job came to: its summary, and for its Activity entry what it moved and what failed.
pub struct Ended {
    pub summary: String,
    pub total: u32,
    pub moved: usize,
    /// The first files moved.
    pub items: Vec<String>,
    pub failed: Vec<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut job = self.0.job_lock();
        if job.running {
            job.running = false;
            job.stopping = false;
            job.current.clear();
            "Interrupted".clone_into(&mut job.summary);
        }
    }
}

/// Paces the saving of the list while songs move one by one: the list changes in memory with
/// each song, and the file is written at most once a second or every [`Saved::EVERY`] songs,
/// and when this is dropped (the end, a stop, a panic). `also` is saved with it.
pub struct Saved<'a> {
    bin: &'a Bin,
    also: Option<&'a (dyn Fn() + Sync)>,
    pending: u32,
    since: std::time::Instant,
}

impl<'a> Saved<'a> {
    const EVERY: u32 = 500;
    const AT_MOST: std::time::Duration = std::time::Duration::from_secs(1);

    pub fn new(bin: &'a Bin, also: Option<&'a (dyn Fn() + Sync)>) -> Self {
        Self {
            bin,
            also,
            pending: 0,
            since: std::time::Instant::now(),
        }
    }

    pub fn changed(&mut self) {
        self.pending += 1;
        if self.pending >= Self::EVERY || self.since.elapsed() >= Self::AT_MOST {
            self.write();
        }
    }

    fn write(&mut self) {
        self.bin.flush();
        if let Some(also) = self.also {
            also();
        }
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

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

pub(super) fn in_trash(id: u64, rel: &str) -> String {
    format!("{TRASH_DIR}/{id}/{rel}")
}

#[derive(Serialize)]
struct Saving<'a> {
    version: u32,
    next: u64,
    entries: &'a [Entry],
}

/// Moves each unit to `to(unit)`. On a failure what was moved goes back.
fn move_all(
    root: &Path,
    units: &[String],
    from: impl Fn(&str) -> String,
    to: impl Fn(&str) -> String,
) -> Result<(), String> {
    for (i, unit) in units.iter().enumerate() {
        if let Err(why) = files::rename(root, &from(unit), &to(unit)) {
            for done in &units[..i] {
                if let Err(e) = files::rename(root, &to(done), &from(done)) {
                    tracing::warn!(path = %done, error = %e, "cannot move back");
                }
            }
            return Err(why);
        }
    }
    Ok(())
}

/// The trash folder, with a `.mpdignore` so MPD does not list what is in it.
fn prepare(root: &Path) -> Result<(), String> {
    let dir = root.join(TRASH_DIR);
    match std::fs::create_dir(&dir) {
        Ok(()) => {
            if let Ok(like) = std::fs::metadata(root) {
                files::same_owner(&like, &dir);
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(files::words(e)),
    }
    if !std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        return Err(format!("{TRASH_DIR} is not a folder"));
    }
    let ignore = dir.join(".mpdignore");
    if !ignore.exists() {
        std::fs::write(ignore, "*\n").map_err(files::words)?;
    }
    Ok(())
}

/// A song whose file is back at its place and not in the trash: a restore that was cut short
/// before the list was saved.
fn song_is_back(root: &Path, e: &Entry) -> bool {
    let Some(path) = e.units.first() else {
        return false;
    };
    e.kind == Kind::Song
        && root.is_dir()
        && std::fs::symlink_metadata(root.join(path)).is_ok()
        && std::fs::symlink_metadata(root.join(in_trash(e.id, path))).is_err()
}

/// The files under `dir`, relative to it with `/`, at most `max`.
fn files_in(dir: &Path, rel: &str, depth: usize, max: usize, out: &mut Vec<(String, u64)>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if out.len() >= max {
            return;
        }
        let Ok(kind) = e.file_type() else { continue };
        let Some(name) = e.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if kind.is_dir() {
            if depth < GHOST_DEPTH {
                files_in(&e.path(), &path, depth + 1, max, out);
            }
        } else {
            let bytes = e.metadata().map_or(0, |m| m.len());
            out.push((path, bytes));
        }
    }
}

/// One name directly in the trash folder: no separators, not `.`, `..` or `.mpdignore`.
fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name != ".mpdignore"
        && !name.contains('/')
        && !name.contains('\\')
        && !name.contains('\0')
}

/// Removes `dir` and the folders in it that hold nothing.
fn remove_empty(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty(&e.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

impl Bin {
    pub fn open(music_root: PathBuf, state_dir: Option<&Path>) -> Arc<Self> {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let mut store: Store = path
            .as_deref()
            .map(crate::secrets::load_json)
            .unwrap_or_default();
        store.entries.retain(|e| !song_is_back(&music_root, e));
        Arc::new(Self {
            root: music_root,
            path,
            store: Mutex::new(store),
            writing: tokio::sync::Mutex::new(()),
            job: Mutex::new(WorkStatus::default()),
            began: Mutex::new(String::new()),
            moved: Mutex::new(Vec::new()),
            stop: AtomicBool::new(false),
            left_behind: AtomicUsize::new(0),
        })
    }

    fn job_lock(&self) -> std::sync::MutexGuard<'_, WorkStatus> {
        self.job.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Marks the one job as started. `Err` while a job runs.
    pub fn begin(self: &Arc<Self>, what: &str, total: usize) -> Result<Running, String> {
        let mut job = self.job_lock();
        if job.running {
            return Err(format!(
                "\"{}\" is still running: wait for it, or stop it",
                job.what
            ));
        }
        what.clone_into(&mut self.began.lock().unwrap_or_else(|p| p.into_inner()));
        self.moved.lock().unwrap_or_else(|p| p.into_inner()).clear();
        *job = WorkStatus {
            running: true,
            what: what.to_owned(),
            total: count(total),
            stoppable: true,
            ..WorkStatus::default()
        };
        self.stop.store(false, Ordering::SeqCst);
        Ok(Running(self.clone()))
    }

    /// The running job cannot be stopped.
    pub fn unstoppable(&self) {
        self.job_lock().stoppable = false;
    }

    pub fn set_left_behind(&self, n: usize) {
        self.left_behind.store(n, Ordering::SeqCst);
    }

    /// Files the one-time move could not bring into the trash yet.
    pub fn left_behind(&self) -> usize {
        self.left_behind.load(Ordering::SeqCst)
    }

    /// Before each file of the job: says which file it is on, unless it was asked to stop.
    pub fn stop_asked(&self, path: &str) -> bool {
        if self.stop.load(Ordering::SeqCst) {
            return true;
        }
        path.clone_into(&mut self.job_lock().current);
        false
    }

    pub fn stepped(&self, path: &str, r: Result<(), String>) {
        let mut job = self.job_lock();
        job.done += 1;
        match r {
            Ok(()) => {
                job.moved += 1;
                let mut moved = self.moved.lock().unwrap_or_else(|p| p.into_inner());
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

    /// Notes a failure that is not about one file.
    pub fn failed(&self, why: String) {
        self.job_lock().failed.push(why);
    }

    /// The files are done: returns how many moved; the caller then updates the library.
    pub fn wind_down(&self) -> u32 {
        let mut job = self.job_lock();
        job.current.clear();
        job.stoppable = false;
        if job.moved > 0 {
            "Updating the library".clone_into(&mut job.what);
        }
        job.moved
    }

    /// The end of the job: the status says what happened.
    pub fn summarize(&self, did: &str, rescan: Option<String>) {
        self.summarize_as(did, ("file", "files"), rescan);
    }

    pub fn summarize_as(&self, did: &str, noun: (&str, &str), rescan: Option<String>) {
        self.ending(did, noun, rescan);
        self.end();
    }

    /// The summary of the job, written while it still runs, for a caller that logs it first;
    /// [`Self::end`] then stops it.
    pub fn ending(&self, did: &str, noun: (&str, &str), rescan: Option<String>) -> Ended {
        let mut job = self.job_lock();
        if let Some(why) = rescan {
            job.failed.push(why);
        }
        let files = if job.moved == 1 { noun.0 } else { noun.1 };
        let mut summary = format!("{did} {} {files}", grouped(job.moved));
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
        Ended {
            summary,
            total: job.total,
            moved: job.moved as usize,
            failed: job.failed.clone(),
            items: self.moved.lock().unwrap_or_else(|p| p.into_inner()).clone(),
        }
    }

    /// The job no longer runs.
    pub fn end(&self) {
        self.job_lock().running = false;
    }

    /// The job that runs, or what the last one came to.
    pub fn job(&self) -> WorkStatus {
        self.job_lock().clone()
    }

    /// The job that runs, whichever page started it (it holds the lock), or what the last one
    /// came to when it was started as one of `mine`: each page tells only its own ends.
    pub fn job_of(&self, mine: &[&str]) -> WorkStatus {
        let job = self.job();
        let began = self.began.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if job.running || mine.contains(&began.as_str()) {
            job
        } else {
            WorkStatus::default()
        }
    }

    /// The lock for one change that is not a job: waits for another short change, but
    /// answers `Err` as soon as a job runs, so it never waits behind a long one.
    pub async fn single(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        loop {
            self.idle()?;
            if let Ok(held) = self.writing.try_lock() {
                return Ok(held);
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    }

    /// `Err` while a job runs: a single change does not wait behind it.
    pub fn idle(&self) -> Result<(), String> {
        let job = self.job_lock();
        if job.running {
            return Err(format!(
                "\"{}\" is still running: wait for it, or stop it",
                job.what
            ));
        }
        Ok(())
    }

    /// Asks the running job to stop after the file it is on.
    pub fn stop(&self) {
        let mut job = self.job_lock();
        if job.running && job.stoppable {
            job.stopping = true;
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    /// `Err` when the list cannot take `more` entries: asked before the first move, so that
    /// no file is moved and then left unlisted. Nothing listed is ever dropped to make room.
    pub fn room_for(&self, more: usize) -> Result<(), String> {
        if self.lock().entries.len() + more > MAX_ENTRIES {
            return Err("the trash is full: empty it first".to_owned());
        }
        Ok(())
    }

    /// The next id whose folder is not in the trash yet.
    fn alloc_id(&self, store: &mut Store) -> u64 {
        loop {
            store.next += 1;
            if !self
                .root
                .join(TRASH_DIR)
                .join(store.next.to_string())
                .exists()
            {
                return store.next;
            }
        }
    }

    fn flush(&self) {
        let store = self.lock();
        if let Err(e) = self.save(&store) {
            tracing::warn!(error = %e, "cannot save the trash list");
        }
    }

    /// Moves one song in, then lists it: at once in memory, in the file when `saved` says so.
    /// Never overwrites. Every song that goes to the trash goes through here.
    pub fn move_song(&self, path: &str, song: Song, saved: &mut Saved<'_>) -> Result<(), String> {
        self.move_song_at(path, path, song, saved)
    }

    /// Moves the file at `source` in, listed as the song that was at `path`.
    pub fn move_song_at(
        &self,
        source: &str,
        path: &str,
        song: Song,
        saved: &mut Saved<'_>,
    ) -> Result<(), String> {
        prepare(&self.root)?;
        self.room_for(1)?;
        let id = self.alloc_id(&mut self.lock());
        files::rename(&self.root, source, &in_trash(id, path))?;
        self.lock().entries.push(Entry {
            id,
            kind: Kind::Song,
            from: song.from.to_owned(),
            since_ms: song.since_ms,
            title: song.title,
            artist: song.artist,
            album: song.album,
            files: 1,
            bytes: song.bytes,
            units: vec![path.to_owned()],
            lidarr: None,
            rating: None,
        });
        saved.changed();
        Ok(())
    }

    /// The songs these pages sent, as Duplicates lists them.
    pub fn songs(&self, from: &[&str]) -> Vec<DupItem> {
        self.lock()
            .entries
            .iter()
            .filter(|e| e.kind == Kind::Song && from.contains(&e.from.as_str()))
            .filter_map(|e| {
                Some(DupItem {
                    path: e.units.first()?.clone(),
                    title: e.title.clone(),
                    artist: e.artist.clone(),
                    album: e.album.clone(),
                    bytes: e.bytes,
                    since_ms: e.since_ms,
                })
            })
            .collect()
    }

    /// The newest song entry for `path` that one of these pages sent.
    pub fn song_id(&self, path: &str, from: &[&str]) -> Option<u64> {
        self.lock()
            .entries
            .iter()
            .rev()
            .find(|e| {
                e.kind == Kind::Song
                    && from.contains(&e.from.as_str())
                    && e.units.first().is_some_and(|u| u == path)
            })
            .map(|e| e.id)
    }

    /// Puts one song back where it was, then drops it from the list. Refused, and still
    /// listed, when something is at its path now.
    pub fn restore_song(&self, id: u64, saved: &mut Saved<'_>) -> Result<(), String> {
        let path = self
            .entry(id)
            .filter(|e| e.kind == Kind::Song)
            .and_then(|e| e.units.first().cloned())
            .ok_or("not in the trash any more")?;
        if std::fs::symlink_metadata(self.root.join(&path)).is_ok() {
            return Err("a file is there again: move it away first".to_owned());
        }
        files::rename(&self.root, &in_trash(id, &path), &path)?;
        remove_empty(&self.root.join(TRASH_DIR).join(id.to_string()));
        self.lock().entries.retain(|e| e.id != id);
        saved.changed();
        Ok(())
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, store: &Store) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(&Saving {
            version: VERSION,
            next: store.next,
            entries: &store.entries,
        })
        .map_err(|e| e.to_string())?;
        crate::secrets::write_private(path, &json).map_err(|e| format!("cannot save: {e}"))
    }

    /// What is listed, newest first. [`Self::overview`] adds what is not.
    pub fn list(&self) -> TrashList {
        let items: Vec<TrashItem> = self
            .lock()
            .entries
            .iter()
            .rev()
            .map(|e| TrashItem {
                id: e.id,
                title: e.title.clone(),
                artist: e.artist.clone(),
                files: e.files,
                bytes: e.bytes,
                since_ms: e.since_ms,
                kind: match e.kind {
                    Kind::Album => TrashKind::Album,
                    Kind::Song => TrashKind::Song,
                },
                album: e.album.clone(),
                path: if e.kind == Kind::Song {
                    e.units.first().cloned().unwrap_or_default()
                } else {
                    String::new()
                },
            })
            .collect();
        TrashList {
            bytes: items.iter().map(|i| i.bytes).sum(),
            items,
            ..TrashList::default()
        }
    }

    /// The list, the unlisted items, the job and whether anything can change. Reads the
    /// disk: call it off the async threads.
    pub fn overview(&self) -> TrashList {
        let mut list = self.list();
        list.ghosts = self.ghosts();
        list.left_behind = count(self.left_behind());
        list.job = self.job_of(&super::JOBS);
        match files::writable(&self.root) {
            Ok(()) => list.writable = true,
            Err(why) => list.why = why,
        }
        list
    }

    /// What is in the trash folder but not listed.
    pub fn ghosts(&self) -> Vec<TrashGhost> {
        let listed: std::collections::HashSet<String> = self
            .lock()
            .entries
            .iter()
            .map(|e| e.id.to_string())
            .collect();
        let trash = self.root.join(TRASH_DIR);
        if !std::fs::symlink_metadata(&trash).is_ok_and(|m| m.is_dir()) {
            return Vec::new();
        }
        let Ok(entries) = std::fs::read_dir(&trash) else {
            return Vec::new();
        };
        let mut ghosts: Vec<TrashGhost> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_str()?.to_owned();
                if !plain_name(&name) || listed.contains(&name) {
                    return None;
                }
                let kind = e.file_type().ok()?;
                let (files, bytes) = if kind.is_dir() {
                    let mut found = Vec::new();
                    files_in(&e.path(), "", 0, GHOST_FILES, &mut found);
                    (found.len(), found.iter().map(|f| f.1).sum())
                } else {
                    (1, e.metadata().map_or(0, |m| m.len()))
                };
                Some(TrashGhost {
                    restorable: kind.is_dir() && name.parse::<u64>().is_ok(),
                    name,
                    files: count(files),
                    bytes,
                })
            })
            .collect();
        ghosts.sort_by(|a, b| a.name.cmp(&b.name));
        ghosts
    }

    /// The unlisted item `name`, checked: one plain name, not listed, inside the music folder
    /// and not a link.
    fn ghost(&self, name: &str) -> Result<PathBuf, String> {
        if !plain_name(name) {
            return Err(format!("{name:?} is not an item of the trash"));
        }
        if self.lock().entries.iter().any(|e| e.id.to_string() == name) {
            return Err(format!("{name} is listed: restore it from the list"));
        }
        let full = files::inside(&self.root, &format!("{TRASH_DIR}/{name}"))?;
        let meta =
            std::fs::symlink_metadata(&full).map_err(|_| format!("{name}: not there any more"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{name}: a link, left alone"));
        }
        Ok(full)
    }

    /// Puts the files of an unlisted numbered folder back where they were, all or nothing.
    /// Refused when something is at one of their places now.
    pub fn restore_ghost(&self, name: &str) -> Result<usize, String> {
        files::writable(&self.root)?;
        let dir = self.ghost(name)?;
        if name.parse::<u64>().is_err() || !dir.is_dir() {
            return Err(format!("{name}: only a numbered folder can go back"));
        }
        let mut found = Vec::new();
        files_in(&dir, "", 0, GHOST_FILES + 1, &mut found);
        if found.len() > GHOST_FILES {
            return Err(format!(
                "{name}: too many files to put back at once; move them by hand"
            ));
        }
        let units: Vec<String> = found.into_iter().map(|f| f.0).collect();
        if let Some(taken) = units
            .iter()
            .find(|u| std::fs::symlink_metadata(self.root.join(u)).is_ok())
        {
            return Err(format!(
                "{taken}: something is there again. Move it away first."
            ));
        }
        move_all(
            &self.root,
            &units,
            |u| format!("{TRASH_DIR}/{name}/{u}"),
            str::to_owned,
        )?;
        remove_empty(&dir);
        Ok(units.len())
    }

    /// Deletes an unlisted item for good.
    pub fn delete_ghost(&self, name: &str) -> Result<(), String> {
        files::writable(&self.root)?;
        let full = self.ghost(name)?;
        let r = if full.is_dir() {
            std::fs::remove_dir_all(&full)
        } else {
            std::fs::remove_file(&full)
        };
        r.map_err(files::words)
    }

    pub(super) fn entry(&self, id: u64) -> Option<Entry> {
        self.lock().entries.iter().find(|e| e.id == id).cloned()
    }

    /// Moves an album in, all or nothing. The entry is saved before anything moves, so an
    /// interrupted removal can be restored.
    pub(super) fn move_album(&self, album: Album<'_>) -> Result<Entry, String> {
        let root = &self.root;
        prepare(root)?;
        let mut store = self.lock();
        let entry = Entry {
            id: self.alloc_id(&mut store),
            kind: Kind::Album,
            from: String::new(),
            since_ms: crate::lidarr::now_ms(),
            title: album.title.to_owned(),
            artist: album.artist.to_owned(),
            album: String::new(),
            files: album.files,
            bytes: album.bytes,
            units: album.units,
            lidarr: album.lidarr,
            rating: album.rating,
        };
        store.entries.push(entry.clone());
        self.save(&store)?;
        if let Err(why) = move_all(root, &entry.units, str::to_owned, |u| in_trash(entry.id, u)) {
            store.entries.pop();
            self.save(&store)?;
            return Err(why);
        }
        let parents: BTreeSet<String> = entry
            .units
            .iter()
            .map(|u| parent(u).to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        files::prune(root, &parents);
        Ok(entry)
    }

    /// Puts an album back where it was, all or nothing, then drops it from the list.
    pub(super) fn restore_album(&self, id: u64) -> Result<Entry, String> {
        let root = &self.root;
        files::writable(root)?;
        let entry = self
            .entry(id)
            .ok_or("That album is not in the trash any more")?;
        let units: Vec<String> = entry
            .units
            .iter()
            .filter(|u| root.join(in_trash(id, u)).exists())
            .cloned()
            .collect();
        if let Some(taken) = units.iter().find(|u| root.join(u).exists()) {
            return Err(format!(
                "{taken}: something is there again. Move it away first."
            ));
        }
        move_all(root, &units, |u| in_trash(id, u), str::to_owned)?;
        remove_empty(&root.join(TRASH_DIR).join(id.to_string()));
        let mut store = self.lock();
        store.entries.retain(|e| e.id != id);
        self.save(&store)?;
        Ok(entry)
    }

    /// Deletes for good everything listed and the unlisted numbered folders. Returns what
    /// went, how many folders, and the warnings. `stepping`: the running job follows each.
    pub(super) async fn empty(
        &self,
        stepping: bool,
    ) -> Result<(Vec<Entry>, usize, Vec<String>), String> {
        let (gone, mut warnings) = self.empty_where(|_| true, stepping).await?;
        let mut folders = 0;
        for g in self.ghosts().into_iter().filter(|g| g.restorable) {
            if stepping && self.stop_asked(&g.name) {
                break;
            }
            let r = self.delete_ghost(&g.name);
            match &r {
                Ok(()) => folders += 1,
                Err(why) => warnings.push(format!("{}: {why}", g.name)),
            }
            if stepping {
                self.stepped(&g.name, r);
            }
        }
        Ok((gone, folders, warnings))
    }

    /// What [`Self::empty`] deletes: entries and unlisted numbered folders.
    pub fn to_empty(&self) -> usize {
        let listed = self.lock().entries.len();
        listed + self.ghosts().iter().filter(|g| g.restorable).count()
    }

    /// Deletes for good the songs these pages sent. Returns how many went, and the warnings.
    /// Deletes the songs sent from the pages `from`: answers with their paths, then warnings.
    pub async fn empty_songs(&self, from: &[&str]) -> Result<(Vec<String>, Vec<String>), String> {
        let (gone, warnings) = self
            .empty_where(
                |e| e.kind == Kind::Song && from.contains(&e.from.as_str()),
                false,
            )
            .await?;
        let paths = gone
            .into_iter()
            .filter_map(|e| e.units.into_iter().next())
            .collect();
        Ok((paths, warnings))
    }

    async fn empty_where(
        &self,
        pick: impl Fn(&Entry) -> bool,
        stepping: bool,
    ) -> Result<(Vec<Entry>, Vec<String>), String> {
        let root = &self.root;
        files::writable(root)?;
        let trash = root.join(TRASH_DIR);
        if std::fs::symlink_metadata(&trash).is_ok_and(|m| !m.is_dir()) {
            return Err(format!("{TRASH_DIR} is not a folder"));
        }
        let entries: Vec<Entry> = self
            .lock()
            .entries
            .iter()
            .filter(|e| pick(e))
            .cloned()
            .collect();
        let (mut gone, mut warnings) = (Vec::new(), Vec::new());
        for e in entries {
            if stepping && self.stop_asked(&e.title) {
                break;
            }
            let (one, warned) = (gone.len(), warnings.len());
            self.empty_one(&e, &mut gone, &mut warnings).await?;
            if stepping {
                self.stepped(
                    &e.title,
                    if gone.len() > one {
                        Ok(())
                    } else {
                        Err(warnings.get(warned).map_or_else(String::new, |w| {
                            w.strip_prefix(&format!("{}: ", e.title))
                                .unwrap_or(w)
                                .to_owned()
                        }))
                    },
                );
            }
        }
        Ok((gone, warnings))
    }

    async fn empty_one(
        &self,
        e: &Entry,
        gone: &mut Vec<Entry>,
        warnings: &mut Vec<String>,
    ) -> Result<(), String> {
        let root = &self.root;
        {
            let dir = match files::inside(root, &format!("{TRASH_DIR}/{}", e.id)) {
                Ok(d) if !std::fs::symlink_metadata(&d).is_ok_and(|m| !m.is_dir()) => d,
                Ok(_) => {
                    warnings.push(format!("{}: not a folder, left alone", e.title));
                    return Ok(());
                }
                Err(why) => {
                    warnings.push(why);
                    return Ok(());
                }
            };
            let removed = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir))
                .await
                .map_err(|_| "The request was interrupted".to_owned())?;
            match removed {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    warnings.push(format!("{}: {}", e.title, files::words(err)));
                    return Ok(());
                }
            }
            let mut store = self.lock();
            store.entries.retain(|x| x.id != e.id);
            self.save(&store)?;
            gone.push(e.clone());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn music(tag: &str) -> PathBuf {
        let root = std::env::temp_dir().join(format!("tonearm-bin-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        root
    }

    fn album(units: &[&str]) -> Album<'static> {
        Album {
            title: "T",
            artist: "A",
            files: u32::try_from(units.len()).unwrap(),
            bytes: 1,
            units: units.iter().map(|u| (*u).to_owned()).collect(),
            lidarr: None,
            rating: None,
        }
    }

    #[test]
    fn the_trash_tells_the_end_of_its_own_jobs_only() {
        let root = music("own-jobs");
        let bin = Bin::open(root.clone(), None);
        let mine = super::super::JOBS;
        let run = bin.begin("Setting aside", 0).expect("starts");
        assert!(
            bin.job_of(&mine).running,
            "a running job shows: it holds the lock"
        );
        bin.summarize("Set aside", None);
        drop(run);
        assert_eq!(
            bin.job_of(&mine).summary,
            "",
            "another page's end is not told here"
        );
        assert_eq!(bin.job_of(&["Setting aside"]).summary, "Set aside 0 files");
        let run = bin.begin(mine[0], 0).expect("starts");
        bin.wind_down();
        bin.summarize_as("Restored", ("item", "items"), None);
        drop(run);
        assert_eq!(bin.job_of(&mine).summary, "Restored 0 items");
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_job_ends_with_the_files_it_moved_and_what_failed_for_the_log() {
        let root = music("ended");
        let bin = Bin::open(root.clone(), None);
        let run = bin.begin("Setting aside", 3).expect("starts");
        bin.stepped("A/1.flac", Ok(()));
        bin.stepped("A/2.flac", Err("busy".to_owned()));
        bin.stepped("A/3.flac", Ok(()));
        let end = bin.ending("Set aside", ("file", "files"), None);
        assert!(bin.job().running, "still running until it is logged");
        assert_eq!(end.summary, "Set aside 2 files, 1 failed");
        assert_eq!((end.total, end.moved), (3, 2));
        assert_eq!(end.items, ["A/1.flac", "A/3.flac"]);
        assert_eq!(end.failed, ["A/2.flac: busy"]);
        bin.end();
        drop(run);
        assert!(!bin.job().running);
        assert_eq!(
            bin.job().summary,
            "Set aside 2 files, 1 failed",
            "not Interrupted"
        );
        let run = bin.begin("Putting back", 1).expect("starts");
        assert!(
            bin.ending("Put back", ("file", "files"), None)
                .items
                .is_empty(),
            "a new job starts empty"
        );
        drop(run);
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn move_all_puts_back_what_it_moved_when_a_later_unit_fails() {
        let root = music("move-all");
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::write(root.join("d/a.flac"), b"a").unwrap();
        let units = ["d/a.flac".to_owned(), "d/missing.flac".to_owned()];
        let moved = move_all(&root, &units, |u| u.to_owned(), |u| format!("t/{u}"));
        assert!(moved.is_err());
        assert!(root.join("d/a.flac").exists(), "the first file is back");
        assert!(!root.join("t/d/a.flac").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn an_album_goes_in_and_comes_back() {
        let root = music("round-trip");
        std::fs::create_dir_all(root.join("A/T")).unwrap();
        std::fs::write(root.join("A/T/01.flac"), b"1").unwrap();
        let bin = Bin::open(root.clone(), None);
        let e = bin.move_album(album(&["A/T"])).unwrap();
        assert!(root.join(in_trash(e.id, "A/T/01.flac")).exists());
        assert!(
            !root.join("A").exists(),
            "the empty artist folder is pruned"
        );
        assert_eq!(bin.list().items.len(), 1);
        bin.restore_album(e.id).unwrap();
        assert!(root.join("A/T/01.flac").exists());
        assert!(bin.list().items.is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    fn song(title: &str) -> Song {
        Song {
            title: title.to_owned(),
            artist: String::new(),
            album: String::new(),
            bytes: 1,
            since_ms: 1,
            from: "duplicates",
        }
    }

    #[test]
    fn an_old_list_loads_as_albums_and_is_saved_as_version_2() {
        let root = music("v1");
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(
            state.join(FILE_NAME),
            r#"{"next":3,"entries":[{"id":3,"since_ms":1,"title":"T","artist":"A","files":2,"bytes":9,"units":["A/T"]}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join(TRASH_DIR).join("4")).unwrap();
        std::fs::create_dir_all(root.join("S")).unwrap();
        std::fs::write(root.join("S/1.flac"), b"1").unwrap();
        let bin = Bin::open(root.clone(), Some(&state));
        assert_eq!(bin.entry(3).map(|e| e.kind), Some(Kind::Album));
        let mut saved = Saved::new(&bin, None);
        bin.move_song("S/1.flac", song("One"), &mut saved).unwrap();
        drop(saved);
        assert!(
            root.join(TRASH_DIR).join("5/S/1.flac").exists(),
            "an id whose folder is there already is skipped"
        );
        let text = std::fs::read_to_string(state.join(FILE_NAME)).unwrap();
        assert!(text.contains("\"version\": 2"), "{text}");
        assert_eq!(Bin::open(root.clone(), Some(&state)).list().items.len(), 2);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_full_list_refuses_new_moves_and_never_drops_an_entry() {
        let root = music("full");
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let entries: Vec<String> = (1..=MAX_ENTRIES)
            .map(|i| {
                format!(
                    r#"{{"id":{i},"kind":"song","since_ms":1,"title":"t","artist":"a","files":1,"bytes":1,"units":["x/{i}.flac"]}}"#
                )
            })
            .collect();
        std::fs::write(
            state.join(FILE_NAME),
            format!(
                r#"{{"next":{MAX_ENTRIES},"entries":[{}]}}"#,
                entries.join(",")
            ),
        )
        .unwrap();
        std::fs::create_dir_all(root.join("S")).unwrap();
        std::fs::write(root.join("S/1.flac"), b"1").unwrap();
        let bin = Bin::open(root.clone(), Some(&state));
        assert_eq!(bin.list().items.len(), MAX_ENTRIES);
        assert!(bin.room_for(1).is_err());
        let mut saved = Saved::new(&bin, None);
        assert!(bin.move_song("S/1.flac", song("One"), &mut saved).is_err());
        assert!(root.join("S/1.flac").exists(), "nothing moved");
        bin.flush();
        assert_eq!(
            Bin::open(root.clone(), Some(&state)).list().items.len(),
            MAX_ENTRIES,
            "and nothing was dropped"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    fn write(root: &Path, rel: &str, body: &[u8]) {
        let f = root.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }

    #[test]
    fn unlisted_items_are_ghosts_a_numbered_folder_goes_back_and_any_can_be_deleted() {
        let root = music("ghosts");
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        let bin = Bin::open(root.clone(), Some(&state));
        write(&root, "S/1.flac", b"1");
        let mut saved = Saved::new(&bin, None);
        bin.move_song("S/1.flac", song("One"), &mut saved).unwrap();
        drop(saved);
        write(&root, &format!("{TRASH_DIR}/9/X/a.flac"), b"aa");
        write(&root, &format!("{TRASH_DIR}/notes.txt"), b"n");
        let ghosts = bin.ghosts();
        let names: Vec<(&str, bool, u32, u64)> = ghosts
            .iter()
            .map(|g| (g.name.as_str(), g.restorable, g.files, g.bytes))
            .collect();
        assert_eq!(
            names,
            [("9", true, 1, 2), ("notes.txt", false, 1, 1)],
            "not .mpdignore, not 1"
        );
        assert_eq!(bin.to_empty(), 2, "the entry and the numbered folder");

        write(&root, "X/a.flac", b"new");
        let taken = bin.restore_ghost("9").unwrap_err();
        assert!(taken.starts_with("X/a.flac: "), "{taken}");
        assert_eq!(std::fs::read(root.join("X/a.flac")).unwrap(), b"new");
        assert!(root.join(TRASH_DIR).join("9/X/a.flac").exists(), "kept");
        std::fs::remove_file(root.join("X/a.flac")).unwrap();
        assert_eq!(bin.restore_ghost("9"), Ok(1));
        assert_eq!(std::fs::read(root.join("X/a.flac")).unwrap(), b"aa");
        assert!(!root.join(TRASH_DIR).join("9").exists());

        assert!(
            bin.restore_ghost("notes.txt").is_err(),
            "only numbered folders go back"
        );
        for bad in ["", ".", "..", ".mpdignore", "a/b", "../S", "1"] {
            assert!(bin.delete_ghost(bad).is_err(), "{bad:?}");
        }
        assert!(root.join(TRASH_DIR).join(".mpdignore").exists());
        assert!(
            root.join(TRASH_DIR).join("1/S/1.flac").exists(),
            "a listed entry stays"
        );
        bin.delete_ghost("notes.txt").unwrap();
        assert!(bin.ghosts().is_empty());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_ghost_that_is_a_link_is_left_alone() {
        let root = music("ghostlink");
        let outside = music("ghostlink-outside");
        write(&outside, "keep.flac", b"k");
        write(&root, &format!("{TRASH_DIR}/.mpdignore"), b"*\n");
        std::os::unix::fs::symlink(&outside, root.join(TRASH_DIR).join("5")).unwrap();
        let bin = Bin::open(root.clone(), None);
        assert!(bin.delete_ghost("5").is_err());
        assert!(bin.restore_ghost("5").is_err());
        assert!(outside.join("keep.flac").exists());
        let _ = std::fs::remove_dir_all(&root);
        let _ = std::fs::remove_dir_all(&outside);
    }

    #[test]
    fn a_song_already_back_in_its_place_is_dropped_from_the_list_at_open() {
        let root = music("back");
        let state = root.join("state");
        std::fs::create_dir_all(&state).unwrap();
        write(&root, "S/1.flac", b"1");
        write(&root, "S/2.flac", b"2");
        let bin = Bin::open(root.clone(), Some(&state));
        let mut saved = Saved::new(&bin, None);
        bin.move_song("S/1.flac", song("One"), &mut saved).unwrap();
        bin.move_song("S/2.flac", song("Two"), &mut saved).unwrap();
        drop(saved);
        std::fs::rename(
            root.join(TRASH_DIR).join("1/S/1.flac"),
            root.join("S/1.flac"),
        )
        .unwrap();
        let again = Bin::open(root.clone(), Some(&state));
        let titles: Vec<String> = again.list().items.into_iter().map(|i| i.title).collect();
        assert_eq!(titles, ["Two"]);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn nothing_moves_through_a_folder_that_leaves_the_music_folder() {
        let base = music("f6");
        let root = base.join("music");
        std::fs::create_dir_all(base.join("outside/Album")).unwrap();
        std::fs::create_dir_all(root.join("Real/Album")).unwrap();
        std::fs::write(base.join("outside/Album/01.flac"), b"x").unwrap();
        std::fs::write(root.join("Real/Album/01.flac"), b"y").unwrap();
        std::os::unix::fs::symlink(base.join("outside"), root.join("Linked")).unwrap();
        std::os::unix::fs::symlink(root.join("Real"), root.join("Alias")).unwrap();
        let bin = Bin::open(root.clone(), None);
        let why = bin
            .move_album(album(&["Linked/Album/01.flac"]))
            .unwrap_err();
        assert!(why.contains("leaves the music folder"), "{why}");
        assert!(base.join("outside/Album/01.flac").exists());
        assert!(bin.list().items.is_empty());
        let e = bin.move_album(album(&["Alias/Album/01.flac"])).unwrap();
        std::fs::remove_dir_all(root.join("Real")).unwrap();
        std::fs::create_dir_all(base.join("empty")).unwrap();
        std::os::unix::fs::symlink(base.join("empty"), root.join("Real")).unwrap();
        assert!(
            bin.restore_album(e.id).is_err(),
            "the parent now leaves the music folder"
        );
        assert!(root.join(in_trash(e.id, "Alias/Album/01.flac")).exists());
        assert_eq!(bin.list().items.len(), 1);
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn a_trash_folder_that_is_a_link_is_refused() {
        let base = music("f6-trash");
        let root = base.join("music");
        std::fs::create_dir_all(root.join("A/T")).unwrap();
        std::fs::create_dir_all(base.join("elsewhere")).unwrap();
        std::fs::write(root.join("A/T/01.flac"), b"1").unwrap();
        std::os::unix::fs::symlink(base.join("elsewhere"), root.join(TRASH_DIR)).unwrap();
        let bin = Bin::open(root.clone(), None);
        assert!(bin.move_album(album(&["A/T"])).is_err());
        assert!(root.join("A/T/01.flac").exists());
        let _ = std::fs::remove_dir_all(&base);
    }
}
