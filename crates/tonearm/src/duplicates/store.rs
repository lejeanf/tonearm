use crate::util::lock;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "duplicates.json";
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
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum List {
    Flagged,
    Aside,
}

pub struct Store {
    path: Option<PathBuf>,
    data: Mutex<Data>,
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
}

impl Store {
    pub fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join(FILE_NAME));
        let data = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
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

    pub fn follow(
        &self,
        moves: &[(String, String)],
        dismissed: Vec<String>,
    ) -> Result<usize, String> {
        let mut d = self.lock();
        let moved: Vec<(String, Entry)> = moves
            .iter()
            .filter_map(|(from, to)| Some((to.clone(), d.flagged.remove(from)?)))
            .collect();
        let n = moved.len();
        d.flagged.extend(moved);
        let known = d.dismissed.len();
        d.dismissed.extend(dismissed);
        if n > 0 || d.dismissed.len() > known {
            self.save(&d)?;
        }
        Ok(n)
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
            })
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
        assert_eq!(s.follow(&trade, vec!["g2".into()]), Ok(2));
        let again = Store::open(Some(&dir));
        let flagged = again.all(List::Flagged);
        assert_eq!(flagged.len(), 2);
        assert_eq!(
            (&flagged["a"], &flagged["b"]),
            (&entry("two"), &entry("one"))
        );
        assert!(again.dismissed().contains("g2"));
    }

    #[test]
    fn without_a_state_directory_the_lists_live_in_memory() {
        let s = Store::open(None);
        assert_eq!(s.add(List::Flagged, vec![("x".into(), entry("t"))]), Ok(1));
        assert!(s.all(List::Flagged).contains_key("x"));
    }
}
