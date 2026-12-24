use std::collections::{HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};

use tonearm_proto::Rating;
use tonearm_proto::library::fold;

use crate::library::model::{Index, UNKNOWN_ARTIST, VARIOUS};
use crate::library::play::xorshift;
use crate::ratings::Taste;

pub const ARTIST_APART: usize = 4;
pub const MIN_SONGS: usize = 10;
const MS: std::ops::RangeInclusive<u32> = 60_000..=900_000;
const GENRE: f64 = 3.0;
const ARTIST: f64 = 2.0;
const YEAR: f64 = 1.0;
const SAME_YEARS: f64 = 5.0;
const FAR_YEARS: f64 = 20.0;
const NONE: u32 = u32::MAX;
const NO_GENRE: [&str; 5] = ["genre", "misc", "none", "other", "unknown"];
const PLAIN_WORDS: [&str; 5] = ["and", "music", "other", "the", "unknown"];

struct Song {
    album: u32,
    track: u32,
    artist: u32,
    genre: u32,
    year: u16,
    fits: bool,
    same: u64,
}

struct Genre {
    name: String,
    parts: Vec<String>,
    words: HashSet<String>,
}

pub struct Prepared {
    songs: Vec<Song>,
    starts: Vec<usize>,
    genres: Vec<Genre>,
    artists: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Why {
    Genre { name: String, year: Option<u16> },
    Near { name: String, to: String },
    Artist(String),
    Year(u16),
    Liked,
    Random,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Pick {
    pub uri: String,
    pub why: Why,
}

pub struct Ask<'a> {
    pub seeds: &'a [String],
    pub before: &'a [String],
    pub never: &'a [String],
    pub lately: &'a [String],
    pub dropped: &'a HashSet<String>,
    pub taste: &'a Taste,
    pub seed: u64,
    pub want: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TooFew;

impl Why {
    pub fn text(&self) -> String {
        match self {
            Why::Genre {
                name,
                year: Some(y),
            } => format!("{name}, {y}"),
            Why::Genre { name, year: None } => name.clone(),
            Why::Near { name, to } => format!("{name}, close to {to}"),
            Why::Artist(name) => format!("More by {name}"),
            Why::Year(y) => format!("From {y}"),
            Why::Liked => "You like this".to_owned(),
            Why::Random => "Random pick".to_owned(),
        }
    }
}

struct Names {
    ids: HashMap<String, u32>,
    shown: Vec<String>,
}

impl Names {
    fn new() -> Self {
        Self {
            ids: HashMap::new(),
            shown: Vec::new(),
        }
    }

    fn id(&mut self, name: &str) -> u32 {
        let key = fold(name.trim());
        if key.is_empty() {
            return NONE;
        }
        let next = u32::try_from(self.shown.len()).unwrap_or(NONE);
        *self.ids.entry(key).or_insert_with(|| {
            self.shown.push(name.trim().to_owned());
            next
        })
    }
}

impl Genre {
    fn of(name: &str) -> Self {
        let parts: Vec<String> = name
            .split([';', ',', '/', '|'])
            .map(|p| fold(p.trim()))
            .filter(|p| !p.is_empty())
            .collect();
        let words = parts
            .iter()
            .flat_map(|p| p.split(|c: char| !c.is_alphanumeric()))
            .filter(|w| w.chars().count() > 2 && !PLAIN_WORDS.contains(w))
            .map(str::to_owned)
            .collect();
        Self {
            name: name.to_owned(),
            parts,
            words,
        }
    }

    fn like(&self, other: &Self) -> f64 {
        if self.parts.iter().any(|p| other.parts.contains(p)) {
            GENRE
        } else if !self.words.is_disjoint(&other.words) {
            GENRE / 2.0
        } else {
            0.0
        }
    }
}

fn year_points(a: u16, b: u16) -> f64 {
    if a == 0 || b == 0 {
        return 0.0;
    }
    let apart = f64::from(a.abs_diff(b));
    YEAR * ((FAR_YEARS - apart) / (FAR_YEARS - SAME_YEARS)).clamp(0.0, 1.0)
}

fn count(n: usize) -> u32 {
    crate::util::count(n)
}

impl Prepared {
    pub fn new(index: &Index) -> Self {
        let (mut artists, mut genres) = (Names::new(), Names::new());
        let nobody = [fold(VARIOUS), fold(UNKNOWN_ARTIST)];
        let mut songs = Vec::with_capacity(index.track_count());
        let mut starts = Vec::with_capacity(index.albums.len());
        let mut of_artist: HashMap<u32, HashMap<u32, u32>> = HashMap::new();
        for (a, al) in index.albums.iter().enumerate() {
            starts.push(songs.len());
            let genre = if NO_GENRE.contains(&fold(al.genre.trim()).as_str()) {
                NONE
            } else {
                genres.id(&al.genre)
            };
            for (t, track) in al.tracks.iter().enumerate() {
                let who = if track.artist.trim().is_empty() {
                    &al.artist_name
                } else {
                    &track.artist
                };
                let artist = if nobody.contains(&fold(who.trim())) {
                    NONE
                } else {
                    artists.id(who)
                };
                if genre != NONE && artist != NONE {
                    *of_artist
                        .entry(artist)
                        .or_default()
                        .entry(genre)
                        .or_default() += 1;
                }
                let mut same = DefaultHasher::new();
                (fold(who), fold(&track.title)).hash(&mut same);
                songs.push(Song {
                    album: count(a),
                    track: count(t),
                    artist,
                    genre,
                    year: al.year.unwrap_or(0),
                    fits: MS.contains(&track.ms),
                    same: same.finish(),
                });
            }
        }
        let usual: HashMap<u32, u32> = of_artist
            .into_iter()
            .filter_map(|(artist, seen)| {
                let (genre, _) = seen
                    .into_iter()
                    .max_by_key(|&(g, n)| (n, std::cmp::Reverse(g)))?;
                Some((artist, genre))
            })
            .collect();
        for s in songs.iter_mut().filter(|s| s.genre == NONE) {
            s.genre = usual.get(&s.artist).copied().unwrap_or(NONE);
        }
        Self {
            songs,
            starts,
            genres: genres.shown.iter().map(|g| Genre::of(g)).collect(),
            artists: artists.shown,
        }
    }

    fn song(&self, index: &Index, uri: &str) -> Option<&Song> {
        let (album, track) = index.place(uri)?;
        self.songs.get(self.starts.get(album)? + track)
    }

    pub fn artist_of(&self, index: &Index, uri: &str) -> Option<String> {
        let s = self.song(index, uri)?;
        self.artists.get(s.artist as usize).map(|a| fold(a))
    }
}

#[derive(Clone, Copy)]
struct Limits {
    one_per_album: bool,
    apart: bool,
    all_lately: bool,
}

const LOOSENING: [Limits; 4] = [
    Limits {
        one_per_album: true,
        apart: true,
        all_lately: true,
    },
    Limits {
        one_per_album: false,
        apart: true,
        all_lately: true,
    },
    Limits {
        one_per_album: false,
        apart: false,
        all_lately: true,
    },
    Limits {
        one_per_album: false,
        apart: false,
        all_lately: false,
    },
];

const CLOSE: f64 = GENRE / 2.0;

struct Scored {
    song: usize,
    tier: usize,
    key: f64,
    why: Why,
}

struct Seeds<'a> {
    ready: &'a Prepared,
    songs: Vec<&'a Song>,
    genres: Vec<Vec<f64>>,
}

impl<'a> Seeds<'a> {
    fn new(ready: &'a Prepared, index: &Index, uris: &[String]) -> Self {
        let songs: Vec<&Song> = uris.iter().filter_map(|u| ready.song(index, u)).collect();
        let genres = songs
            .iter()
            .map(|s| {
                let own = ready.genres.get(s.genre as usize);
                ready
                    .genres
                    .iter()
                    .map(|g| own.map_or(0.0, |o| o.like(g)))
                    .collect()
            })
            .collect();
        Self {
            ready,
            songs,
            genres,
        }
    }

    fn best(&self, s: &Song) -> (f64, Why) {
        let mut best = (0.0, Why::Random);
        for (seed, likeness) in self.songs.iter().zip(&self.genres) {
            let genre = likeness.get(s.genre as usize).copied().unwrap_or(0.0);
            let artist = if s.artist != NONE && s.artist == seed.artist {
                ARTIST
            } else {
                0.0
            };
            let year = year_points(s.year, seed.year);
            let points = genre + artist + year;
            if points > best.0 {
                best = (points, self.why(s, seed, genre, artist, year));
            }
        }
        best
    }

    fn why(&self, s: &Song, seed: &Song, genre: f64, artist: f64, year: f64) -> Why {
        let genre_name = |id: u32| {
            self.ready
                .genres
                .get(id as usize)
                .map(|g| g.name.clone())
                .unwrap_or_default()
        };
        if genre >= artist.max(year) {
            let name = genre_name(s.genre);
            if genre < GENRE {
                let to = genre_name(seed.genre);
                return Why::Near { name, to };
            }
            let year = (s.year > 0).then_some(s.year);
            return Why::Genre { name, year };
        }
        if artist >= year {
            let name = self.ready.artists.get(s.artist as usize);
            return Why::Artist(name.cloned().unwrap_or_default());
        }
        Why::Year(s.year)
    }
}

fn uri<'a>(index: &'a Index, s: &Song) -> &'a str {
    &index.albums[s.album as usize].tracks[s.track as usize].uri
}

fn score(ready: &Prepared, index: &Index, ask: &Ask) -> Result<Vec<Scored>, TooFew> {
    let seeds = Seeds::new(ready, index, ask.seeds);
    let dropped: HashSet<u32> = ready
        .artists
        .iter()
        .enumerate()
        .filter(|(_, a)| ask.dropped.contains(&fold(a)) || ask.taste.artist_disliked(a))
        .map(|(i, _)| count(i))
        .collect();
    let mut x = ask.seed | 1;
    let mut all = Vec::new();
    let mut usable = 0;
    for (i, s) in ready.songs.iter().enumerate() {
        let uri = uri(index, s);
        if !s.fits || ask.taste.rating(uri) == Some(Rating::Dislike) {
            continue;
        }
        usable += 1;
        if dropped.contains(&s.artist) {
            continue;
        }
        let (points, why) = seeds.best(s);
        let liked = ask.taste.rating(uri) == Some(Rating::Like);
        let (tier, points, why) = match points {
            p if p >= CLOSE => (0, p, why),
            p if p > 0.0 => (1, p, why),
            _ if liked => (2, 1.0, Why::Liked),
            _ => (3, 1.0, Why::Random),
        };
        x = xorshift(x);
        let u = ((x >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0);
        all.push(Scored {
            song: i,
            tier,
            key: u.ln() / (points * points * ask.taste.weight(uri)),
            why,
        });
    }
    if usable < MIN_SONGS {
        return Err(TooFew);
    }
    all.sort_by(|a, b| a.tier.cmp(&b.tier).then(b.key.total_cmp(&a.key)));
    Ok(all)
}

pub fn pick(ready: &Prepared, index: &Index, ask: &Ask) -> Result<Vec<Pick>, TooFew> {
    let all = score(ready, index, ask)?;
    let related = all.partition_point(|s| s.tier < 2);
    let known = |uris: &[String]| -> Vec<u64> {
        uris.iter()
            .filter_map(|u| ready.song(index, u))
            .map(|s| s.same)
            .collect()
    };
    let mut never: HashSet<u64> = known(ask.never).into_iter().collect();
    let lately = known(ask.lately);
    let latest = &lately[lately.len().saturating_sub(all.len() / 2)..];
    let latest: HashSet<u64> = latest.iter().copied().collect();
    let lately: HashSet<u64> = lately.into_iter().collect();
    let mut before: Vec<u32> = ask
        .before
        .iter()
        .map(|u| ready.song(index, u).map_or(NONE, |s| s.artist))
        .collect();
    let mut albums = HashSet::new();
    let mut out = Vec::new();
    while out.len() < ask.want {
        let near = &before[before.len().saturating_sub(ARTIST_APART - 1)..];
        let allowed = |c: &&Scored, limits: Limits| {
            let s = &ready.songs[c.song];
            let recent = if limits.all_lately { &lately } else { &latest };
            !never.contains(&s.same)
                && !recent.contains(&s.same)
                && !(limits.one_per_album && albums.contains(&s.album))
                && !(limits.apart && s.artist != NONE && near.contains(&s.artist))
        };
        let next = [&all[..related], &all[related..]]
            .into_iter()
            .flat_map(|part| LOOSENING.map(|limits| (part, limits)))
            .find_map(|(part, limits)| part.iter().find(|c| allowed(c, limits)));
        let Some(next) = next else { break };
        let s = &ready.songs[next.song];
        never.insert(s.same);
        albums.insert(s.album);
        before.push(s.artist);
        out.push(Pick {
            uri: uri(index, s).to_owned(),
            why: next.why.clone(),
        });
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::DbSong;

    struct Lib {
        name: &'static str,
        index: Index,
    }

    fn song(uri: String, artist: &str, album: &str, genre: &str, year: u16, secs: u32) -> DbSong {
        DbSong {
            title: uri.clone(),
            uri,
            artist: artist.to_owned(),
            album_artist: artist.to_owned(),
            album: album.to_owned(),
            genre: genre.to_owned(),
            year: (year > 0).then_some(year),
            duration_ms: secs * 1000,
            ..DbSong::default()
        }
    }

    const GENRES: [&str; 12] = [
        "Krautrock",
        "Deep House",
        "House",
        "Jazz",
        "Free Jazz",
        "Techno",
        "Folk",
        "Metal",
        "Dub",
        "Ambient",
        "Soul",
        "Punk",
    ];

    fn made(
        name: &'static str,
        albums: usize,
        per: usize,
        tags: impl Fn(usize) -> (String, u16),
    ) -> Lib {
        let mut songs = Vec::new();
        for al in 0..albums {
            let artist = format!("Artist {}", al / 3);
            let album = format!("Album {al}");
            let (genre, year) = tags(al);
            for t in 0..per {
                let secs = [200, 240, 30, 260, 1000, 180, 220][(al + t) % 7];
                let uri = format!("{artist}/{album}/{t:02}.flac");
                songs.push(song(uri, &artist, &album, &genre, year, secs));
            }
        }
        Lib {
            name,
            index: Index::build(songs, 1, 1),
        }
    }

    fn year(al: usize) -> u16 {
        1960 + (al * 7 % 60) as u16
    }

    fn libraries() -> Vec<Lib> {
        vec![
            made("large", 3000, 13, |al| {
                (GENRES[al / 3 % 12].to_owned(), year(al))
            }),
            made("bad tags", 300, 10, |al| match al % 4 {
                0 => (GENRES[al / 3 % 12].to_owned(), year(al)),
                1 => (String::new(), year(al)),
                2 => ("Unknown".to_owned(), 0),
                _ => (String::new(), 0),
            }),
            made("38 albums", 38, 10, |al| {
                (GENRES[al / 3 % 12].to_owned(), year(al))
            }),
            made("one genre", 200, 10, |al| ("Rock".to_owned(), year(al))),
        ]
    }

    fn about<'a>(index: &'a Index, uri: &str) -> (&'a str, &'a str, u16, u32) {
        let (al, t) = index.track(uri).expect("a song you own");
        (&t.artist, &al.genre, al.year.unwrap_or(0), t.ms)
    }

    fn true_reason(index: &Index, taste: &Taste, seeds: &[String], p: &Pick) -> bool {
        let (artist, own, year, _) = about(index, &p.uri);
        let near = |f: &dyn Fn(&str, &str, u16) -> bool| {
            seeds.iter().any(|s| {
                let (a, g, y, _) = about(index, s);
                f(a, g, y)
            })
        };
        let bare = |g: &str| g.is_empty() || g == "Unknown";
        let theirs = |g: &str| {
            g == own
                || bare(own)
                    && index
                        .albums
                        .iter()
                        .any(|al| al.artist_name == artist && al.genre == g)
        };
        let has = |a: &str, g: &str, wanted: &str| {
            g == wanted
                || bare(g)
                    && index
                        .albums
                        .iter()
                        .any(|al| al.artist_name == a && al.genre == wanted)
        };
        match &p.why {
            Why::Genre { name, .. } | Why::Near { name, .. } if bare(name) => false,
            Why::Genre { name, year: y } => {
                theirs(name) && y.is_none_or(|y| y == year) && near(&|a, g, _| has(a, g, name))
            }
            Why::Near { name, to } => {
                let shared = name
                    .split(' ')
                    .any(|w| to.split(' ').any(|v| v == w && v.len() > 2));
                name != to && shared && theirs(name) && near(&|a, g, _| has(a, g, to))
            }
            Why::Artist(name) => name == artist && near(&|a, _, _| a == name),
            Why::Year(y) => *y == year && near(&|_, _, s| s > 0 && s.abs_diff(*y) < 20),
            Why::Liked => taste.rating(&p.uri) == Some(Rating::Like),
            Why::Random => true,
        }
    }

    #[derive(Default)]
    struct Found {
        picks: usize,
        repeats: usize,
        close: usize,
        same_album: usize,
        random: usize,
    }

    fn session(lib: &Lib, ready: &Prepared, taste: &Taste, seed: u64) -> Found {
        let all: Vec<&str> = lib
            .index
            .albums
            .iter()
            .flat_map(|a| a.tracks.iter().map(|t| t.uri.as_str()))
            .collect();
        let mut x = xorshift(seed * 7919 + 1);
        let mut seeds = Vec::new();
        while seeds.len() < 5 {
            x = xorshift(x);
            seeds.push(all[(x % all.len() as u64) as usize].to_owned());
        }
        let dropped = HashSet::from([fold("Artist 5")]);
        let mut heard = seeds.clone();
        let mut found = Found::default();
        while heard.len() < 55 {
            let from = heard.len().saturating_sub(3);
            let ask = Ask {
                seeds: &seeds,
                before: &heard[from..],
                never: &heard[from..],
                lately: &heard,
                dropped: &dropped,
                taste,
                seed: xorshift(seed + heard.len() as u64),
                want: 10,
            };
            let picks = pick(ready, &lib.index, &ask).expect("a library that is big enough");
            assert_eq!(picks.len(), 10, "{}: a full batch", lib.name);
            let mut albums = HashSet::new();
            for p in &picks {
                let (artist, _, _, ms) = about(&lib.index, &p.uri);
                assert!((60_000..=900_000).contains(&ms), "wrong length: {}", p.uri);
                assert!(
                    !dropped.contains(&fold(artist)),
                    "dropped artist: {}",
                    p.uri
                );
                assert_ne!(taste.rating(&p.uri), Some(Rating::Dislike), "disliked");
                assert!(
                    true_reason(&lib.index, taste, &seeds, p),
                    "{}: false reason {:?} for {}",
                    lib.name,
                    p.why,
                    p.uri
                );
                found.picks += 1;
                found.repeats += usize::from(heard.contains(&p.uri));
                found.close += usize::from(
                    heard[heard.len().saturating_sub(3)..]
                        .iter()
                        .any(|h| about(&lib.index, h).0 == artist),
                );
                let (al, _) = lib.index.track(&p.uri).unwrap();
                found.same_album += usize::from(!albums.insert(al.id));
                found.random += usize::from(p.why == Why::Random);
                heard.push(p.uri.clone());
            }
        }
        found
    }

    #[test]
    fn a_thousand_sessions_keep_every_hard_rule() {
        let mut picks = 0;
        for lib in libraries() {
            let ready = Prepared::new(&lib.index);
            let taste = rated(&lib.index);
            for seed in 0..250 {
                let f = session(&lib, &ready, &taste, seed);
                assert_eq!(f.repeats, 0, "{}: a repeat", lib.name);
                assert_eq!(f.close, 0, "{}: an artist too close", lib.name);
                assert_eq!(f.same_album, 0, "{}: an album twice", lib.name);
                if lib.name != "bad tags" {
                    assert_eq!(f.random, 0, "{}: a random pick", lib.name);
                }
                picks += f.picks;
            }
        }
        assert_eq!(picks, 50_000);
        println!("{picks} picks checked");
    }

    fn rated(index: &Index) -> Taste {
        let some = |n: usize| {
            index
                .albums
                .iter()
                .flat_map(|a| &a.tracks)
                .skip(n)
                .step_by(9)
                .map(|t| t.uri.clone())
        };
        Taste::rated(some(0), some(4))
    }

    fn uris(lib: &Lib, artist: &str) -> Vec<String> {
        lib.index
            .albums
            .iter()
            .filter(|a| a.artist_name == artist)
            .flat_map(|a| a.tracks.iter().map(|t| t.uri.clone()))
            .collect()
    }

    fn ask<'a>(seeds: &'a [String], taste: &'a Taste, dropped: &'a HashSet<String>) -> Ask<'a> {
        Ask {
            seeds,
            before: &[],
            never: &[],
            lately: &[],
            dropped,
            taste,
            seed: 3,
            want: 10,
        }
    }

    fn small(songs: Vec<DbSong>) -> Lib {
        Lib {
            name: "small",
            index: Index::build(songs, 1, 1),
        }
    }

    fn one(n: usize, artist: &str, album: &str, genre: &str, year: u16) -> DbSong {
        song(
            format!("{artist}/{album}/{n}.flac"),
            artist,
            album,
            genre,
            year,
            200,
        )
    }

    #[test]
    fn a_reason_is_the_strongest_signal_in_words() {
        for (why, text) in [
            (
                Why::Genre {
                    name: "Krautrock".into(),
                    year: Some(1975),
                },
                "Krautrock, 1975",
            ),
            (
                Why::Genre {
                    name: "Dub".into(),
                    year: None,
                },
                "Dub",
            ),
            (
                Why::Near {
                    name: "Deep House".into(),
                    to: "House".into(),
                },
                "Deep House, close to House",
            ),
            (Why::Artist("Neu!".into()), "More by Neu!"),
            (Why::Year(1975), "From 1975"),
            (Why::Liked, "You like this"),
            (Why::Random, "Random pick"),
        ] {
            assert_eq!(why.text(), text);
        }
    }

    #[test]
    fn a_missing_genre_comes_from_the_artists_other_albums() {
        let mut songs: Vec<DbSong> = (0..12)
            .map(|n| one(n, &format!("Other {n}"), "Else", "Metal", 1975))
            .collect();
        songs.push(one(1, "Neu!", "Tagged", "Krautrock", 0));
        songs.push(one(1, "Neu!", "Bare", "", 0));
        songs.push(one(1, "Can", "Tago Mago", "Krautrock", 0));
        let lib = small(songs);
        let ready = Prepared::new(&lib.index);
        let (seeds, none) = (["Neu!/Bare/1.flac".to_owned()], HashSet::new());
        let taste = Taste::default();
        let picks = pick(
            &ready,
            &lib.index,
            &Ask {
                want: 1,
                never: &["Neu!/Tagged/1.flac".to_owned(), seeds[0].clone()],
                ..ask(&seeds, &taste, &none)
            },
        )
        .unwrap();
        assert_eq!(picks[0].uri, "Can/Tago Mago/1.flac");
        assert_eq!(picks[0].why.text(), "Krautrock");
    }

    #[test]
    fn a_song_on_a_compilation_counts_for_its_own_artist() {
        let mut songs: Vec<DbSong> = (0..12)
            .map(|n| one(n, &format!("Other {n}"), "Else", "", 0))
            .collect();
        let mut guest = one(1, "Neu!", "Mix", "", 0);
        guest.album_artist = VARIOUS.to_owned();
        guest.uri = "Mix/1.flac".into();
        songs.push(guest);
        songs.push(one(1, "Neu!", "Own", "", 0));
        let lib = small(songs);
        let ready = Prepared::new(&lib.index);
        let (seeds, none) = (["Neu!/Own/1.flac".to_owned()], HashSet::new());
        let taste = Taste::default();
        let picks = pick(
            &ready,
            &lib.index,
            &Ask {
                want: 1,
                never: &seeds,
                ..ask(&seeds, &taste, &none)
            },
        )
        .unwrap();
        assert_eq!(picks[0].uri, "Mix/1.flac");
        assert_eq!(picks[0].why.text(), "More by Neu!");
    }

    #[test]
    fn the_same_song_on_another_album_is_a_repeat() {
        let mut songs: Vec<DbSong> = (0..12)
            .map(|n| one(n, &format!("Other {n}"), "Else", "", 0))
            .collect();
        for album in ["Own", "Best Of"] {
            let mut s = one(1, "Neu!", album, "Krautrock", 1975);
            s.title = "Hallogallo".into();
            songs.push(s);
        }
        let lib = small(songs);
        let ready = Prepared::new(&lib.index);
        let (seeds, none) = (["Neu!/Own/1.flac".to_owned()], HashSet::new());
        let taste = Taste::default();
        let picks = pick(
            &ready,
            &lib.index,
            &Ask {
                never: &seeds,
                ..ask(&seeds, &taste, &none)
            },
        )
        .unwrap();
        assert!(!picks.is_empty());
        assert!(
            picks.iter().all(|p| !p.uri.starts_with("Neu!")),
            "{picks:?}"
        );
    }

    #[test]
    fn a_small_library_loosens_the_limits_in_order() {
        let songs = |artists: usize, albums: usize, each: usize| {
            let mut v = Vec::new();
            for a in 0..artists {
                for al in 0..albums {
                    for n in 0..each {
                        v.push(one(
                            n,
                            &format!("Artist {a}"),
                            &format!("A{al}"),
                            "Dub",
                            1980,
                        ));
                    }
                }
            }
            small(v)
        };
        let run = |lib: &Lib, lately: &[String]| {
            let ready = Prepared::new(&lib.index);
            let (taste, none) = (Taste::default(), HashSet::new());
            let seeds = [lib.index.albums[0].tracks[0].uri.clone()];
            pick(
                &ready,
                &lib.index,
                &Ask {
                    lately,
                    ..ask(&seeds, &taste, &none)
                },
            )
            .unwrap()
        };
        let artist = |p: &Pick| p.uri.split('/').next().unwrap().to_owned();
        let apart = |picks: &[Pick]| {
            picks
                .windows(4)
                .all(|w| w.iter().map(artist).collect::<HashSet<_>>().len() == 4)
        };
        let five_albums = songs(5, 1, 4);
        let picks = run(&five_albums, &[]);
        assert_eq!(picks.len(), 10, "albums repeat before the batch is short");
        assert!(apart(&picks), "but artists stay apart: {picks:?}");
        let two_artists = songs(2, 5, 3);
        assert_eq!(run(&two_artists, &[]).len(), 10, "then artists come closer");
        let heard: Vec<String> = two_artists
            .index
            .albums
            .iter()
            .flat_map(|a| a.tracks.iter().map(|t| t.uri.clone()))
            .collect();
        let picks = run(&two_artists, &heard[..20]);
        assert!(
            picks.iter().all(|p| !heard[..20].contains(&p.uri)),
            "songs not heard come first: {picks:?}"
        );
        let picks = run(&two_artists, &heard);
        assert_eq!(picks.len(), 10, "then songs come back");
        let late = &heard[15..];
        assert!(
            picks.iter().all(|p| !late.contains(&p.uri)),
            "but not the latest half: {picks:?}"
        );
    }

    #[test]
    fn a_tiny_library_gets_nothing() {
        let songs = |n| {
            small(
                (0..n)
                    .map(|i| one(i, &format!("A{i}"), "X", "Dub", 0))
                    .collect(),
            )
        };
        let (seeds, none) = (["A0/X/0.flac".to_owned()], HashSet::new());
        let taste = Taste::default();
        let run = |lib: &Lib| {
            pick(
                &Prepared::new(&lib.index),
                &lib.index,
                &ask(&seeds, &taste, &none),
            )
        };
        assert_eq!(run(&songs(9)), Err(TooFew));
        assert!(run(&songs(10)).is_ok_and(|p| !p.is_empty()));
    }

    #[test]
    fn close_music_comes_far_more_often_than_chance() {
        let lib = &libraries()[0];
        let ready = Prepared::new(&lib.index);
        let (taste, none) = (Taste::default(), HashSet::new());
        let seeds = uris(lib, "Artist 0");
        let mut close = 0;
        for seed in 0..100 {
            let picks = pick(
                &ready,
                &lib.index,
                &Ask {
                    seed: xorshift(seed + 1),
                    ..ask(&seeds, &taste, &none)
                },
            )
            .unwrap();
            close += picks
                .iter()
                .filter(|p| about(&lib.index, &p.uri).1 == "Krautrock")
                .count();
        }
        assert_eq!(close, 1000, "the seeds are all Krautrock");
    }

    #[test]
    fn a_liked_song_is_drawn_about_three_times_as_often() {
        let lib = small(
            (0..100)
                .map(|n| one(n, &format!("A{n}"), "X", "Dub", 1980))
                .collect(),
        );
        let ready = Prepared::new(&lib.index);
        let liked = "A7/X/7.flac";
        let taste = Taste::rated([liked.to_owned()], []);
        let (seeds, none) = (["A0/X/0.flac".to_owned()], HashSet::new());
        let times = |uri: &str| {
            (0..4000u64)
                .filter(|&seed| {
                    pick(
                        &ready,
                        &lib.index,
                        &Ask {
                            seed: xorshift(seed + 1),
                            want: 1,
                            ..ask(&seeds, &taste, &none)
                        },
                    )
                    .unwrap()[0]
                        .uri
                        == uri
                })
                .count()
        };
        let (a, b) = (times(liked), times("A8/X/8.flac").max(1));
        assert!((2 * b..=5 * b).contains(&a), "liked {a}, plain {b}");
    }

    #[test]
    fn a_batch_from_a_large_library_is_quick() {
        let lib = &libraries()[0];
        let t0 = std::time::Instant::now();
        let ready = Prepared::new(&lib.index);
        let prepared = t0.elapsed();
        let (taste, none) = (rated(&lib.index), HashSet::new());
        let seeds: Vec<String> = uris(lib, "Artist 0").into_iter().take(20).collect();
        let t0 = std::time::Instant::now();
        pick(&ready, &lib.index, &ask(&seeds, &taste, &none)).unwrap();
        println!(
            "{} songs: prepared in {prepared:?}, picked in {:?}",
            lib.index.track_count(),
            t0.elapsed()
        );
    }
}
