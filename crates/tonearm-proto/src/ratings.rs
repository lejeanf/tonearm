use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    Like,
    Dislike,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatedItem {
    pub item: crate::library::LibItem,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub rating: Rating,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RatedList {
    pub albums: Vec<RatedItem>,
    pub tracks: Vec<RatedItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemovePreview {
    pub title: String,
    pub artist: String,
    pub files: u32,
    pub bytes: u64,
    pub lidarr: bool,
    pub blocked: String,
    #[serde(default)]
    pub warning: String,
    #[serde(default)]
    pub other_copy: bool,
    #[serde(default)]
    pub request: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveRequest {
    pub album: u32,
    #[serde(default)]
    pub unmonitor: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashRequest {
    pub id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashIds {
    pub ids: Vec<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashName {
    pub name: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrashKind {
    #[default]
    Album,
    Song,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashItem {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub files: u32,
    pub bytes: u64,
    pub since_ms: u64,
    #[serde(default)]
    pub kind: TrashKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lidarr_waits: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashGhost {
    pub name: String,
    pub files: u32,
    pub bytes: u64,
    pub numbered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrashList {
    pub items: Vec<TrashItem>,
    pub bytes: u64,
    #[serde(default)]
    pub ghosts: Vec<TrashGhost>,
    #[serde(default)]
    pub left_behind: u32,
    #[serde(default)]
    pub job: crate::tidy::WorkStatus,
    #[serde(default)]
    pub writable: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrashDone {
    #[serde(default)]
    pub id: u64,
    #[serde(default)]
    pub warnings: Vec<String>,
}
