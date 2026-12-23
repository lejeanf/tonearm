use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "lidarr-requests.json";
pub const MAX_ENTRIES: usize = 200;
pub const HISTORY_MS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub artist: String,
    pub artist_id: String,
    pub title: String,
    #[serde(default)]
    pub year: Option<u16>,
    #[serde(default)]
    pub album_id: Option<i64>,
    #[serde(default)]
    pub added: bool,
    #[serde(default)]
    pub setup: bool,
    #[serde(default)]
    pub at_ms: u64,
    #[serde(default)]
    pub rescanned: bool,
    #[serde(default)]
    pub library_dir: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub finished_ms: Option<u64>,
    #[serde(default)]
    pub setup_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub searched_ms: Option<u64>,
    #[serde(default)]
    pub removed_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn_ms: Option<u64>,
    #[serde(default)]
    pub soulseek: Option<SoulseekFetch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completes: Option<Completes>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completes {
    pub files: Vec<String>,
    #[serde(default)]
    pub done: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoulseekFetch {
    pub user: String,
    pub folder: String,
}

impl Entry {
    fn ended_ms(&self) -> Option<u64> {
        self.removed_ms
            .or(self.finished_ms)
            .or(self.rescanned.then_some(self.at_ms))
    }
}

pub struct Store {
    path: Option<PathBuf>,
    pub entries: Vec<Entry>,
}

impl Store {
    pub fn open(state_dir: Option<&Path>) -> Self {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let mut entries: Vec<Entry> = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        entries.truncate(MAX_ENTRIES);
        let mut store = Self { path, entries };
        store.prune(crate::lidarr::now_ms());
        store
    }

    pub fn prune(&mut self, now: u64) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| {
            e.ended_ms()
                .is_none_or(|t| now.saturating_sub(t) <= HISTORY_MS)
        });
        self.entries.len() != before
    }

    pub fn get(&self, id: &str) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut Entry> {
        self.entries.iter_mut().find(|e| e.id == id)
    }

    pub fn put(&mut self, entry: Entry) {
        self.entries.retain(|e| e.id != entry.id);
        self.entries.insert(0, entry);
        while self.entries.len() > MAX_ENTRIES {
            let drop = self
                .entries
                .iter()
                .rposition(|e| e.removed_ms.is_some())
                .or_else(|| self.entries.iter().rposition(|e| e.rescanned))
                .unwrap_or(self.entries.len() - 1);
            self.entries.remove(drop);
        }
    }

    pub fn remove(&mut self, id: &str) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.id != id);
        self.entries.len() != before
    }

    pub fn edit<T>(&mut self, change: impl FnOnce(&mut Self) -> T) -> Result<T, String> {
        let before = self.entries.clone();
        let out = change(self);
        if self.entries != before
            && let Err(e) = self.save()
        {
            self.entries = before;
            return Err(e);
        }
        Ok(out)
    }

    pub fn save(&self) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        serde_json::to_vec_pretty(&self.entries)
            .map_err(anyhow::Error::from)
            .and_then(|json| crate::fsutil::write_private(path, &json))
            .map_err(|e| {
                tracing::warn!(error = %format!("{e:#}"), "cannot save the Lidarr requests");
                format!("the list of requests could not be saved: {e:#}")
            })
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::testing::TempDir;

    pub(in crate::lidarr) fn entry(id: &str) -> Entry {
        Entry {
            id: id.to_owned(),
            artist: "A".into(),
            artist_id: "x".into(),
            title: "T".into(),
            year: None,
            album_id: None,
            added: false,
            setup: false,
            at_ms: 1,
            rescanned: false,
            library_dir: None,
            error: None,
            finished_ms: None,
            setup_ms: None,
            searched_ms: None,
            removed_ms: None,
            turn_ms: None,
            soulseek: None,
            completes: None,
        }
    }

    #[test]
    fn a_change_that_cannot_be_saved_is_taken_back() {
        let dir = TempDir::new("requests-unsaved");
        let mut s = Store::open(Some(&dir));
        s.edit(|s| s.put(entry("kept"))).unwrap();
        std::fs::remove_file(dir.join(FILE_NAME)).unwrap();
        std::fs::create_dir_all(dir.join(FILE_NAME).join("in-the-way")).unwrap();
        let said = s.edit(|s| s.put(entry("lost"))).unwrap_err();
        assert!(said.contains("could not be saved"), "{said}");
        assert!(s.get("lost").is_none(), "an unsaved request stays listed");
        assert!(s.get("kept").is_some());
    }

    #[test]
    fn removed_entries_are_evicted_first() {
        let mut s = Store::open(None);
        for i in 0..MAX_ENTRIES {
            let mut e = entry(&i.to_string());
            e.rescanned = true;
            e.removed_ms = (i == 3).then_some(u64::MAX);
            s.put(e);
        }
        s.put(entry("new"));
        assert!(s.get("3").is_none());
        assert!(s.get("0").is_some());
    }

    #[test]
    fn old_files_load_and_old_history_is_pruned() {
        let old = r#"[{"id":"a","artist":"A","artist_id":"x","title":"T","at_ms":5,"rescanned":true},
                      {"id":"b","artist":"A","artist_id":"x","title":"U","at_ms":5}]"#;
        let mut v: Vec<Entry> = serde_json::from_str(old).unwrap();
        assert_eq!((v[0].finished_ms, v[0].removed_ms), (None, None));
        let mut s = Store::open(None);
        s.entries.append(&mut v);
        let mut recent = entry("c");
        recent.removed_ms = Some(HISTORY_MS + 1000);
        let mut gone = entry("d");
        gone.removed_ms = Some(10);
        s.entries.push(recent);
        s.entries.push(gone);
        assert!(s.prune(HISTORY_MS + 2000));
        let ids: Vec<&str> = s.entries.iter().map(|e| e.id.as_str()).collect();
        assert_eq!(
            ids,
            ["b", "c"],
            "ended long ago: gone; still followed or recent: kept"
        );
        assert!(!s.prune(HISTORY_MS + 2000));
    }

    #[test]
    fn newest_first_and_bounded() {
        let mut s = Store::open(None);
        for i in 0..MAX_ENTRIES + 5 {
            let mut e = entry(&i.to_string());
            e.rescanned = i % 2 == 0;
            s.put(e);
        }
        assert_eq!(s.entries.len(), MAX_ENTRIES);
        assert_eq!(s.entries[0].id, (MAX_ENTRIES + 4).to_string());
        s.put(entry("7"));
        assert_eq!(s.entries[0].id, "7");
        assert!(s.remove("7"));
        assert!(!s.remove("7"));
    }

    #[test]
    fn saved_and_read_back() {
        let dir = TempDir::new("lidarr-store");
        let mut s = Store::open(Some(&dir));
        s.put(entry("a"));
        s.save().unwrap();
        let again = Store::open(Some(&dir));
        assert_eq!(again.entries, s.entries);
        std::fs::write(dir.join(FILE_NAME), "not json").unwrap();
        assert!(Store::open(Some(&dir)).entries.is_empty());
        assert_eq!(
            std::fs::read(dir.join("lidarr-requests.json.damaged")).unwrap(),
            b"not json"
        );
    }
}
