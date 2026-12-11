//! The trash folder and its list: what is in [`TRASH_DIR`], and the one way files move in
//! and out (docs/ARCHITECTURE.md, "Trash").

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tonearm_proto::Rating;
use tonearm_proto::duplicates::DupItem;
use tonearm_proto::ratings::{TrashItem, TrashList};
use tonearm_proto::tidy::{WorkStatus, grouped};

use crate::library::model::parent;
use crate::tidy::files;

pub const TRASH_DIR: &str = ".tonearm-trash";
pub const FILE_NAME: &str = "trash.json";
/// Entries the list holds at most: a move that would pass it is refused before it starts.
pub const MAX_ENTRIES: usize = 100_000;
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
    stop: AtomicBool,
    /// Files the one-time move left in the old set-aside folder (trash::migrate).
    left_behind: AtomicUsize,
}

/// Held by a job's task: when it ends, however it ends, the job no longer runs.
pub struct Running(Arc<Bin>);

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
        let store = path
            .as_deref()
            .map(crate::secrets::load_json)
            .unwrap_or_default();
        Arc::new(Self {
            root: music_root,
            path,
            store: Mutex::new(store),
            writing: tokio::sync::Mutex::new(()),
            job: Mutex::new(WorkStatus::default()),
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
            Ok(()) => job.moved += 1,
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
        let mut job = self.job_lock();
        if let Some(why) = rescan {
            job.failed.push(why);
        }
        let files = if job.moved == 1 { "file" } else { "files" };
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
        job.summary = summary;
        job.stopping = false;
        job.running = false;
    }

    /// The job that runs, or what the last one came to.
    pub fn job(&self) -> WorkStatus {
        self.job_lock().clone()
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
            })
            .collect();
        TrashList {
            bytes: items.iter().map(|i| i.bytes).sum(),
            items,
        }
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

    /// Deletes everything listed, for good. Returns what went, and the warnings.
    pub(super) async fn empty(&self) -> Result<(Vec<Entry>, Vec<String>), String> {
        self.empty_where(|_| true).await
    }

    /// Deletes for good the songs these pages sent. Returns how many went, and the warnings.
    pub async fn empty_songs(&self, from: &[&str]) -> Result<(usize, Vec<String>), String> {
        let (gone, warnings) = self
            .empty_where(|e| e.kind == Kind::Song && from.contains(&e.from.as_str()))
            .await?;
        Ok((gone.len(), warnings))
    }

    async fn empty_where(
        &self,
        pick: impl Fn(&Entry) -> bool,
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
            let dir = match files::inside(root, &format!("{TRASH_DIR}/{}", e.id)) {
                Ok(d) if !std::fs::symlink_metadata(&d).is_ok_and(|m| !m.is_dir()) => d,
                Ok(_) => {
                    warnings.push(format!("{}: not a folder, left alone", e.title));
                    continue;
                }
                Err(why) => {
                    warnings.push(why);
                    continue;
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
                    continue;
                }
            }
            let mut store = self.lock();
            store.entries.retain(|x| x.id != e.id);
            self.save(&store)?;
            gone.push(e);
        }
        Ok((gone, warnings))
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
