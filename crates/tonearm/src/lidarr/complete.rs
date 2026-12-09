//! "Find the rest of an album": one lookup, when the user asks, of the release a library album
//! comes from; and, once the requested album is imported, the earlier copies of its tracks set
//! aside. See docs/ARCHITECTURE.md, "Find the rest of an album".

use std::collections::HashSet;

use serde_json::{Value, json};
use tonearm_proto::lidarr::{Completion, MatchedBy, ReleaseTrack, valid_mbid};

use super::client::Client;
use super::mb::{Budget, compact};
use super::model::{Album, SearchItem};
use super::store::{Completes, Entry};
use super::{Inner, Lidarr, LidarrError, album_hit, clip, lock, now_ms};
use crate::library::model::{Album as LibAlbum, Index, album_dir, parent};
use crate::net::fetch::encode;

/// MusicBrainz calls one lookup may make.
const LOOKUP_CALLS: usize = 2;
/// Releases of a release group read at most.
const BROWSED: usize = 25;
/// How long after the import the new album may take to show in the library.
const ARRIVAL_WAIT_MS: u64 = 10 * 60 * 1000;
/// Files of one library album remembered for a request.
const MAX_FILES: usize = 200;

/// One release as MusicBrainz lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Release {
    pub group: String,
    pub official: bool,
    pub tracks: Vec<MbTrack>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct MbTrack {
    pub disc: u16,
    pub no: u16,
    pub title: String,
    pub ms: u32,
    pub recording: String,
}

fn small(v: &Value) -> u16 {
    v.as_u64().and_then(|n| u16::try_from(n).ok()).unwrap_or(0)
}

/// A release object of MusicBrainz's web service (`release/{id}` or one of a browse).
pub(super) fn parse_release(v: &Value, group: Option<&str>) -> Option<Release> {
    let group = group
        .map(str::to_owned)
        .or_else(|| v["release-group"]["id"].as_str().map(str::to_owned))
        .filter(|g| valid_mbid(g))?
        .to_ascii_lowercase();
    let mut tracks = Vec::new();
    for (i, medium) in v["media"].as_array()?.iter().enumerate() {
        let disc = match small(&medium["position"]) {
            0 => u16::try_from(i + 1).unwrap_or(u16::MAX),
            d => d,
        };
        for t in medium["tracks"].as_array().into_iter().flatten() {
            let title = t["title"]
                .as_str()
                .or_else(|| t["recording"]["title"].as_str())
                .unwrap_or_default();
            tracks.push(MbTrack {
                disc,
                no: small(&t["position"]),
                title: clip(title, 200),
                ms: t["length"]
                    .as_u64()
                    .or_else(|| t["recording"]["length"].as_u64())
                    .and_then(|n| u32::try_from(n).ok())
                    .unwrap_or(0),
                recording: t["recording"]["id"]
                    .as_str()
                    .unwrap_or_default()
                    .to_ascii_lowercase(),
            });
        }
    }
    (!tracks.is_empty()).then_some(Release {
        group,
        official: v["status"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("official")),
        tracks,
    })
}

/// The titles of the library album's tracks, letters and digits only.
fn titles(album: &LibAlbum) -> HashSet<String> {
    album
        .tracks
        .iter()
        .map(|t| compact(&t.title))
        .filter(|t| !t.is_empty())
        .collect()
}

/// The release of a group that holds every track of `album`: official first, then the track
/// count most of them share, then the shortest.
pub(super) fn pick_release<'a>(releases: &'a [Release], album: &LibAlbum) -> Option<&'a Release> {
    let mine = titles(album);
    if mine.len() < album.tracks.len() {
        return None;
    }
    let holds = |r: &Release| {
        let theirs: HashSet<String> = r.tracks.iter().map(|t| compact(&t.title)).collect();
        mine.iter().all(|t| theirs.contains(t))
    };
    let fits: Vec<&Release> = releases.iter().filter(|r| holds(r)).collect();
    let shared = |n: usize| fits.iter().filter(|r| r.tracks.len() == n).count();
    fits.iter().copied().max_by(|a, b| {
        a.official
            .cmp(&b.official)
            .then_with(|| shared(a.tracks.len()).cmp(&shared(b.tracks.len())))
            .then_with(|| b.tracks.len().cmp(&a.tracks.len()))
    })
}

/// The release's tracks, each marked when the library album has it (same recording id, or
/// same title).
pub(super) fn rows(release: &Release, album: &LibAlbum) -> Vec<ReleaseTrack> {
    let mine = titles(album);
    let recordings: HashSet<String> = album
        .tracks
        .iter()
        .map(|t| t.mb_track.trim().to_ascii_lowercase())
        .filter(|r| !r.is_empty())
        .collect();
    release
        .tracks
        .iter()
        .map(|t| ReleaseTrack {
            disc: t.disc,
            no: t.no,
            title: t.title.clone(),
            ms: t.ms,
            have: recordings.contains(&t.recording) || mine.contains(&compact(&t.title)),
        })
        .collect()
}

/// A Lidarr album with the library album's artist and title (case, accents and punctuation
/// aside).
pub(super) fn same_names(album: &LibAlbum, a: &Album) -> bool {
    let artist = a.artist.as_ref().map_or("", |x| x.artist_name.as_str());
    !compact(&album.title).is_empty()
        && compact(&a.title) == compact(&album.title)
        && compact(artist) == compact(&album.artist_name)
}

/// Once the album in `new_dir` is in the index: which of `files` to set aside, the ones outside
/// that folder whose title is one of its tracks. `None` while the album has not shown up yet.
pub(super) fn earlier_copies(
    index: &Index,
    new_dir: &str,
    files: &[String],
) -> Option<Vec<String>> {
    let prefix = format!("{}/", new_dir.trim_end_matches('/'));
    let arrived: HashSet<String> = index
        .albums
        .iter()
        .flat_map(|a| a.tracks.iter())
        .filter(|t| t.uri.starts_with(&prefix))
        .map(|t| compact(&t.title))
        .filter(|t| !t.is_empty())
        .collect();
    if arrived.is_empty() {
        return None;
    }
    Some(
        files
            .iter()
            .filter(|f| !f.starts_with(&prefix))
            .filter_map(|f| index.track(f))
            .filter(|(_, t)| arrived.contains(&compact(&t.title)))
            .map(|(_, t)| t.uri.clone())
            .collect(),
    )
}

fn verdict(
    album: tonearm_proto::lidarr::AlbumHit,
    by: MatchedBy,
    tracks: Vec<ReleaseTrack>,
    have: usize,
) -> Completion {
    if tracks.iter().all(|t| t.have) {
        Completion::Whole { album }
    } else {
        Completion::Found {
            album,
            by,
            tracks,
            have: u16::try_from(have).unwrap_or(u16::MAX),
        }
    }
}

/// What the request remembers of the library album it completes.
pub(super) fn completes(index: &Index, album: u32) -> Option<Completes> {
    let a = index.album(album)?;
    Some(Completes {
        files: a
            .tracks
            .iter()
            .take(MAX_FILES)
            .map(|t| t.uri.clone())
            .collect(),
        done: None,
    })
}

impl Lidarr {
    /// Looks up, once, the release library album `album` comes from.
    pub async fn complete(&self, album: u32) -> Result<Completion, LidarrError> {
        let index = self
            .inner
            .library
            .as_ref()
            .map(crate::library::Handle::index)
            .ok_or_else(|| LidarrError::Invalid("the library is not running".into()))?;
        let a = index
            .album(album)
            .ok_or_else(|| LidarrError::Invalid("that album is not in the library".into()))?;
        let client = self.inner.client()?;
        let tracked = self.inner.tracked();
        let mut budget = Budget::new(LOOKUP_CALLS);
        let query = clip(&format!("{} {}", a.artist_name, a.title), 100);
        let unsure = |why: String| Completion::Unsure {
            why,
            query: query.clone(),
        };
        if valid_mbid(a.mb_album.trim()) {
            let path = format!(
                "release/{}?inc=recordings+release-groups&fmt=json",
                a.mb_album.trim().to_ascii_lowercase()
            );
            let Some(release) = self
                .inner
                .discover
                .ask(&path, &mut budget)
                .await
                .and_then(|v| parse_release(&v, None))
            else {
                return Ok(unsure(
                    "MusicBrainz did not answer about the release id in your files".into(),
                ));
            };
            let found: Vec<Album> = client
                .get(&format!(
                    "/album/lookup?term={}",
                    encode(&format!("lidarr:{}", release.group))
                ))
                .await?;
            let Some(hit) = found
                .iter()
                .find(|x| x.foreign_album_id.eq_ignore_ascii_case(&release.group))
                .and_then(|x| album_hit(x, None, &tracked))
            else {
                return Ok(unsure("Lidarr does not know this release".into()));
            };
            return Ok(verdict(
                hit,
                MatchedBy::ReleaseId,
                rows(&release, a),
                a.tracks.len(),
            ));
        }
        if compact(&a.title).is_empty() || compact(&a.artist_name).is_empty() {
            return Ok(unsure("The album has no artist or title to look up".into()));
        }
        let items: Vec<SearchItem> = client
            .get(&format!("/search?term={}", encode(&query)))
            .await?;
        let mut groups: Vec<&Album> = Vec::new();
        for x in items.iter().filter_map(|i| i.album.as_ref()) {
            if same_names(a, x)
                && valid_mbid(&x.foreign_album_id)
                && !groups
                    .iter()
                    .any(|g| g.foreign_album_id.eq_ignore_ascii_case(&x.foreign_album_id))
            {
                groups.push(x);
            }
        }
        let group = match groups.as_slice() {
            [] => {
                return Ok(unsure(
                    "Lidarr found no release with this artist and title".into(),
                ));
            }
            [one] => *one,
            many => {
                return Ok(unsure(format!(
                    "{} releases have this artist and title",
                    many.len()
                )));
            }
        };
        let Some(hit) = album_hit(group, None, &tracked) else {
            return Ok(unsure("Lidarr does not know this release".into()));
        };
        let id = group.foreign_album_id.to_ascii_lowercase();
        let path = format!("release?release-group={id}&inc=recordings&fmt=json&limit={BROWSED}");
        let Some(v) = self.inner.discover.ask(&path, &mut budget).await else {
            return Ok(unsure("MusicBrainz did not answer".into()));
        };
        let releases: Vec<Release> = v["releases"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|r| parse_release(r, Some(&id)))
            .collect();
        let Some(release) = pick_release(&releases, a) else {
            return Ok(unsure(format!(
                "No release of \u{201c}{}\u{201d} holds every track you have",
                hit.title
            )));
        };
        Ok(verdict(
            hit,
            MatchedBy::Names,
            rows(release, a),
            a.tracks.len(),
        ))
    }
}

impl Inner {
    /// Remembers which library album a request completes.
    pub(super) fn remember_completes(&self, id: &str, album: u32) {
        let Some(c) = self
            .library
            .as_ref()
            .and_then(|l| completes(&l.raw_index(), album))
        else {
            return;
        };
        self.update_entry(id, |e| {
            if e.completes.is_none() && e.finished_ms.is_none() {
                e.completes = Some(c);
            }
        });
    }

    /// A request still to set aside the earlier copies of its tracks.
    pub(super) fn pending_aside(e: &Entry) -> bool {
        e.rescanned && e.completes.as_ref().is_some_and(|c| c.done.is_none())
    }

    /// Sets aside the earlier copies once the imported album is in the library, and stops
    /// Lidarr from monitoring an album it followed for Tonearm in the old copies' folder.
    pub(super) async fn set_aside_earlier(&self, client: &Client, e: &Entry) {
        let Some(c) = &e.completes else { return };
        let waited = now_ms().saturating_sub(e.finished_ms.unwrap_or(0));
        let note = match (&e.library_dir, &self.library, &self.duplicates) {
            (None, _, _) => {
                "Lidarr did not say where it put the album; your earlier tracks are kept".to_owned()
            }
            (_, None, _) | (_, _, None) => String::new(),
            (Some(dir), Some(lib), Some(dups)) => {
                match earlier_copies(&lib.raw_index(), dir, &c.files) {
                    None if waited < ARRIVAL_WAIT_MS => return,
                    None => "The album did not show in the library; your earlier tracks are kept"
                        .to_owned(),
                    Some(paths) if paths.is_empty() => String::new(),
                    Some(paths) => {
                        self.unmonitor_old(client, &e.id, &paths).await;
                        match dups.set_aside_replaced(paths).await {
                            Ok(done) if done.failed.is_empty() => format!(
                                "Set aside {} (Duplicates, Set aside)",
                                match done.done {
                                    1 => "1 earlier copy".to_owned(),
                                    n => format!("{n} earlier copies"),
                                }
                            ),
                            Ok(done) => format!(
                                "Could not set aside every earlier copy: {}",
                                done.failed.join("; ")
                            ),
                            Err(err) => format!("Your earlier tracks are kept: {}", err.0),
                        }
                    }
                }
            }
        };
        self.update_entry(&e.id, |x| {
            if let Some(c) = &mut x.completes {
                c.done = Some(clip(&note, 300));
            }
        });
        self.publish();
    }

    /// Albums Tonearm requested earlier whose folder holds `paths`: Lidarr stops monitoring
    /// them, so it does not download again what was just set aside.
    async fn unmonitor_old(&self, client: &Client, id: &str, paths: &[String]) {
        let dirs: HashSet<&str> = paths.iter().map(|p| album_dir(parent(p))).collect();
        let ids: Vec<i64> = lock(&self.store)
            .entries
            .iter()
            .filter(|x| x.id != id)
            .filter(|x| x.library_dir.as_deref().is_some_and(|d| dirs.contains(d)))
            .filter_map(|x| x.album_id)
            .collect();
        if ids.is_empty() {
            return;
        }
        let body = json!({ "albumIds": ids, "monitored": false });
        if let Err(err) = client.put("/album/monitor", &body).await {
            tracing::warn!(error = %err, "Lidarr: could not stop monitoring the replaced album");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::{DbSong, Index};

    const RG: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

    fn song(uri: &str, album: &str, title: &str, no: u16) -> DbSong {
        DbSong {
            uri: uri.into(),
            title: title.into(),
            artist: "The Band".into(),
            album_artist: "The Band".into(),
            album: album.into(),
            track: no,
            ..DbSong::default()
        }
    }

    fn release(official: bool, titles: &[&str]) -> Release {
        Release {
            group: RG.into(),
            official,
            tracks: titles
                .iter()
                .enumerate()
                .map(|(i, t)| MbTrack {
                    disc: 1,
                    no: u16::try_from(i + 1).unwrap(),
                    title: (*t).into(),
                    ms: 1000,
                    recording: format!("rec-{i}"),
                })
                .collect(),
        }
    }

    fn one_track_album() -> Index {
        Index::build(vec![song("Singles/Two.flac", "Record", "Two!", 2)], 1, 1)
    }

    #[test]
    fn a_release_is_read_with_its_discs_and_tracks() {
        let v: Value = serde_json::from_str(&format!(
            r#"{{"status":"Official","release-group":{{"id":"{RG}"}},"media":[
                {{"position":1,"tracks":[{{"position":1,"title":"One","length":180000,"recording":{{"id":"R1"}}}}]}},
                {{"position":2,"tracks":[{{"position":1,"recording":{{"title":"Two","length":90000}}}}]}}]}}"#
        ))
        .unwrap();
        let r = parse_release(&v, None).unwrap();
        assert!(r.official);
        assert_eq!(r.group, RG);
        assert_eq!(r.tracks.len(), 2);
        assert_eq!((r.tracks[0].disc, r.tracks[0].ms), (1, 180_000));
        assert_eq!(r.tracks[0].recording, "r1");
        assert_eq!((r.tracks[1].disc, r.tracks[1].title.as_str()), (2, "Two"));
        assert!(parse_release(&serde_json::json!({"media": []}), Some(RG)).is_none());
        assert!(parse_release(&v, Some("not-an-id")).is_none());
    }

    #[test]
    fn the_release_picked_holds_every_track_and_is_the_usual_edition() {
        let idx = one_track_album();
        let a = &idx.albums[0];
        let releases = vec![
            release(false, &["One", "Two"]),
            release(true, &["One", "Two", "Three"]),
            release(true, &["One", "Two", "Three", "Bonus"]),
            release(true, &["One", "Two", "Three"]),
            release(true, &["Other"]),
        ];
        let r = pick_release(&releases, a).unwrap();
        assert!(r.official);
        assert_eq!(r.tracks.len(), 3);
        assert!(pick_release(&releases[4..], a).is_none());
    }

    #[test]
    fn rows_mark_what_the_library_has() {
        let idx = one_track_album();
        let rows = rows(&release(true, &["One", "two", "Three"]), &idx.albums[0]);
        assert_eq!(
            rows.iter().map(|r| r.have).collect::<Vec<_>>(),
            [false, true, false]
        );
        let v = verdict(hit(), MatchedBy::Names, rows, idx.albums[0].tracks.len());
        assert!(matches!(v, Completion::Found { have: 1, .. }));
        let whole = rows_all_have();
        assert!(matches!(
            verdict(hit(), MatchedBy::Names, whole, 2),
            Completion::Whole { .. }
        ));
    }

    fn rows_all_have() -> Vec<ReleaseTrack> {
        vec![ReleaseTrack {
            disc: 1,
            no: 1,
            title: "One".into(),
            ms: 0,
            have: true,
        }]
    }

    fn hit() -> tonearm_proto::lidarr::AlbumHit {
        tonearm_proto::lidarr::AlbumHit {
            id: RG.into(),
            title: "Record".into(),
            artist: "The Band".into(),
            artist_id: RG.into(),
            year: None,
            kind: tonearm_proto::lidarr::ReleaseKind::Album,
            tracks: 3,
            presence: tonearm_proto::lidarr::Presence::New,
            cover: false,
        }
    }

    #[test]
    fn names_match_without_case_accents_or_punctuation() {
        let idx = one_track_album();
        let a = &idx.albums[0];
        let lidarr: Album = serde_json::from_value(serde_json::json!({
            "title": "RECORD!", "foreignAlbumId": RG,
            "artist": {"artistName": "the band", "foreignArtistId": RG}
        }))
        .unwrap();
        assert!(same_names(a, &lidarr));
        let other: Album = serde_json::from_value(serde_json::json!({
            "title": "Record (Deluxe)", "foreignAlbumId": RG,
            "artist": {"artistName": "The Band", "foreignArtistId": RG}
        }))
        .unwrap();
        assert!(!same_names(a, &other));
    }

    #[test]
    fn earlier_copies_wait_for_the_album_then_skip_its_own_folder() {
        let before = one_track_album();
        let files = vec!["Singles/Two.flac".to_owned(), "Gone.flac".to_owned()];
        assert_eq!(earlier_copies(&before, "The Band/Record", &files), None);
        let after = Index::build(
            vec![
                song("Singles/Two.flac", "Record", "Two!", 2),
                song("The Band/Record/01.flac", "Record", "One", 1),
                song("The Band/Record/02.flac", "Record", "Two", 2),
            ],
            2,
            2,
        );
        assert_eq!(
            earlier_copies(&after, "The Band/Record", &files),
            Some(vec!["Singles/Two.flac".to_owned()])
        );
        let inside = vec!["The Band/Record/02.flac".to_owned()];
        assert_eq!(
            earlier_copies(&after, "The Band/Record/", &inside),
            Some(vec![])
        );
        let unrelated = Index::build(
            vec![
                song("Singles/Two.flac", "Record", "Something else", 2),
                song("The Band/Record/01.flac", "Record", "One", 1),
            ],
            2,
            2,
        );
        assert_eq!(
            earlier_copies(&unrelated, "The Band/Record", &files),
            Some(vec![])
        );
    }

    #[test]
    fn a_request_remembers_the_files_of_the_album() {
        let idx = one_track_album();
        let c = completes(&idx, idx.albums[0].id).unwrap();
        assert_eq!(c.files, ["Singles/Two.flac"]);
        assert!(c.done.is_none());
        assert!(completes(&idx, 0).is_none());
    }
}
