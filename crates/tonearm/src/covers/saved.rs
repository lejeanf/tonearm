//! `cover-suggestions.json`: the suggestions of the last bulk search, kept over a restart.

use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tonearm_proto::covers::{Candidate, Suggestion};

use super::{Covers, SUGGESTIONS_FILE, custom, valid_album_id, valid_candidate_id};

const MAX_SUGGESTIONS_FILE: u64 = 16 * 1024 * 1024;
/// Their terms do not allow keeping copies (dropped in 0.1.6).
const DROPPED_SOURCES: [&str; 2] = ["Deezer", "iTunes"];

/// A suggestion as `cover-suggestions.json` keeps it: with the source addresses of its
/// pictures, so a choice kept as a thumbnail can be fetched again after a restart. (A file
/// from before the choices reads as suggestions without addresses.)
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Saved {
    #[serde(flatten)]
    pub(super) suggestion: Suggestion,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) urls: BTreeMap<String, String>,
}

/// A custom source may reuse a dropped name: it is the admin's, so it is kept.
pub(super) fn without_dropped_sources(
    mut s: Suggestion,
    custom: &[custom::CustomSource],
) -> Option<Suggestion> {
    let dropped = |c: &Candidate| {
        DROPPED_SOURCES.contains(&c.source.as_str())
            && !custom.iter().any(|d| d.name.trim() == c.source)
    };
    s.others.retain(|c| !dropped(c));
    if dropped(&s.candidate) {
        if s.others.is_empty() {
            return None;
        }
        s.candidate = s.others.remove(0);
    }
    Some(s)
}

pub(super) fn load_suggestions(state_dir: Option<&Path>) -> Vec<Saved> {
    let Some(file) = state_dir.map(|d| d.join(SUGGESTIONS_FILE)) else {
        return Vec::new();
    };
    let Ok(meta) = std::fs::metadata(&file) else {
        return Vec::new();
    };
    if meta.len() > MAX_SUGGESTIONS_FILE {
        tracing::warn!("cover-suggestions.json is too large: ignored");
        return Vec::new();
    }
    let parsed = std::fs::read(&file)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice::<Vec<Saved>>(&b).map_err(|e| e.to_string()));
    match parsed {
        Ok(v) => v
            .into_iter()
            .filter(|s| {
                valid_album_id(&s.suggestion.album.id)
                    && valid_candidate_id(&s.suggestion.candidate.id)
            })
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read cover-suggestions.json");
            Vec::new()
        }
    }
}

pub(super) async fn save_suggestions(file: &Path, suggestions: &[Saved]) {
    let json = match serde_json::to_vec(suggestions) {
        Ok(j) => j,
        Err(_) => return,
    };
    let file = file.to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        crate::secrets::write_private(&file, &json).map_err(|e| e.to_string())
    })
    .await;
    if !matches!(result, Ok(Ok(()))) {
        tracing::warn!("cannot save cover-suggestions.json");
    }
}

impl Covers {
    /// The suggestions as they are saved: with the addresses to fetch the other choices from.
    pub(super) fn to_save(&self, suggestions: &[Suggestion]) -> Vec<Saved> {
        suggestions
            .iter()
            .map(|s| Saved {
                urls: std::iter::once(&s.candidate)
                    .chain(&s.others)
                    .filter_map(|c| Some((c.id.clone(), self.candidates.url(&c.id)?)))
                    .collect(),
                suggestion: s.clone(),
            })
            .collect()
    }
}
