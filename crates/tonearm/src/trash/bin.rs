use crate::util::{count, lock};
use std::collections::{BTreeSet, HashSet};
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tonearm_proto::Rating;
use tonearm_proto::ratings::{TrashGhost, TrashItem, TrashKind, TrashList};
use tonearm_proto::tidy::{WorkStatus, grouped};

use super::mover;
use crate::duplicates::audio::Stamp;
use crate::engine::activity::MAX_ITEMS;
use crate::fileerror::FileError;
use crate::fsutil::{
    DEADLINE, Late, must_be_off, off, off_late, real_dir, remove_empty, there, walk,
};
use crate::library::model::parent;
use crate::space::Disk;
use crate::tidy::files;

pub const TRASH_DIR: &str = "_Tonearm_Trash";
pub const OLD_DIR: &str = ".tonearm-trash";
pub const FILE_NAME: &str = "trash.json";
pub const MAX_ENTRIES: usize = 100_000;
const INFO: &str = ".tonearm-info.json";
const IGNORES: [(&str, &str); 2] = [(".mpdignore", "*\n"), (".ignore", "")];
const MAX_INFO: usize = 4 * 1024 * 1024;
const GHOST_FILES: usize = 100_000;
const GHOST_DEPTH: usize = 32;
const VERSION: u32 = 2;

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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub from: String,
    pub since_ms: u64,
    pub title: String,
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    pub files: u32,
    pub bytes: u64,
    pub units: Vec<String>,
    #[serde(default)]
    pub lidarr: Option<i64>,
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

pub struct Song {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub bytes: u64,
    pub since_ms: u64,
    pub from: &'static str,
}

pub(super) struct Album<'a> {
    pub title: &'a str,
    pub artist: &'a str,
    pub files: u32,
    pub bytes: u64,
    pub units: Vec<String>,
    pub lidarr: Option<i64>,
    pub rating: Option<Rating>,
}

pub type Retry = Arc<
    dyn Fn(Vec<String>) -> Pin<Box<dyn Future<Output = Result<WorkStatus, String>> + Send>>
        + Send
        + Sync,
>;

#[derive(Default)]
struct Job {
    status: WorkStatus,
    moved: Vec<String>,
    failed_keys: Vec<String>,
    retry: Option<Retry>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Startup {
    pub renamed: bool,
    pub found: usize,
    pub dropped: usize,
    pub cleared: usize,
    pub shared: bool,
    pub problem: Option<String>,
}

pub struct Bin {
    root: PathBuf,
    path: Option<PathBuf>,
    store: Mutex<Store>,
    pub writing: tokio::sync::Mutex<()>,
    job: Mutex<Job>,
    stop: AtomicBool,
    left_behind: AtomicUsize,
    late: Arc<Late>,
    saving: Mutex<()>,
    old_dir: AtomicBool,
}

pub struct Running(Arc<Bin>);

pub struct Ended {
    pub summary: String,
    pub total: u32,
    pub moved: usize,
    pub items: Vec<String>,
    pub failed: Vec<String>,
}

impl Drop for Running {
    fn drop(&mut self) {
        let mut job = self.0.job_lock();
        if job.status.running {
            job.status.running = false;
            job.status.stopping = false;
            job.status.current.clear();
            "Interrupted".clone_into(&mut job.status.summary);
        }
    }
}

#[cfg(unix)]
fn share(file: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    let Ok(meta) = std::fs::symlink_metadata(file) else {
        return false;
    };
    if !meta.is_file() || meta.permissions().mode() & 0o044 == 0o044 {
        return false;
    }
    std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o644)).is_ok()
}

#[cfg(not(unix))]
fn share(_file: &Path) -> bool {
    false
}

#[derive(Serialize)]
struct Saving<'a> {
    version: u32,
    next: u64,
    entries: &'a [Entry],
}

fn move_all(
    root: &Path,
    units: &[String],
    from: impl Fn(&str) -> String,
    to: impl Fn(&str) -> String,
) -> Result<(), FileError> {
    for (i, unit) in units.iter().enumerate() {
        if let Err(why) = mover::move_path(root, &from(unit), &to(unit), None) {
            for done in &units[..i] {
                if let Err(e) = mover::move_path(root, &to(done), &from(done), None) {
                    tracing::warn!(path = %done, error = %e, "cannot move back");
                }
            }
            return Err(why);
        }
    }
    Ok(())
}

fn files_in(dir: &Path, max: usize) -> Vec<(String, u64)> {
    walk(dir, GHOST_DEPTH)
        .flatten()
        .filter(|(_, kind)| !kind.is_dir())
        .filter_map(|(entry, _)| {
            let path = entry.path();
            let rel = path.strip_prefix(dir).ok()?.to_str()?.to_owned();
            Some((rel, entry.metadata().map_or(0, |m| m.len())))
        })
        .take(max)
        .collect()
}

const NOT_FREED: &str = "The files are deleted, but the disk has hardly more free space than before. \
    A snapshot on the storage, or another link to the same files, still holds them: \
    remove it there to get the space back.";

fn plain_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && IGNORES.iter().all(|i| i.0 != name)
        && !name.contains('/')
        && !name.contains('\0')
}

fn holds_more_than_info(dir: &Path) -> bool {
    files_in(dir, 2).iter().any(|f| f.0 != INFO)
}

fn read_info(dir: &Path, id: u64) -> Option<Entry> {
    let raw = crate::fsutil::read_limited(&dir.join(INFO), MAX_INFO).ok()?;
    let mut entry: Entry = serde_json::from_slice(&raw).ok()?;
    entry.id = id;
    Some(entry)
}

fn write_ignore(path: &Path, body: &str) -> std::io::Result<()> {
    use std::io::Write as _;
    std::fs::File::create(path)
        .and_then(|mut file| {
            file.write_all(body.as_bytes())?;
            file.sync_all()
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(path);
        })
}

fn deleted(done: std::io::Result<()>) -> Result<(), FileError> {
    match done.map_err(FileError::from) {
        Err(FileError::Full) => Err(FileError::Other(
            "the disk is too full even to delete: free some space on the storage itself, for example an old snapshot"
                .to_owned(),
        )),
        other => other,
    }
}

fn write_info(dir: &Path, entry: &Entry) -> std::io::Result<()> {
    use std::io::Write as _;
    let json = serde_json::to_vec_pretty(entry).map_err(std::io::Error::other)?;
    let path = dir.join(INFO);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&path)?;
    file.write_all(&json)
        .and_then(|()| file.sync_all())
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&path);
        })
}

impl Bin {
    pub fn open(music_root: PathBuf, state_dir: Option<&Path>) -> Arc<Self> {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let store: Store = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        Arc::new(Self {
            root: music_root,
            path,
            store: Mutex::new(store),
            writing: tokio::sync::Mutex::new(()),
            job: Mutex::new(Job::default()),
            stop: AtomicBool::new(false),
            left_behind: AtomicUsize::new(0),
            late: Arc::default(),
            saving: Mutex::new(()),
            old_dir: AtomicBool::new(false),
        })
    }

    fn job_lock(&self) -> std::sync::MutexGuard<'_, Job> {
        lock(&self.job)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        lock(&self.store)
    }

    pub(super) fn root(&self) -> &Path {
        &self.root
    }

    pub fn dir(&self) -> &'static str {
        if self.old_dir.load(Ordering::SeqCst) {
            OLD_DIR
        } else {
            TRASH_DIR
        }
    }

    pub fn folder(&self) -> String {
        self.root.join(self.dir()).display().to_string()
    }

    pub(super) fn at(&self, id: u64, rel: &str) -> String {
        format!("{}/{id}/{rel}", self.dir())
    }

    fn entry_dir(&self, id: u64) -> PathBuf {
        self.root.join(self.dir()).join(id.to_string())
    }

    pub async fn off<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
    ) -> Result<T, FileError> {
        self.off_within(DEADLINE, work).await
    }

    pub async fn off_within<T: Send + 'static>(
        &self,
        limit: Duration,
        work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
    ) -> Result<T, FileError> {
        off_late(limit, &self.late, work).await
    }

    pub fn settled(&self) -> Result<(), String> {
        if self.late.count() == 0 {
            Ok(())
        } else {
            Err(
                "the music folder is still finishing the last change: try again in a moment"
                    .to_owned(),
            )
        }
    }

    pub fn begin(self: &Arc<Self>, what: &str, total: usize) -> Result<Running, String> {
        self.settled()?;
        let mut job = self.job_lock();
        if job.status.running {
            return Err(format!(
                "\"{}\" is still running: wait for it, or stop it",
                job.status.what
            ));
        }
        *job = Job {
            status: WorkStatus {
                running: true,
                what: what.to_owned(),
                total: count(total),
                stoppable: true,
                ..WorkStatus::default()
            },
            ..Job::default()
        };
        self.stop.store(false, Ordering::SeqCst);
        Ok(Running(self.clone()))
    }

    pub fn retry_with(&self, retry: Retry) {
        self.job_lock().retry = Some(retry);
    }

    pub fn unstoppable(&self) {
        self.job_lock().status.stoppable = false;
    }

    pub fn set_left_behind(&self, n: usize) {
        self.left_behind.store(n, Ordering::SeqCst);
    }

    pub fn left_behind(&self) -> usize {
        self.left_behind.load(Ordering::SeqCst)
    }

    pub fn stop_asked(&self, label: &str) -> bool {
        if self.stop.load(Ordering::SeqCst) {
            return true;
        }
        label.clone_into(&mut self.job_lock().status.current);
        false
    }

    pub fn stepped(&self, key: &str, label: &str, r: Result<bool, String>) {
        let mut job = self.job_lock();
        job.status.done += 1;
        match r {
            Ok(false) => {}
            Ok(true) => {
                job.status.moved += 1;
                if job.moved.len() < MAX_ITEMS {
                    job.moved.push(label.to_owned());
                }
            }
            Err(why) => {
                job.status.errors += 1;
                job.status.failed.push(format!("{label}: {why}"));
                job.failed_keys.push(key.to_owned());
            }
        }
    }

    pub fn failed(&self, why: String) {
        self.job_lock().status.failed.push(why);
    }

    pub fn wind_down(&self) -> u32 {
        let mut job = self.job_lock();
        job.status.current.clear();
        job.status.stoppable = false;
        if job.status.moved > 0 {
            "Updating the library".clone_into(&mut job.status.what);
        }
        job.status.moved
    }

    pub fn summarize(&self, did: &str, rescan: Option<String>) {
        self.ending(did, rescan);
        self.end();
    }

    pub fn ending(&self, did: &str, rescan: Option<String>) -> Ended {
        let mut job = self.job_lock();
        if let Some(why) = rescan {
            job.status.failed.push(why);
        }
        let s = &mut job.status;
        let mut summary = format!(
            "{} of {} {did}",
            grouped(s.done - s.errors),
            grouped(s.total)
        );
        if s.done < s.total {
            summary.push_str(&format!(
                ", stopped before the other {}",
                grouped(s.total - s.done)
            ));
        }
        if s.errors > 0 {
            summary.push_str(&format!(", {} failed", grouped(s.errors)));
        }
        s.summary.clone_from(&summary);
        s.stopping = false;
        Ended {
            summary,
            total: s.total,
            moved: s.moved as usize,
            failed: s.failed.clone(),
            items: job.moved.clone(),
        }
    }

    pub fn end(&self) {
        self.job_lock().status.running = false;
    }

    pub fn end_as(&self, summary: String) {
        let mut job = self.job_lock();
        if summary.is_empty() && job.status.failed.is_empty() {
            *job = Job::default();
        } else {
            job.status.summary = summary;
            job.status.current.clear();
            job.status.running = false;
        }
    }

    pub fn job(&self) -> WorkStatus {
        self.job_lock().status.clone()
    }

    pub fn can_retry(&self) -> bool {
        let job = self.job_lock();
        !job.status.running && job.retry.is_some() && !job.failed_keys.is_empty()
    }

    pub async fn retry(&self) -> Result<WorkStatus, String> {
        let (retry, keys) = {
            let job = self.job_lock();
            if job.status.running {
                return Err("it is still running".to_owned());
            }
            match &job.retry {
                Some(r) if !job.failed_keys.is_empty() => (r.clone(), job.failed_keys.clone()),
                _ => return Err("nothing to try again".to_owned()),
            }
        };
        retry(keys).await
    }

    pub async fn single(&self) -> Result<tokio::sync::MutexGuard<'_, ()>, String> {
        loop {
            self.idle()?;
            if let Ok(held) = self.writing.try_lock() {
                return Ok(held);
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub fn idle(&self) -> Result<(), String> {
        self.settled()?;
        let job = self.job_lock();
        if job.status.running {
            return Err(format!(
                "\"{}\" is still running: wait for it, or stop it",
                job.status.what
            ));
        }
        Ok(())
    }

    pub fn stop(&self) {
        let mut job = self.job_lock();
        if job.status.running && job.status.stoppable {
            job.status.stopping = true;
            self.stop.store(true, Ordering::SeqCst);
        }
    }

    pub fn room_for(&self, more: usize) -> Result<(), String> {
        if self.lock().entries.len() + more > MAX_ENTRIES {
            return Err("the trash is full: empty it first".to_owned());
        }
        Ok(())
    }

    pub fn writable(&self) -> Result<(), String> {
        files::writable(&self.root).map_err(String::from)
    }

    pub fn no_room(&self) -> String {
        must_be_off();
        if crate::space::disk(&self.root).is_some_and(Disk::is_full) {
            "The disk is full: exact copies cannot move to the trash until some space is free."
                .to_owned()
        } else {
            String::new()
        }
    }

    pub(super) async fn disk(self: &Arc<Self>) -> Option<Disk> {
        let bin = self.clone();
        self.off(move || Ok(crate::space::disk(&bin.root)))
            .await
            .ok()
            .flatten()
    }

    pub(super) async fn space_not_freed(
        self: &Arc<Self>,
        before: Option<Disk>,
        deleted: u64,
        patience: Duration,
    ) -> Option<&'static str> {
        let before = before.filter(|_| deleted > 0)?.free;
        let until = tokio::time::Instant::now() + patience;
        loop {
            let now = self.disk().await?;
            if !now.is_low() || now.free >= before.saturating_add(deleted / 2) {
                return None;
            }
            if tokio::time::Instant::now() >= until {
                return Some(NOT_FREED);
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
    }

    pub fn bytes(&self) -> u64 {
        self.lock().entries.iter().map(|e| e.bytes).sum()
    }

    fn prepare(&self) -> Result<bool, FileError> {
        let dir = self.root.join(self.dir());
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                if let Ok(like) = std::fs::metadata(&self.root) {
                    files::same_owner(&like, &dir);
                }
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        if !real_dir(&dir) {
            return Err(FileError::Other(format!("{} is not a folder", self.dir())));
        }
        let mut repaired = false;
        for (name, body) in IGNORES {
            let file = dir.join(name);
            let found = std::fs::symlink_metadata(&file).ok();
            let cut_short = found.as_ref().is_some_and(|m| m.is_file() && m.len() == 0);
            if found.is_some() && (body.is_empty() || !cut_short) {
                repaired |= share(&file);
            } else {
                write_ignore(&file, body)?;
                share(&file);
                repaired |= cut_short;
            }
        }
        Ok(repaired)
    }

    fn claim(&self) -> Result<u64, FileError> {
        loop {
            let id = {
                let mut store = self.lock();
                store.next += 1;
                store.next
            };
            let dir = self.entry_dir(id);
            match std::fs::create_dir(&dir) {
                Ok(()) => {
                    if let Ok(like) = std::fs::metadata(&self.root) {
                        files::same_owner(&like, &dir);
                    }
                    return Ok(id);
                }
                Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
                Err(e) => return Err(e.into()),
            }
        }
    }

    fn unclaim(&self, id: u64) {
        let dir = self.entry_dir(id);
        let _ = std::fs::remove_file(dir.join(INFO));
        remove_empty(&dir);
    }

    fn take_in(
        &self,
        mut entry: Entry,
        source: impl Fn(&str) -> String,
        expect: Option<Stamp>,
    ) -> Result<Entry, FileError> {
        must_be_off();
        self.prepare()?;
        self.room_for(1).map_err(FileError::Other)?;
        entry.id = self.claim()?;
        let id = entry.id;
        let moved = write_info(&self.entry_dir(id), &entry)
            .map_err(FileError::from)
            .and_then(|()| match (entry.units.as_slice(), expect) {
                ([unit], Some(_)) => {
                    mover::move_path(&self.root, &source(unit), &self.at(id, unit), expect)
                }
                (units, _) => move_all(&self.root, units, &source, |u| self.at(id, u)),
            });
        if moved.is_ok() || holds_more_than_info(&self.entry_dir(id)) {
            self.lock().entries.push(entry.clone());
        } else {
            self.unclaim(id);
        }
        moved.map(|()| entry)
    }

    pub fn move_song(
        &self,
        source: &str,
        path: &str,
        song: Song,
        expect: Option<Stamp>,
    ) -> Result<u64, FileError> {
        let entry = Entry {
            id: 0,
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
        };
        let source = source.to_owned();
        self.take_in(entry, move |_| source.clone(), expect)
            .map(|e| e.id)
    }

    pub(super) fn move_album(&self, album: Album<'_>) -> Result<Entry, FileError> {
        let entry = Entry {
            id: 0,
            kind: Kind::Album,
            from: String::new(),
            since_ms: crate::util::now_ms(),
            title: album.title.to_owned(),
            artist: album.artist.to_owned(),
            album: String::new(),
            files: album.files,
            bytes: album.bytes,
            units: album.units,
            lidarr: album.lidarr,
            rating: album.rating,
        };
        let entry = self.take_in(entry, str::to_owned, None)?;
        let parents: BTreeSet<String> = entry
            .units
            .iter()
            .map(|u| parent(u).to_owned())
            .filter(|p| !p.is_empty())
            .collect();
        files::prune(&self.root, &parents);
        self.flush();
        Ok(entry)
    }

    pub(super) fn entry(&self, id: u64) -> Option<Entry> {
        self.lock().entries.iter().find(|e| e.id == id).cloned()
    }

    fn forget(&self, id: u64) {
        self.lock().entries.retain(|e| e.id != id);
    }

    pub(super) fn restore(&self, id: u64) -> Result<Entry, FileError> {
        must_be_off();
        let entry = self
            .entry(id)
            .ok_or_else(|| FileError::Other("not in the trash any more".to_owned()))?;
        let units: Vec<String> = entry
            .units
            .iter()
            .filter(|u| there(&self.root.join(self.at(id, u))))
            .cloned()
            .collect();
        if units.is_empty() {
            self.forget(id);
            self.unclaim(id);
            return Err(FileError::Missing);
        }
        if let Some(taken) = units.iter().find(|u| there(&self.root.join(u))) {
            return Err(FileError::Other(format!(
                "{taken}: something is there again. Move it away first."
            )));
        }
        move_all(&self.root, &units, |u| self.at(id, u), str::to_owned)?;
        self.unclaim(id);
        self.forget(id);
        Ok(entry)
    }

    pub(super) fn delete(&self, id: u64) -> Result<Entry, FileError> {
        must_be_off();
        let entry = self
            .entry(id)
            .ok_or_else(|| FileError::Other("not in the trash any more".to_owned()))?;
        let dir = files::inside(&self.root, &format!("{}/{id}", self.dir()))?;
        if there(&dir) && !real_dir(&dir) {
            return Err(FileError::Other("not a folder, left alone".to_owned()));
        }
        match std::fs::remove_dir_all(&dir) {
            Ok(()) => {}
            Err(e) if e.kind() == ErrorKind::NotFound => {}
            Err(e) => deleted(Err(e))?,
        }
        self.forget(id);
        Ok(entry)
    }

    pub(super) fn ids(&self) -> Vec<u64> {
        self.lock().entries.iter().map(|e| e.id).collect()
    }

    pub fn flush(&self) {
        let Some(path) = &self.path else { return };
        let _order = lock(&self.saving);
        let json = {
            let store = self.lock();
            serde_json::to_vec_pretty(&Saving {
                version: VERSION,
                next: store.next,
                entries: &store.entries,
            })
        };
        let saved = json
            .map_err(|e| e.to_string())
            .and_then(|json| crate::fsutil::write_private(path, &json).map_err(|e| e.to_string()));
        if let Err(e) = saved {
            tracing::warn!(error = %e, "cannot save the trash list");
        }
    }

    pub async fn flush_off(self: &Arc<Self>) {
        let bin = self.clone();
        let saved: Result<(), FileError> = off(move || {
            bin.flush();
            Ok(())
        })
        .await;
        if let Err(why) = saved {
            tracing::warn!(error = %why, "cannot save the trash list");
        }
    }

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
            folder: self.folder(),
            job: self.job(),
            retry: self.can_retry(),
            left_behind: count(self.left_behind()),
            ..TrashList::default()
        }
    }

    pub fn overview(&self) -> TrashList {
        let mut list = self.list();
        list.ghosts = self.ghosts();
        match self.writable() {
            Ok(()) => list.writable = true,
            Err(why) => list.why = why,
        }
        list
    }

    pub fn ghosts(&self) -> Vec<TrashGhost> {
        must_be_off();
        let listed: HashSet<String> = self.ids().iter().map(u64::to_string).collect();
        let trash = self.root.join(self.dir());
        if !real_dir(&trash) {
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
                    let found = files_in(&e.path(), GHOST_FILES);
                    (found.len(), found.iter().map(|f| f.1).sum())
                } else {
                    (1, e.metadata().map_or(0, |m| m.len()))
                };
                Some(TrashGhost {
                    numbered: kind.is_dir() && name.parse::<u64>().is_ok(),
                    name,
                    files: count(files),
                    bytes,
                })
            })
            .collect();
        ghosts.sort_by(|a, b| a.name.cmp(&b.name));
        ghosts
    }

    pub fn delete_ghost(&self, name: &str) -> Result<(), String> {
        must_be_off();
        self.writable()?;
        if !plain_name(name) {
            return Err(format!("{name:?} is not an item of the trash"));
        }
        if self.ids().iter().any(|id| id.to_string() == name) {
            return Err(format!("{name} is listed: restore it from the list"));
        }
        let full = files::inside(&self.root, &format!("{}/{name}", self.dir()))?;
        let meta =
            std::fs::symlink_metadata(&full).map_err(|_| format!("{name}: not there any more"))?;
        if meta.file_type().is_symlink() {
            return Err(format!("{name}: a link, left alone"));
        }
        let r = if meta.is_dir() {
            std::fs::remove_dir_all(&full)
        } else {
            std::fs::remove_file(&full)
        };
        deleted(r).map_err(String::from)
    }

    fn adopt(&self) -> Result<bool, String> {
        let (old, new) = (self.root.join(OLD_DIR), self.root.join(TRASH_DIR));
        if !real_dir(&old) {
            return Ok(false);
        }
        if !there(&new) {
            return match std::fs::rename(&old, &new) {
                Ok(()) => Ok(true),
                Err(e) => {
                    self.old_dir.store(true, Ordering::SeqCst);
                    Err(FileError::from(e).to_string())
                }
            };
        }
        let mut left = 0;
        for e in std::fs::read_dir(&old).into_iter().flatten().flatten() {
            let name = e.file_name();
            if IGNORES.iter().any(|i| name == i.0) {
                let _ = std::fs::remove_file(e.path());
            } else if there(&new.join(&name)) || std::fs::rename(e.path(), new.join(&name)).is_err()
            {
                left += 1;
            }
        }
        if left > 0 {
            return Err(format!(
                "{left} items stay in {OLD_DIR}: move them into {TRASH_DIR} by hand"
            ));
        }
        let _ = std::fs::remove_dir(&old);
        Ok(true)
    }

    pub fn startup(&self) -> Startup {
        must_be_off();
        let mut report = Startup::default();
        if !self.root.is_dir() {
            return report;
        }
        let complete = match self.adopt() {
            Ok(renamed) => {
                report.renamed = renamed;
                true
            }
            Err(why) => {
                report.problem = Some(why);
                self.old_dir.load(Ordering::SeqCst)
            }
        };
        let trash = self.root.join(self.dir());
        if !real_dir(&trash) {
            return report;
        }
        report.shared = self.prepare().unwrap_or(false);
        let mut on_disk = HashSet::new();
        let mut highest = 0;
        for e in std::fs::read_dir(&trash).into_iter().flatten().flatten() {
            let Some(id) = e.file_name().to_str().and_then(|n| n.parse::<u64>().ok()) else {
                continue;
            };
            if !e.file_type().is_ok_and(|t| t.is_dir()) {
                continue;
            }
            highest = highest.max(id);
            let dir = e.path();
            let listed = self.entry(id);
            if !holds_more_than_info(&dir) {
                if listed.is_some() || there(&dir.join(INFO)) {
                    self.forget(id);
                    self.unclaim(id);
                    report.cleared += 1;
                }
                continue;
            }
            on_disk.insert(id);
            match listed {
                Some(entry) => {
                    if !there(&dir.join(INFO)) {
                        let _ = write_info(&dir, &entry);
                    }
                }
                None => {
                    if let Some(entry) = read_info(&dir, id)
                        && self.room_for(1).is_ok()
                    {
                        self.lock().entries.push(entry);
                        report.found += 1;
                    }
                }
            }
        }
        let mut store = self.lock();
        store.next = store.next.max(highest);
        if complete {
            let before = store.entries.len();
            store.entries.retain(|e| on_disk.contains(&e.id));
            report.dropped = before - store.entries.len();
        }
        store.entries.sort_by_key(|e| e.id);
        drop(store);
        self.flush();
        report
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn music(tag: &str) -> TempDir {
        let root = TempDir::new(&format!("bin-{tag}"));
        std::fs::create_dir_all(root.join("state")).unwrap();
        root
    }

    fn open(root: &Path) -> Arc<Bin> {
        Bin::open(root.to_path_buf(), Some(&root.join("state")))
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

    fn write(root: &Path, rel: &str, body: &[u8]) {
        let f = root.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }

    fn titles(bin: &Bin) -> Vec<String> {
        let mut t: Vec<String> = bin.list().items.into_iter().map(|i| i.title).collect();
        t.sort();
        t
    }

    fn trash_song(bin: &Bin, root: &Path, path: &str, title: &str) -> u64 {
        write(root, path, title.as_bytes());
        bin.move_song(path, path, song(title), None).unwrap()
    }

    #[cfg(unix)]
    #[test]
    fn a_name_with_a_backslash_goes_in_and_comes_back_like_any_other() {
        let root = music("backslash");
        let bin = open(&root);
        let path = "Unsorted/Back\\Slash/01 Road.flac";
        let id = trash_song(&bin, &root, path, "Road");
        let inside = root.join(TRASH_DIR).join(id.to_string());
        assert_eq!(std::fs::read(inside.join(path)).unwrap(), b"Road");
        assert!(!root.join(path).exists());
        bin.restore(id).unwrap();
        assert_eq!(std::fs::read(root.join(path)).unwrap(), b"Road");
        std::fs::create_dir_all(root.join(TRASH_DIR).join("Old\\Folder")).unwrap();
        bin.delete_ghost("Old\\Folder").unwrap();
        assert!(!root.join(TRASH_DIR).join("Old\\Folder").exists());
        assert!(
            bin.move_song("../out.flac", "../out.flac", song("Out"), None)
                .is_err()
        );
    }

    #[tokio::test]
    async fn nothing_starts_while_work_that_did_not_answer_is_still_under_way() {
        let root = music("late");
        let bin = open(&root);
        let slow = bin
            .off_within(Duration::from_millis(30), || {
                std::thread::sleep(Duration::from_millis(400));
                Ok(())
            })
            .await;
        assert_eq!(slow, Err(FileError::NoAnswer));
        assert!(bin.idle().unwrap_err().contains("still finishing"));
        assert!(bin.single().await.is_err());
        assert!(bin.begin("Restoring", 1).is_err());
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert!(bin.idle().is_ok() && bin.single().await.is_ok());
        assert!(bin.begin("Restoring", 1).is_ok());
    }

    #[tokio::test]
    async fn a_job_says_how_many_of_how_many_and_keeps_what_failed_to_try_again() {
        let root = music("job");
        let bin = open(&root);
        let run = bin.begin("Fixing", 4).expect("starts");
        assert!(bin.begin("Restoring", 1).is_err(), "one job at a time");
        let tried = Arc::new(Mutex::new(Vec::new()));
        let seen = tried.clone();
        bin.retry_with(Arc::new(move |keys| {
            seen.lock().unwrap().extend(keys);
            Box::pin(async { Ok(WorkStatus::default()) })
        }));
        bin.stepped("A/1.flac", "A/1.flac", Ok(true));
        bin.stepped("k2", "A/2.flac", Err("busy".to_owned()));
        bin.stepped("A/3.flac", "A/3.flac", Ok(false));
        assert!(!bin.can_retry(), "not while it runs");
        assert!(bin.retry().await.is_err());
        let end = bin.ending("fixed", None);
        assert!(bin.job().running, "still running until it is logged");
        assert_eq!(
            end.summary,
            "2 of 4 fixed, stopped before the other 1, 1 failed"
        );
        assert_eq!((end.total, end.moved), (4, 1));
        assert_eq!(end.items, ["A/1.flac"]);
        assert_eq!(end.failed, ["A/2.flac: busy"]);
        bin.end();
        drop(run);
        assert_eq!(bin.job().summary, end.summary, "not Interrupted");
        assert!(bin.can_retry() && bin.list().retry);
        bin.retry().await.unwrap();
        assert_eq!(*tried.lock().unwrap(), ["k2"]);

        let run = bin.begin("Restoring", 1).expect("starts");
        bin.stepped("1", "One", Ok(true));
        bin.summarize("restored", None);
        drop(run);
        assert_eq!(bin.job().summary, "1 of 1 restored");
        assert!(!bin.can_retry(), "nothing failed");
        let run = bin.begin("Restoring", 3).expect("starts");
        drop(run);
        assert_eq!(bin.job().summary, "Interrupted");
    }

    #[cfg(unix)]
    #[test]
    fn the_files_that_hide_the_trash_from_mpd_can_be_read_by_everyone() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = music("ignores");
        let bin = open(&root);
        trash_song(&bin, &root, "S/1.flac", "One");
        let trash = root.join(TRASH_DIR);
        let mode = |name: &str| {
            std::fs::metadata(trash.join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        for (name, _) in IGNORES {
            assert_eq!(mode(name), 0o644, "{name}");
            std::fs::set_permissions(trash.join(name), std::fs::Permissions::from_mode(0o600))
                .unwrap();
        }
        assert!(bin.startup().shared, "found unreadable and made readable");
        for (name, _) in IGNORES {
            assert_eq!(mode(name), 0o644, "{name} after a start");
        }
        assert!(!bin.startup().shared, "nothing to repair the second time");
        let secret = root.join("secret");
        std::fs::write(&secret, "s").unwrap();
        std::fs::set_permissions(&secret, std::fs::Permissions::from_mode(0o600)).unwrap();
        let link = trash.join(IGNORES[0].0);
        std::fs::remove_file(&link).unwrap();
        std::os::unix::fs::symlink(&secret, &link).unwrap();
        assert!(!bin.startup().shared, "a link is left alone");
        let after = std::fs::metadata(&secret).unwrap().permissions().mode() & 0o777;
        assert_eq!(after, 0o600, "what a link points to keeps its mode");
    }

    #[test]
    fn a_job_can_be_stopped_until_it_winds_down_and_says_what_it_did() {
        let root = music("job-life");
        let bin = open(&root);
        bin.stop();
        let run = bin.begin("Fixing", MAX_ITEMS + 3).expect("starts");
        assert!(bin.job().stoppable && !bin.job().stopping);
        assert!(!bin.stop_asked("A/1.flac"));
        assert_eq!(bin.job().current, "A/1.flac");
        for n in 0..MAX_ITEMS + 1 {
            bin.stepped(&n.to_string(), &format!("song {n}"), Ok(true));
        }
        bin.failed("the library could not be read again".to_owned());
        bin.stop();
        assert!(bin.job().stopping);
        assert!(bin.stop_asked("A/2.flac"));
        assert_eq!(bin.job().current, "A/1.flac", "nothing new is begun");
        assert_eq!(bin.wind_down(), count(MAX_ITEMS + 1));
        let job = bin.job();
        assert_eq!(job.what, "Updating the library");
        assert!(job.current.is_empty() && !job.stoppable);
        let end = bin.ending("fixed", None);
        assert_eq!(end.items.len(), MAX_ITEMS, "the log keeps the first ones");
        assert_eq!(end.failed, ["the library could not be read again"]);
        assert!(!bin.job().stopping);
        bin.end();
        drop(run);

        let run = bin.begin("Restoring", 2).expect("starts");
        bin.stepped("1", "One", Err("busy".to_owned()));
        assert_eq!(bin.wind_down(), 0);
        assert_eq!(bin.job().what, "Restoring", "nothing moved: no rescan");
        bin.end();
        drop(run);

        let run = bin.begin("Checking the trash", 0).expect("starts");
        bin.unstoppable();
        bin.stop();
        assert!(!bin.job().stopping && !bin.stop_asked("x"));
        bin.end_as(String::new());
        drop(run);
        assert_eq!(bin.job(), WorkStatus::default(), "nothing to say: no card");
        let run = bin.begin("Checking the trash", 0).expect("starts");
        let _ = bin.stop_asked("x");
        bin.end_as("3 albums moved to the new trash folder".to_owned());
        drop(run);
        let job = bin.job();
        assert_eq!(job.summary, "3 albums moved to the new trash folder");
        assert!(!job.running && job.current.is_empty());

        assert_eq!(bin.left_behind(), 0);
        bin.set_left_behind(2);
        assert_eq!(bin.left_behind(), 2);
        assert_eq!(bin.list().left_behind, 2);
    }

    #[test]
    fn the_limits_on_a_description_and_on_folders_inside_folders_are_where_they_say() {
        let root = music("limits");
        let dir = root.join("entry");
        std::fs::create_dir_all(&dir).unwrap();
        let bin = open(&root);
        let id = trash_song(&bin, &root, "S/1.flac", "One");
        let info = std::fs::read(root.join(TRASH_DIR).join(id.to_string()).join(INFO)).unwrap();
        let padded = |len: usize| {
            let mut json = info.clone();
            json.resize(len, b' ');
            json
        };
        std::fs::write(dir.join(INFO), padded(2 * 1024 * 1024)).unwrap();
        assert!(read_info(&dir, 7).is_some(), "2 MiB is read");
        std::fs::write(dir.join(INFO), padded(MAX_INFO + 1)).unwrap();
        assert!(read_info(&dir, 7).is_none(), "over 4 MiB is not");

        let mut deep = root.join("deep");
        for level in 0..=GHOST_DEPTH + 1 {
            std::fs::create_dir_all(&deep).unwrap();
            std::fs::write(deep.join(format!("at{level}")), b"x").unwrap();
            deep.push("d");
        }
        let found = files_in(&root.join("deep"), 1000);
        let mut names: Vec<&str> = found
            .iter()
            .map(|(p, _)| p.rsplit('/').next().unwrap())
            .collect();
        names.sort_unstable();
        let mut want: Vec<String> = (0..=GHOST_DEPTH).map(|l| format!("at{l}")).collect();
        want.sort_unstable();
        assert_eq!(names, want, "{GHOST_DEPTH} folders deep and no further");
    }

    #[test]
    fn move_all_puts_back_what_it_moved_when_a_later_unit_fails() {
        let root = music("move-all");
        write(&root, "d/a.flac", b"a");
        let units = ["d/a.flac".to_owned(), "d/missing.flac".to_owned()];
        let moved = move_all(&root, &units, |u| u.to_owned(), |u| format!("t/{u}"));
        assert_eq!(moved, Err(FileError::Missing));
        assert!(root.join("d/a.flac").exists(), "the first file is back");
        assert!(!root.join("t/d/a.flac").exists());
    }

    #[test]
    fn an_album_goes_in_under_the_visible_folder_and_comes_back() {
        let root = music("round-trip");
        write(&root, "A/T/01.flac", b"1");
        let bin = open(&root);
        let e = bin.move_album(album(&["A/T"])).unwrap();
        let inside = root.join("_Tonearm_Trash").join(e.id.to_string());
        assert_eq!(std::fs::read(inside.join("A/T/01.flac")).unwrap(), b"1");
        assert!(inside.join(INFO).exists(), "it describes itself");
        assert!(root.join("_Tonearm_Trash/.mpdignore").exists());
        assert!(root.join("_Tonearm_Trash/.ignore").exists());
        assert!(!root.join("A").exists(), "the empty artist folder goes");
        assert_eq!(open(&root).list().items.len(), 1, "saved");
        assert_eq!(
            bin.list().folder,
            root.join("_Tonearm_Trash").display().to_string()
        );
        bin.restore(e.id).unwrap();
        assert!(root.join("A/T/01.flac").exists());
        assert!(bin.list().items.is_empty() && !inside.exists());
    }

    #[test]
    fn an_old_list_loads_as_albums_and_an_id_whose_folder_is_there_is_skipped() {
        let root = music("v1");
        std::fs::write(
            root.join("state").join(FILE_NAME),
            r#"{"next":3,"entries":[{"id":3,"since_ms":1,"title":"T","artist":"A","files":2,"bytes":9,"units":["A/T"]}]}"#,
        )
        .unwrap();
        std::fs::create_dir_all(root.join(TRASH_DIR).join("4")).unwrap();
        let bin = open(&root);
        assert_eq!(bin.entry(3).map(|e| e.kind), Some(Kind::Album));
        assert_eq!(trash_song(&bin, &root, "S/1.flac", "One"), 5);
        bin.flush();
        let text = std::fs::read_to_string(root.join("state").join(FILE_NAME)).unwrap();
        assert!(text.contains("\"version\": 2"), "{text}");
        assert_eq!(open(&root).list().items.len(), 2);
    }

    #[test]
    fn a_full_list_refuses_new_moves_and_leaves_nothing_behind() {
        let root = music("full");
        let entries: Vec<String> = (1..=MAX_ENTRIES)
            .map(|i| {
                format!(
                    r#"{{"id":{i},"kind":"song","since_ms":1,"title":"t","artist":"a","files":1,"bytes":1,"units":["x/{i}.flac"]}}"#
                )
            })
            .collect();
        std::fs::write(
            root.join("state").join(FILE_NAME),
            format!(
                r#"{{"next":{MAX_ENTRIES},"entries":[{}]}}"#,
                entries.join(",")
            ),
        )
        .unwrap();
        write(&root, "S/1.flac", b"1");
        let bin = open(&root);
        assert!(bin.room_for(1).is_err());
        assert!(
            bin.move_song("S/1.flac", "S/1.flac", song("One"), None)
                .is_err()
        );
        assert!(root.join("S/1.flac").exists(), "nothing moved");
        assert_eq!(bin.list().items.len(), MAX_ENTRIES, "nothing dropped");
    }

    #[test]
    fn a_file_that_stays_in_the_trash_after_a_failed_move_is_still_listed() {
        let root = music("stranded");
        write(&root, "A/1.flac", b"one");
        let bin = open(&root);
        let entry = Entry {
            id: 0,
            kind: Kind::Album,
            from: String::new(),
            since_ms: 1,
            title: "T".into(),
            artist: "A".into(),
            album: String::new(),
            files: 2,
            bytes: 6,
            units: vec!["A/1.flac".into(), "A/gone.flac".into()],
            lidarr: None,
            rating: None,
        };
        let meanwhile = |unit: &str| {
            if unit == "A/gone.flac" {
                write(&root, "A/1.flac", b"another");
            }
            unit.to_owned()
        };
        assert!(bin.take_in(entry, meanwhile, None).is_err());
        let ids = bin.ids();
        assert_eq!(ids.len(), 1, "a song in the trash is on no list");
        std::fs::remove_file(root.join("A/1.flac")).unwrap();
        bin.restore(ids[0]).unwrap();
        assert_eq!(std::fs::read(root.join("A/1.flac")).unwrap(), b"one");
        assert!(!bin.entry_dir(ids[0]).exists());
    }

    #[test]
    fn a_song_that_cannot_move_is_not_listed_and_leaves_no_folder() {
        let root = music("refused");
        let bin = open(&root);
        write(&root, "S/1.flac", b"1");
        let was = crate::duplicates::audio::stamp(&root.join("S/1.flac"));
        write(&root, "S/1.flac", b"edited since");
        assert_eq!(
            bin.move_song("S/1.flac", "S/1.flac", song("One"), was),
            Err(FileError::Changed)
        );
        assert_eq!(
            bin.move_song("S/gone.flac", "S/gone.flac", song("Gone"), None),
            Err(FileError::Missing)
        );
        assert!(bin.list().items.is_empty());
        assert!(bin.ghosts().is_empty(), "no entry folder stays");
        assert!(root.join("S/1.flac").exists());
    }

    #[test]
    fn a_restore_never_goes_over_a_file_and_an_entry_whose_files_are_gone_leaves_the_list() {
        let root = music("restore");
        let bin = open(&root);
        let one = trash_song(&bin, &root, "S/1.flac", "One");
        let two = trash_song(&bin, &root, "S/2.flac", "Two");
        write(&root, "S/1.flac", b"a new one");
        assert!(matches!(bin.restore(one), Err(FileError::Other(_))));
        assert_eq!(std::fs::read(root.join("S/1.flac")).unwrap(), b"a new one");
        assert_eq!(titles(&bin), ["One", "Two"], "still listed");
        std::fs::remove_file(root.join(bin.at(two, "S/2.flac"))).unwrap();
        assert_eq!(bin.restore(two).map(|e| e.id), Err(FileError::Missing));
        assert_eq!(titles(&bin), ["One"]);
        assert!(!root.join(TRASH_DIR).join(two.to_string()).exists());
        std::fs::remove_file(root.join("S/1.flac")).unwrap();
        bin.restore(one).unwrap();
        assert_eq!(std::fs::read(root.join("S/1.flac")).unwrap(), b"One");
    }

    #[test]
    fn unlisted_items_are_ghosts_and_any_can_be_deleted_but_not_a_listed_one() {
        let root = music("ghosts");
        let bin = open(&root);
        let one = trash_song(&bin, &root, "S/1.flac", "One");
        write(&root, &format!("{TRASH_DIR}/9/X/a.flac"), b"aa");
        write(&root, &format!("{TRASH_DIR}/notes.txt"), b"n");
        let ghosts = bin.ghosts();
        let names: Vec<(&str, bool, u32, u64)> = ghosts
            .iter()
            .map(|g| (g.name.as_str(), g.numbered, g.files, g.bytes))
            .collect();
        assert_eq!(names, [("9", true, 1, 2), ("notes.txt", false, 1, 1)]);
        for bad in ["", ".", "..", ".mpdignore", ".ignore", "a/b", "../S", "1"] {
            assert!(bin.delete_ghost(bad).is_err(), "{bad:?}");
        }
        assert!(root.join(TRASH_DIR).join(".mpdignore").exists());
        assert!(root.join(bin.at(one, "S/1.flac")).exists(), "listed: kept");
        bin.delete_ghost("notes.txt").unwrap();
        bin.delete_ghost("9").unwrap();
        assert!(bin.ghosts().is_empty());
        bin.delete(one).unwrap();
        assert!(bin.list().items.is_empty());
        assert!(!root.join(TRASH_DIR).join(one.to_string()).exists());
    }

    #[test]
    fn a_song_moved_just_before_a_crash_is_listed_at_the_next_start() {
        let root = music("crash");
        write(&root, "S/1.flac", b"1");
        let bin = open(&root);
        bin.move_song("S/1.flac", "S/1.flac", song("One"), None)
            .unwrap();
        drop(bin);
        let again = open(&root);
        assert!(again.list().items.is_empty(), "the list was never saved");
        let report = again.startup();
        assert_eq!((report.found, report.dropped, report.cleared), (1, 0, 0));
        assert_eq!(titles(&again), ["One"], "what is in the trash is listed");
        assert!(again.ghosts().is_empty());
        assert_eq!(titles(&open(&root)), ["One"], "and saved");
        again.restore(1).unwrap();
        assert_eq!(std::fs::read(root.join("S/1.flac")).unwrap(), b"1");
    }

    #[test]
    fn an_ignore_file_cut_short_by_a_full_disk_is_written_again() {
        let root = music("ignore-cut");
        write(&root, "_Tonearm_Trash/.mpdignore", b"");
        let bin = open(&root);
        assert!(bin.startup().shared, "the library has to be read again");
        let ignore = root.join(TRASH_DIR).join(".mpdignore");
        assert_eq!(std::fs::read(&ignore).unwrap(), b"*\n");
        std::fs::write(&ignore, b"# mine\n*\n").unwrap();
        assert!(!open(&root).startup().shared);
        assert_eq!(std::fs::read(&ignore).unwrap(), b"# mine\n*\n");
    }

    #[test]
    fn a_crash_before_the_move_or_after_a_restore_leaves_no_entry_and_no_folder() {
        let root = music("crash-early");
        let bin = open(&root);
        let moved = trash_song(&bin, &root, "S/1.flac", "One");
        let back = trash_song(&bin, &root, "S/2.flac", "Two");
        bin.flush();
        std::fs::rename(root.join(bin.at(back, "S/2.flac")), root.join("S/2.flac")).unwrap();
        bin.prepare().unwrap();
        let early = bin.claim().unwrap();
        write_info(&bin.entry_dir(early), &bin.entry(moved).unwrap()).unwrap();
        let again = open(&root);
        let report = again.startup();
        assert_eq!((report.found, report.dropped, report.cleared), (0, 0, 2));
        assert_eq!(titles(&again), ["One"]);
        assert!(!root.join(TRASH_DIR).join(early.to_string()).exists());
        assert!(!root.join(TRASH_DIR).join(back.to_string()).exists());
        assert!(root.join("S/2.flac").exists());
    }

    #[test]
    fn an_entry_deleted_by_hand_leaves_the_list_but_nothing_does_while_the_folder_is_away() {
        let root = music("by-hand");
        let bin = open(&root);
        let one = trash_song(&bin, &root, "S/1.flac", "One");
        trash_song(&bin, &root, "S/2.flac", "Two");
        bin.flush();
        std::fs::rename(root.join(TRASH_DIR), root.join("elsewhere")).unwrap();
        let away = open(&root);
        assert_eq!(away.startup(), Startup::default(), "not mounted: nothing");
        assert_eq!(titles(&away), ["One", "Two"]);
        std::fs::rename(root.join("elsewhere"), root.join(TRASH_DIR)).unwrap();
        std::fs::remove_dir_all(root.join(TRASH_DIR).join(one.to_string())).unwrap();
        let again = open(&root);
        assert_eq!(again.startup().dropped, 1);
        assert_eq!(titles(&again), ["Two"]);
    }

    #[test]
    fn the_hidden_trash_of_an_older_version_becomes_the_visible_one_with_its_entries() {
        let root = music("adopt");
        std::fs::write(
            root.join("state").join(FILE_NAME),
            r#"{"next":3,"entries":[{"id":3,"kind":"song","since_ms":1,"title":"Old","artist":"A","files":1,"bytes":3,"units":["A/T/1.flac"]}]}"#,
        )
        .unwrap();
        write(&root, ".tonearm-trash/3/A/T/1.flac", b"old");
        write(&root, ".tonearm-trash/.mpdignore", b"*\n");
        let bin = open(&root);
        let report = bin.startup();
        assert!(report.renamed && report.problem.is_none(), "{report:?}");
        assert_eq!((report.found, report.dropped), (0, 0));
        assert!(!root.join(".tonearm-trash").exists());
        assert_eq!(
            std::fs::read(root.join("_Tonearm_Trash/3/A/T/1.flac")).unwrap(),
            b"old"
        );
        assert!(root.join("_Tonearm_Trash/3").join(INFO).exists());
        assert_eq!(titles(&bin), ["Old"]);
        bin.restore(3).unwrap();
        assert_eq!(std::fs::read(root.join("A/T/1.flac")).unwrap(), b"old");

        write(&root, ".tonearm-trash/7/B/2.flac", b"seven");
        write(&root, "_Tonearm_Trash/8/B/3.flac", b"eight");
        write(&root, ".tonearm-trash/8/B/other.flac", b"clash");
        let report = open(&root).startup();
        assert!(
            report
                .problem
                .is_some_and(|p| p.starts_with("1 items stay"))
        );
        assert!(root.join("_Tonearm_Trash/7/B/2.flac").exists());
        assert!(root.join(".tonearm-trash/8/B/other.flac").exists());
    }

    #[cfg(unix)]
    #[test]
    fn on_a_read_only_share_the_old_trash_stays_and_is_still_listed() {
        use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
        let root = music("adopt-ro");
        let lib = root.join("music");
        std::fs::write(
            root.join("state").join(FILE_NAME),
            r#"{"next":3,"entries":[{"id":3,"kind":"song","since_ms":1,"title":"Old","artist":"A","files":1,"bytes":3,"units":["A/T/1.flac"]}]}"#,
        )
        .unwrap();
        write(&lib, ".tonearm-trash/3/A/T/1.flac", b"old");
        if std::fs::metadata(&lib).is_ok_and(|m| m.uid() == 0) {
            return;
        }
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o555)).unwrap();
        let bin = Bin::open(lib.clone(), Some(&root.join("state")));
        let report = bin.startup();
        std::fs::set_permissions(&lib, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!report.renamed && report.problem.is_some(), "{report:?}");
        assert_eq!(report.dropped, 0);
        assert_eq!(titles(&bin), ["Old"]);
        assert_eq!(bin.dir(), OLD_DIR);
        assert!(lib.join(".tonearm-trash/3/A/T/1.flac").exists());
    }

    #[test]
    fn a_description_on_the_share_cannot_send_a_file_outside_the_music_folder() {
        let base = music("info-escape");
        let root = base.join("music");
        write(&root, &format!("{TRASH_DIR}/4/../../../escape.flac"), b"x");
        std::fs::remove_file(base.join("escape.flac")).ok();
        write(&root, &format!("{TRASH_DIR}/4/x.flac"), b"x");
        std::fs::write(
            root.join(TRASH_DIR).join("4").join(INFO),
            r#"{"id":99,"kind":"song","since_ms":1,"title":"Evil","artist":"","files":1,"bytes":1,"units":["../escape.flac"]}"#,
        )
        .unwrap();
        let bin = Bin::open(root.to_path_buf(), None);
        assert_eq!(bin.startup().found, 1);
        assert_eq!(
            bin.list().items[0].id,
            4,
            "the folder's number, not the file's"
        );
        assert!(bin.restore(4).is_err());
        assert!(!base.join("escape.flac").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_ghost_that_is_a_link_is_left_alone() {
        let root = music("ghostlink");
        let outside = music("ghostlink-outside");
        write(&outside, "keep.flac", b"k");
        write(&root, &format!("{TRASH_DIR}/.mpdignore"), b"*\n");
        std::os::unix::fs::symlink(&outside, root.join(TRASH_DIR).join("5")).unwrap();
        let bin = Bin::open(root.to_path_buf(), None);
        assert!(bin.delete_ghost("5").is_err());
        assert!(outside.join("keep.flac").exists());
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
        let bin = Bin::open(root.to_path_buf(), None);
        let why = bin
            .move_album(album(&["Linked/Album/01.flac"]))
            .unwrap_err();
        assert!(why.to_string().contains("leaves the music folder"), "{why}");
        assert!(base.join("outside/Album/01.flac").exists());
        assert!(bin.list().items.is_empty() && bin.ghosts().is_empty());
        let e = bin.move_album(album(&["Alias/Album/01.flac"])).unwrap();
        std::fs::remove_dir_all(root.join("Real")).unwrap();
        std::fs::create_dir_all(base.join("empty")).unwrap();
        std::os::unix::fs::symlink(base.join("empty"), root.join("Real")).unwrap();
        assert!(
            bin.restore(e.id).is_err(),
            "the parent now leaves the music folder"
        );
        assert!(root.join(bin.at(e.id, "Alias/Album/01.flac")).exists());
        assert_eq!(bin.list().items.len(), 1);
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
        let bin = Bin::open(root.to_path_buf(), None);
        assert!(bin.move_album(album(&["A/T"])).is_err());
        assert!(root.join("A/T/01.flac").exists());
    }
}
