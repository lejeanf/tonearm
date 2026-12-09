//! Likes and dislikes, and albums moved to the trash.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Rating {
    Like,
    Dislike,
}

/// One row of the Liked and Disliked lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RatedItem {
    pub item: crate::library::LibItem,
    pub title: String,
    pub artist: String,
    /// The album of a track; empty for an album.
    pub album: String,
    pub rating: Rating,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RatedList {
    pub albums: Vec<RatedItem>,
    pub tracks: Vec<RatedItem>,
}

/// What removing an album would do, for the confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RemovePreview {
    pub title: String,
    pub artist: String,
    pub files: u32,
    pub bytes: u64,
    /// Lidarr monitors this album, so it would download it again.
    pub lidarr: bool,
    /// Why it cannot be removed; empty when it can.
    pub blocked: String,
    /// Lidarr could not be asked.
    #[serde(default)]
    pub warning: String,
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
pub struct TrashItem {
    pub id: u64,
    pub title: String,
    pub artist: String,
    pub files: u32,
    pub bytes: u64,
    pub since_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrashList {
    pub items: Vec<TrashItem>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrashDone {
    /// The trash entry a removal made, for Undo.
    #[serde(default)]
    pub id: u64,
    /// What went wrong on the side (MPD or Lidarr), for the user.
    #[serde(default)]
    pub warnings: Vec<String>,
}
