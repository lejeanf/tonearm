//! "Find the rest of an album": one lookup, when the user asks, of the release a library album
//! comes from; and, once the requested album is imported, the lesser of each pair of copies of its
//! tracks set aside. See docs/ARCHITECTURE.md, "Find the rest of an album".

use std::collections::{HashMap, HashSet};

use serde_json::Value;
use tonearm_proto::lidarr::{Completion, MatchedBy, ReleaseTrack, valid_mbid};

use super::client::Client;
use super::mb::{Budget, compact};
use super::model::{Album, SearchItem};
use super::store::{Completes, Entry};
use super::{Inner, Lidarr, LidarrError, album_hit, clip, lock, now_ms};
use crate::duplicates::rank;
use crate::library::model::{Album as LibAlbum, Index, album_dir, parent};
use crate::net::fetch::encode;

/// MusicBrainz calls one lookup may make.
const LOOKUP_CALLS: usize = 2;
/// Releases of a release group read at most.
const BROWSED: usize = 25;
/// How long after the import the new album may take to show in the library.
pub(super) const ARRIVAL_WAIT: std::time::Duration = std::time::Duration::from_secs(10 * 60);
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

/// What to do with the earlier copies once the album is in the library.
#[derive(Debug, Default, PartialEq, Eq)]
pub(super) struct Earlier {
    /// To set aside: each earlier copy the new one is as good as, and each new copy an earlier
    /// one is better than.
    pub aside: Vec<String>,
    /// The titles whose earlier copy is kept over the new one.
    pub kept: Vec<String>,
}

/// What [`rank::choose`] compares: quality only, and on a tie the new copy wins.
fn facts(t: &crate::library::model::Track, bytes: u64, new: bool) -> rank::Facts {
    let (rate, bits) = rank::rate_bits(&t.fmt);
    let kbps = if t.ms > 0 {
        u32::try_from(bytes.saturating_mul(8) / u64::from(t.ms)).unwrap_or(u32::MAX)
    } else {
        0
    };
    rank::Facts {
        path: t.uri.clone(),
        lossless: rank::is_lossless(&rank::extension(&t.uri), bits),
        rate,
        bits,
        kbps,
        album_complete: new,
        album_tracks: 0,
        primary: true,
    }
}

/// Once the album in `new_dir` is in the index: for each of `files` outside that folder with the
/// title of one of its tracks, the better of the two copies stays (lossless, then sample rate,
/// bit depth and bit rate) and the other is set aside. `bytes` gives a file's size.
/// `None` while the album has not shown up yet.
pub(super) fn earlier_copies(
    index: &Index,
    new_dir: &str,
    files: &[String],
    bytes: impl Fn(&str) -> u64,
) -> Option<Earlier> {
    let prefix = format!("{}/", new_dir.trim_end_matches('/'));
    let mut arrived: HashMap<String, &crate::library::model::Track> = HashMap::new();
    for t in index
        .albums
        .iter()
        .flat_map(|a| a.tracks.iter())
        .filter(|t| t.uri.starts_with(&prefix))
    {
        let title = compact(&t.title);
        if !title.is_empty() {
            arrived.entry(title).or_insert(t);
        }
    }
    if arrived.is_empty() {
        return None;
    }
    let mut out = Earlier::default();
    for (_, old) in files
        .iter()
        .filter(|f| !f.starts_with(&prefix))
        .filter_map(|f| index.track(f))
    {
        let Some(new) = arrived.get(&compact(&old.title)) else {
            continue;
        };
        let pair = [
            facts(old, bytes(&old.uri), false),
            facts(new, bytes(&new.uri), true),
        ];
        let (loser, kept) = if rank::choose(&pair).0 == 0 {
            (new.uri.clone(), Some(old.title.clone()))
        } else {
            (old.uri.clone(), None)
        };
        if !out.aside.contains(&loser) {
            out.aside.push(loser);
        }
        out.kept.extend(kept);
    }
    Some(out)
}

/// The words for the request once done: what was set aside, which earlier copies were kept,
/// and that Lidarr no longer monitors the album then.
pub(super) fn aside_note(moved: u32, kept: &[String]) -> String {
    let mut parts = Vec::new();
    match moved {
        0 => {}
        1 => parts.push("Set aside 1 copy (Duplicates, Set aside)".to_owned()),
        n => parts.push(format!("Set aside {n} copies (Duplicates, Set aside)")),
    }
    match kept {
        [] => {}
        [one] => parts.push(format!("kept your better copy of \u{201c}{one}\u{201d}")),
        many => parts.push(format!("kept your better copies of {} tracks", many.len())),
    }
    if !kept.is_empty() {
        parts.push("Lidarr no longer monitors this album".to_owned());
    }
    let mut note = parts.join("; ");
    if let Some(first) = note.get(..1) {
        note = first.to_uppercase() + &note[1..];
    }
    note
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
        let query = clip(&format!("{} {}", a.artist_name, a.title), 100);
        if valid_mbid(a.mb_album.trim()) {
            self.by_release_id(&client, a, query).await
        } else {
            self.by_names(&client, a, query).await
        }
    }

    /// The release named by the MusicBrainz release id in the files.
    async fn by_release_id(
        &self,
        client: &Client,
        a: &LibAlbum,
        query: String,
    ) -> Result<Completion, LidarrError> {
        let unsure = |why: &str| Completion::Unsure {
            why: why.into(),
            query: query.clone(),
        };
        let mut budget = Budget::new(LOOKUP_CALLS);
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
                "MusicBrainz did not answer about the release id in your files",
            ));
        };
        let found: Vec<Album> = client
            .get(&format!(
                "/album/lookup?term={}",
                encode(&format!("lidarr:{}", release.group))
            ))
            .await?;
        let tracked = self.inner.tracked();
        let Some(hit) = found
            .iter()
            .find(|x| x.foreign_album_id.eq_ignore_ascii_case(&release.group))
            .and_then(|x| album_hit(x, None, &tracked))
        else {
            return Ok(unsure("Lidarr does not know this release"));
        };
        Ok(verdict(
            hit,
            MatchedBy::ReleaseId,
            rows(&release, a),
            a.tracks.len(),
        ))
    }

    /// The one release group with the album's artist and title, and its edition that holds
    /// every track title of the album.
    async fn by_names(
        &self,
        client: &Client,
        a: &LibAlbum,
        query: String,
    ) -> Result<Completion, LidarrError> {
        let unsure = |why: String| Completion::Unsure {
            why,
            query: query.clone(),
        };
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
        let tracked = self.inner.tracked();
        let Some(hit) = album_hit(group, None, &tracked) else {
            return Ok(unsure("Lidarr does not know this release".into()));
        };
        let id = group.foreign_album_id.to_ascii_lowercase();
        let path = format!("release?release-group={id}&inc=recordings&fmt=json&limit={BROWSED}");
        let mut budget = Budget::new(LOOKUP_CALLS);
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
                let (index, dir, files, root) = (
                    lib.raw_index(),
                    dir.clone(),
                    c.files.clone(),
                    self.music_root.clone(),
                );
                let found = tokio::task::spawn_blocking(move || {
                    let size = |uri: &str| std::fs::metadata(root.join(uri)).map_or(0, |m| m.len());
                    earlier_copies(&index, &dir, &files, size)
                })
                .await
                .ok()
                .flatten();
                match found {
                    None if waited < self.arrival_wait_ms => return,
                    None => "The album did not show in the library; your earlier tracks are kept"
                        .to_owned(),
                    Some(found) if found.aside.is_empty() => String::new(),
                    Some(found) => {
                        self.unmonitor_old(client, &e.id, &found.aside).await;
                        if !found.kept.is_empty()
                            && let Some(album) = e.album_id
                            && let Err(err) = self.monitor(client, &[album], false).await
                        {
                            tracing::warn!(error = %err, "Lidarr: could not stop monitoring the album");
                        }
                        match dups.set_aside_replaced(found.aside).await {
                            Ok(done) if done.failed.is_empty() => {
                                aside_note(done.done, &found.kept)
                            }
                            Ok(done) => format!(
                                "Could not set aside every copy: {}",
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
        if let Err(err) = self.monitor(client, &ids, false).await {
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

    fn aside(paths: &[&str]) -> Option<Earlier> {
        Some(Earlier {
            aside: paths.iter().map(|p| (*p).to_owned()).collect(),
            kept: Vec::new(),
        })
    }

    #[test]
    fn earlier_copies_wait_for_the_album_then_skip_its_own_folder() {
        let before = one_track_album();
        let files = vec!["Singles/Two.flac".to_owned(), "Gone.flac".to_owned()];
        assert_eq!(
            earlier_copies(&before, "The Band/Record", &files, no_size),
            None
        );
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
            earlier_copies(&after, "The Band/Record", &files, no_size),
            aside(&["Singles/Two.flac"])
        );
        let inside = vec!["The Band/Record/02.flac".to_owned()];
        assert_eq!(
            earlier_copies(&after, "The Band/Record/", &inside, no_size),
            aside(&[])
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
            earlier_copies(&unrelated, "The Band/Record", &files, no_size),
            aside(&[])
        );
    }

    fn no_size(_: &str) -> u64 {
        0
    }

    #[test]
    fn the_better_copy_stays_whichever_came_first() {
        let files = vec!["Singles/Two.flac".to_owned(), "Singles/One.mp3".to_owned()];
        let lossy = Index::build(
            vec![
                song("Singles/Two.flac", "Record", "Two", 2),
                song("Singles/One.mp3", "Record", "One", 1),
                song("The Band/Record/01.mp3", "Record", "One", 1),
                song("The Band/Record/02.mp3", "Record", "Two", 2),
            ],
            2,
            2,
        );
        assert_eq!(
            earlier_copies(&lossy, "The Band/Record", &files, no_size),
            Some(Earlier {
                aside: vec![
                    "The Band/Record/02.mp3".to_owned(),
                    "Singles/One.mp3".to_owned()
                ],
                kept: vec!["Two".to_owned()],
            }),
            "an earlier FLAC stays over a new MP3; an MP3 against an MP3 of the same rate goes"
        );
        let files = vec!["Singles/Two.mp3".to_owned()];
        let lossless = Index::build(
            vec![
                song("Singles/Two.mp3", "Record", "Two", 2),
                song("The Band/Record/02.flac", "Record", "Two", 2),
            ],
            2,
            2,
        );
        assert_eq!(
            earlier_copies(&lossless, "The Band/Record", &files, no_size),
            aside(&["Singles/Two.mp3"]),
            "a new FLAC stays over an earlier MP3"
        );
        let mut low = song("Singles/Two.mp3", "Record", "Two", 2);
        low.duration_ms = 100_000;
        let mut high = song("The Band/Record/02.mp3", "Record", "Two", 2);
        high.duration_ms = 100_000;
        let rates = Index::build(vec![low, high], 2, 2);
        let size = |uri: &str| {
            if uri.starts_with("Singles") {
                4_000_000
            } else {
                1_600_000
            }
        };
        assert_eq!(
            earlier_copies(&rates, "The Band/Record", &files, size),
            Some(Earlier {
                aside: vec!["The Band/Record/02.mp3".to_owned()],
                kept: vec!["Two".to_owned()],
            }),
            "an earlier 320 kbit/s copy stays over a new 128 kbit/s one"
        );
    }

    #[test]
    fn the_note_says_what_was_set_aside_and_kept() {
        assert_eq!(aside_note(0, &[]), "");
        assert_eq!(
            aside_note(1, &[]),
            "Set aside 1 copy (Duplicates, Set aside)"
        );
        assert_eq!(
            aside_note(2, &["Two".to_owned()]),
            "Set aside 2 copies (Duplicates, Set aside); kept your better copy of \u{201c}Two\u{201d}; Lidarr no longer monitors this album"
        );
        assert_eq!(
            aside_note(2, &["A".to_owned(), "B".to_owned()]),
            "Set aside 2 copies (Duplicates, Set aside); kept your better copies of 2 tracks; Lidarr no longer monitors this album"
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
