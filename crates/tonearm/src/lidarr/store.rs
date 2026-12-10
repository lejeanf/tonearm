//! The requests Tonearm follows: `lidarr-requests.json` in the state directory (mode 0600,
//! replaced atomically). Lidarr holds the truth about downloads; this only remembers which
//! albums the user asked for and what was already done about each.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "lidarr-requests.json";
/// The list never grows past this: the oldest finished entries go first.
pub const MAX_ENTRIES: usize = 200;
/// Finished and removed requests are remembered this long.
pub const HISTORY_MS: u64 = 30 * 24 * 60 * 60 * 1000;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    /// MusicBrainz release group id of the album.
    pub id: String,
    pub artist: String,
    pub artist_id: String,
    pub title: String,
    #[serde(default)]
    pub year: Option<u16>,
    /// Lidarr's own id, once the album is in Lidarr.
    #[serde(default)]
    pub album_id: Option<i64>,
    /// Lidarr did not list the album, so Tonearm added it through `POST /album`.
    #[serde(default)]
    pub added: bool,
    /// The album is monitored and searched for.
    #[serde(default)]
    pub setup: bool,
    #[serde(default)]
    pub at_ms: u64,
    /// The import was seen and the library rescan asked for.
    #[serde(default)]
    pub rescanned: bool,
    /// The album's folder in the music root, once known.
    #[serde(default)]
    pub library_dir: Option<String>,
    /// Why the request could not be carried out (sticky until a retry).
    #[serde(default)]
    pub error: Option<String>,
    /// When the import was seen (Unix ms).
    #[serde(default)]
    pub finished_ms: Option<u64>,
    /// When the album was monitored and searched for (Unix ms).
    #[serde(default)]
    pub setup_ms: Option<u64>,
    /// When the user took it off the list (Unix ms): it is no longer followed, only remembered.
    #[serde(default)]
    pub removed_ms: Option<u64>,
    /// A Soulseek folder the user gave, being downloaded by slskd.
    #[serde(default)]
    pub soulseek: Option<SoulseekFetch>,
    /// The library album this request completes ("Find the rest of an album").
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub completes: Option<Completes>,
}

/// The files a request completes, set aside once the full album is in the library.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Completes {
    /// Paths relative to the music root.
    pub files: Vec<String>,
    /// What was done with them, once done (empty: nothing to say).
    #[serde(default)]
    pub done: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SoulseekFetch {
    pub user: String,
    pub folder: String,
}

impl Entry {
    /// When this request ended, for the history: removed, else imported.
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
    /// Reads `<state_dir>/lidarr-requests.json` (absent or unreadable = empty; without a
    /// state directory the list lives in memory only).
    pub fn open(state_dir: Option<&Path>) -> Self {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let entries = path
            .as_ref()
            .and_then(|p| std::fs::read_to_string(p).ok())
            .and_then(|text| serde_json::from_str::<Vec<Entry>>(&text).ok())
            .map(|mut v| {
                v.truncate(MAX_ENTRIES);
                v
            })
            .unwrap_or_default();
        let mut store = Self { path, entries };
        store.prune(crate::lidarr::now_ms());
        store
    }

    /// Drops the requests that ended more than [`HISTORY_MS`] before `now`. True when any went.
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

    /// Adds or replaces an entry (newest first), dropping the oldest finished ones when the
    /// list is full.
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

    pub fn save(&self) {
        let Some(path) = &self.path else { return };
        let result = serde_json::to_vec_pretty(&self.entries)
            .map_err(anyhow::Error::from)
            .and_then(|json| crate::secrets::write_private(path, &json));
        if let Err(e) = result {
            tracing::warn!(error = %format!("{e:#}"), "cannot save the Lidarr requests");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(id: &str) -> Entry {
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
            removed_ms: None,
            soulseek: None,
            completes: None,
        }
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
        let dir = std::env::temp_dir().join(format!("tonearm-lidarr-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Store::open(Some(&dir));
        s.put(entry("a"));
        s.save();
        let again = Store::open(Some(&dir));
        assert_eq!(again.entries, s.entries);
        std::fs::write(dir.join(FILE_NAME), "not json").unwrap();
        assert!(Store::open(Some(&dir)).entries.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
