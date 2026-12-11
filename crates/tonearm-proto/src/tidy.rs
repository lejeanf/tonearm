//! Wire types of Tags & names (`/api/tidy…`).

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
    /// "01 - Artist - Title" as a title.
    TitlePattern,
    /// UTF-16 text read in the wrong byte order.
    Garbled,
    /// An email, telephone number, web address or promo line where a name belongs.
    Contact,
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
            Self::TitlePattern => "Number and artist in titles",
            Self::Garbled => "Garbled tag text",
            Self::Contact => "Contact info or promo text",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssueCount {
    pub issue: Issue,
    pub albums: u32,
}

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
    /// Set when the match is confident and would write something.
    pub sure: Option<Sure>,
}

impl TidyAlbum {
    /// An artist spelling alone is settled on the Artists tab.
    pub fn listed(&self) -> bool {
        self.sure.is_some() || self.issues.iter().any(|i| *i != Issue::Spelling)
    }

    /// Nothing is wrong that anyone would see or hear.
    pub fn unlinked_only(&self) -> bool {
        self.issues
            .iter()
            .all(|i| matches!(i, Issue::MbId | Issue::Spelling))
    }

    /// Listed under "Ready to fix" or "Needs you".
    pub fn to_fix(&self) -> bool {
        self.sure.is_some() || !self.unlinked_only()
    }
}

/// What a confident match would write, by tag name. Ids are in neither list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sure {
    /// Of the tags and changes: a write is refused when they differ by then.
    pub version: u32,
    /// Tags that are empty now.
    pub adds: Vec<String>,
    /// Tags where some file has another value now.
    pub replaces: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub id: String,
    /// [`Sure::version`].
    pub version: u32,
}

/// The albums of the bulk fix: exactly the ones the page listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyConfident {
    pub albums: Vec<Pick>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spelling {
    pub name: String,
    pub tracks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpellingGroup {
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
    pub scanned: u32,
    pub counts: Vec<IssueCount>,
    pub albums: Vec<TidyAlbum>,
    pub spellings: Vec<SpellingGroup>,
    pub job: Job,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Change {
    pub file: String,
    pub field: String,
    pub old: String,
    pub new: String,
}

/// One file's tags, as the editor of an album page shows them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TagRow {
    pub file: String,
    pub title: String,
    pub artist: String,
    pub album_artist: String,
    pub album: String,
    pub genre: String,
    pub track: u16,
    pub disc: u16,
    pub year: Option<u16>,
}

impl TagRow {
    /// The value of an editable tag, in the words of [`Change::field`]; `None` for any other.
    pub fn value(&self, field: &str) -> Option<String> {
        let number = |n: u16| if n == 0 { String::new() } else { n.to_string() };
        Some(match field {
            "Title" => self.title.clone(),
            "Artist" => self.artist.clone(),
            "Album artist" => self.album_artist.clone(),
            "Album" => self.album.clone(),
            "Genre" => self.genre.clone(),
            "Track" => number(self.track),
            "Disc" => number(self.disc),
            "Year" => number(self.year.unwrap_or(0)),
            _ => return None,
        })
    }
}

/// `POST /api/tidy/tags`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TagsOf {
    pub files: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tags {
    pub writable: bool,
    pub why: String,
    pub rows: Vec<TagRow>,
}

/// Changes `POST /api/tidy/edit` takes at once.
pub const MAX_EDITS: usize = 5000;

/// `POST /api/tidy/edit`: each change names the value it replaces.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditTags {
    pub changes: Vec<Change>,
}

/// What tells one pressing from another.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseInfo {
    pub artist: String,
    pub title: String,
    pub year: Option<u16>,
    pub format: String,
    pub country: String,
    pub tracks: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixCandidate {
    /// "MusicBrainz id", "MusicBrainz search" or "File and folder names".
    pub source: String,
    pub label: String,
    /// None when the values come from file and folder names.
    #[serde(default)]
    pub release: Option<ReleaseInfo>,
    pub confident: bool,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumFix {
    pub album: TidyAlbum,
    /// Of the tags shown: a write is refused when they changed since.
    pub version: String,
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
    /// The album it belongs to ([`TidyAlbum::id`]).
    pub album: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocked {
    /// The album, as the Albums tab knows it.
    pub id: String,
    pub folder: String,
    pub files: u32,
    pub reason: String,
}

/// An album with files to rename; the files themselves are read when it is opened.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameAlbum {
    /// [`TidyAlbum::id`].
    pub id: String,
    pub artist: String,
    pub title: String,
    /// The deepest folder its files are all in now.
    pub from: String,
    /// Where they go.
    pub folder: String,
    pub files: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamePlan {
    pub renames: u32,
    pub ok: u32,
    pub blocked: u32,
    /// Other files (covers, booklets) that would move with their album.
    pub others: u32,
    pub folders: u32,
    pub albums: Vec<RenameAlbum>,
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
    pub set_up: bool,
    pub matches: bool,
    pub settings: Vec<LidarrSetting>,
    /// Lidarr's "write audio tags", which Tonearm does not change.
    pub write_tags: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyFix {
    pub version: String,
    /// The suggestion's place in [`AlbumFix::candidates`].
    pub candidate: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Respell {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameRequest {
    /// One album; none renames everything the dry run lists.
    pub album: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkStatus {
    pub running: bool,
    pub what: String,
    pub done: u32,
    pub total: u32,
    /// The album being worked on.
    pub current: String,
    /// Of a rename: files moved, left alone, and that failed.
    pub moved: u32,
    pub skipped: u32,
    pub errors: u32,
    pub stoppable: bool,
    pub stopping: bool,
    /// What the last run came to; empty while it runs.
    pub summary: String,
    pub failed: Vec<String>,
    /// Albums that cannot be renamed yet and kept their artist folder out of a rename.
    pub held: Vec<Blocked>,
}

/// "1 file", "12,305 files".
pub fn plural(n: u32, one: &str) -> String {
    format!("{} {one}{}", grouped(n), if n == 1 { "" } else { "s" })
}

/// File names' heading, and Check this album's line.
pub fn files_to_rename(n: u32) -> String {
    format!("{} to rename", plural(n, "file"))
}

/// "12,305".
pub fn grouped(n: u32) -> String {
    let digits = n.to_string();
    let mut out = String::new();
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchInfo {
    pub id: u64,
    pub label: String,
    pub files: u32,
    pub undone: bool,
    /// Interrupted before MPD and the playlists followed.
    pub unfinished: bool,
    /// Shared by the batches of one rename of several albums; 0 for the others.
    #[serde(default)]
    pub run: u64,
    #[serde(default)]
    pub albums: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Work {
    pub writable: bool,
    pub why: String,
    pub status: WorkStatus,
    pub batches: Vec<BatchInfo>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_answers_for_the_editable_tags_only() {
        let row = TagRow {
            file: "A/a.flac".into(),
            title: "T".into(),
            artist: "Ar".into(),
            album_artist: String::new(),
            album: "Al".into(),
            genre: "G".into(),
            track: 3,
            disc: 0,
            year: Some(1999),
        };
        let of = |f: &str| row.value(f);
        assert_eq!(of("Title").as_deref(), Some("T"));
        assert_eq!(of("Album artist").as_deref(), Some(""));
        assert_eq!(of("Track").as_deref(), Some("3"));
        assert_eq!(of("Disc").as_deref(), Some(""));
        assert_eq!(of("Year").as_deref(), Some("1999"));
        assert_eq!(of("Composer"), None);
        assert_eq!(of("MusicBrainz album id"), None);
    }
}
