use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tonearm_proto::tidy::{BatchDetail, BatchInfo, Change, FieldSummary, Rename};

use super::tags::{Field, Values};
use crate::library::model::parent;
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
    pub track: bool,
    #[serde(default)]
    pub stickers: Vec<(String, String)>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ArtistMove {
    pub id: i64,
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
    #[serde(default)]
    pub synced: bool,
    #[serde(default)]
    pub undone: bool,
    #[serde(default)]
    pub run: u64,
    #[serde(default)]
    pub albums: u32,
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
            run: self.run,
            albums: self.albums,
            summary: self.summary(),
        }
    }

    fn changes(&self) -> impl Iterator<Item = Change> + '_ {
        self.tags.iter().flat_map(|edit| {
            edit.after.iter().filter_map(|(field, after)| {
                let before = edit.before.iter().find(|(f, _)| f == field);
                let old = before.map(|(_, v)| v.join("; ")).unwrap_or_default();
                let new = after.join("; ");
                (old != new).then(|| Change {
                    file: edit.uri.clone(),
                    field: words(*field).to_owned(),
                    old,
                    new,
                })
            })
        })
    }

    fn summary(&self) -> Vec<FieldSummary> {
        let mut out: Vec<FieldSummary> = Vec::new();
        for change in self.changes() {
            count_in(&mut out, &change.field, &change.old, &change.new);
        }
        for m in self.moves.iter().filter(|m| m.track) {
            count_in(&mut out, "Folder", parent(&m.from), parent(&m.to));
        }
        out
    }

    pub fn detail(&self) -> BatchDetail {
        BatchDetail {
            changes: self.changes().collect(),
            moves: self
                .moves
                .iter()
                .map(|m| Rename {
                    album: parent(&m.from).to_owned(),
                    from: m.from.clone(),
                    to: m.to.clone(),
                })
                .collect(),
        }
    }
}

fn count_in(summary: &mut Vec<FieldSummary>, field: &str, old: &str, new: &str) {
    let Some(held) = summary.iter_mut().find(|s| s.field == field) else {
        summary.push(FieldSummary {
            field: field.to_owned(),
            old: old.to_owned(),
            new: new.to_owned(),
            files: 1,
        });
        return;
    };
    held.files = held.files.saturating_add(1);
    if held.old != old {
        held.old.clear();
    }
    if held.new != new {
        held.new.clear();
    }
}

fn words(field: Field) -> &'static str {
    match field {
        Field::Title => "Title",
        Field::Artist => "Artist",
        Field::AlbumArtist => "Album artist",
        Field::Album => "Album",
        Field::Track => "Track",
        Field::Disc => "Disc",
        Field::Year => "Year",
        Field::Genre => "Genre",
        Field::MbTrack => "MusicBrainz track id",
        Field::MbAlbum => "MusicBrainz album id",
        Field::MbArtist => "MusicBrainz artist id",
    }
}

impl super::Tidy {
    pub fn batch(&self, id: u64) -> Option<BatchDetail> {
        let state = self.cfg.state_dir.as_ref()?;
        Some(Journal::new(state, &self.listed).load(id)?.detail())
    }
}

fn read(file: &Path) -> Option<Batch> {
    serde_json::from_slice(&std::fs::read(file).ok()?).ok()
}

pub type Listed = Arc<Mutex<HashMap<u64, BatchInfo>>>;

#[derive(Debug, Clone)]
pub struct Journal(PathBuf, Listed);

impl Journal {
    pub fn new(state_dir: &Path, listed: &Listed) -> Self {
        Self(state_dir.join("tidy-journal"), listed.clone())
    }

    fn listed(&self) -> MutexGuard<'_, HashMap<u64, BatchInfo>> {
        self.1.lock().unwrap_or_else(PoisonError::into_inner)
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
            .map_err(|e| format!("the undo log cannot be written: {e}"))?;
        self.listed().insert(batch.id, batch.info());
        Ok(())
    }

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
        self.listed().remove(&id);
    }

    pub fn load(&self, id: u64) -> Option<Batch> {
        read(&self.file(id)?)
    }

    pub fn recent(&self) -> Vec<BatchInfo> {
        self.older(u64::MAX)
    }

    pub fn older(&self, before: u64) -> Vec<BatchInfo> {
        let mut listed = self.listed();
        let mut out = Vec::new();
        let (mut changes, mut run) = (0, 0);
        for id in self.ids().into_iter().rev().filter(|i| *i < before) {
            let Some(info) = listed
                .get(&id)
                .cloned()
                .or_else(|| read(&self.path(id)).map(|b| b.info()))
            else {
                continue;
            };
            listed.insert(id, info.clone());
            if info.run == 0 || info.run != run {
                changes += 1;
                run = info.run;
            }
            if changes > SHOWN {
                break;
            }
            out.push(info);
        }
        out
    }

    pub fn run_batches(&self, run: u64) -> Vec<Batch> {
        self.ids()
            .into_iter()
            .rev()
            .filter(|i| *i >= run)
            .filter_map(|i| read(&self.path(i)))
            .filter(|b| b.run == run && !b.undone)
            .collect()
    }

    pub fn unsynced(&self) -> Vec<Batch> {
        self.ids()
            .into_iter()
            .filter_map(|i| read(&self.path(i)))
            .filter(|b| !b.synced && !b.undone)
            .collect()
    }

    pub fn blocker(&self, batch: &Batch) -> Option<BatchInfo> {
        let paths = batch.paths();
        self.ids()
            .into_iter()
            .filter(|i| *i > batch.id)
            .filter_map(|i| read(&self.path(i)))
            .filter(|b| batch.run == 0 || b.run != batch.run)
            .find(|b| !b.undone && b.paths().iter().any(|p| paths.contains(p)))
            .map(|b| b.info())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_run_is_listed_as_one_change_and_undone_as_one() {
        let dir =
            std::env::temp_dir().join(format!("tidy-journal-{}", super::super::files::unique()));
        let journal = Journal::new(&dir, &Listed::default());
        let batch = |id, run, undone| Batch {
            id,
            run,
            undone,
            ..Batch::default()
        };
        for id in 1..=40 {
            journal.save(&batch(id, 0, false)).unwrap();
        }
        for id in 41..=100 {
            journal.save(&batch(id, 41, id == 50)).unwrap();
        }
        let recent = journal.recent();
        assert_eq!(recent.len(), 60 + SHOWN - 1);
        assert_eq!((recent[0].id, recent[59].id, recent[60].id), (100, 41, 40));
        let standing = journal.run_batches(41);
        assert_eq!(standing.len(), 59);
        assert_eq!(standing[0].id, 100);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
