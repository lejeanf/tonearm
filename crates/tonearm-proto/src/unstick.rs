//! Wire types of "why is this request stuck" (docs/ARCHITECTURE.md, "Stuck requests"). Only
//! the Requests screen reads them, over HTTP, so they stay out of the first load.

use serde::{Deserialize, Serialize};

/// The formats a pasted torrent or magnet link can be announced to Lidarr as.
pub const LINK_FORMATS: [&str; 3] = ["FLAC", "MP3-320", "MP3-V0"];

/// How many of the releases Lidarr found were refused for one kind of reason.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reason {
    pub label: String,
    pub count: u32,
}

/// What Tonearm knows about one followed request that has not arrived.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stuck {
    /// The request's id (a MusicBrainz release group id).
    pub id: String,
    /// A search the user asked for is still running, or the indexers are being asked.
    pub searching: bool,
    /// Unix time (ms) the indexers were last asked what they have.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_ms: Option<u64>,
    /// Releases found then, and how many of them Lidarr would not take.
    pub results: u32,
    pub rejected: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reasons: Vec<Reason>,
    /// Why asking the indexers failed.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub error: String,
    /// Why the download in Lidarr's queue is not moving.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub queue: String,
    /// There is a download in Lidarr's queue to remove and blocklist.
    pub removable: bool,
    /// What slskd says about this album (only when slskd is set up).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub soulseek: String,
    /// What became of a link the user gave.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub link: String,
}

/// `GET /api/lidarr/why`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct WhyState {
    pub items: Vec<Stuck>,
    /// slskd's address and API key are set.
    pub slskd: bool,
    pub slskd_key_set: bool,
    /// Direct file and zip links work (`[lidarr] import_dir` is configured).
    pub direct: bool,
}

/// One release the indexers offer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    pub guid: String,
    pub indexer_id: i64,
    pub title: String,
    pub quality: String,
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeders: Option<u32>,
    /// `torrent` or `usenet`.
    pub protocol: String,
    pub indexer: String,
    /// Lidarr's own words; empty when it would take the release.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rejections: Vec<String>,
}

/// `GET /api/lidarr/releases/{id}`
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidates {
    pub checked_ms: u64,
    pub items: Vec<Candidate>,
}

/// `POST /api/lidarr/grab`
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GrabRequest {
    pub id: String,
    pub guid: String,
    pub indexer_id: i64,
}

/// `POST /api/lidarr/link`: the user provides the album.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum LinkRequest {
    /// A magnet link or the address of a `.torrent` file, handed to Lidarr.
    Torrent {
        id: String,
        url: String,
        format: String,
    },
    /// A folder a Soulseek user shares, downloaded by slskd.
    Soulseek {
        id: String,
        user: String,
        folder: String,
    },
    /// An `https` address of an audio file or a zip, downloaded by Tonearm.
    File { id: String, url: String },
}
