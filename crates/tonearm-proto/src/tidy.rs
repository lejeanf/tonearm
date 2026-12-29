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
    TitlePattern,
    Garbled,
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

pub const BY_ARTIST: &str = "Artist only, from MusicBrainz";
pub const BY_TRACK_ARTIST: &str = "Album artist from the tracks and folder";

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
    Confident,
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
    pub sure: Option<Sure>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub refused: Option<Refused>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Refused {
    pub files: u32,
    pub why: String,
}

impl TidyAlbum {
    pub fn listed(&self) -> bool {
        self.sure.is_some()
            || self.refused.is_some()
            || self.issues.iter().any(|i| *i != Issue::Spelling)
    }

    pub fn unlinked_only(&self) -> bool {
        self.refused.is_none()
            && self
                .issues
                .iter()
                .all(|i| matches!(i, Issue::MbId | Issue::Spelling))
    }

    pub fn to_fix(&self) -> bool {
        self.sure.is_some() || !self.unlinked_only()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Sure {
    pub version: u32,
    pub adds: Vec<String>,
    pub replaces: Vec<String>,
    #[serde(default)]
    pub files: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pick {
    pub id: String,
    pub version: u32,
}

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
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stopping: bool,
    pub done: u32,
    pub total: u32,
    pub current: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Namesake {
    pub id: String,
    pub name: String,
    pub about: String,
    pub albums: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unlinked {
    pub key: String,
    pub name: String,
    pub albums: Vec<String>,
    pub tracks: u32,
    pub lookup: Lookup,
    pub found: Vec<Namesake>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnlinkedArtists {
    pub artists: Vec<Unlinked>,
    pub job: Job,
    pub online: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Link {
    pub key: String,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkArtists {
    pub artists: Vec<Link>,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub track_text: String,
}

impl TagRow {
    pub fn shown(&self, field: &str) -> String {
        if field == "Track" && self.track == 0 {
            return self.track_text.clone();
        }
        self.value(field).unwrap_or_default()
    }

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

pub const MAX_EDITS: usize = 5000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditTags {
    pub changes: Vec<Change>,
}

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
    pub source: String,
    pub label: String,
    #[serde(default)]
    pub release: Option<ReleaseInfo>,
    pub confident: bool,
    pub changes: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumFix {
    pub album: TidyAlbum,
    pub version: String,
    #[serde(default)]
    pub files: Vec<String>,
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
    pub album: String,
    pub from: String,
    pub to: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Blocked {
    pub id: String,
    pub folder: String,
    pub files: u32,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameAlbum {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub from: String,
    pub folder: String,
    pub files: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NamePlan {
    pub renames: u32,
    pub ok: u32,
    pub blocked: u32,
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
    pub write_tags: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApplyFix {
    pub version: String,
    pub candidate: Option<u32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub edits: Vec<Change>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetTag {
    pub albums: Vec<String>,
    pub field: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Respell {
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RespellAll {
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameRequest {
    pub album: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct WorkStatus {
    pub running: bool,
    pub what: String,
    pub done: u32,
    pub total: u32,
    pub current: String,
    pub current_to: String,
    pub current_album: String,
    pub albums_done: u32,
    pub albums_total: u32,
    pub moved: u32,
    pub skipped: u32,
    pub errors: u32,
    pub stoppable: bool,
    pub stopping: bool,
    pub summary: String,
    pub failed: Vec<String>,
    pub retry: u32,
    pub held: Vec<Blocked>,
}

pub fn plural<N: TryInto<u32>>(n: N, one: &str) -> String {
    let n = n.try_into().unwrap_or(u32::MAX);
    format!("{} {one}{}", grouped(n), if n == 1 { "" } else { "s" })
}

pub fn files_to_rename(n: u32) -> String {
    format!("{} to rename", plural(n, "file"))
}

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
    pub unfinished: bool,
    #[serde(default)]
    pub run: u64,
    #[serde(default)]
    pub albums: u32,
    #[serde(default)]
    pub summary: Vec<FieldSummary>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FieldSummary {
    pub field: String,
    pub old: String,
    pub new: String,
    pub files: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BatchDetail {
    pub changes: Vec<Change>,
    pub moves: Vec<Rename>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogResult {
    Moved,
    Written,
    Left,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    pub n: u64,
    pub at_ms: u64,
    pub album: String,
    pub file: String,
    pub to: String,
    pub result: LogResult,
    pub why: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RunLog {
    pub run: u64,
    pub lines: Vec<LogLine>,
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
            track_text: String::new(),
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

    #[test]
    fn a_vinyl_side_is_shown_and_is_no_value_to_check_an_edit_against() {
        let side = TagRow {
            track: 0,
            track_text: "A1".into(),
            ..TagRow::default()
        };
        assert_eq!(side.shown("Track"), "A1");
        assert_eq!(side.value("Track").as_deref(), Some(""));
        let numbered = TagRow {
            track: 7,
            ..side.clone()
        };
        assert_eq!(numbered.shown("Track"), "7");
    }

    #[test]
    fn counts_take_any_integer_and_group_the_thousands() {
        assert_eq!(plural(1_500_usize, "station"), "1,500 stations");
        assert_eq!(plural(1_u32, "track"), "1 track");
        assert_eq!(plural(0_usize, "release"), "0 releases");
        assert_eq!(plural(u64::MAX, "file"), "4,294,967,295 files");
    }
}
