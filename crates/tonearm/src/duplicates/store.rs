use crate::util::lock;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "duplicates.json";
pub const FOLLOWED_NAME: &str = "duplicates-followed.json";
pub const MAX_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Entry {
    pub since_ms: u64,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    flagged: BTreeMap<String, Entry>,
    #[serde(default)]
    aside: BTreeMap<String, Entry>,
    #[serde(default)]
    dismissed: BTreeSet<String>,
    #[serde(default)]
    followed: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renames {
    pub batch: Option<u64>,
    pub moves: Vec<(String, String)>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Flagged,
    Aside,
}

pub struct Store {
    path: Option<PathBuf>,
    data: Mutex<Data>,
    noted: AtomicU64,
}

impl Data {
    fn list(&mut self, list: List) -> &mut BTreeMap<String, Entry> {
        match list {
            List::Flagged => &mut self.flagged,
            List::Aside => &mut self.aside,
        }
    }

    fn add(&mut self, list: List, entries: Vec<(String, Entry)>) -> Result<usize, String> {
        let map = self.list(list);
        let new = entries.iter().filter(|(p, _)| !map.contains_key(p)).count();
        if map.len() + new > MAX_ENTRIES {
            return Err("too many copies in one list".to_owned());
        }
        for (p, e) in entries {
            map.entry(p).or_insert(e);
        }
        Ok(new)
    }

    fn remove(&mut self, list: List, paths: &[String]) -> usize {
        let map = self.list(list);
        paths
            .iter()
            .filter(|p| map.remove(p.as_str()).is_some())
            .count()
    }

    fn take_along(&mut self, step: &Renames) -> usize {
        if step.batch.is_some_and(|id| Some(id) <= self.followed) {
            return 0;
        }
        let earlier = |e: &Entry| step.batch.is_none_or(|id| e.since_ms <= id);
        let mut moved = Vec::new();
        for (from, to) in &step.moves {
            if self.flagged.get(from).is_some_and(earlier)
                && let Some(e) = self.flagged.remove(from)
            {
                moved.push((to.clone(), e));
            }
        }
        for (_, to) in &step.moves {
            if self.flagged.get(to).is_some_and(earlier) {
                self.flagged.remove(to);
            }
        }
        let n = moved.len();
        self.flagged.extend(moved);
        if !self.flagged.is_empty() {
            self.followed = self.followed.max(step.batch);
        }
        n
    }
}

impl Store {
    pub fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join(FILE_NAME));
        let mut data: Data = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        let noted: Option<u64> = dir.and_then(|d| crate::fsutil::load_json(&d.join(FOLLOWED_NAME)));
        data.followed = data.followed.or(noted);
        Self {
            path,
            data: Mutex::new(data),
            noted: AtomicU64::new(noted.unwrap_or(0)),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        lock(&self.data)
    }

    pub fn all(&self, list: List) -> BTreeMap<String, Entry> {
        let d = self.lock();
        match list {
            List::Flagged => d.flagged.clone(),
            List::Aside => d.aside.clone(),
        }
    }

    pub fn dismissed(&self) -> BTreeSet<String> {
        self.lock().dismissed.clone()
    }

    fn edit<T>(&self, change: impl FnOnce(&mut Data) -> Result<T, String>) -> Result<T, String> {
        let mut d = self.lock();
        let mut next = d.clone();
        let done = change(&mut next)?;
        if next != *d {
            self.save(&next)?;
            *d = next;
        }
        Ok(done)
    }

    pub fn add(&self, list: List, entries: Vec<(String, Entry)>) -> Result<usize, String> {
        self.edit(|d| d.add(list, entries))
    }

    pub fn add_unsaved(&self, list: List, entries: Vec<(String, Entry)>) -> Result<usize, String> {
        self.lock().add(list, entries)
    }

    pub fn room(&self, list: List) -> usize {
        let d = self.lock();
        let len = match list {
            List::Flagged => d.flagged.len(),
            List::Aside => d.aside.len(),
        };
        MAX_ENTRIES.saturating_sub(len)
    }

    pub fn remove(&self, list: List, paths: &[String]) -> Result<usize, String> {
        self.edit(|d| Ok(d.remove(list, paths)))
    }

    pub fn remove_unsaved(&self, list: List, paths: &[String]) -> usize {
        self.lock().remove(list, paths)
    }

    pub fn flush(&self) -> Result<(), String> {
        self.save(&self.lock())
    }

    pub fn followed(&self) -> u64 {
        self.lock().followed.unwrap_or(0)
    }

    pub fn follow(&self, steps: &[Renames], dismissed: Vec<String>) -> Result<usize, String> {
        self.edit(|d| {
            let n = steps.iter().map(|s| d.take_along(s)).sum();
            d.dismissed.extend(dismissed);
            Ok(n)
        })
    }

    pub fn settle(
        &self,
        moved: &[(String, String)],
        stale: &[String],
        last: u64,
    ) -> Result<(), String> {
        self.edit(|d| {
            let entries: Vec<_> = moved
                .iter()
                .filter_map(|(from, to)| Some((to.clone(), d.flagged.remove(from)?)))
                .collect();
            d.remove(List::Flagged, stale);
            d.flagged.extend(entries);
            d.followed = d.followed.max(Some(last));
            Ok(())
        })
    }

    pub fn dismiss(&self, id: &str) -> Result<(), String> {
        self.edit(|d| {
            if d.dismissed.len() >= MAX_ENTRIES {
                return Err("too many groups set aside as not duplicates".to_owned());
            }
            d.dismissed.insert(id.to_owned());
            Ok(())
        })
    }

    fn save(&self, d: &Data) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        crate::fsutil::must_be_off();
        serde_json::to_vec_pretty(d)
            .map_err(std::io::Error::other)
            .and_then(|json| crate::fsutil::write_atomic(path, &json, 0o600))
            .map_err(|e| {
                tracing::warn!(error = %e, "cannot save duplicates.json");
                let why = crate::fileerror::FileError::from(e);
                format!("the list of duplicates could not be saved: {why}")
            })?;
        self.note(path, d.followed.unwrap_or(0));
        Ok(())
    }

    fn note(&self, list: &Path, followed: u64) {
        if self.noted.load(Ordering::Relaxed) == followed {
            return;
        }
        let file = list.with_file_name(FOLLOWED_NAME);
        match crate::fsutil::save_json(&file, &followed, 0o600) {
            Ok(()) => self.noted.store(followed, Ordering::Relaxed),
            Err(e) => tracing::warn!(error = %e, "cannot save duplicates-followed.json"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn entry(title: &str) -> Entry {
        Entry {
            since_ms: 5,
            title: title.into(),
            artist: "A".into(),
            album: "B".into(),
            bytes: 10,
        }
    }

    #[test]
    fn lists_survive_a_restart_and_entries_come_off() {
        let dir = TempDir::new("dupstore");
        let s = Store::open(Some(&dir));
        let two = vec![
            ("a/1.mp3".to_owned(), entry("one")),
            ("a/2.mp3".to_owned(), entry("two")),
        ];
        assert_eq!(s.add(List::Flagged, two), Ok(2));
        assert_eq!(
            s.add(List::Flagged, vec![("a/1.mp3".into(), entry("changed"))]),
            Ok(0)
        );
        assert_eq!(
            s.add(List::Aside, vec![("b/1.flac".into(), entry("x"))]),
            Ok(1)
        );
        s.dismiss("g1").unwrap();
        let again = Store::open(Some(&dir));
        assert_eq!(again.all(List::Flagged)["a/1.mp3"], entry("one"));
        assert_eq!(again.all(List::Aside).len(), 1);
        assert!(again.dismissed().contains("g1"));
        assert_eq!(
            again.remove(List::Flagged, &["a/1.mp3".into(), "nope".into()]),
            Ok(1)
        );
        let third = Store::open(Some(&dir));
        assert_eq!(third.all(List::Flagged).len(), 1);
        std::fs::write(dir.join(FILE_NAME), "{broken").unwrap();
        assert!(Store::open(Some(&dir)).all(List::Flagged).is_empty());
        assert_eq!(
            std::fs::read(dir.join("duplicates.json.damaged")).unwrap(),
            b"{broken"
        );
    }

    #[test]
    fn unsaved_changes_show_at_once_and_reach_the_file_with_a_flush() {
        let dir = TempDir::new("dupflush");
        let s = Store::open(Some(&dir));
        s.add(List::Aside, vec![("a/1.mp3".into(), entry("one"))])
            .unwrap();
        assert_eq!(
            s.add_unsaved(List::Aside, vec![("a/2.mp3".into(), entry("two"))]),
            Ok(1)
        );
        assert_eq!(s.remove_unsaved(List::Aside, &["a/1.mp3".into()]), 1);
        assert_eq!(
            s.all(List::Aside).into_keys().collect::<Vec<_>>(),
            ["a/2.mp3"]
        );
        assert_eq!(
            Store::open(Some(&dir))
                .all(List::Aside)
                .into_keys()
                .collect::<Vec<_>>(),
            ["a/1.mp3"],
            "the file still has what was saved"
        );
        s.flush().unwrap();
        assert_eq!(
            Store::open(Some(&dir))
                .all(List::Aside)
                .into_keys()
                .collect::<Vec<_>>(),
            ["a/2.mp3"]
        );
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_refused_and_taken_back() {
        let dir = TempDir::new("dupunsaved");
        let s = Store::open(Some(&dir));
        s.add(List::Flagged, vec![("a/1.mp3".into(), entry("one"))])
            .unwrap();
        let file = dir.join(FILE_NAME);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in the way")).unwrap();
        let added = s.add(List::Flagged, vec![("a/2.mp3".into(), entry("two"))]);
        assert!(added.is_err_and(|e| e.contains("could not be saved")));
        assert!(s.remove(List::Flagged, &["a/1.mp3".into()]).is_err());
        assert!(s.dismiss("g1").is_err());
        assert!(s.dismissed().is_empty());
        assert_eq!(
            s.all(List::Flagged).into_keys().collect::<Vec<_>>(),
            ["a/1.mp3"],
            "the page shows what is on disk"
        );
    }

    #[test]
    fn a_flag_follows_its_file_also_when_two_files_trade_names() {
        let dir = TempDir::new("dupfollow");
        let s = Store::open(Some(&dir));
        let two = vec![
            ("a".to_owned(), entry("one")),
            ("b".to_owned(), entry("two")),
        ];
        s.add(List::Flagged, two).unwrap();
        let trade =
            [("a", "b"), ("b", "a"), ("x", "y")].map(|(from, to)| (from.to_owned(), to.to_owned()));
        let trade = [Renames {
            batch: Some(6),
            moves: trade.to_vec(),
        }];
        assert_eq!(s.follow(&trade, vec!["g2".into()]), Ok(2));
        assert_eq!(s.follow(&trade, Vec::new()), Ok(0), "followed twice");
        let again = Store::open(Some(&dir));
        let flagged = again.all(List::Flagged);
        assert_eq!(flagged.len(), 2);
        assert_eq!(
            (&flagged["a"], &flagged["b"]),
            (&entry("two"), &entry("one"))
        );
        assert!(again.dismissed().contains("g2"));
    }

    fn step(batch: u64, moves: &[(&str, &str)]) -> Renames {
        Renames {
            batch: Some(batch),
            moves: moves
                .iter()
                .map(|(from, to)| ((*from).to_owned(), (*to).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn a_flag_follows_its_file_through_several_batches_in_their_order() {
        let s = Store::open(None);
        s.add(List::Flagged, vec![("a".into(), entry("one"))])
            .unwrap();
        let steps = [step(6, &[("a", "b")]), step(7, &[("b", "c"), ("d", "b")])];
        s.follow(&steps, Vec::new()).unwrap();
        let flagged = s.all(List::Flagged);
        assert_eq!(
            flagged.into_keys().collect::<Vec<_>>(),
            ["c"],
            "the flag landed on another file"
        );
    }

    #[test]
    fn a_later_flag_and_a_name_taken_over_are_not_carried_along() {
        let s = Store::open(None);
        s.add(List::Flagged, vec![("a".into(), entry("one"))])
            .unwrap();
        assert_eq!(s.follow(&[step(4, &[("a", "b")])], Vec::new()), Ok(0));
        assert!(s.all(List::Flagged).contains_key("a"), "flagged after it");
        s.follow(&[step(6, &[("x", "a")])], Vec::new()).unwrap();
        assert!(s.all(List::Flagged).is_empty(), "x got the flag of a");
        let s = Store::open(None);
        s.add(List::Flagged, vec![("z".into(), entry("one"))])
            .unwrap();
        s.follow(&[step(3, &[("y", "z")])], Vec::new()).unwrap();
        assert!(s.all(List::Flagged).contains_key("z"), "flagged since");
    }

    #[test]
    fn a_rename_that_cannot_be_saved_moves_no_flag() {
        let dir = TempDir::new("dupfollow-unsaved");
        let s = Store::open(Some(&dir));
        s.add(List::Flagged, vec![("a".into(), entry("one"))])
            .unwrap();
        let file = dir.join(FILE_NAME);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in the way")).unwrap();
        let said = s.follow(&[step(6, &[("a", "b")])], vec!["g".into()]);
        assert!(said.is_err_and(|e| e.contains("could not be saved")));
        assert_eq!(
            s.all(List::Flagged).into_keys().collect::<Vec<_>>(),
            ["a"],
            "memory moved ahead of the file"
        );
        assert!(s.dismissed().is_empty());
    }

    #[test]
    fn without_a_state_directory_the_lists_live_in_memory() {
        let s = Store::open(None);
        assert_eq!(s.add(List::Flagged, vec![("x".into(), entry("t"))]), Ok(1));
        assert!(s.all(List::Flagged).contains_key("x"));
    }
}
