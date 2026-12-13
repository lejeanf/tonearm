//! `duplicates.json`: flagged and set-aside copies, and groups that are not duplicates.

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

impl Store {
    /// Loads `<dir>/duplicates.json`; a missing or damaged file is empty lists (logged).
    pub fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join(FILE_NAME));
        let data = path
            .as_deref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| match serde_json::from_str(&text) {
                Ok(d) => Some(d),
                Err(e) => {
                    tracing::warn!(error = %e, "duplicates.json is damaged: starting empty");
                    None
                }
            })
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
        }
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Data> {
        self.data.lock().unwrap_or_else(|e| e.into_inner())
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

    /// Adds the entries (one already there keeps its own) and saves; how many were new.
    /// `Err` when the list would pass [`MAX_ENTRIES`].
    pub fn add(&self, list: List, entries: Vec<(String, Entry)>) -> Result<usize, String> {
        self.add_and(list, entries, true)
    }

    /// [`Self::add`] in memory only: the caller owes a [`Self::flush`].
    pub fn add_unsaved(&self, list: List, entries: Vec<(String, Entry)>) -> Result<usize, String> {
        self.add_and(list, entries, false)
    }

    fn add_and(
        &self,
        list: List,
        entries: Vec<(String, Entry)>,
        save: bool,
    ) -> Result<usize, String> {
        let mut d = self.lock();
        let map = match list {
            List::Flagged => &mut d.flagged,
            List::Aside => &mut d.aside,
        };
        let new = entries.iter().filter(|(p, _)| !map.contains_key(p)).count();
        if map.len() + new > MAX_ENTRIES {
            return Err("too many copies in one list".to_owned());
        }
        for (p, e) in entries {
            map.entry(p).or_insert(e);
        }
        if save && new > 0 {
            self.save(&d);
        }
        Ok(new)
    }

    /// How many more entries the list takes.
    pub fn room(&self, list: List) -> usize {
        let d = self.lock();
        let len = match list {
            List::Flagged => d.flagged.len(),
            List::Aside => d.aside.len(),
        };
        MAX_ENTRIES.saturating_sub(len)
    }

    /// Takes the paths off the list and saves; how many were on it.
    pub fn remove(&self, list: List, paths: &[String]) -> usize {
        self.remove_and(list, paths, true)
    }

    /// [`Self::remove`] in memory only: the caller owes a [`Self::flush`].
    pub fn remove_unsaved(&self, list: List, paths: &[String]) -> usize {
        self.remove_and(list, paths, false)
    }

    /// Writes the lists as they are now.
    pub fn flush(&self) {
        self.save(&self.lock());
    }

    fn remove_and(&self, list: List, paths: &[String], save: bool) -> usize {
        let mut d = self.lock();
        let map = match list {
            List::Flagged => &mut d.flagged,
            List::Aside => &mut d.aside,
        };
        let n = paths
            .iter()
            .filter(|p| map.remove(p.as_str()).is_some())
            .count();
        if save && n > 0 {
            self.save(&d);
        }
        n
    }

    pub fn dismiss(&self, id: &str) -> Result<(), String> {
        let mut d = self.lock();
        if d.dismissed.len() >= MAX_ENTRIES {
            return Err("too many groups set aside as not duplicates".to_owned());
        }
        if d.dismissed.insert(id.to_owned()) {
            self.save(&d);
        }
        Ok(())
    }

    fn save(&self, d: &Data) {
        let Some(path) = &self.path else { return };
        crate::trash::mover::must_be_off();
        match serde_json::to_vec_pretty(d) {
            Ok(json) => {
                if let Err(e) = crate::secrets::write_private(path, &json) {
                    tracing::warn!(error = %e, "cannot save duplicates.json");
                }
            }
            Err(e) => tracing::warn!(error = %e, "cannot save duplicates.json"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let dir = std::env::temp_dir().join(format!("tonearm-dupstore-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
            1
        );
        let third = Store::open(Some(&dir));
        assert_eq!(third.all(List::Flagged).len(), 1);
        std::fs::write(dir.join(FILE_NAME), "{broken").unwrap();
        assert!(Store::open(Some(&dir)).all(List::Flagged).is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn unsaved_changes_show_at_once_and_reach_the_file_with_a_flush() {
        let dir = std::env::temp_dir().join(format!("tonearm-dupflush-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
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
        s.flush();
        assert_eq!(
            Store::open(Some(&dir))
                .all(List::Aside)
                .into_keys()
                .collect::<Vec<_>>(),
            ["a/2.mp3"]
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn without_a_state_directory_the_lists_live_in_memory() {
        let s = Store::open(None);
        assert_eq!(s.add(List::Flagged, vec![("x".into(), entry("t"))]), Ok(1));
        assert!(s.all(List::Flagged).contains_key("x"));
    }
}
