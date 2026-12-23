use crate::util::lock;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tonearm_proto::covers::Mark;

pub const FILE_NAME: &str = "covers.json";
const MAX_ENTRIES: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Wanted {
    pub since_ms: u64,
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
    pub fn open(dir: Option<&Path>) -> Self {
        let path = dir.map(|d| d.join(FILE_NAME));
        let marks = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        Self {
            path,
            marks: Mutex::new(marks),
        }
    }

    pub fn get(&self) -> Marks {
        lock(&self.marks).clone()
    }

    fn update(&self, f: impl FnOnce(&mut Marks) -> bool) {
        let mut m = lock(&self.marks);
        if f(&mut m)
            && let Err(e) = self.save(&mut m)
        {
            tracing::warn!(error = %e, "cannot save covers.json");
        }
    }

    pub fn mark(&self, id: &str, mark: Mark, now_ms: u64) -> Result<(), String> {
        let mut m = lock(&self.marks);
        let mut next = m.clone();
        let changed = match mark {
            Mark::Wanted => want(&mut next, id, now_ms),
            Mark::NoCover => refuse(&mut next, id),
            Mark::Clear => forget(&mut next, id),
        };
        if changed {
            self.save(&mut next).map_err(|e| {
                tracing::warn!(error = %e, "cannot save covers.json");
                format!("the mark could not be saved: {e}")
            })?;
            *m = next;
        }
        Ok(())
    }

    fn save(&self, m: &mut Marks) -> Result<(), String> {
        while m.wanted.len() > MAX_ENTRIES {
            m.wanted.pop_first();
        }
        while m.no_cover.len() > MAX_ENTRIES {
            m.no_cover.pop_first();
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let json = serde_json::to_vec_pretty(m).map_err(|e| e.to_string())?;
        crate::fsutil::write_private(path, &json).map_err(|e| format!("{e:#}"))
    }

    pub fn set_wanted(&self, id: &str, now_ms: u64) {
        self.update(|m| want(m, id, now_ms));
    }

    pub fn clear(&self, id: &str) {
        self.update(|m| forget(m, id));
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

fn want(m: &mut Marks, id: &str, now_ms: u64) -> bool {
    let refused = m.no_cover.remove(id);
    if m.wanted.contains_key(id) {
        return refused;
    }
    m.wanted.insert(
        id.to_owned(),
        Wanted {
            since_ms: now_ms,
            checked_ms: now_ms,
        },
    );
    true
}

fn refuse(m: &mut Marks, id: &str) -> bool {
    m.wanted.remove(id).is_some() | m.no_cover.insert(id.to_owned())
}

fn forget(m: &mut Marks, id: &str) -> bool {
    m.wanted.remove(id).is_some() | m.no_cover.remove(id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn marks_survive_a_restart_and_exclude_each_other() {
        let dir = TempDir::new("marks");
        let s = MarkStore::open(Some(&dir));
        s.set_wanted("a", 10);
        s.set_wanted("b", 11);
        s.mark("b", Mark::NoCover, 12).unwrap();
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
        assert!(dir.join("covers.json.damaged").exists());
    }

    #[test]
    fn a_mark_that_cannot_be_saved_is_refused_and_taken_back() {
        let dir = TempDir::new("marksunsaved");
        let s = MarkStore::open(Some(&dir));
        s.mark("a", Mark::Wanted, 10).unwrap();
        let before = s.get();
        let file = dir.join(FILE_NAME);
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in the way")).unwrap();
        for (id, mark) in [
            ("b", Mark::Wanted),
            ("a", Mark::NoCover),
            ("a", Mark::Clear),
        ] {
            let refused = s.mark(id, mark, 20);
            assert!(refused.is_err_and(|e| e.contains("could not be saved")));
            assert_eq!(s.get(), before);
        }
    }
}
