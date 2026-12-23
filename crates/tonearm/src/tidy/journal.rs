use crate::util::now_ms;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde::{Deserialize, Serialize};
use tonearm_proto::tidy::{BatchDetail, BatchInfo, Change, FieldSummary, Rename};

use super::tags::{Field, Values};
use crate::library::model::parent;

const SHOWN: usize = 30;
const PER_MOVE_MS: u64 = 1000;
const PER_EDIT_MS: u64 = 3 * 1000;
const TOGETHER_MS: u64 = 60 * 1000;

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
    #[serde(default)]
    pub ended_ms: u64,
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
        let now = now_ms();
        now.max(self.ids().last().map_or(0, |i| i + 1))
    }

    fn written(&self) -> Vec<(u64, u64)> {
        let written = |id| {
            let at = std::fs::metadata(self.path(id)).ok()?.modified().ok()?;
            let ms = at.duration_since(std::time::UNIX_EPOCH).ok()?.as_millis();
            Some((id, u64::try_from(ms).ok()?))
        };
        self.ids().into_iter().filter_map(written).collect()
    }

    fn end_of(&self, batch: &Batch, written: &[(u64, u64)]) -> u64 {
        if batch.ended_ms > 0 {
            return batch.ended_ms;
        }
        let Some(&(_, at)) = written.iter().find(|w| w.0 == batch.id) else {
            return batch.id;
        };
        let other_run =
            |id| batch.run == 0 || read(&self.path(id)).is_none_or(|b| b.run != batch.run);
        let rewritten = written
            .iter()
            .any(|&(id, w)| id != batch.id && w.abs_diff(at) <= TOGETHER_MS && other_run(id));
        let next = written.iter().map(|w| w.0).find(|id| *id > batch.id);
        let longest =
            batch.moves.len() as u64 * PER_MOVE_MS + batch.tags.len() as u64 * PER_EDIT_MS;
        let latest = next
            .unwrap_or(u64::MAX)
            .min(batch.id.saturating_add(longest));
        if rewritten || at > latest {
            return batch.id;
        }
        at.max(batch.id)
    }

    pub fn save(&self, batch: &Batch) -> Result<(), String> {
        let mut dated = batch.clone();
        if batch.synced {
            dated.ended_ms = self.end_of(batch, &self.written());
        }
        let batch = &dated;
        std::fs::create_dir_all(&self.0)
            .and_then(|()| crate::fsutil::save_json(&self.path(batch.id), batch, 0o640))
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

    pub fn after(&self, id: u64) -> Vec<Batch> {
        let written = self.written();
        self.ids()
            .into_iter()
            .filter(|i| *i > id)
            .filter_map(|i| read(&self.path(i)))
            .map(|mut b| {
                b.ended_ms = self.end_of(&b, &written);
                b
            })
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
    use crate::testing::TempDir;

    #[test]
    fn a_run_is_listed_as_one_change_and_undone_as_one() {
        let dir = TempDir::new("journal");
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
    }

    const MINUTE: u64 = 60 * 1000;
    const START: u64 = 1_700_000_000_000;

    fn old(id: u64, changes: usize, run: u64) -> Batch {
        let moved = Move {
            from: "a".into(),
            to: "b".into(),
            track: true,
            stickers: Vec::new(),
        };
        Batch {
            id,
            run,
            moves: vec![moved; changes],
            ..Batch::default()
        }
    }

    fn written_at(journal: &Journal, batch: &Batch, ms: u64) {
        journal.save(batch).unwrap();
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(ms);
        let file = std::fs::File::options()
            .write(true)
            .open(journal.path(batch.id))
            .unwrap();
        file.set_modified(at).unwrap();
    }

    fn end(journal: &Journal, id: u64) -> u64 {
        let all = journal.after(0);
        all.iter().find(|b| b.id == id).unwrap().ended_ms - START
    }

    #[test]
    fn a_batch_without_an_end_ends_when_its_file_was_written() {
        let dir = TempDir::new("journal-end");
        let journal = Journal::new(&dir, &Listed::default());
        written_at(&journal, &old(START, 2000, 0), START + 20 * MINUTE);
        assert_eq!(end(&journal, START), 20 * MINUTE);
        let (first, second) = (START + 60 * MINUTE, START + 70 * MINUTE);
        written_at(&journal, &old(first, 2000, first), START + 90 * MINUTE);
        written_at(&journal, &old(second, 2000, first), START + 90 * MINUTE);
        assert_eq!(end(&journal, first), 60 * MINUTE, "the next one had begun");
        assert_eq!(end(&journal, second), 90 * MINUTE);
    }

    #[test]
    fn a_batch_written_again_later_does_not_end_later() {
        let dir = TempDir::new("journal-again");
        let journal = Journal::new(&dir, &Listed::default());
        let days = 48 * 60 * MINUTE;
        written_at(&journal, &old(START, 1, 0), START + days);
        assert_eq!(end(&journal, START), 0, "ended days later");

        let again = START + 10 * MINUTE;
        written_at(&journal, &old(again, 2000, 0), again + 25 * MINUTE);
        let mut undone = old(START, 1, 0);
        undone.undone = true;
        written_at(&journal, &undone, again + 25 * MINUTE);
        assert_eq!(end(&journal, again), 10 * MINUTE, "ended with the undo");
    }

    #[test]
    fn saving_a_batch_again_keeps_its_end() {
        let dir = TempDir::new("journal-keeps");
        let journal = Journal::new(&dir, &Listed::default());
        let mut batch = old(START, 2000, 0);
        written_at(&journal, &batch, START + 20 * MINUTE);
        batch.synced = true;
        journal.save(&batch).unwrap();
        let held = journal.load(START).unwrap();
        assert_eq!(held.ended_ms, START + 20 * MINUTE, "the end moved");
    }
}
