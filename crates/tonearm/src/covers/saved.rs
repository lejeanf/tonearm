use std::collections::BTreeMap;
use std::path::Path;

use serde::{Deserialize, Serialize};
use tonearm_proto::covers::{Candidate, Suggestion};

use super::{Covers, SUGGESTIONS_FILE, custom, valid_album_id, valid_candidate_id};

const MAX_SUGGESTIONS_FILE: u64 = 16 * 1024 * 1024;
const DROPPED_SOURCES: [&str; 2] = ["Deezer", "iTunes"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Saved {
    #[serde(flatten)]
    pub(super) suggestion: Suggestion,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(super) urls: BTreeMap<String, String>,
}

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
    crate::fsutil::load_json::<Vec<Saved>>(&file)
        .into_iter()
        .filter(|s| {
            valid_album_id(&s.suggestion.album.id) && valid_candidate_id(&s.suggestion.candidate.id)
        })
        .collect()
}

pub(super) async fn save_suggestions(file: &Path, suggestions: &[Saved]) {
    let (file, saved) = (file.to_path_buf(), suggestions.to_vec());
    let result =
        tokio::task::spawn_blocking(move || crate::fsutil::save_json(&file, &saved, 0o600)).await;
    if !matches!(result, Ok(Ok(()))) {
        tracing::warn!("cannot save cover-suggestions.json");
    }
}

impl Covers {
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
