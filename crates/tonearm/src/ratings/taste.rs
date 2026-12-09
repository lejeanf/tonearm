//! What the ratings mean for shuffle and suggestions. Pure. The weights are described in
//! docs/ARCHITECTURE.md, "Ratings".

use std::collections::{HashMap, HashSet};

use tonearm_proto::Rating;
use tonearm_proto::library::fold;

use super::resolve::Found;
use super::store::Data;
use crate::library::model::{Index, VARIOUS};

const LIKED: f64 = 3.0;
const LIKED_ARTIST: f64 = 1.5;
const LIKED_GENRE: f64 = 1.2;

/// Artist and album names are [`fold`]ed.
#[derive(Debug, Clone, Default)]
pub struct Taste {
    /// The effective rating of each rated track: its own, else its album's.
    tracks: HashMap<String, Rating>,
    /// Liked tracks and albums per artist.
    liked_artists: HashMap<String, u32>,
    /// Artists with a disliked album, no like, and no other album in the library.
    disliked_artists: HashSet<String>,
    disliked_albums: HashSet<(String, String)>,
    /// Unrated tracks of a liked artist or genre, and the weight they get.
    boosted: HashMap<String, f64>,
}

impl Taste {
    pub fn new(data: &Data, found: &Found, index: &Index) -> Self {
        let mut me = Self::default();
        let mut genres: HashSet<String> = HashSet::new();
        let like = |map: &mut HashMap<String, u32>, name: &str| {
            let name = fold(name);
            if !name.is_empty() && name != fold(VARIOUS) {
                *map.entry(name).or_default() += 1;
            }
        };
        for (uri, &i) in &found.tracks {
            let Some((al, _)) = index.track(uri) else {
                continue;
            };
            if data.tracks[i].rating == Rating::Like {
                like(&mut me.liked_artists, &data.tracks[i].key.artist);
                if !al.genre.is_empty() {
                    genres.insert(fold(&al.genre));
                }
            }
        }
        for (id, &i) in &found.albums {
            let Some(al) = index.album(*id) else { continue };
            if data.albums[i].rating == Rating::Like {
                like(&mut me.liked_artists, &al.artist_name);
                if !al.genre.is_empty() {
                    genres.insert(fold(&al.genre));
                }
            }
        }
        // Albums no longer on disk still count: a removed album stays unwanted.
        for a in data.albums.iter().filter(|a| a.rating == Rating::Dislike) {
            let artist = fold(&a.key.artist);
            me.disliked_albums
                .insert((artist.clone(), fold(&a.key.title)));
            if artist != fold(VARIOUS) && !me.liked_artists.contains_key(&artist) {
                me.disliked_artists.insert(artist);
            }
        }
        for al in &index.albums {
            let artist = fold(&al.artist_name);
            let album = found.albums.get(&al.id).map(|&i| data.albums[i].rating);
            if album != Some(Rating::Dislike) {
                me.disliked_artists.remove(&artist);
            }
            let genre = fold(&al.genre);
            for t in &al.tracks {
                let own = found.tracks.get(&t.uri).map(|&i| data.tracks[i].rating);
                if let Some(r) = own.or(album) {
                    me.tracks.insert(t.uri.clone(), r);
                } else if me.liked_artists.contains_key(&artist)
                    || me.liked_artists.contains_key(&fold(&t.artist))
                {
                    me.boosted.insert(t.uri.clone(), LIKED_ARTIST);
                } else if !genre.is_empty() && genres.contains(&genre) {
                    me.boosted.insert(t.uri.clone(), LIKED_GENRE);
                }
            }
        }
        me
    }

    pub fn rating(&self, uri: &str) -> Option<Rating> {
        self.tracks.get(uri).copied()
    }

    pub fn likes_of(&self, artist: &str) -> u32 {
        self.liked_artists.get(&fold(artist)).copied().unwrap_or(0)
    }

    pub fn artist_disliked(&self, artist: &str) -> bool {
        self.disliked_artists.contains(&fold(artist))
    }

    pub fn album_disliked(&self, artist: &str, title: &str) -> bool {
        self.disliked_albums.contains(&(fold(artist), fold(title)))
    }

    fn weight(&self, uri: &str) -> f64 {
        match self.tracks.get(uri) {
            Some(Rating::Like) => LIKED,
            _ => self.boosted.get(uri).copied().unwrap_or(1.0),
        }
    }

    /// Shuffles `items` for playing: disliked ones are left out (unless that would leave
    /// nothing: they were asked for), and heavier ones tend to come earlier.
    pub fn shuffle<T>(&self, items: &mut Vec<T>, uri: impl Fn(&T) -> &str, seed: u64) {
        let wanted = |t: &T| self.rating(uri(t)) != Some(Rating::Dislike);
        if items.iter().any(wanted) {
            items.retain(wanted);
        }
        if self.tracks.is_empty() && self.boosted.is_empty() {
            crate::library::play::shuffle(items, seed);
            return;
        }
        // Weighted sampling without replacement (Efraimidis and Spirakis).
        let mut x = seed | 1;
        let mut keyed: Vec<(f64, T)> = std::mem::take(items)
            .into_iter()
            .map(|t| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let u = ((x >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0);
                (u.ln() / self.weight(uri(&t)), t)
            })
            .collect();
        keyed.sort_by(|a, b| b.0.total_cmp(&a.0));
        items.extend(keyed.into_iter().map(|(_, t)| t));
    }
}

#[cfg(test)]
mod tests {
    use super::super::resolve::resolve;
    use super::super::store::{AlbumKey, Saved, TrackKey};
    use super::*;
    use crate::library::model::DbSong;

    fn index() -> Index {
        let s = |uri: &str, artist: &str, album: &str, genre: &str| DbSong {
            uri: uri.into(),
            artist: artist.into(),
            album: album.into(),
            title: uri.into(),
            genre: genre.into(),
            ..DbSong::default()
        };
        Index::build(
            vec![
                s("liked/1", "Fan", "One", "Ambient"),
                s("liked/2", "Fan", "One", "Ambient"),
                s("same-artist", "Fan", "Two", "Rock"),
                s("same-genre", "Other", "Three", "Ambient"),
                s("plain", "Else", "Four", "Pop"),
                s("bad/1", "Nope", "Five", "Metal"),
                s("bad/2", "Nope", "Five", "Metal"),
            ],
            1,
            1,
        )
    }

    fn taste(index: &Index) -> Taste {
        let (al, t) = index.track("liked/1").unwrap();
        let bad = index.track("bad/1").unwrap().0;
        let (kept, again) = index.track("bad/2").unwrap();
        let mut data = Data {
            tracks: vec![
                Saved {
                    rating: Rating::Like,
                    at_ms: 1,
                    key: TrackKey::of(al, t),
                },
                Saved {
                    rating: Rating::Like,
                    at_ms: 1,
                    key: TrackKey::of(kept, again),
                },
            ],
            albums: vec![Saved {
                rating: Rating::Dislike,
                at_ms: 1,
                key: AlbumKey::of(bad),
            }],
        };
        let (found, _) = resolve(&mut data, index);
        Taste::new(&data, &found, index)
    }

    #[test]
    fn a_track_rating_beats_its_albums() {
        let t = taste(&index());
        assert_eq!(t.rating("bad/1"), Some(Rating::Dislike));
        assert_eq!(t.rating("bad/2"), Some(Rating::Like));
        assert!(!t.artist_disliked("Nope"), "a liked track keeps the artist");
        assert!(t.album_disliked("nope", "FIVE"));
        assert_eq!(t.likes_of("fan"), 1);
    }

    #[test]
    fn weights_follow_likes_then_artist_then_genre() {
        let t = taste(&index());
        assert_eq!(t.weight("liked/1"), LIKED);
        assert_eq!(t.weight("liked/2"), LIKED_ARTIST);
        assert_eq!(t.weight("same-artist"), LIKED_ARTIST);
        assert_eq!(t.weight("same-genre"), LIKED_GENRE);
        assert_eq!(t.weight("plain"), 1.0);
    }

    #[test]
    fn shuffle_leaves_dislikes_out_and_puts_likes_first_more_often() {
        let t = taste(&index());
        let mut first = [0u32; 2];
        for seed in 1..2000u64 {
            let mut v = vec!["liked/1", "plain", "bad/1"];
            t.shuffle(&mut v, |s| s, seed.wrapping_mul(0x9E37_79B9_7F4A_7C15));
            assert_eq!(v.len(), 2);
            first[usize::from(v[0] == "plain")] += 1;
        }
        // 3 to 1.
        assert!(first[0] > 1300 && first[1] > 350, "{first:?}");
    }

    #[test]
    fn asking_for_only_disliked_music_still_plays_it() {
        let t = taste(&index());
        let mut v = vec!["bad/1"];
        t.shuffle(&mut v, |s| s, 3);
        assert_eq!(v, ["bad/1"]);
    }

    #[test]
    fn a_removed_album_keeps_its_artist_unwanted() {
        let index = index();
        let bad = index.track("bad/1").unwrap().0;
        let data = Data {
            tracks: Vec::new(),
            albums: vec![Saved {
                rating: Rating::Dislike,
                at_ms: 1,
                key: AlbumKey::of(bad),
            }],
        };
        let without = index.without(
            &["bad/1".to_owned(), "bad/2".to_owned()]
                .into_iter()
                .collect(),
        );
        let t = Taste::new(&data, &Found::default(), &without);
        assert!(t.artist_disliked("Nope"));
        assert!(!t.artist_disliked("Fan"));
    }
}
