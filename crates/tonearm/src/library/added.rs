use std::collections::{HashMap, HashSet};
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::model::{Album, DbSong, Index, Track, fnv};
use crate::mpd::protocol::parse_iso_secs;
use crate::ratings::store::TrackKey;

pub const FILE_NAME: &str = "library-added.json";
const SHRUNK_PERCENT: usize = 80;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
struct Known {
    at: u64,
    print: u32,
    ms: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Added {
    files: HashMap<String, Known>,
}

#[derive(Debug, Clone, Copy, Default)]
struct Stamp {
    added: Option<u64>,
    modified: Option<u64>,
}

pub struct Stamps(HashMap<String, Stamp>);

impl Stamps {
    pub fn of(songs: &[DbSong]) -> Self {
        let secs = |v: &str| parse_iso_secs(v).filter(|&s| s > 0);
        Self(
            songs
                .iter()
                .map(|s| {
                    let stamp = Stamp {
                        added: secs(&s.added),
                        modified: secs(&s.modified),
                    };
                    (s.uri.clone(), stamp)
                })
                .collect(),
        )
    }

    fn get(&self, uri: &str) -> Stamp {
        self.0.get(uri).copied().unwrap_or_default()
    }

    fn oldest(&self, al: &Album) -> u64 {
        al.tracks
            .iter()
            .map(|t| self.get(&t.uri))
            .flat_map(|s| [s.added, s.modified])
            .flatten()
            .min()
            .unwrap_or(0)
    }
}

fn print_of(al: &Album, t: &Track) -> u32 {
    fnv(&TrackKey::of(al, t).print())
}

fn sound(uri: &str, ms: u32) -> Option<(u32, String)> {
    let ext = uri.rsplit_once('.')?.1.to_ascii_lowercase();
    (ms > 0).then_some((ms, ext))
}

#[derive(Default)]
struct Gone {
    print: HashMap<u32, u64>,
    sound: HashMap<(u32, String), u64>,
}

impl Gone {
    fn of(files: &HashMap<String, Known>, here: &HashSet<&str>) -> Self {
        let mut gone = Self::default();
        let older = |slot: &mut u64, at: u64| *slot = at.min(*slot);
        for (uri, k) in files.iter().filter(|(uri, _)| !here.contains(uri.as_str())) {
            older(gone.print.entry(k.print).or_insert(k.at), k.at);
            if let Some(key) = sound(uri, k.ms) {
                older(gone.sound.entry(key).or_insert(k.at), k.at);
            }
        }
        gone
    }

    fn find(&self, uri: &str, print: u32, ms: u32) -> Option<u64> {
        self.print
            .get(&print)
            .or_else(|| self.sound.get(&sound(uri, ms)?))
            .copied()
    }
}

impl Added {
    pub fn date(&mut self, index: &mut Index, stamps: &Stamps, now: u64) {
        let first = self.files.is_empty();
        let here: HashSet<&str> = index
            .albums
            .iter()
            .flat_map(|al| al.tracks.iter().map(|t| t.uri.as_str()))
            .collect();
        let gone = Gone::of(&self.files, &here);
        let mut files = HashMap::with_capacity(here.len());
        let mut dates = Vec::with_capacity(index.albums.len());
        for al in &index.albums {
            let oldest = stamps.oldest(al);
            let mut newest = 0;
            for t in &al.tracks {
                let print = print_of(al, t);
                let at = if first {
                    oldest
                } else if let Some(k) = self.files.get(&t.uri) {
                    k.at
                } else {
                    gone.find(&t.uri, print, t.ms)
                        .or(stamps.get(&t.uri).added)
                        .unwrap_or(now)
                }
                .min(now);
                newest = newest.max(at);
                files.insert(
                    t.uri.clone(),
                    Known {
                        at,
                        print,
                        ms: t.ms,
                    },
                );
            }
            dates.push(newest);
        }
        if files.len() * 100 < self.files.len() * SHRUNK_PERCENT {
            for (uri, k) in std::mem::take(&mut self.files) {
                files.entry(uri).or_insert(k);
            }
        }
        self.files = files;
        for (al, at) in index.albums.iter_mut().zip(dates) {
            al.added = at;
        }
    }
}

pub fn date(dir: Option<&Path>, index: &mut Index, stamps: &Stamps, now: u64) {
    let file = dir.map(|d| d.join(FILE_NAME));
    let mut added: Added = file
        .as_deref()
        .map(crate::fsutil::load_json)
        .unwrap_or_default();
    let before = added.clone();
    added.date(index, stamps, now);
    if let Some(file) = file.filter(|_| added != before)
        && let Err(e) = crate::fsutil::save_json(&file, &added, 0o640)
    {
        tracing::warn!(error = %e, "cannot save when the music was added");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 86_400;
    const YEAR_2020: u64 = 1_577_836_800;
    const NOW: u64 = YEAR_2020 + 1000 * DAY;

    fn song(uri: &str, album: &str, title: &str, ms: u32) -> DbSong {
        DbSong {
            uri: uri.into(),
            artist: "Band".into(),
            album: album.into(),
            title: title.into(),
            duration_ms: ms,
            modified: "2020-01-01T00:00:00Z".into(),
            ..DbSong::default()
        }
    }

    fn old() -> Vec<DbSong> {
        (1..=5)
            .map(|n| song(&format!("Old/{n}.flac"), "Old", &format!("S{n}"), n * 1000))
            .collect()
    }

    fn scan(added: &mut Added, songs: Vec<DbSong>, now: u64) -> HashMap<String, u64> {
        let stamps = Stamps::of(&songs);
        let mut index = Index::build(songs, 1, 1);
        added.date(&mut index, &stamps, now);
        index
            .albums
            .iter()
            .map(|a| (a.title.clone(), a.added))
            .collect()
    }

    fn known() -> Added {
        let mut added = Added::default();
        assert_eq!(scan(&mut added, old(), NOW)["Old"], YEAR_2020);
        added
    }

    #[test]
    fn the_first_look_takes_the_oldest_date_an_album_shows() {
        let mut songs = old();
        songs[0].modified = "2022-01-01T00:00:00Z".into();
        songs[1].added = "2019-01-01T00:00:00Z".into();
        songs[2].added = "1970-01-01T00:00:00Z".into();
        let got = scan(&mut Added::default(), songs, NOW);
        assert_eq!(got["Old"], YEAR_2020 - 365 * DAY);
    }

    #[test]
    fn music_that_arrives_later_is_dated_when_it_is_seen() {
        let mut added = known();
        let mut songs = old();
        songs.push(song("New/1.flac", "New", "N", 9000));
        let mut dated = song("Dated/1.flac", "Dated", "D", 9500);
        dated.added = "2020-01-02T00:00:00Z".into();
        songs.push(dated);
        let got = scan(&mut added, songs.clone(), NOW);
        assert_eq!((got["Old"], got["New"]), (YEAR_2020, NOW));
        assert_eq!(got["Dated"], YEAR_2020 + DAY);
        let later = scan(&mut added, songs, NOW + 9 * DAY);
        assert_eq!(later["New"], NOW, "the date stays");
    }

    #[test]
    fn a_song_that_completes_an_album_brings_the_album_back_up() {
        let mut added = known();
        let mut songs = old();
        songs.push(song("Old/6.flac", "Old", "S6", 6000));
        assert_eq!(scan(&mut added, songs, NOW)["Old"], NOW);
    }

    #[test]
    fn new_tags_new_names_and_a_better_format_do_not_make_music_new() {
        let retagged = old().into_iter().map(|s| DbSong {
            album: "Renamed".into(),
            modified: "2022-06-01T00:00:00Z".into(),
            ..s
        });
        assert_eq!(
            scan(&mut known(), retagged.collect(), NOW)["Renamed"],
            YEAR_2020
        );

        let moved = old().into_iter().map(|s| DbSong {
            uri: format!("Band/{}", s.uri),
            added: "2022-06-01T00:00:00Z".into(),
            ..s
        });
        assert_eq!(scan(&mut known(), moved.collect(), NOW)["Old"], YEAR_2020);

        let both = old().into_iter().map(|s| DbSong {
            uri: format!("Band/{}", s.uri),
            album: "Renamed".into(),
            ..s
        });
        assert_eq!(
            scan(&mut known(), both.collect(), NOW)["Renamed"],
            YEAR_2020
        );

        let upgraded = old().into_iter().map(|s| DbSong {
            uri: s.uri.replace(".flac", ".mp3"),
            duration_ms: s.duration_ms + 26,
            ..s
        });
        assert_eq!(
            scan(&mut known(), upgraded.collect(), NOW)["Old"],
            YEAR_2020
        );
    }

    #[test]
    fn a_music_folder_that_goes_away_and_comes_back_keeps_its_dates() {
        let mut added = known();
        assert!(scan(&mut added, Vec::new(), NOW).is_empty());
        scan(&mut added, vec![song("New/1.flac", "New", "N", 9000)], NOW);
        assert_eq!(scan(&mut added, old(), NOW + DAY)["Old"], YEAR_2020);
    }

    #[test]
    fn music_deleted_and_added_again_later_is_new() {
        let mut added = Added::default();
        let mut songs = old();
        songs.push(song("Bad/1.flac", "Bad", "B", 9000));
        scan(&mut added, songs.clone(), NOW);
        scan(&mut added, old(), NOW);
        assert_eq!(scan(&mut added, songs, NOW + DAY)["Bad"], NOW + DAY);
    }
}
