//! Lidarr request wire types. The API key is write-only and never appears in any message.
//! See docs/ARCHITECTURE.md, "Requests (Lidarr)".

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// Asked for; Lidarr is looking for a release.
    Requested,
    /// In the download client.
    Downloading,
    /// Downloaded; Lidarr has yet to import it.
    Importing,
    /// Every track is a file in the library.
    Imported,
    /// Lidarr reported a problem (see the note).
    Failed,
}

/// The note of a request that waits because the music disk is nearly full.
pub const WAITS_FOR_SPACE: &str = "Waiting for free space on the disk";
/// The note of a request behind another one, after a full disk.
pub const WAITS_FOR_TURN: &str = "Waiting for its turn";

/// Whether a note says that the request has not started yet.
pub fn not_started(note: &str) -> bool {
    note == WAITS_FOR_SPACE || note == WAITS_FOR_TURN
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestItem {
    /// The album's MusicBrainz release group id.
    pub id: String,
    pub artist: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub stage: Stage,
    /// Download progress, 0 to 100 (only while `Downloading`).
    #[serde(default)]
    pub pct: u8,
    /// What Lidarr said, in plain words, when there is something to say.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Imported, and the library index already lists the album.
    #[serde(default)]
    pub in_library: bool,
    /// Unix time (ms) of Lidarr's last search for the album, while `Requested`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_search_ms: Option<u64>,
    /// Unix time (ms) Tonearm next asks Lidarr to search, while the request waits for a source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_search_ms: Option<u64>,
    /// Unix time (ms) of the request.
    pub at_ms: u64,
    /// Unix time (ms) the import was seen.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub finished_ms: Option<u64>,
    /// Unix time (ms) the user removed it from the list; it is only kept as history.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed_ms: Option<u64>,
}

/// Sent after `Welcome` and on every change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LidarrState {
    /// An address and an API key are both set.
    pub configured: bool,
    /// An API key is stored (the key itself never leaves the server).
    pub key_set: bool,
    /// Why the last look at Lidarr failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
    /// Why new downloads wait, while the music disk is nearly full; empty otherwise.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub paused: String,
    /// Newest first.
    pub requests: Vec<RequestItem>,
    /// Moves when what `GET /api/lidarr/why` would answer changed.
    #[serde(default)]
    pub rev: u32,
}

/// `POST /api/lidarr/key`: sets the key (empty clears it).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyRequest {
    pub key: String,
}

/// `POST /api/lidarr/test`: what Lidarr answered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TestResult {
    pub ok: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<Problem>,
}

/// Why a call to Lidarr failed. The server classifies; the words are [`Problem::words`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "reason", rename_all = "snake_case")]
pub enum Problem {
    /// Nothing answered at `address` (connection refused, timeout, no route, name not found).
    Unreachable { address: String },
    /// The connection was made, but Lidarr did not answer in time (a long search).
    Slow,
    /// Lidarr answered 401: it refused the API key.
    Unauthorized,
    /// The address answered with a refusal that is not Lidarr's (403, as a reverse proxy
    /// that does not let this server in does).
    Refused { status: u16 },
    /// Something answered, but it is not Lidarr's API v1.
    NotLidarr,
    /// Anything else, already worded.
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

/// `GET /api/lidarr/options`: what Lidarr offers. The first of each is the default.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Options {
    /// Where Tonearm finds the music (`[library] music_root`). The chosen root folder of
    /// Lidarr is this folder as Lidarr sees it.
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
    /// Live, compilations, soundtracks, and the rest.
    Other,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Presence {
    New,
    /// Lidarr knows it, but no files yet and it was not asked for through Tonearm.
    InLidarr,
    /// Asked for through Tonearm and not imported yet.
    Requested,
    /// Lidarr holds every track.
    InLibrary,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistHit {
    /// MusicBrainz artist id.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub disambiguation: String,
    pub in_lidarr: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumHit {
    /// MusicBrainz release group id.
    pub id: String,
    pub title: String,
    pub artist: String,
    /// MusicBrainz artist id.
    pub artist_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    pub kind: ReleaseKind,
    #[serde(default)]
    pub tracks: u32,
    pub presence: Presence,
    /// Lidarr knows a picture for it (`GET /api/lidarr/cover/{id}`).
    #[serde(default)]
    pub cover: bool,
}

/// `GET /api/lidarr/search?q=`
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct SearchResults {
    pub artists: Vec<ArtistHit>,
    pub albums: Vec<AlbumHit>,
}

/// An artist found on MusicBrainz (a project of a search hit, an artist of a label), and
/// whether the user has it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkedArtist {
    /// MusicBrainz artist id.
    pub id: String,
    pub name: String,
    /// What it is to the artist searched for ("Band", "Alias", "Project"), or on a label how
    /// many of the label's releases it is on ("12 releases").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    pub in_library: bool,
    pub in_lidarr: bool,
}

/// `GET /api/lidarr/projects/{id}`: the bands, duos and aliases of an artist (MusicBrainz).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Projects {
    pub projects: Vec<LinkedArtist>,
}

/// A record label found by name (MusicBrainz).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelHit {
    /// MusicBrainz label id.
    pub id: String,
    pub name: String,
    /// Type, country and disambiguation, as MusicBrainz gives them.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    /// Artists and releases, once the label has been read (its page opened).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artists: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub releases: Option<u32>,
}

/// `GET /api/lidarr/labels?q=`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LabelResults {
    pub labels: Vec<LabelHit>,
}

/// `GET /api/lidarr/label/{id}`: a label and the artists of its releases, most releases first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LabelDetail {
    pub id: String,
    pub name: String,
    pub artists: Vec<LinkedArtist>,
    /// All artists read, of which `artists` lists the first.
    #[serde(default)]
    pub artist_count: u32,
    /// Releases MusicBrainz lists for the label.
    #[serde(default)]
    pub releases: u32,
}

/// `GET /api/lidarr/label/{id}/releases?page=`: a page of the label's albums and EPs,
/// newest first.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct LabelReleases {
    pub releases: Vec<AlbumHit>,
    /// From 0.
    pub page: u32,
    pub pages: u32,
    pub total: u32,
}

/// `GET /api/lidarr/artist/{id}` and its `POST …/add`: an artist and its releases. While the
/// artist is not in Lidarr there are no releases to list (adding it is an explicit step).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtistDetail {
    pub id: String,
    pub name: String,
    pub in_lidarr: bool,
    /// Lidarr monitors this artist's future releases.
    pub future: bool,
    pub releases: Vec<AlbumHit>,
}

/// `POST /api/lidarr/request`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum RequestBody {
    Album {
        artist: String,
        album: String,
        /// The library album ([`crate::library::IndexAlbum::id`]) this request completes: once
        /// the album is imported, the earlier copies of its tracks are set aside.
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

/// `GET /api/lidarr/complete/{album}`: what the release of a library album holds that the
/// library does not.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "verdict", rename_all = "snake_case")]
pub enum Completion {
    /// The release is identified and has more tracks than the library.
    Found {
        album: AlbumHit,
        /// How it was identified.
        by: MatchedBy,
        /// The tracks of the release MusicBrainz lists for it, in disc and track order.
        tracks: Vec<ReleaseTrack>,
        /// How many tracks the library has.
        have: u16,
    },
    /// The release is identified and the library already has all its tracks.
    Whole { album: AlbumHit },
    /// No single release could be told apart; `query` is what to search Requests for.
    Unsure { why: String, query: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MatchedBy {
    /// The MusicBrainz release id in the files.
    ReleaseId,
    /// The artist and the album title, and every track title.
    Names,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseTrack {
    pub disc: u16,
    pub no: u16,
    pub title: String,
    /// Length in milliseconds; 0 when unknown.
    #[serde(default)]
    pub ms: u32,
    /// The library has it.
    #[serde(default)]
    pub have: bool,
}

/// `POST /api/lidarr/dismiss` and `/retry`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FollowRequest {
    pub id: String,
}

/// A release by an artist of the library that the library does not have yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NewRelease {
    /// MusicBrainz release group id.
    pub id: String,
    pub title: String,
    pub artist: String,
    /// MusicBrainz artist id.
    pub artist_id: String,
    /// `YYYY-MM-DD`.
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

/// An artist the listener may like: related on MusicBrainz, similar on ListenBrainz, or both.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    /// MusicBrainz artist id.
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
    /// Why it is suggested, most telling first: "Shares a member with Can (Holger Czukay)",
    /// "Similar to Can, Neu!".
    pub reasons: Vec<String>,
}

/// The background job that adds library artists to Lidarr (unmonitored).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AddJob {
    /// A job ran or is running (the numbers below are its).
    pub started: bool,
    pub running: bool,
    pub total: u32,
    pub done: u32,
    pub added: u32,
    pub already: u32,
    /// Names Lidarr's lookup did not match exactly.
    pub not_matched: Vec<String>,
    /// Why it stopped early (Lidarr unreachable, ...), in words.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// `GET /api/lidarr/discover`
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DiscoverData {
    pub releases: Vec<NewRelease>,
    pub artists: LibraryArtists,
    pub similar: Vec<Suggestion>,
    pub job: AddJob,
}

/// A MusicBrainz id as the server accepts it from a client: 36 characters, hex and dashes.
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
