use serde::{Deserialize, Serialize};

pub const LINK_FORMATS: [&str; 3] = ["FLAC", "MP3-320", "MP3-V0"];

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub label: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stuck {
    pub id: String,
    pub searching: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_ms: Option<u64>,
    pub results: u32,
    pub rejected: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<Reason>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub queue: String,
    pub removable: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub soulseek: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soulseek_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub link: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhyState {
    pub items: Vec<Stuck>,
    pub slskd: bool,
    pub slskd_key_set: bool,
    pub direct: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub guid: String,
    pub indexer_id: i64,
    pub title: String,
    pub quality: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeders: Option<u32>,
    pub protocol: String,
    pub indexer: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejections: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidates {
    pub checked_ms: u64,
    pub items: Vec<Candidate>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrabRequest {
    pub id: String,
    pub guid: String,
    pub indexer_id: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkRequest {
    Torrent {
        id: String,
        url: String,
        format: String,
    },
    Soulseek {
        id: String,
        user: String,
        folder: String,
    },
    File {
        id: String,
        url: String,
    },
}
