//! Tags and names (`/api/tidy…`): what is missing in the library's tags, the suggested
//! values, and the renames the naming convention would make.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Issue {
    Title,
    Artist,
    AlbumArtist,
    Album,
    Track,
    Disc,
    Year,
    Genre,
    MbId,
    MixedAlbumArtist,
    MixedYear,
    Placeholder,
    Spelling,
}

impl Issue {
    pub fn words(self) -> &'static str {
        match self {
            Self::Title => "No title",
            Self::Artist => "No artist",
            Self::AlbumArtist => "No album artist",
            Self::Album => "No album",
            Self::Track => "No track number",
            Self::Disc => "No disc number",
            Self::Year => "No year",
            Self::Genre => "No genre",
            Self::MbId => "No MusicBrainz id",
            Self::MixedAlbumArtist => "Mixed album artist",
            Self::MixedYear => "Mixed year",
            Self::Placeholder => "Placeholder name",
            Self::Spelling => "Artist spelled several ways",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueCount {
    pub issue: Issue,
    /// Albums that have it.
    pub albums: u32,
}

/// What a lookup found for an album.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Lookup {
    #[default]
    Not,
    Searching,
    /// One match where the track count and every length agree.
    Confident,
    /// Several possible releases, or one that does not fully agree.
    Choose,
    Nothing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TidyAlbum {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub folder: String,
    pub tracks: u32,
    pub issues: Vec<Issue>,
    pub lookup: Lookup,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spelling {
    pub name: String,
    pub tracks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellingGroup {
    /// The most used spelling first.
    pub names: Vec<Spelling>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub running: bool,
    pub done: u32,
    pub total: u32,
    pub current: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Overview {
    pub tracks: u32,
    /// Albums looked at.
    pub scanned: u32,
    pub counts: Vec<IssueCount>,
    /// Only albums with something to fix.
    pub albums: Vec<TidyAlbum>,
    pub spellings: Vec<SpellingGroup>,
    pub job: Job,
    /// Whether online lookups are on.
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    /// The file name (not the whole path).
    pub file: String,
    pub field: String,
    pub old: String,
    pub new: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixCandidate {
    /// "MusicBrainz id", "MusicBrainz search" or "File and folder names".
    pub source: String,
    /// The release, in words.
    pub label: String,
    pub confident: bool,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumFix {
    pub album: TidyAlbum,
    pub candidates: Vec<FixCandidate>,
    pub note: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BulkAction {
    Start,
    Cancel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct BulkLookup {
    pub action: BulkAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocked {
    pub folder: String,
    pub files: u32,
    pub reason: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamePlan {
    /// Audio files that would be renamed.
    pub renames: u32,
    /// Audio files already named by the convention.
    pub ok: u32,
    /// Audio files left alone until something is fixed.
    pub blocked: u32,
    /// Other files (covers, booklets) that would move with their album.
    pub others: u32,
    /// Folders the renames touch.
    pub folders: u32,
    /// One page of the renames.
    pub items: Vec<Rename>,
    pub blocked_items: Vec<Blocked>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LidarrSetting {
    pub name: String,
    pub current: String,
    pub wanted: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LidarrNaming {
    /// False when Lidarr is not set up.
    pub set_up: bool,
    pub settings: Vec<LidarrSetting>,
    pub error: Option<String>,
}
