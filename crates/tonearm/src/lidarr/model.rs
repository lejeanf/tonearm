//! Lidarr's JSON (API v1, Lidarr 3.x) as far as Tonearm reads it, and the rules that turn it
//! into what the interface shows.
//!
//! Parsing is strict about the shape of what is used and ignores everything else: a field
//! Lidarr adds later does not matter, a field it sends as `null` counts as absent, and a
//! document of the wrong shape is an error rather than a guess.

use serde::de::DeserializeOwned;
use serde::{Deserialize, Deserializer};
use tonearm_proto::lidarr::{ReleaseKind, Stage};

/// `null` and a missing field both give the default.
fn nz<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de> + Default,
{
    Ok(Option::<T>::deserialize(d)?.unwrap_or_default())
}

/// Parses `bytes` as `T`; the error says what is wrong in a few words.
pub fn parse<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    serde_json::from_slice(bytes).map_err(|e| {
        let kind = if e.is_syntax() || e.is_eof() {
            "is not JSON"
        } else {
            "is not what Lidarr API v1 sends"
        };
        format!("the answer {kind} (is this a Lidarr address?)")
    })
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemStatus {
    #[serde(default, deserialize_with = "nz")]
    pub version: String,
    #[serde(default, deserialize_with = "nz")]
    pub app_name: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RootFolder {
    #[serde(default, deserialize_with = "nz")]
    pub path: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct Profile {
    #[serde(default, deserialize_with = "nz")]
    pub id: i64,
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Artist {
    #[serde(default, deserialize_with = "nz")]
    pub id: i64,
    #[serde(default, deserialize_with = "nz")]
    pub artist_name: String,
    #[serde(default, deserialize_with = "nz")]
    pub foreign_artist_id: String,
    #[serde(default, deserialize_with = "nz")]
    pub disambiguation: String,
    #[serde(default, deserialize_with = "nz")]
    pub monitored: bool,
    #[serde(default, deserialize_with = "nz")]
    pub monitor_new_items: String,
    #[serde(default, deserialize_with = "nz")]
    pub images: Vec<Image>,
}

#[derive(Debug, Default, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Stats {
    #[serde(default, deserialize_with = "nz")]
    pub track_file_count: u32,
    #[serde(default, deserialize_with = "nz")]
    pub track_count: u32,
    #[serde(default, deserialize_with = "nz")]
    pub total_track_count: u32,
}

impl Stats {
    /// Every track has a file (`trackFileCount == totalTrackCount`).
    pub fn complete(&self) -> bool {
        let total = if self.total_track_count > 0 {
            self.total_track_count
        } else {
            self.track_count
        };
        self.track_file_count > 0 && self.track_file_count >= total
    }

    pub fn tracks(&self) -> u32 {
        self.total_track_count.max(self.track_count)
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Album {
    #[serde(default, deserialize_with = "nz")]
    pub id: i64,
    #[serde(default, deserialize_with = "nz")]
    pub title: String,
    #[serde(default, deserialize_with = "nz")]
    pub foreign_album_id: String,
    #[serde(default, deserialize_with = "nz")]
    pub album_type: String,
    #[serde(default, deserialize_with = "nz")]
    pub secondary_types: Vec<String>,
    #[serde(default, deserialize_with = "nz")]
    pub release_date: Option<String>,
    #[serde(default, deserialize_with = "nz")]
    pub monitored: bool,
    #[serde(default, deserialize_with = "nz")]
    pub artist_id: i64,
    #[serde(default)]
    pub artist: Option<Artist>,
    #[serde(default)]
    pub statistics: Option<Stats>,
    #[serde(default, deserialize_with = "nz")]
    pub last_search_time: Option<String>,
    #[serde(default, deserialize_with = "nz")]
    pub images: Vec<Image>,
}

/// A picture Lidarr keeps for an artist or an album (`coverType`: poster, fanart, cover…).
#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Image {
    #[serde(default, deserialize_with = "nz")]
    pub cover_type: String,
    #[serde(default, deserialize_with = "nz")]
    pub remote_url: String,
}

impl Album {
    pub fn year(&self) -> Option<u16> {
        let y = self.release_date.as_deref()?.get(..4)?;
        y.parse().ok().filter(|y| *y > 0)
    }

    pub fn kind(&self) -> ReleaseKind {
        if !self.secondary_types.is_empty() {
            return ReleaseKind::Other;
        }
        match self.album_type.to_ascii_lowercase().as_str() {
            "album" => ReleaseKind::Album,
            "ep" => ReleaseKind::Ep,
            "single" => ReleaseKind::Single,
            _ => ReleaseKind::Other,
        }
    }

    pub fn complete(&self) -> bool {
        self.statistics.is_some_and(|s| s.complete())
    }

    /// The address of the album's cover picture, as Lidarr knows it.
    pub fn cover_url(&self) -> Option<&str> {
        self.images
            .iter()
            .find(|i| i.cover_type.eq_ignore_ascii_case("cover") && !i.remote_url.is_empty())
            .map(|i| i.remote_url.as_str())
    }
}

/// One entry of `/api/v1/search`: an artist or an album.
#[derive(Debug, Default, Deserialize)]
pub struct SearchItem {
    #[serde(default)]
    pub artist: Option<Artist>,
    #[serde(default)]
    pub album: Option<Album>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Queue {
    #[serde(default, deserialize_with = "nz")]
    pub records: Vec<QueueRecord>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct QueueRecord {
    #[serde(default, deserialize_with = "nz")]
    pub id: i64,
    #[serde(default, deserialize_with = "nz")]
    pub album_id: Option<i64>,
    #[serde(default, deserialize_with = "nz")]
    pub size: f64,
    #[serde(default, deserialize_with = "nz")]
    pub sizeleft: f64,
    #[serde(default, deserialize_with = "nz")]
    pub status: String,
    #[serde(default, deserialize_with = "nz")]
    pub tracked_download_status: String,
    #[serde(default, deserialize_with = "nz")]
    pub tracked_download_state: String,
    #[serde(default, deserialize_with = "nz")]
    pub error_message: Option<String>,
    #[serde(default, deserialize_with = "nz")]
    pub status_messages: Vec<StatusMessage>,
}

#[derive(Debug, Default, Clone, Deserialize)]
pub struct StatusMessage {
    #[serde(default, deserialize_with = "nz")]
    pub title: String,
    #[serde(default, deserialize_with = "nz")]
    pub messages: Vec<String>,
}

/// One entry of `/api/v1/release`: something an indexer offers.
#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Release {
    #[serde(default, deserialize_with = "nz")]
    pub guid: String,
    #[serde(default, deserialize_with = "nz")]
    pub indexer_id: i64,
    #[serde(default, deserialize_with = "nz")]
    pub indexer: String,
    #[serde(default, deserialize_with = "nz")]
    pub title: String,
    #[serde(default, deserialize_with = "nz")]
    pub quality: Quality,
    #[serde(default, deserialize_with = "nz")]
    pub size: f64,
    #[serde(default)]
    pub seeders: Option<u32>,
    #[serde(default, deserialize_with = "nz")]
    pub protocol: String,
    #[serde(default, deserialize_with = "nz")]
    pub rejections: Vec<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct Quality {
    #[serde(default, deserialize_with = "nz")]
    pub quality: QualityName,
}

#[derive(Debug, Default, Deserialize)]
pub struct QualityName {
    #[serde(default, deserialize_with = "nz")]
    pub name: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct Command {
    #[serde(default, deserialize_with = "nz")]
    pub status: String,
}

#[derive(Debug, Default, Deserialize)]
pub struct TrackFile {
    #[serde(default, deserialize_with = "nz")]
    pub path: String,
}

/// Every document the server reads, for the fuzz target: it must never panic.
pub fn parse_everything(bytes: &[u8]) {
    let _ = parse::<SystemStatus>(bytes);
    let _ = parse::<Vec<RootFolder>>(bytes);
    let _ = parse::<Vec<Profile>>(bytes);
    let _ = parse::<Vec<Artist>>(bytes);
    let _ = parse::<Vec<Album>>(bytes);
    let _ = parse::<Vec<SearchItem>>(bytes);
    let _ = parse::<Vec<TrackFile>>(bytes);
    let _ = parse::<Vec<Release>>(bytes);
    let _ = parse::<Command>(bytes);
    if let Ok(q) = parse::<Queue>(bytes) {
        for r in &q.records {
            let _ = queue_stage(r);
        }
    }
    let _ = error_message(bytes);
}

/// What Lidarr says is wrong, from an error body: `{"message": …}` or a list of validation
/// failures (`[{"errorMessage": …}]`). Cut to a length that fits a toast.
pub fn error_message(bytes: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let text = match &v {
        serde_json::Value::Object(o) => o
            .get("message")
            .or_else(|| o.get("errorMessage"))
            .and_then(|m| m.as_str()),
        serde_json::Value::Array(a) => a
            .iter()
            .find_map(|e| e.get("errorMessage").and_then(|m| m.as_str())),
        _ => None,
    }?;
    let clean: String = text.chars().filter(|c| !c.is_control()).take(200).collect();
    (!clean.is_empty()).then_some(clean)
}

/// Where a download in the queue stands: the stage, the progress and a note for the user.
pub fn queue_stage(r: &QueueRecord) -> (Stage, u8, String) {
    let state = r.tracked_download_state.to_ascii_lowercase();
    let problem = r.status_messages.iter().find_map(|m| {
        m.messages
            .first()
            .map(String::as_str)
            .or(Some(m.title.as_str()))
            .filter(|t| !t.is_empty())
    });
    let say = |fallback: &str| -> String {
        let text = r
            .error_message
            .as_deref()
            .filter(|t| !t.is_empty())
            .or(problem)
            .unwrap_or(fallback);
        text.chars().filter(|c| !c.is_control()).take(200).collect()
    };
    if r.status.eq_ignore_ascii_case("failed")
        || matches!(state.as_str(), "failed" | "failedpending")
        || r.tracked_download_status.eq_ignore_ascii_case("error")
    {
        return (Stage::Failed, 0, say("The download failed"));
    }
    // A warning while still downloading (stalled) is not an import problem.
    if state == "importblocked"
        || (state != "downloading" && r.tracked_download_status.eq_ignore_ascii_case("warning"))
    {
        return (
            Stage::Failed,
            100,
            say("Lidarr could not import the download"),
        );
    }
    if matches!(state.as_str(), "importpending" | "importing" | "imported")
        || r.status.eq_ignore_ascii_case("completed")
    {
        return (Stage::Importing, 100, String::new());
    }
    let pct = if r.size > 0.0 {
        ((r.size - r.sizeleft) / r.size * 100.0).clamp(0.0, 100.0)
    } else {
        0.0
    };
    let note = match r.status.to_ascii_lowercase().as_str() {
        "paused" => "Paused in the download client",
        "queued" => "Queued in the download client",
        _ => "",
    };
    (Stage::Downloading, pct as u8, note.to_owned())
}

/// The folder of a file Lidarr names, as Tonearm's music root sees it: Lidarr's root folder
/// is cut off the front. `None` when the file is not inside that root folder. Both sides may
/// use `\` (Lidarr on Windows).
pub fn map_to_library(lidarr_root: &str, path: &str) -> Option<String> {
    let norm = |s: &str| s.replace('\\', "/");
    let root = norm(lidarr_root);
    let root = root.trim_end_matches('/');
    let file = norm(path);
    let rest = file.strip_prefix(root)?;
    let rest = if root.is_empty() {
        rest
    } else {
        rest.strip_prefix('/')?
    };
    let rest = rest.trim_start_matches('/');
    if rest.is_empty() || rest.split('/').any(|c| c == ".." || c == ".") {
        return None;
    }
    Some(rest.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    // Hand-written in the shape of Lidarr 3.x answers (fields not used by Tonearm are kept on
    // purpose: they must be ignored).
    const STATUS: &str = r#"{
        "appName": "Lidarr", "instanceName": "Lidarr", "version": "3.0.1.4866",
        "buildTime": "2025-06-01T10:00:00Z", "isDebug": false, "isProduction": true,
        "isAdmin": false, "isUserInteractive": false, "startupPath": "/app/bin",
        "appData": "/config", "osName": "ubuntu", "isDocker": true, "branch": "master",
        "authentication": "forms", "urlBase": "", "runtimeName": ".NET"
    }"#;

    const SEARCH: &str = r#"[
      {"foreignId": "11111111-aaaa-4bbb-8ccc-000000000001", "id": 0,
       "artist": {"id": 0, "artistName": "Example Artist", "disambiguation": "",
                  "foreignArtistId": "11111111-aaaa-4bbb-8ccc-000000000001", "monitored": false,
                  "status": "continuing", "images": [], "genres": ["rock"], "added": "0001-01-01T00:00:00Z"}},
      {"foreignId": "22222222-aaaa-4bbb-8ccc-000000000002", "id": 0,
       "album": {"id": 0, "title": "First Light", "disambiguation": "", "foreignAlbumId": "22222222-aaaa-4bbb-8ccc-000000000002",
                 "albumType": "Album", "secondaryTypes": [], "releaseDate": "2019-05-03T00:00:00Z",
                 "monitored": false, "artistId": 0, "images": [], "genres": [],
                 "artist": {"id": 0, "artistName": "Example Artist", "foreignArtistId": "11111111-aaaa-4bbb-8ccc-000000000001", "disambiguation": null},
                 "statistics": {"trackFileCount": 0, "trackCount": 0, "totalTrackCount": 0, "sizeOnDisk": 0, "percentOfTracks": 0.0}}},
      {"foreignId": "33333333-aaaa-4bbb-8ccc-000000000003", "id": 12,
       "album": {"id": 12, "title": "Live at the Hall", "foreignAlbumId": "33333333-aaaa-4bbb-8ccc-000000000003",
                 "albumType": "Album", "secondaryTypes": ["Live"], "releaseDate": null, "monitored": true, "artistId": 4,
                 "artist": {"id": 4, "artistName": "Example Artist", "foreignArtistId": "11111111-aaaa-4bbb-8ccc-000000000001", "monitored": true},
                 "statistics": {"trackFileCount": 9, "trackCount": 9, "totalTrackCount": 9, "sizeOnDisk": 123456789, "percentOfTracks": 100.0}}}
    ]"#;

    const QUEUE: &str = r#"{
      "page": 1, "pageSize": 100, "sortKey": "timeleft", "sortDirection": "ascending", "totalRecords": 3,
      "records": [
        {"id": 1, "artistId": 4, "albumId": 12, "size": 200000000.0, "title": "Example Artist - First Light FLAC",
         "sizeleft": 50000000.0, "timeleft": "00:01:00", "status": "downloading", "trackedDownloadStatus": "ok",
         "trackedDownloadState": "downloading", "statusMessages": [], "downloadId": "ABC", "protocol": "torrent"},
        {"id": 2, "albumId": 13, "size": 100.0, "sizeleft": 0.0, "status": "completed", "trackedDownloadStatus": "ok",
         "trackedDownloadState": "importPending", "statusMessages": []},
        {"id": 3, "albumId": 14, "size": 100.0, "sizeleft": 0.0, "status": "completed", "trackedDownloadStatus": "warning",
         "trackedDownloadState": "importBlocked",
         "statusMessages": [{"title": "Example - Album", "messages": ["Has unmatched tracks", "Second"]}]}
      ]
    }"#;

    #[test]
    fn the_system_status_gives_the_version() {
        let s: SystemStatus = parse(STATUS.as_bytes()).unwrap();
        assert_eq!(s.version, "3.0.1.4866");
        assert!(parse::<SystemStatus>(b"<html>").is_err());
        assert!(parse::<SystemStatus>(b"3").is_err());
    }

    #[test]
    fn search_results_split_into_artists_and_albums() {
        let items: Vec<SearchItem> = parse(SEARCH.as_bytes()).unwrap();
        assert_eq!(items.len(), 3);
        let artist = items[0].artist.as_ref().unwrap();
        assert_eq!(artist.artist_name, "Example Artist");
        assert_eq!(artist.id, 0);
        let new = items[1].album.as_ref().unwrap();
        assert_eq!(new.year(), Some(2019));
        assert_eq!(new.kind(), ReleaseKind::Album);
        assert!(!new.complete());
        assert_eq!(
            new.artist.as_ref().unwrap().disambiguation,
            "",
            "null is an empty string"
        );
        let live = items[2].album.as_ref().unwrap();
        assert_eq!(live.kind(), ReleaseKind::Other);
        assert_eq!(live.year(), None);
        assert!(live.complete());
        assert_eq!(live.statistics.unwrap().tracks(), 9);
    }

    #[test]
    fn a_release_is_complete_when_every_track_has_a_file() {
        let s = |f, c, t| Stats {
            track_file_count: f,
            track_count: c,
            total_track_count: t,
        };
        assert!(s(10, 10, 10).complete());
        assert!(!s(9, 10, 10).complete());
        assert!(!s(0, 0, 0).complete());
        assert!(s(8, 8, 0).complete());
    }

    #[test]
    fn the_queue_tells_downloading_importing_and_blocked() {
        let q: Queue = parse(QUEUE.as_bytes()).unwrap();
        assert_eq!(q.records.len(), 3);
        assert_eq!(
            queue_stage(&q.records[0]),
            (Stage::Downloading, 75, String::new())
        );
        assert_eq!(
            queue_stage(&q.records[1]),
            (Stage::Importing, 100, String::new())
        );
        let (stage, _, note) = queue_stage(&q.records[2]);
        assert_eq!(stage, Stage::Failed);
        assert_eq!(note, "Has unmatched tracks");
    }

    #[test]
    fn failed_downloads_and_paused_ones() {
        let failed = QueueRecord {
            status: "failed".into(),
            error_message: Some("The download client lost it".into()),
            ..QueueRecord::default()
        };
        assert_eq!(
            queue_stage(&failed),
            (Stage::Failed, 0, "The download client lost it".to_owned())
        );
        let paused = QueueRecord {
            status: "paused".into(),
            size: 10.0,
            sizeleft: 10.0,
            ..QueueRecord::default()
        };
        assert_eq!(
            queue_stage(&paused),
            (
                Stage::Downloading,
                0,
                "Paused in the download client".to_owned()
            )
        );
    }

    #[test]
    fn unknown_fields_nulls_and_bad_shapes() {
        let q: Queue = parse(br#"{"records": null, "extra": 1}"#).unwrap();
        assert!(q.records.is_empty());
        let r: Queue =
            parse(br#"{"records": [{"albumId": null, "size": null, "future": {"a": 1}}]}"#)
                .unwrap();
        assert_eq!(r.records[0].album_id, None);
        assert!(parse::<Queue>(br#"{"records": "no"}"#).is_err());
        assert!(parse::<Vec<Album>>(br#"[{"id": "x"}]"#).is_err());
        assert!(parse::<Vec<Album>>(b"").is_err());
    }

    #[test]
    fn error_bodies() {
        assert_eq!(
            error_message(br#"{"message": "Unauthorized", "description": "x"}"#).as_deref(),
            Some("Unauthorized")
        );
        assert_eq!(
            error_message(
                br#"[{"propertyName": "RootFolderPath", "errorMessage": "Path is not writable"}]"#
            )
            .as_deref(),
            Some("Path is not writable")
        );
        assert_eq!(error_message(b"<html>"), None);
        assert_eq!(error_message(br#"{"message": ""}"#), None);
    }

    #[test]
    fn lidarr_paths_become_library_paths() {
        assert_eq!(
            map_to_library("/music", "/music/Artist/Album/01.flac").as_deref(),
            Some("Artist/Album/01.flac")
        );
        assert_eq!(
            map_to_library("/music/", "/music/Artist/Album/01.flac").as_deref(),
            Some("Artist/Album/01.flac")
        );
        assert_eq!(
            map_to_library("D:\\Music", "D:\\Music\\Artist\\Album\\01.flac").as_deref(),
            Some("Artist/Album/01.flac")
        );
        assert_eq!(map_to_library("/music", "/musical/Artist/01.flac"), None);
        assert_eq!(map_to_library("/music", "/other/Artist/01.flac"), None);
        assert_eq!(map_to_library("/music", "/music/../etc/passwd"), None);
        assert_eq!(map_to_library("/music", "/music"), None);
        assert_eq!(
            map_to_library("/", "/Artist/01.flac").as_deref(),
            Some("Artist/01.flac")
        );
    }
}
