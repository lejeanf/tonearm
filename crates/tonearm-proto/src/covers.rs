use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverState {
    Ok,
    Missing,
    LowRes,
    Wanted,
    NoCover,
}

pub const LOW_RES_PX: u32 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverAlbum {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub state: CoverState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub px: Option<u32>,
    #[serde(default)]
    pub has_mbid: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<(String, String)>,
    #[serde(default)]
    pub contact: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverCounts {
    pub missing: u32,
    pub low_res: u32,
    pub wanted: u32,
    pub no_cover: u32,
}

impl CoverState {
    pub fn to_fix(self) -> bool {
        matches!(self, Self::Missing | Self::LowRes)
    }

    pub fn words(self, px: Option<u32>) -> String {
        match (self, px) {
            (Self::LowRes, Some(px)) => format!("Low-res cover ({px} px)"),
            (Self::LowRes, None) => "Low-res cover".to_owned(),
            (Self::Missing, _) => "No cover".to_owned(),
            _ => String::new(),
        }
    }
}

impl CoverCounts {
    pub fn to_fix(&self) -> u32 {
        self.missing.saturating_add(self.low_res)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverOverview {
    pub counts: CoverCounts,
    pub albums: Vec<CoverAlbum>,
    #[serde(default)]
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub id: String,
    pub source: String,
    pub width: u32,
    pub height: u32,
    pub source_width: u32,
    pub source_height: u32,
    #[serde(default)]
    pub by_id: bool,
    #[serde(default)]
    pub exact: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverSearch {
    pub album: String,
    pub search: u32,
    pub running: bool,
    pub candidates: Vec<Candidate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    #[serde(default)]
    pub mbid: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UrlRequest {
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    pub candidate: String,
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveResult {
    pub width: u32,
    pub height: u32,
    pub undo: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    Wanted,
    NoCover,
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkRequest {
    pub mark: Mark,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BulkJob {
    pub running: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopping: bool,
    pub done: u32,
    pub total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_id: Option<String>,
    #[serde(default)]
    pub found: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nothing: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub busy: Vec<String>,
    pub suggestions: Vec<Suggestion>,
    pub not_found: u32,
    pub written: u32,
    #[serde(default)]
    pub writing: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub errors: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub album: CoverAlbum,
    pub candidate: Candidate,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Candidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BulkRequest {
    Start {
        #[serde(default)]
        low_res: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        states: Vec<CoverState>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        albums: Vec<String>,
    },
    Cancel,
    Approve {
        albums: Vec<String>,
    },
    ApproveById,
    Dismiss {
        albums: Vec<String>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverStatus {
    pub counts: CoverCounts,
    pub bulk: BulkJob,
    pub revision: u32,
}

pub const KEYED_SOURCES: [(&str, &str); 3] = [
    ("fanart_tv", "fanart.tv"),
    ("discogs", "Discogs"),
    ("lastfm", "Last.fm"),
];

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeysStatus {
    pub fanart_tv: bool,
    pub discogs: bool,
    pub lastfm: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysRequest {
    #[serde(default)]
    pub fanart_tv: Option<String>,
    #[serde(default)]
    pub discogs: Option<String>,
    #[serde(default)]
    pub lastfm: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_refuse_unknown_fields() {
        assert!(serde_json::from_str::<SaveRequest>(r#"{"candidate":"a","x":1}"#).is_err());
        let s: SaveRequest = serde_json::from_str(r#"{"candidate":"a"}"#).unwrap();
        assert!(!s.replace);
        let b: BulkRequest = serde_json::from_str(r#"{"action":"start"}"#).unwrap();
        assert_eq!(
            b,
            BulkRequest::Start {
                low_res: false,
                states: Vec::new(),
                albums: Vec::new()
            }
        );
        let m: MarkRequest = serde_json::from_str(r#"{"mark":"no_cover"}"#).unwrap();
        assert_eq!(m.mark, Mark::NoCover);
        assert!(serde_json::from_str::<KeysRequest>(r#"{"other":"k"}"#).is_err());
    }
}
