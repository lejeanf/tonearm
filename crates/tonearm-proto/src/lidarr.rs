use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Requested,
    Downloading,
    Importing,
    Imported,
    Failed,
}

pub const WAITS_FOR_SPACE: &str = "Waiting for free space on the disk";
/// The note of a request behind another one, after a full disk.
pub const WAITS_FOR_TURN: &str = "Waiting for its turn";

/// Whether a note says that the request has not started yet.
pub fn not_started(note: &str) -> bool {
    note == WAITS_FOR_SPACE || note == WAITS_FOR_TURN
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestItem {
    pub id: String,
    pub artist: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub stage: Stage,
    #[serde(default)]
    pub pct: u8,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default)]
    pub in_library: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_search_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_search_ms: Option<u64>,
    pub at_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_ms: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LidarrState {
    pub configured: bool,
    pub key_set: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub paused: String,
    pub requests: Vec<RequestItem>,
    #[serde(default)]
    pub rev: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRequest {
    pub key: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Problem {
    Unreachable { address: String },
    Slow,
    Unauthorized,
    Refused { status: u16 },
    NotLidarr,
    Other { message: String },
}

impl Problem {
    pub fn words(&self) -> String {
        match self {
            Self::Unreachable { address } => format!(
                "Tonearm can't reach Lidarr at {address}. A firewall may be blocking the connection, or the address or port is wrong (Lidarr's default port is 8686)."
            ),
            Self::Slow => "Lidarr took too long to answer: it was still asking MusicBrainz. Try again in a moment; once Lidarr has looked something up, it answers quickly.".to_owned(),
            Self::Unauthorized => {
                "Lidarr refused the API key: copy it again from Lidarr, Settings, General"
                    .to_owned()
            }
            Self::Refused { status } => format!(
                "Lidarr's address refused this server ({status}). A proxy in front of Lidarr may be blocking it: use Lidarr's own address on your network, such as http://192.0.2.20:8686"
            ),
            Self::NotLidarr => {
                "That answer is not from Lidarr: check the address and its URL base".to_owned()
            }
            Self::Other { message } => message.clone(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootFolder {
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Profile {
    pub id: i64,
    pub name: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Options {
    #[serde(default)]
    pub music_root: String,
    pub root_folders: Vec<RootFolder>,
    pub quality_profiles: Vec<Profile>,
    pub metadata_profiles: Vec<Profile>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReleaseKind {
    Album,
    Ep,
    Single,
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    New,
    InLidarr,
    Requested,
    InLibrary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistHit {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub disambiguation: String,
    pub in_lidarr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumHit {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub kind: ReleaseKind,
    #[serde(default)]
    pub tracks: u32,
    pub presence: Presence,
    #[serde(default)]
    pub cover: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub artists: Vec<ArtistHit>,
    pub albums: Vec<AlbumHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedArtist {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub in_library: bool,
    pub in_lidarr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Projects {
    pub projects: Vec<LinkedArtist>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelHit {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artists: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub releases: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LabelResults {
    pub labels: Vec<LabelHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelDetail {
    pub id: String,
    pub name: String,
    pub artists: Vec<LinkedArtist>,
    #[serde(default)]
    pub artist_count: u32,
    #[serde(default)]
    pub releases: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LabelReleases {
    pub releases: Vec<AlbumHit>,
    pub page: u32,
    pub pages: u32,
    pub total: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistDetail {
    pub id: String,
    pub name: String,
    pub in_lidarr: bool,
    pub future: bool,
    pub releases: Vec<AlbumHit>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RequestBody {
    Album {
        artist: String,
        album: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        completes: Option<u32>,
    },
    Artist {
        artist: String,
        albums: Vec<String>,
        #[serde(default)]
        future: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Completion {
    Found {
        album: AlbumHit,
        by: MatchedBy,
        tracks: Vec<ReleaseTrack>,
        have: u16,
    },
    Whole {
        album: AlbumHit,
    },
    Unsure {
        why: String,
        query: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchedBy {
    ReleaseId,
    Names,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseTrack {
    pub disc: u16,
    pub no: u16,
    pub title: String,
    #[serde(default)]
    pub ms: u32,
    #[serde(default)]
    pub have: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowRequest {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRelease {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: String,
    pub date: String,
    pub upcoming: bool,
    pub kind: ReleaseKind,
    pub cover: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LibraryArtists {
    pub total: u32,
    pub in_lidarr: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AddJob {
    pub started: bool,
    pub running: bool,
    pub total: u32,
    pub done: u32,
    pub added: u32,
    pub already: u32,
    pub not_matched: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DiscoverData {
    pub releases: Vec<NewRelease>,
    pub artists: LibraryArtists,
    pub similar: Vec<Suggestion>,
    pub job: AddJob,
}

pub fn valid_mbid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mbids_are_checked_by_shape() {
        assert!(valid_mbid("0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"));
        for bad in [
            "",
            "0f5a2f3c1b2a4c3d9e8f0123456789ab",
            "0f5a2f3c-1b2a-4c3d-9e8f-0123456789a",
            "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ag",
            "../../etc/passwd",
        ] {
            assert!(!valid_mbid(bad), "{bad:?}");
        }
    }

    #[test]
    fn problems_are_worded_and_survive_the_wire() {
        let p = Problem::Unreachable {
            address: "http://192.0.2.20:8686".into(),
        };
        let json = serde_json::to_string(&p).unwrap();
        assert_eq!(
            json,
            r#"{"reason":"unreachable","address":"http://192.0.2.20:8686"}"#
        );
        let words = serde_json::from_str::<Problem>(&json).unwrap().words();
        assert!(
            words.contains("can't reach Lidarr at http://192.0.2.20:8686"),
            "{words}"
        );
        assert!(words.contains("firewall") && words.contains("8686"));
        assert!(Problem::Unauthorized.words().contains("API key"));
        assert!(Problem::Slow.words().contains("took too long"));
        let refused = Problem::Refused { status: 403 }.words();
        assert!(
            refused.contains("(403)") && refused.contains("proxy"),
            "{refused}"
        );
        assert!(!refused.contains("API key"));
        assert!(!Problem::Slow.words().contains("can't reach"));
        assert!(!Problem::Unauthorized.words().contains("can't reach"));
        assert!(!Problem::NotLidarr.words().contains("can't reach"));
    }

    #[test]
    fn bodies_refuse_unknown_fields() {
        assert!(serde_json::from_str::<KeyRequest>(r#"{"key":"k","x":1}"#).is_err());
        assert!(
            serde_json::from_str::<RequestBody>(
                r#"{"kind":"album","artist":"a","album":"b","x":1}"#
            )
            .is_err()
        );
        let b: RequestBody =
            serde_json::from_str(r#"{"kind":"artist","artist":"a","albums":["b"]}"#).unwrap();
        assert_eq!(
            b,
            RequestBody::Artist {
                artist: "a".into(),
                albums: vec!["b".into()],
                future: false
            }
        );
    }

    #[test]
    fn an_album_request_may_name_the_album_it_completes() {
        let plain: RequestBody =
            serde_json::from_str(r#"{"kind":"album","artist":"a","album":"b"}"#).unwrap();
        assert_eq!(
            plain,
            RequestBody::Album {
                artist: "a".into(),
                album: "b".into(),
                completes: None
            }
        );
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("completes"), "{json}");
        let b: RequestBody =
            serde_json::from_str(r#"{"kind":"album","artist":"a","album":"b","completes":7}"#)
                .unwrap();
        assert!(matches!(
            b,
            RequestBody::Album {
                completes: Some(7),
                ..
            }
        ));
    }

    #[test]
    fn completions_survive_the_wire() {
        let c = Completion::Unsure {
            why: "several releases".into(),
            query: "Artist Album".into(),
        };
        let json = serde_json::to_string(&c).unwrap();
        assert!(json.starts_with(r#"{"verdict":"unsure""#), "{json}");
        assert_eq!(serde_json::from_str::<Completion>(&json).unwrap(), c);
    }
}
