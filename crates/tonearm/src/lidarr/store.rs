//! The requests Tonearm follows: `lidarr-requests.json` in the state directory (mode 0600,
//! replaced atomically). Lidarr holds the truth about downloads; this only remembers which
//! albums the user asked for and what was already done about each.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "lidarr-requests.json";
/// The list never grows past this: the oldest finished entries go first.
pub const MAX_ENTRIES: usize = 200;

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
        Self { path, entries }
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
                .rposition(|e| e.rescanned)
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
        }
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
