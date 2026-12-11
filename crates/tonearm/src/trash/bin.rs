//! The trash folder and its list: what is in [`TRASH_DIR`], and the one way files move in
//! and out (docs/ARCHITECTURE.md, "Trash").

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use tonearm_proto::Rating;
use tonearm_proto::ratings::{TrashItem, TrashList};

use crate::library::model::parent;
use crate::tidy::files;

pub const TRASH_DIR: &str = ".tonearm-trash";
pub const FILE_NAME: &str = "trash.json";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Entry {
    pub id: u64,
    pub since_ms: u64,
    pub title: String,
    pub artist: String,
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
    pub next: u64,
    #[serde(default)]
    pub entries: Vec<Entry>,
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
    /// One change at a time.
    pub(super) writing: tokio::sync::Mutex<()>,
}

pub(super) fn in_trash(id: u64, rel: &str) -> String {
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
        })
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

    pub(super) fn entry(&self, id: u64) -> Option<Entry> {
        self.lock().entries.iter().find(|e| e.id == id).cloned()
    }

    /// Moves an album in, all or nothing. The entry is saved before anything moves, so an
    /// interrupted removal can be restored.
    pub(super) fn move_album(&self, album: Album<'_>) -> Result<Entry, String> {
        let root = &self.root;
        prepare(root)?;
        let mut store = self.lock();
        store.next += 1;
        let entry = Entry {
            id: store.next,
            since_ms: crate::lidarr::now_ms(),
            title: album.title.to_owned(),
            artist: album.artist.to_owned(),
            files: album.files,
            bytes: album.bytes,
            units: album.units,
            lidarr: album.lidarr,
            rating: album.rating,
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
        let root = &self.root;
        files::writable(root)?;
        let trash = root.join(TRASH_DIR);
        if std::fs::symlink_metadata(&trash).is_ok_and(|m| !m.is_dir()) {
            return Err(format!("{TRASH_DIR} is not a folder"));
        }
        let entries = self.lock().entries.clone();
        let (mut gone, mut warnings) = (Vec::new(), Vec::new());
        for e in entries {
            let dir = trash.join(e.id.to_string());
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
