//! What the user decided about albums: the Wanted list and "No cover exists". Saved as
//! `covers.json` in the state directory (replaced atomically, private), so a restart keeps
//! them. Album ids come from the library and are checked before they get here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "covers.json";
/// Entries kept at most (far more albums than any library here has).
const MAX_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Wanted {
    /// When it went on the list (Unix ms).
    pub since_ms: u64,
    /// The last automatic re-check (Unix ms), 0 when none yet.
    #[serde(default)]
    pub checked_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Marks {
    #[serde(default)]
    pub wanted: BTreeMap<String, Wanted>,
    #[serde(default)]
    pub no_cover: BTreeSet<String>,
}

pub struct MarkStore {
    path: Option<PathBuf>,
    marks: Mutex<Marks>,
}

impl MarkStore {
    /// Loads `<dir>/covers.json`; a missing or damaged file is an empty list (logged).
    pub fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join(FILE_NAME));
        let marks = path
            .as_deref()
            .and_then(|p| match std::fs::read_to_string(p) {
                Ok(text) => match serde_json::from_str(&text) {
                    Ok(m) => Some(m),
                    Err(e) => {
                        tracing::warn!(error = %e, "covers.json is damaged: starting with empty cover marks");
                        None
                    }
                },
                Err(_) => None,
            })
            .unwrap_or_default();
        Self {
            path,
            marks: Mutex::new(marks),
        }
    }

    pub fn get(&self) -> Marks {
        self.marks.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Changes the marks and saves them; the closure says whether anything changed. The file is
    /// written under the lock, so two saves never share the temporary file and the last one
    /// written holds every change.
    pub fn update(&self, f: impl FnOnce(&mut Marks) -> bool) {
        let mut m = self.marks.lock().unwrap_or_else(|e| e.into_inner());
        if !f(&mut m) {
            return;
        }
        while m.wanted.len() > MAX_ENTRIES {
            m.wanted.pop_first();
        }
        while m.no_cover.len() > MAX_ENTRIES {
            m.no_cover.pop_first();
        }
        let (Some(path), Ok(json)) = (&self.path, serde_json::to_vec_pretty(&*m)) else {
            return;
        };
        if let Err(e) = crate::secrets::write_private(path, &json) {
            tracing::warn!(error = %e, "cannot save covers.json");
        }
    }

    pub fn set_wanted(&self, id: &str, now_ms: u64) {
        self.update(|m| {
            m.no_cover.remove(id);
            if m.wanted.contains_key(id) {
                return true;
            }
            m.wanted.insert(
                id.to_owned(),
                Wanted {
                    since_ms: now_ms,
                    checked_ms: now_ms,
                },
            );
            true
        });
    }

    pub fn set_no_cover(&self, id: &str) {
        self.update(|m| {
            m.wanted.remove(id);
            m.no_cover.insert(id.to_owned())
        });
    }

    /// Off both lists (a cover was written, or the user cleared the mark).
    pub fn clear(&self, id: &str) {
        self.update(|m| m.wanted.remove(id).is_some() | m.no_cover.remove(id));
    }

    pub fn checked(&self, id: &str, now_ms: u64) {
        self.update(|m| match m.wanted.get_mut(id) {
            Some(w) => {
                w.checked_ms = now_ms;
                true
            }
            None => false,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_survive_a_restart_and_exclude_each_other() {
        let dir = std::env::temp_dir().join(format!("tonearm-marks-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = MarkStore::open(Some(&dir));
        s.set_wanted("a", 10);
        s.set_wanted("b", 11);
        s.set_no_cover("b");
        s.checked("a", 20);
        let again = MarkStore::open(Some(&dir)).get();
        assert_eq!(
            again.wanted.get("a"),
            Some(&Wanted {
                since_ms: 10,
                checked_ms: 20
            })
        );
        assert!(!again.wanted.contains_key("b"));
        assert!(again.no_cover.contains("b"));
        s.clear("b");
        assert!(MarkStore::open(Some(&dir)).get().no_cover.is_empty());
        std::fs::write(dir.join(FILE_NAME), "{broken").unwrap();
        assert_eq!(MarkStore::open(Some(&dir)).get(), Marks::default());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
