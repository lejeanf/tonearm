//! The undo log, one file per batch.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tonearm_proto::tidy::BatchInfo;

use super::tags::Values;
use crate::library::write_atomic;

const SHOWN: usize = 30;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagEdit {
    pub uri: String,
    pub before: Values,
    pub after: Values,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Move {
    pub from: String,
    pub to: String,
    /// A music file (the others are covers and the like).
    pub track: bool,
    /// MPD's stickers of `from` (ratings, play counts).
    #[serde(default)]
    pub stickers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistMove {
    pub id: i64,
    /// Lidarr's own paths.
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Batch {
    pub id: u64,
    pub label: String,
    #[serde(default)]
    pub tags: Vec<TagEdit>,
    #[serde(default)]
    pub moves: Vec<Move>,
    #[serde(default)]
    pub lidarr: Vec<ArtistMove>,
    /// MPD has rescanned and the playlists follow.
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub undone: bool,
}

impl Batch {
    pub fn paths(&self) -> BTreeSet<&str> {
        self.tags
            .iter()
            .map(|t| t.uri.as_str())
            .chain(
                self.moves
                    .iter()
                    .flat_map(|m| [m.from.as_str(), m.to.as_str()]),
            )
            .collect()
    }

    pub fn info(&self) -> BatchInfo {
        BatchInfo {
            id: self.id,
            label: self.label.clone(),
            files: u32::try_from(self.tags.len() + self.moves.len()).unwrap_or(u32::MAX),
            undone: self.undone,
            unfinished: !self.synced,
        }
    }
}

fn read(file: &Path) -> Option<Batch> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

#[derive(Debug, Clone)]
pub struct Journal(PathBuf);

impl Journal {
    pub fn new(state_dir: &Path) -> Self {
        Self(state_dir.join("tidy-journal"))
    }

    fn path(&self, id: u64) -> PathBuf {
        self.0.join(format!("{id}.json"))
    }

    fn ids(&self) -> Vec<u64> {
        let mut out: Vec<u64> = std::fs::read_dir(&self.0)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().to_str()?.strip_suffix(".json")?.parse().ok())
            .collect();
        out.sort_unstable();
        out
    }

    /// A new id, in time order and above every earlier one.
    pub fn next_id(&self) -> u64 {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0));
        now.max(self.ids().last().map_or(0, |i| i + 1))
    }

    pub fn save(&self, batch: &Batch) -> Result<(), String> {
        std::fs::create_dir_all(&self.0)
            .and_then(|()| {
                let json = serde_json::to_vec(batch).map_err(std::io::Error::other)?;
                write_atomic(&self.path(batch.id), &json)
            })
            .map_err(|e| format!("the undo log cannot be written: {e}"))
    }

    /// The listed file of a batch: `id` can come from a request, so it never builds a path.
    fn file(&self, id: u64) -> Option<PathBuf> {
        let name = format!("{id}.json");
        std::fs::read_dir(&self.0)
            .ok()?
            .flatten()
            .find(|e| e.file_name() == *name)
            .map(|e| e.path())
    }

    pub fn forget(&self, id: u64) {
        if let Some(file) = self.file(id) {
            let _ = std::fs::remove_file(file);
        }
    }

    pub fn load(&self, id: u64) -> Option<Batch> {
        read(&self.file(id)?)
    }

    pub fn recent(&self) -> Vec<BatchInfo> {
        self.ids()
            .into_iter()
            .rev()
            .take(SHOWN)
            .filter_map(|i| read(&self.path(i)).map(|b| b.info()))
            .collect()
    }

    /// Batches whose playlists have not followed yet (an interrupted run).
    pub fn unsynced(&self) -> Vec<Batch> {
        self.ids()
            .into_iter()
            .filter_map(|i| read(&self.path(i)))
            .filter(|b| !b.synced && !b.undone)
            .collect()
    }

    /// A later change that touches the same files and still stands.
    pub fn blocker(&self, batch: &Batch) -> Option<BatchInfo> {
        let paths = batch.paths();
        self.ids()
            .into_iter()
            .filter(|i| *i > batch.id)
            .filter_map(|i| read(&self.path(i)))
            .find(|b| !b.undone && b.paths().iter().any(|p| paths.contains(p)))
            .map(|b| b.info())
    }
}
