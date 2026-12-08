//! Tier 1: duplicates from tags and paths alone, over the in-memory index.
//!
//! Three signals each propose clusters of tracks:
//! - the same MusicBrainz recording id (high);
//! - the same last three path parts (artist, album, file) under another folder, with
//!   durations within the tolerance (high);
//! - the same normalised artist and title with durations within the tolerance: high when the
//!   album matches too, medium when it does not, and low when the version marks differ
//!   (live against studio, one remix against another) but the durations still agree.
//!
//! Clusters that share a track are one group. Its confidence is that of the weakest cluster
//! that is not wholly inside a stronger one.

use std::collections::{BTreeSet, HashMap};

use tonearm_proto::duplicates::Confidence;
use tonearm_proto::library::fold;

use super::norm;
use crate::library::model::{Album, Index, Track, VARIOUS};

/// Durations this close (milliseconds) are the same length.
pub const DURATION_TOLERANCE_MS: u32 = 2000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawGroup {
    /// Sorted.
    pub paths: Vec<String>,
    pub confidence: Confidence,
    pub reasons: Vec<String>,
}

struct Item<'a> {
    album: &'a Album,
    track: &'a Track,
    artist: String,
    title: norm::NormTitle,
}

struct Cluster {
    members: Vec<usize>,
    confidence: Confidence,
    reason: String,
}

/// The artist a track is filed under: its own, else the album's unless that is a
/// compilation or unknown.
pub fn effective_artist(album: &Album, track: &Track) -> String {
    if !track.artist.trim().is_empty() {
        return track.artist.trim().to_owned();
    }
    let a = album.artist_name.trim();
    if album.compilation || a == VARIOUS || a == crate::library::model::UNKNOWN_ARTIST {
        String::new()
    } else {
        a.to_owned()
    }
}

/// Groups of `members` (indexes into `ms`) whose durations lie within the tolerance of the
/// shortest in the group; groups of one are dropped.
fn by_duration(members: &[usize], ms: impl Fn(usize) -> u32) -> Vec<Vec<usize>> {
    let mut sorted: Vec<usize> = members.to_vec();
    sorted.sort_by_key(|&i| (ms(i), i));
    let mut out: Vec<Vec<usize>> = Vec::new();
    let mut cur: Vec<usize> = Vec::new();
    let mut start = 0u32;
    for i in sorted {
        if cur.is_empty() || ms(i) - start > DURATION_TOLERANCE_MS {
            if cur.len() > 1 {
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
            start = ms(i);
        }
        cur.push(i);
    }
    if cur.len() > 1 {
        out.push(cur);
    }
    out
}

fn path_tail(uri: &str) -> Option<String> {
    let parts: Vec<&str> = uri.split('/').filter(|p| !p.is_empty()).collect();
    (parts.len() >= 3).then(|| fold(&parts[parts.len() - 3..].join("/")))
}

fn version_label(v: &BTreeSet<String>) -> String {
    if v.is_empty() {
        return "studio".to_owned();
    }
    v.iter()
        .map(|s| s.strip_prefix("remix:").unwrap_or(s))
        .collect::<Vec<_>>()
        .join(" + ")
}

/// Every group of two or more tracks that look like one recording, in no particular order.
pub fn detect(index: &Index) -> Vec<RawGroup> {
    let mut items: Vec<Item> = Vec::new();
    for album in &index.albums {
        for track in &album.tracks {
            items.push(Item {
                album,
                track,
                artist: norm::artist(&effective_artist(album, track)),
                title: norm::title(&track.title),
            });
        }
    }
    let ms = |i: usize| items[i].track.ms;
    let mut clusters: Vec<Cluster> = Vec::new();

    // The same recording id.
    let mut by_mb: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        let id = it.track.mb_track.trim().to_ascii_lowercase();
        if !id.is_empty() {
            by_mb.entry(id).or_default().push(i);
        }
    }
    for members in by_mb.into_values().filter(|m| m.len() > 1) {
        clusters.push(Cluster {
            members,
            confidence: Confidence::High,
            reason: "same MusicBrainz recording ID".to_owned(),
        });
    }

    // The same artist, album and file name in another folder.
    let mut by_tail: HashMap<String, Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if it.track.ms > 0
            && let Some(t) = path_tail(&it.track.uri)
        {
            by_tail.entry(t).or_default().push(i);
        }
    }
    for members in by_tail.into_values().filter(|m| m.len() > 1) {
        for m in by_duration(&members, ms) {
            clusters.push(Cluster {
                members: m,
                confidence: Confidence::High,
                reason: "same artist, album and file name in another folder".to_owned(),
            });
        }
    }

    // The same artist and title.
    let mut by_name: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, it) in items.iter().enumerate() {
        if it.track.ms == 0
            || it.artist.is_empty()
            || matches!(
                it.artist.as_str(),
                "unknown" | "unknown artist" | "various artists"
            )
            || norm::is_generic(&it.title.core)
        {
            continue;
        }
        by_name
            .entry((it.artist.as_str(), it.title.core.as_str()))
            .or_default()
            .push(i);
    }
    for members in by_name.into_values().filter(|m| m.len() > 1) {
        let mut versions: Vec<&BTreeSet<String>> =
            members.iter().map(|&i| &items[i].title.versions).collect();
        versions.sort();
        versions.dedup();
        for same in versions.iter().map(|v| {
            members
                .iter()
                .copied()
                .filter(|&i| &items[i].title.versions == *v)
                .collect::<Vec<usize>>()
        }) {
            for m in by_duration(&same, ms) {
                let album0 = fold(m.first().map_or("", |&i| items[i].album.title.trim()));
                let same_album = !album0.is_empty()
                    && m.iter()
                        .all(|&i| fold(items[i].album.title.trim()) == album0);
                let (confidence, reason) = if same_album {
                    (Confidence::High, "same title, artist, album and duration")
                } else {
                    (Confidence::Medium, "same title, artist and duration")
                };
                clusters.push(Cluster {
                    members: m,
                    confidence,
                    reason: reason.to_owned(),
                });
            }
        }
        if versions.len() > 1 {
            for m in by_duration(&members, ms) {
                let marks: BTreeSet<&BTreeSet<String>> =
                    m.iter().map(|&i| &items[i].title.versions).collect();
                if marks.len() > 1 {
                    let labels: BTreeSet<String> = marks.iter().map(|v| version_label(v)).collect();
                    clusters.push(Cluster {
                        members: m,
                        confidence: Confidence::Low,
                        reason: format!(
                            "same title and duration, but the versions differ ({})",
                            labels.into_iter().collect::<Vec<_>>().join(" / ")
                        ),
                    });
                }
            }
        }
    }

    merge(&items, clusters)
}

fn find(parent: &mut [usize], mut x: usize) -> usize {
    while parent[x] != x {
        parent[x] = parent[parent[x]];
        x = parent[x];
    }
    x
}

/// Joins clusters that share a track into groups.
fn merge(items: &[Item], mut clusters: Vec<Cluster>) -> Vec<RawGroup> {
    clusters.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then(b.members.len().cmp(&a.members.len()))
    });
    let mut parent: Vec<usize> = (0..items.len()).collect();
    // Clusters that stand on their own (not wholly inside a stronger one).
    let mut kept: Vec<usize> = Vec::new();
    let mut kept_of: HashMap<usize, Vec<usize>> = HashMap::new();
    for (ci, c) in clusters.iter().enumerate() {
        let inside = c.members.first().is_some_and(|m| {
            kept_of.get(m).is_some_and(|ks| {
                ks.iter()
                    .any(|&k| c.members.iter().all(|x| clusters[k].members.contains(x)))
            })
        });
        if !inside {
            kept.push(ci);
            for &m in &c.members {
                kept_of.entry(m).or_default().push(ci);
            }
        }
        let first = c.members[0];
        for &m in &c.members[1..] {
            let (a, b) = (find(&mut parent, first), find(&mut parent, m));
            if a != b {
                parent[b] = a;
            }
        }
    }
    let mut groups: HashMap<usize, (Vec<usize>, Confidence, Vec<String>)> = HashMap::new();
    for (ci, c) in clusters.iter().enumerate() {
        let root = find(&mut parent, c.members[0]);
        let g = groups
            .entry(root)
            .or_insert_with(|| (Vec::new(), Confidence::High, Vec::new()));
        g.0.extend(&c.members);
        if kept.contains(&ci) {
            g.1 = g.1.min(c.confidence);
        }
        if !g.2.contains(&c.reason) {
            g.2.push(c.reason.clone());
        }
    }
    groups
        .into_values()
        .map(|(mut members, confidence, reasons)| {
            members.sort_unstable();
            members.dedup();
            let mut paths: Vec<String> = members
                .into_iter()
                .map(|i| items[i].track.uri.clone())
                .collect();
            paths.sort();
            RawGroup {
                paths,
                confidence,
                reasons,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::DbSong;

    fn song(uri: &str, artist: &str, title: &str, album: &str, secs: u32) -> DbSong {
        DbSong {
            uri: uri.into(),
            artist: artist.into(),
            title: title.into(),
            album: album.into(),
            duration_ms: secs * 1000,
            ..DbSong::default()
        }
    }

    fn groups(songs: Vec<DbSong>) -> Vec<RawGroup> {
        let mut g = detect(&Index::build(songs, 1, 1));
        g.sort_by(|a, b| a.paths.cmp(&b.paths));
        g
    }

    #[test]
    fn a_remaster_with_a_feat_mark_groups_with_the_original() {
        let g = groups(vec![
            song("A/One/01 Heroes.flac", "Bowie", "Heroes", "One", 370),
            song(
                "B/Best of/05 Heroes.mp3",
                "BOWIE",
                "Heroes (Remastered 2017) [feat. Eno]",
                "Best of",
                371,
            ),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].paths.len(), 2);
        assert_eq!(g[0].confidence, Confidence::Medium);
        assert!(g[0].reasons[0].contains("same title, artist and duration"));
    }

    #[test]
    fn the_same_album_makes_it_high() {
        let g = groups(vec![
            song("lib/A/One/01.flac", "A", "Song", "One", 200),
            song("dl/A/One/01 Song.mp3", "A", "Song", "One", 200),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].confidence, Confidence::High);
        assert!(g[0].reasons[0].contains("album"));
    }

    #[test]
    fn live_and_studio_stay_apart_unless_the_durations_match() {
        let far = groups(vec![
            song("A/S/01.flac", "A", "Song", "S", 200),
            song("A/L/01.flac", "A", "Song (Live)", "L", 260),
        ]);
        assert!(far.is_empty());
        let near = groups(vec![
            song("A/S/01.flac", "A", "Song", "S", 200),
            song("A/L/01.flac", "A", "Song - Live at X", "L", 201),
        ]);
        assert_eq!(near.len(), 1);
        assert_eq!(near[0].confidence, Confidence::Low);
        assert!(
            near[0].reasons[0].contains("live / studio"),
            "{:?}",
            near[0].reasons
        );
    }

    #[test]
    fn two_live_recordings_with_the_same_length_are_one_version() {
        let g = groups(vec![
            song("A/L1/01.flac", "A", "Song (Live)", "L1", 250),
            song("B/L2/01.flac", "A", "Song [Live]", "L2", 250),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].confidence, Confidence::Medium);
    }

    #[test]
    fn different_remixes_are_not_each_others_duplicates_by_name() {
        let g = groups(vec![
            song("A/x/01.flac", "A", "Song (Foo Remix)", "x", 300),
            song("A/y/01.flac", "A", "Song (Bar Remix)", "y", 300),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].confidence, Confidence::Low, "only the length agrees");
    }

    #[test]
    fn durations_further_apart_than_two_seconds_are_not_duplicates() {
        let g = groups(vec![
            song("A/1/01.flac", "A", "Song", "1", 200),
            song("A/2/01.flac", "A", "Song", "2", 203),
        ]);
        assert!(g.is_empty());
        let near = groups(vec![
            song("A/1/01.flac", "A", "Song", "1", 200),
            song("A/2/01.flac", "A", "Song", "2", 202),
        ]);
        assert_eq!(near.len(), 1);
    }

    #[test]
    fn the_same_title_by_different_artists_is_not_a_duplicate() {
        let g = groups(vec![
            song("A/1/01.flac", "Alice", "Intro Song", "1", 200),
            song("B/2/01.flac", "Bob", "Intro Song", "2", 200),
        ]);
        assert!(g.is_empty());
    }

    #[test]
    fn three_copies_form_one_group() {
        let g = groups(vec![
            song("A/One/01.flac", "A", "Song", "One", 200),
            song("A/One/01.mp3", "A", "Song", "One", 200),
            song("Incoming/A/One/01.ogg", "A", "Song", "One", 201),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].paths.len(), 3);
        assert_eq!(g[0].confidence, Confidence::High);
    }

    #[test]
    fn a_recording_id_groups_tracks_with_different_titles() {
        let mut a = song("A/1/01.flac", "A", "Song", "1", 200);
        let mut b = song("B/2/09.flac", "A", "Sång", "2", 230);
        a.mb_track = "11111111-2222-3333-4444-555555555555".into();
        b.mb_track = "11111111-2222-3333-4444-555555555555".to_uppercase();
        let g = groups(vec![a, b]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].confidence, Confidence::High);
        assert!(
            g[0].reasons
                .contains(&"same MusicBrainz recording ID".to_owned())
        );
    }

    #[test]
    fn the_same_path_tail_under_another_folder_is_high() {
        let g = groups(vec![
            song("Artist/Album/01 - X.flac", "", "", "", 200),
            song("Incoming/Artist/Album/01 - X.flac", "", "", "", 200),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].confidence, Confidence::High);
        assert!(g[0].reasons[0].contains("another folder"));
    }

    #[test]
    fn untitled_and_unknown_tracks_are_never_matched_by_name() {
        let g = groups(vec![
            song("A/1/01.flac", "A", "Track 01", "1", 200),
            song("A/2/01.flac", "A", "Track 01", "2", 200),
            song("B/1/02.flac", "", "Real Song", "3", 200),
            song("B/2/02.flac", "", "Real Song", "4", 200),
        ]);
        assert!(g.is_empty(), "{g:?}");
    }

    #[test]
    fn a_weak_link_lowers_the_whole_group() {
        // a and b are the same album and length (high); c is the live one (low).
        let g = groups(vec![
            song("lib/A/S/01.flac", "A", "Song", "S", 200),
            song("dl/A/S/01.mp3", "A", "Song", "S", 200),
            song("A/L/01.flac", "A", "Song (Live)", "L", 201),
        ]);
        assert_eq!(g.len(), 1);
        assert_eq!(g[0].paths.len(), 3);
        assert_eq!(g[0].confidence, Confidence::Low);
        assert!(g[0].reasons.len() >= 2);
    }

    #[test]
    fn duration_clusters_do_not_chain_beyond_the_tolerance() {
        let ms = [0u32, 1500, 3000, 4500];
        let c = by_duration(&[0, 1, 2, 3], |i| ms[i]);
        assert_eq!(c, vec![vec![0, 1], vec![2, 3]]);
    }
}
