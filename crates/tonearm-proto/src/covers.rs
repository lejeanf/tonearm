//! Cover finder wire types. See docs/ARCHITECTURE.md, "Cover finder".

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverState {
    /// Has a cover of at least [`LOW_RES_PX`].
    Ok,
    /// No embedded art and no folder image.
    Missing,
    /// Its best image is under [`LOW_RES_PX`].
    LowRes,
    /// Nothing usable was found; re-checked weekly.
    Wanted,
    /// Marked by the user: no cover exists for this album.
    NoCover,
}

/// Below this many pixels on the short side a cover counts as low-res.
pub const LOW_RES_PX: u32 = 500;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverAlbum {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub state: CoverState,
    /// The current cover's short side in pixels, when there is one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub px: Option<u32>,
    /// A MusicBrainz release id is known (step 1 of the search can run).
    #[serde(default)]
    pub has_mbid: bool,
    /// The artist and album name the finder searches for when these differ from the
    /// library's ("Live (Deluxe) CD1" is searched as "Live"; an empty artist: any artist).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub search: Option<(String, String)>,
    /// The album name holds contact or promo text: it is not searched for.
    #[serde(default)]
    pub contact: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverCounts {
    pub missing: u32,
    pub low_res: u32,
    pub wanted: u32,
    pub no_cover: u32,
}

impl CoverState {
    /// Still to fix: missing or low-res, not marked "wanted" or "no cover" ([`CoverCounts::to_fix`]).
    pub fn to_fix(self) -> bool {
        matches!(self, Self::Missing | Self::LowRes)
    }

    /// The Covers page's words for a cover still to fix.
    pub fn words(self, px: Option<u32>) -> String {
        match (self, px) {
            (Self::LowRes, Some(px)) => format!("Low-res cover ({px} px)"),
            (Self::LowRes, None) => "Low-res cover".to_owned(),
            (Self::Missing, _) => "No cover".to_owned(),
            _ => String::new(),
        }
    }
}

impl CoverCounts {
    /// Covers still to fix: missing or low-res, not marked "wanted" or "no cover".
    pub fn to_fix(&self) -> u32 {
        self.missing.saturating_add(self.low_res)
    }
}

/// `GET /api/covers`: every album that is not `Ok`, and the counts.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverOverview {
    pub counts: CoverCounts,
    pub albums: Vec<CoverAlbum>,
    /// False until the library has been read once.
    #[serde(default)]
    pub ready: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Candidate {
    /// Opaque id; the thumbnail is `GET /api/covers/candidate/{id}`.
    pub id: String,
    /// "Cover Art Archive", "fanart.tv", "Your upload", ...
    pub source: String,
    /// The size the cover will be written at (after the re-encode).
    pub width: u32,
    pub height: u32,
    /// The size of the image as the source sent it.
    pub source_width: u32,
    pub source_height: u32,
    /// Found by the album's MusicBrainz release id (the safest match).
    #[serde(default)]
    pub by_id: bool,
    /// The source's title is exactly the album's (not a deluxe, live or other variant).
    #[serde(default)]
    pub exact: bool,
    /// What the source called it ("Artist – Album (year)"), for telling candidates apart.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CoverSearch {
    pub album: String,
    /// Increases with each search of this album; older results are dropped by the client.
    pub search: u32,
    pub running: bool,
    /// Best first.
    pub candidates: Vec<Candidate>,
    /// Sources that failed or were skipped, in plain words.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// `POST /api/covers/album/{id}/search`: words to search with instead of the album's tags.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SearchRequest {
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    /// A MusicBrainz release id to look up directly.
    #[serde(default)]
    pub mbid: Option<String>,
}

/// `POST /api/covers/album/{id}/url`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UrlRequest {
    pub url: String,
}

/// `POST /api/covers/album/{id}/save`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SaveRequest {
    pub candidate: String,
    /// Replace an existing `cover.jpg` (the user confirmed).
    #[serde(default)]
    pub replace: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveResult {
    pub width: u32,
    pub height: u32,
    /// `POST /api/covers/album/{id}/undo` can put back what was there.
    pub undo: bool,
}

/// `POST /api/covers/album/{id}/mark`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mark {
    Wanted,
    NoCover,
    /// Back to plain missing (or low-res).
    Clear,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarkRequest {
    pub mark: Mark,
}

/// The bulk job: a suggestion for every album that is missing or low-res.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BulkJob {
    pub running: bool,
    pub done: u32,
    pub total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<String>,
    /// The album being searched now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current_id: Option<String>,
    /// Albums of this job that got a suggestion.
    #[serde(default)]
    pub found: u32,
    /// Albums of this job no source knows (kept until the next job starts).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nothing: Vec<String>,
    /// Albums a source was too busy for, searched once more at the end of the job.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub busy: Vec<String>,
    /// The best candidate of each album that got one, waiting for approval.
    pub suggestions: Vec<Suggestion>,
    /// Albums for which nothing was found (they went on the Wanted list).
    pub not_found: u32,
    pub written: u32,
    /// Approved suggestions still being written (approving runs in the background: hundreds
    /// of covers on a network share take longer than a request may).
    #[serde(default)]
    pub writing: u32,
    /// Why the last approved covers that could not be written were refused (a few, newest
    /// last); their suggestions stay in the list.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub errors: std::collections::BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggestion {
    pub album: CoverAlbum,
    pub candidate: Candidate,
    /// Other suitable covers that look different (another edition, another artwork), best
    /// first: the user chooses. Empty when every suitable cover is the same artwork.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub others: Vec<Candidate>,
}

/// `POST /api/covers/bulk`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum BulkRequest {
    /// Search `albums` when given, else every album in `states`, else every missing and
    /// wanted (and, with `low_res`, low-res) album.
    Start {
        #[serde(default)]
        low_res: bool,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        states: Vec<CoverState>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        albums: Vec<String>,
    },
    Cancel,
    Approve {
        albums: Vec<String>,
    },
    /// Write every suggestion that matched by MusicBrainz id.
    ApproveById,
    Dismiss {
        albums: Vec<String>,
    },
}

/// Pushed on the WebSocket after `Welcome` and on every change.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverStatus {
    pub counts: CoverCounts,
    pub bulk: BulkJob,
    /// Increases whenever the album list changes (a cover written, a mark): refetch it.
    pub revision: u32,
}

pub const KEYED_SOURCES: [(&str, &str); 3] = [
    ("fanart_tv", "fanart.tv"),
    ("discogs", "Discogs"),
    ("lastfm", "Last.fm"),
];

/// `GET /api/covers/keys`: which keys are set. The keys themselves never leave the server.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeysStatus {
    pub fanart_tv: bool,
    pub discogs: bool,
    pub lastfm: bool,
}

/// `POST /api/covers/keys`: a given field is set (empty clears it); absent fields stay.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysRequest {
    #[serde(default)]
    pub fanart_tv: Option<String>,
    #[serde(default)]
    pub discogs: Option<String>,
    #[serde(default)]
    pub lastfm: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_refuse_unknown_fields() {
        assert!(serde_json::from_str::<SaveRequest>(r#"{"candidate":"a","x":1}"#).is_err());
        let s: SaveRequest = serde_json::from_str(r#"{"candidate":"a"}"#).unwrap();
        assert!(!s.replace);
        let b: BulkRequest = serde_json::from_str(r#"{"action":"start"}"#).unwrap();
        assert_eq!(
            b,
            BulkRequest::Start {
                low_res: false,
                states: Vec::new(),
                albums: Vec::new()
            }
        );
        let m: MarkRequest = serde_json::from_str(r#"{"mark":"no_cover"}"#).unwrap();
        assert_eq!(m.mark, Mark::NoCover);
        assert!(serde_json::from_str::<KeysRequest>(r#"{"other":"k"}"#).is_err());
    }
}
