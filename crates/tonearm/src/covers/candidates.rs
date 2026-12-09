//! The pictures of the candidates: on disk under `cover-candidates/`, the newest in memory.

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use tonearm_proto::covers::Candidate;

use super::saved::Saved;
use super::{CANDIDATE_DIR, image, valid_candidate_id};

/// Background jobs keep up to [`MAX_CHOICES`] per album.
const MAX_CANDIDATES_DISK: usize = 4000;
const MAX_CANDIDATES_MEMORY: usize = 64;

/// A candidate's picture held in memory: the cover and its thumbnail.
type InMemory = (Arc<Vec<u8>>, Arc<Vec<u8>>);

pub(super) struct Kept {
    album: String,
    cand: Candidate,
    /// In memory when there is no state directory.
    bytes: Option<InMemory>,
    /// Where the source's picture is: a candidate kept as a thumbnail only is fetched again
    /// from here when it is chosen.
    url: Option<String>,
    /// [`image::look`] of the picture (0 when unknown).
    look: u64,
}

pub(super) struct Candidates {
    dir: Option<PathBuf>,
    kept: Mutex<(HashMap<String, Kept>, VecDeque<String>)>,
}

impl Candidates {
    /// The candidates of the saved suggestions are kept (their files stay); the other files
    /// of a previous run are removed, nothing refers to them.
    pub(super) fn new(state_dir: Option<&Path>, saved: &[Saved]) -> Self {
        let dir = state_dir.map(|d| d.join(CANDIDATE_DIR));
        let mut map = HashMap::new();
        let mut order = VecDeque::new();
        if let Some(d) = &dir {
            if let Err(e) = std::fs::create_dir_all(d) {
                tracing::warn!(error = %e, "cannot create the cover candidate folder");
            }
            for s in saved {
                let id = &s.suggestion.candidate.id;
                if valid_candidate_id(id) && d.join(format!("{id}.jpg")).is_file() {
                    let kept = Kept {
                        album: s.suggestion.album.id.clone(),
                        cand: s.suggestion.candidate.clone(),
                        bytes: None,
                        url: s.urls.get(id).cloned(),
                        look: 0,
                    };
                    if map.insert(id.clone(), kept).is_none() {
                        order.push_back(id.clone());
                    }
                }
                for c in &s.suggestion.others {
                    let Some(url) = s.urls.get(&c.id) else {
                        continue;
                    };
                    if valid_candidate_id(&c.id) && d.join(format!("{}.thumb.jpg", c.id)).is_file()
                    {
                        let kept = Kept {
                            album: s.suggestion.album.id.clone(),
                            cand: c.clone(),
                            bytes: None,
                            url: Some(url.clone()),
                            look: 0,
                        };
                        if map.insert(c.id.clone(), kept).is_none() {
                            order.push_back(c.id.clone());
                        }
                    }
                }
            }
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let name = e.file_name();
                let id = name
                    .to_str()
                    .and_then(|n| n.split('.').next())
                    .unwrap_or("");
                if !map.contains_key(id) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        Self {
            dir,
            kept: Mutex::new((map, order)),
        }
    }

    /// Drops every candidate of `album` but `keep`, and keeps only the thumbnail of `slim`
    /// (the bulk job keeps only what it suggests: a library of thousands of albums would
    /// otherwise fill the store). Blocking.
    pub(super) fn keep_only(&self, album: &str, keep: Option<&str>, slim: &[String]) {
        for id in slim {
            if let Some(f) = self.file(id, false) {
                let _ = std::fs::remove_file(f);
            }
        }
        let gone: Vec<String> = {
            let mut guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            let (map, order) = &mut *guard;
            for id in slim {
                if let Some(k) = map.get_mut(id)
                    && let Some((_, thumb)) = k.bytes.take()
                {
                    k.bytes = Some((Arc::new(Vec::new()), thumb));
                }
            }
            let gone: Vec<String> = map
                .iter()
                .filter(|(id, k)| {
                    k.album == album && Some(id.as_str()) != keep && !slim.contains(id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &gone {
                map.remove(id);
            }
            order.retain(|id| !gone.contains(id));
            gone
        };
        for id in gone {
            for thumb in [false, true] {
                if let Some(f) = self.file(&id, thumb) {
                    let _ = std::fs::remove_file(f);
                }
            }
        }
    }

    pub(super) fn has(&self, id: &str) -> bool {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .contains_key(id)
    }

    pub(super) fn file(&self, id: &str, thumb: bool) -> Option<PathBuf> {
        let ext = if thumb { "thumb.jpg" } else { "jpg" };
        self.dir.as_ref().map(|d| d.join(format!("{id}.{ext}")))
    }

    /// Blocking (writes files).
    pub(super) fn put(
        &self,
        album: &str,
        cand: Candidate,
        made: &image::Made,
        url: Option<String>,
    ) {
        let bytes = match (self.file(&cand.id, false), self.file(&cand.id, true)) {
            (Some(c), Some(t)) => {
                if std::fs::write(&c, &made.cover)
                    .and_then(|()| std::fs::write(&t, &made.thumb))
                    .is_err()
                {
                    tracing::warn!("cannot keep a cover candidate");
                    return;
                }
                None
            }
            _ => Some((Arc::new(made.cover.clone()), Arc::new(made.thumb.clone()))),
        };
        let cap = if self.dir.is_some() {
            MAX_CANDIDATES_DISK
        } else {
            MAX_CANDIDATES_MEMORY
        };
        let mut guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *guard;
        let id = cand.id.clone();
        if map
            .insert(
                id.clone(),
                Kept {
                    album: album.to_owned(),
                    cand,
                    bytes,
                    url,
                    look: made.look,
                },
            )
            .is_none()
        {
            order.push_back(id);
        }
        while order.len() > cap {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
                for thumb in [false, true] {
                    if let Some(f) = self.file(&old, thumb) {
                        let _ = std::fs::remove_file(f);
                    }
                }
            }
        }
    }

    pub(super) fn meta(&self, id: &str) -> Option<(String, Candidate)> {
        let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(id).map(|k| (k.album.clone(), k.cand.clone()))
    }

    pub(super) fn look(&self, id: &str) -> u64 {
        let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(id).map_or(0, |k| k.look)
    }

    pub(super) fn url(&self, id: &str) -> Option<String> {
        let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(id).and_then(|k| k.url.clone())
    }

    /// Blocking (reads a file).
    pub(super) fn bytes(&self, id: &str, thumb: bool) -> Option<Vec<u8>> {
        {
            let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            let kept = guard.0.get(id)?;
            if let Some((c, t)) = &kept.bytes {
                let b = if thumb { t } else { c };
                return (!b.is_empty()).then(|| b.to_vec());
            }
        }
        std::fs::read(self.file(id, thumb)?).ok()
    }
}
