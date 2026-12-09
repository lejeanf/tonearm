//! Finds each saved rating in the library, following renames and tag fixes. Pure.

use std::collections::HashMap;

use super::store::{AlbumKey, Data, TrackKey};
use crate::library::model::{Album, Index, Track};

/// Which entry of [`Data`] each rated track and album has.
#[derive(Debug, Clone, Default)]
pub struct Found {
    pub tracks: HashMap<String, usize>,
    pub albums: HashMap<u32, usize>,
}

type At<'a> = (&'a Album, &'a Track);

struct Lookup<'a> {
    mb: HashMap<String, Vec<At<'a>>>,
    print: HashMap<String, Vec<At<'a>>>,
    album_mb: HashMap<String, Vec<&'a Album>>,
    album_print: HashMap<String, Vec<&'a Album>>,
    album_dir: HashMap<&'a str, Vec<&'a Album>>,
}

impl<'a> Lookup<'a> {
    fn new(index: &'a Index) -> Self {
        let mut l = Self {
            mb: HashMap::new(),
            print: HashMap::new(),
            album_mb: HashMap::new(),
            album_print: HashMap::new(),
            album_dir: HashMap::new(),
        };
        for al in &index.albums {
            let key = AlbumKey::of(al);
            if !key.mb.is_empty() {
                l.album_mb.entry(key.mb.clone()).or_default().push(al);
            }
            l.album_print.entry(key.print()).or_default().push(al);
            l.album_dir.entry(al.dir.as_str()).or_default().push(al);
            for t in &al.tracks {
                let key = TrackKey::of(al, t);
                l.print.entry(key.print()).or_default().push((al, t));
                if !key.mb.is_empty() {
                    l.mb.entry(key.mb).or_default().push((al, t));
                }
            }
        }
        l
    }

    /// In this order: the same path with matching tags or id; the same recording id; the same
    /// tags; the path alone (its tags were rewritten).
    fn track(&self, index: &'a Index, key: &TrackKey) -> Option<At<'a>> {
        let print = key.print();
        let here = index.track(&key.uri);
        if let Some((al, t)) = here {
            let now = TrackKey::of(al, t);
            if now.print() == print || (!key.mb.is_empty() && now.mb == key.mb) {
                return here;
            }
        }
        if let Some(same) = self.mb.get(&key.mb).filter(|_| !key.mb.is_empty()) {
            return same
                .iter()
                .find(|(al, t)| TrackKey::of(al, t).print() == print)
                .or_else(|| same.first())
                .copied();
        }
        self.print
            .get(&print)
            .and_then(|v| v.first())
            .copied()
            .or(here)
    }

    /// The same release id, else the same artist and title, else the only album of its folder.
    fn album(&self, key: &AlbumKey) -> Option<&'a Album> {
        let pick = |v: &Vec<&'a Album>| {
            v.iter()
                .find(|a| a.dir == key.dir)
                .or_else(|| v.first())
                .copied()
        };
        if let Some(v) = self.album_mb.get(&key.mb).filter(|_| !key.mb.is_empty()) {
            return pick(v);
        }
        if let Some(v) = self.album_print.get(&key.print()) {
            return pick(v);
        }
        self.album_dir
            .get(key.dir.as_str())
            .filter(|v| v.len() == 1 && !key.dir.is_empty())
            .map(|v| v[0])
    }
}

/// Matches every entry and brings its key up to date with what it matched. Entries that match
/// nothing are left as they are: their music may come back. `true` when a key changed.
pub fn resolve(data: &mut Data, index: &Index) -> (Found, bool) {
    let lookup = Lookup::new(index);
    let mut found = Found::default();
    let mut changed = false;
    for (i, e) in data.tracks.iter_mut().enumerate() {
        let Some((al, t)) = lookup.track(index, &e.key) else {
            continue;
        };
        let key = TrackKey::of(al, t);
        if key != e.key {
            e.key = key;
            changed = true;
        }
        found.tracks.insert(t.uri.clone(), i);
    }
    for (i, e) in data.albums.iter_mut().enumerate() {
        let Some(al) = lookup.album(&e.key) else {
            continue;
        };
        let key = AlbumKey::of(al);
        if key != e.key {
            e.key = key;
            changed = true;
        }
        found.albums.insert(al.id, i);
    }
    (found, changed)
}

#[cfg(test)]
mod tests {
    use tonearm_proto::Rating;

    use super::super::store::Saved;
    use super::*;
    use crate::library::model::DbSong;

    fn song(uri: &str, artist: &str, album: &str, title: &str, mb: &str) -> DbSong {
        DbSong {
            uri: uri.into(),
            artist: artist.into(),
            album: album.into(),
            title: title.into(),
            mb_track: mb.into(),
            ..DbSong::default()
        }
    }

    fn rated(index: &Index, uri: &str) -> Data {
        let (al, t) = index.track(uri).unwrap();
        Data {
            tracks: vec![Saved {
                rating: Rating::Like,
                at_ms: 1,
                key: TrackKey::of(al, t),
            }],
            albums: vec![Saved {
                rating: Rating::Dislike,
                at_ms: 1,
                key: AlbumKey::of(al),
            }],
        }
    }

    fn one(s: DbSong) -> Index {
        Index::build(vec![s], 1, 1)
    }

    #[test]
    fn a_rating_follows_a_rename_a_tag_fix_and_both_with_an_id() {
        let before = one(song("a/x.flac", "A", "B", "Song", "ID-1"));
        let moves = [
            one(song("A/2001 - B/01 - Song.flac", "A", "B", "Song", "ID-1")),
            one(song("a/x.flac", "A!", "B!", "Song (fixed)", "ID-1")),
            one(song("new/place.flac", "A!", "B!", "Song (fixed)", "id-1")),
        ];
        for after in moves {
            let mut data = rated(&before, "a/x.flac");
            let (found, changed) = resolve(&mut data, &after);
            let uri = after.albums[0].tracks[0].uri.clone();
            assert_eq!(found.tracks.get(&uri), Some(&0), "{uri}");
            assert!(changed);
            assert_eq!(data.tracks[0].key.uri, uri);
        }
    }

    #[test]
    fn without_an_id_tags_or_the_path_are_enough() {
        let before = one(song("a/x.flac", "A", "B", "Song", ""));
        for after in [
            one(song("moved/x.flac", "A", "B", "Song", "")),
            one(song("a/x.flac", "A", "B", "Better title", "")),
        ] {
            let mut data = rated(&before, "a/x.flac");
            let (found, _) = resolve(&mut data, &after);
            assert_eq!(found.tracks.len(), 1);
            assert_eq!(found.albums.len(), 1);
        }
    }

    #[test]
    fn a_path_taken_over_by_another_song_does_not_take_its_rating() {
        let before = one(song("a/1.flac", "A", "B", "One", ""));
        let after = Index::build(
            vec![
                song("a/1.flac", "A", "B", "Two", ""),
                song("a/2.flac", "A", "B", "One", ""),
            ],
            2,
            2,
        );
        let mut data = rated(&before, "a/1.flac");
        let (found, _) = resolve(&mut data, &after);
        assert_eq!(found.tracks.get("a/2.flac"), Some(&0));
        assert!(!found.tracks.contains_key("a/1.flac"));
    }

    #[test]
    fn music_that_is_gone_keeps_its_rating() {
        let before = one(song("a/x.flac", "A", "B", "Song", ""));
        let mut data = rated(&before, "a/x.flac");
        let kept = data.clone();
        let (found, changed) = resolve(&mut data, &one(song("z/z.flac", "Z", "Z", "Z", "")));
        assert!(found.tracks.is_empty() && found.albums.is_empty() && !changed);
        assert_eq!(data, kept);
        assert_eq!(resolve(&mut data, &before).0.tracks.len(), 1);
    }
}
