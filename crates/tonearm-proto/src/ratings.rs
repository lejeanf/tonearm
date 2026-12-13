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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrashJob {
    pub job: crate::tidy::WorkStatus,
    #[serde(default)]
    pub retry: bool,
}

/// Several entries at once (`/api/trash/restore-many`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashIds {
    pub ids: Vec<u64>,
}

/// A folder or file in the trash folder that the list does not know (`/api/trash/ghost/*`).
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
    /// A song's album.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub album: String,
    /// Where a song goes back to.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub path: String,
}

/// Something in the trash folder that is not listed: left by a removal that was cut short,
/// or put there by hand.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrashGhost {
    pub name: String,
    pub files: u32,
    pub bytes: u64,
    pub numbered: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct TrashList {
    /// Newest first.
    pub items: Vec<TrashItem>,
    pub bytes: u64,
    #[serde(default)]
    pub ghosts: Vec<TrashGhost>,
    /// Files the one-time move left in the old set-aside folder, tried again at each start.
    #[serde(default)]
    pub left_behind: u32,
    /// The job that runs (restoring several, emptying, the one-time move), or the last one.
    #[serde(default)]
    pub job: crate::tidy::WorkStatus,
    #[serde(default)]
    pub writable: bool,
    /// Why nothing can change, when not writable.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub folder: String,
    #[serde(default)]
    pub retry: bool,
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
