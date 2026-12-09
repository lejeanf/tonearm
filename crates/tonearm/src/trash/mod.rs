//! Removing an album: its files move to [`TRASH_DIR`] inside the music folder and stay there
//! until the trash is emptied. See docs/ARCHITECTURE.md, "Album trash".

mod plan;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::{RemovePreview, TrashDone, TrashItem, TrashList};
use tonearm_proto::{Rating, Severity, Source};

use crate::engine::activity::NewEntry;
use crate::library;
use crate::library::model::parent;
use crate::ratings::Ratings;
use crate::tidy::files;

pub const TRASH_DIR: &str = ".tonearm-trash";
pub const FILE_NAME: &str = "trash.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Entry {
    id: u64,
    since_ms: u64,
    title: String,
    artist: String,
    files: u32,
    bytes: u64,
    /// What was moved, relative to the music root.
    units: Vec<String>,
    /// The Lidarr album that was unmonitored.
    #[serde(default)]
    lidarr: Option<i64>,
    /// The album's rating before it was removed.
    #[serde(default)]
    rating: Option<Rating>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    #[serde(default)]
    next: u64,
    #[serde(default)]
    entries: Vec<Entry>,
}

pub struct Config {
    pub library: Option<library::Handle>,
    pub music_root: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub mpd: Option<crate::mpd::Client>,
    pub lidarr: crate::lidarr::Lidarr,
    pub ratings: Arc<Ratings>,
    pub activity: Option<crate::engine::Handle>,
}

pub struct Trash {
    cfg: Config,
    path: Option<PathBuf>,
    store: Mutex<Store>,
    /// One change at a time.
    writing: tokio::sync::Mutex<()>,
}

fn in_trash(id: u64, rel: &str) -> String {
    format!("{TRASH_DIR}/{id}/{rel}")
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

impl Trash {
    pub fn new(cfg: Config) -> Arc<Self> {
        let path = cfg.state_dir.as_ref().map(|d| d.join(FILE_NAME));
        let store = path
            .as_deref()
            .map(crate::secrets::load_json)
            .unwrap_or_default();
        Arc::new(Self {
            cfg,
            path,
            store: Mutex::new(store),
            writing: tokio::sync::Mutex::new(()),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        self.store.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn save(&self, store: &Store) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(store).map_err(|e| e.to_string())?;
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

    /// The album's name and what would move.
    async fn look(&self, album: u32) -> Result<(String, String, plan::Plan), String> {
        let index = self
            .cfg
            .library
            .as_ref()
            .ok_or("The library is not available")?
            .raw_index();
        let root = self.cfg.music_root.clone();
        tokio::task::spawn_blocking(move || {
            let al = index
                .album(album)
                .ok_or("That album is not in the library any more")?;
            files::writable(&root)?;
            let plan = plan::plan(&root, &index, al)?;
            Ok((al.title.clone(), al.artist_name.clone(), plan))
        })
        .await
        .map_err(|_| "The request was interrupted".to_owned())?
    }

    pub async fn preview(&self, album: u32) -> RemovePreview {
        let (title, artist, plan) = match self.look(album).await {
            Ok(v) => v,
            Err(blocked) => {
                return RemovePreview {
                    blocked,
                    ..RemovePreview::default()
                };
            }
        };
        let (lidarr, warning) = match self.cfg.lidarr.monitored_album(&artist, &title).await {
            Ok(id) => (id.is_some(), String::new()),
            Err(_) => (
                false,
                "Lidarr cannot be reached: if it monitors this album, it may download it again."
                    .to_owned(),
            ),
        };
        RemovePreview {
            title,
            artist,
            files: plan.files,
            bytes: plan.bytes,
            lidarr,
            blocked: String::new(),
            warning,
        }
    }

    async fn log(&self, code: &'static str, message: &str) {
        if let Some(a) = &self.cfg.activity {
            a.log(NewEntry::new(
                Severity::Info,
                Source::Library,
                code,
                message,
            ))
            .await;
        }
    }

    fn rescan(&self) {
        let Some(mpd) = self.cfg.mpd.clone() else {
            return;
        };
        let activity = self.cfg.activity.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::tidy::sync::rescan(&mpd).await
                && let Some(a) = activity
            {
                a.log(NewEntry::new(
                    Severity::Warn,
                    Source::Library,
                    "library.rescan_failed",
                    &format!("MPD did not rescan: {e}"),
                ))
                .await;
            }
        });
    }

    /// Moves the album to the trash and marks it disliked. `unmonitor`: tell Lidarr first,
    /// and remove nothing if that fails.
    pub async fn remove(&self, album: u32, unmonitor: bool) -> Result<TrashDone, String> {
        let _w = self.writing.lock().await;
        let (title, artist, plan) = self.look(album).await?;
        let lidarr = if unmonitor {
            let failed = |e| {
                format!("Lidarr could not be told to stop ({e}). Untick the box to remove anyway.")
            };
            let id = self
                .cfg
                .lidarr
                .monitored_album(&artist, &title)
                .await
                .map_err(failed)?;
            if let Some(id) = id {
                self.cfg
                    .lidarr
                    .set_monitored(id, false)
                    .await
                    .map_err(failed)?;
            }
            id
        } else {
            None
        };
        let before = self.cfg.ratings.album(album);
        if let Err(e) = self
            .cfg
            .ratings
            .rate(&LibItem::Album { id: album }, Some(Rating::Dislike))
        {
            tracing::warn!(error = %e, "cannot mark the removed album");
        }
        let moved = self.move_in(&title, &artist, plan, lidarr, before);
        let entry = match moved {
            Ok(e) => e,
            Err(why) => {
                self.cfg.ratings.set_gone_album(&artist, &title, before);
                if let Some(id) = lidarr {
                    let _ = self.cfg.lidarr.set_monitored(id, true).await;
                }
                return Err(why);
            }
        };
        self.rescan();
        self.log(
            "library.album_removed",
            &format!(
                "Moved {artist} \u{2013} {title} to the trash ({} files, {})",
                entry.files,
                fmt_bytes(entry.bytes)
            ),
        )
        .await;
        Ok(TrashDone {
            id: entry.id,
            warnings: Vec::new(),
        })
    }

    /// The entry is saved before anything moves, so an interrupted removal can be restored.
    fn move_in(
        &self,
        title: &str,
        artist: &str,
        plan: plan::Plan,
        lidarr: Option<i64>,
        rating: Option<Rating>,
    ) -> Result<Entry, String> {
        let root = &self.cfg.music_root;
        prepare(root)?;
        let mut store = self.lock();
        store.next += 1;
        let entry = Entry {
            id: store.next,
            since_ms: crate::lidarr::now_ms(),
            title: title.to_owned(),
            artist: artist.to_owned(),
            files: plan.files,
            bytes: plan.bytes,
            units: plan.units,
            lidarr,
            rating,
        };
        if root.join(TRASH_DIR).join(entry.id.to_string()).exists() {
            return Err(format!("{TRASH_DIR}/{} is already there", entry.id));
        }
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

    /// Puts an album back where it was, with its rating and Lidarr monitoring.
    pub async fn restore(&self, id: u64) -> Result<TrashDone, String> {
        let _w = self.writing.lock().await;
        let root = &self.cfg.music_root;
        files::writable(root)?;
        let entry = self
            .lock()
            .entries
            .iter()
            .find(|e| e.id == id)
            .cloned()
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
        {
            let mut store = self.lock();
            store.entries.retain(|e| e.id != id);
            self.save(&store)?;
        }
        self.cfg
            .ratings
            .set_gone_album(&entry.artist, &entry.title, entry.rating);
        let mut done = TrashDone {
            id,
            warnings: Vec::new(),
        };
        if let Some(album) = entry.lidarr
            && let Err(e) = self.cfg.lidarr.set_monitored(album, true).await
        {
            done.warnings
                .push(format!("Lidarr does not monitor it again: {e}"));
        }
        self.rescan();
        self.log(
            "library.album_restored",
            &format!(
                "Restored {} \u{2013} {} from the trash",
                entry.artist, entry.title
            ),
        )
        .await;
        Ok(done)
    }

    /// Deletes everything listed in the trash, for good.
    pub async fn empty(&self) -> Result<TrashDone, String> {
        let _w = self.writing.lock().await;
        let root = &self.cfg.music_root;
        files::writable(root)?;
        let trash = root.join(TRASH_DIR);
        if std::fs::symlink_metadata(&trash).is_ok_and(|m| !m.is_dir()) {
            return Err(format!("{TRASH_DIR} is not a folder"));
        }
        let entries = self.lock().entries.clone();
        let mut done = TrashDone::default();
        let (mut albums, mut bytes) = (0u32, 0u64);
        for e in entries {
            let dir = trash.join(e.id.to_string());
            let gone = tokio::task::spawn_blocking(move || std::fs::remove_dir_all(dir))
                .await
                .map_err(|_| "The request was interrupted".to_owned())?;
            match gone {
                Ok(()) => {}
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
                Err(err) => {
                    done.warnings
                        .push(format!("{}: {}", e.title, files::words(err)));
                    continue;
                }
            }
            albums += 1;
            bytes += e.bytes;
            let mut store = self.lock();
            store.entries.retain(|x| x.id != e.id);
            self.save(&store)?;
        }
        if albums > 0 {
            self.log(
                "library.trash_emptied",
                &format!("Emptied the trash: {albums} albums, {}", fmt_bytes(bytes)),
            )
            .await;
        }
        Ok(done)
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn move_all_puts_back_what_it_moved_when_a_later_unit_fails() {
        let root = std::env::temp_dir().join(format!("tonearm-move-all-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(root.join("d")).unwrap();
        std::fs::write(root.join("d/a.flac"), b"a").unwrap();
        let units = ["d/a.flac".to_owned(), "d/missing.flac".to_owned()];
        let moved = move_all(&root, &units, |u| u.to_owned(), |u| format!("t/{u}"));
        assert!(moved.is_err());
        assert!(root.join("d/a.flac").exists(), "the first file is back");
        assert!(!root.join("t/d/a.flac").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
