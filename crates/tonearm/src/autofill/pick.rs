use std::collections::{HashMap, HashSet};

use tonearm_proto::Rating;
use tonearm_proto::library::fold;

use super::hearing::{Hearing, SOUND};
use super::mood::{self, Feel, Mood};
use super::plays::same_song;
use crate::library::model::{Album, Index, UNKNOWN_ARTIST, VARIOUS};
use crate::library::play::xorshift;
use crate::map::sound::Sounds;
use crate::map::{Tie, Ties};
use crate::ratings::Taste;

pub const ARTIST_APART: usize = 12;
const ALBUM_ARTIST_APART: usize = 4;
const HEARD_COUNTED: usize = 60;
pub const MIN_SONGS: usize = 10;
const MS: std::ops::RangeInclusive<u32> = 60_000..=900_000;
const GENRE: f64 = 3.0;
const ARTIST: f64 = 2.0;
const LINK: f64 = 1.5;
const CLOSE: f64 = 0.75;
const WHOLE_SONGS: usize = 4;
const WHOLE_SECS: u32 = 20 * 60;
const LONGEST_SECS: u32 = 3 * 3600;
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
    mood: Option<Mood>,
}

struct Genre {
    parts: Vec<Part>,
    mood: Option<Mood>,
}

struct Part {
    name: String,
    key: String,
    words: HashSet<String>,
}

pub struct Prepared {
    songs: Vec<Song>,
    starts: Vec<usize>,
    genres: Vec<Genre>,
    artists: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Why {
    Genre { name: String, year: Option<u16> },
    Near { name: String, to: String },
    Mood { name: String, to: String },
    Artist(String),
    Tied { tie: Tie, to: String },
    Sounds(String),
    Year(u16),
    Liked,
    Random,
}

#[derive(Debug, Clone, PartialEq)]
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
    pub played: usize,
    pub remembered: &'a HashMap<u64, f64>,
    pub known: &'a Known,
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
            Why::Mood { name, to } => format!("{name}, a mood like {to}"),
            Why::Artist(name) => format!("More by {name}"),
            Why::Tied { tie, to } => tie.text(to),
            Why::Sounds(to) => format!("Sounds like {to}"),
            Why::Year(y) => format!("From {y}"),
            Why::Liked => "You like this".to_owned(),
            Why::Random => "Random pick".to_owned(),
        }
    }
}

impl Ask<'_> {
    fn remembers(&self, s: &Song) -> f64 {
        self.remembered.get(&s.same).copied().unwrap_or(1.0)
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

const BETWEEN: [char; 4] = [';', ',', '/', '|'];

impl Part {
    fn of(name: &str) -> Option<Self> {
        let key = fold(name.trim());
        if key.is_empty() || NO_GENRE.contains(&key.as_str()) {
            return None;
        }
        let words = key
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.chars().count() > 2 && !PLAIN_WORDS.contains(w))
            .map(str::to_owned)
            .collect();
        Some(Self {
            name: name.trim().to_owned(),
            key,
            words,
        })
    }
}

impl Genre {
    fn of(name: &str) -> Self {
        let parts: Vec<Part> = name.split(BETWEEN).filter_map(Part::of).collect();
        let known: Vec<&str> = parts.iter().map(|p| p.name.as_str()).collect();
        Self {
            mood: Mood::of_genre(&known.join("; ")),
            parts,
        }
    }

    fn shared<'a>(&'a self, other: &'a Self) -> impl Iterator<Item = &'a Part> {
        self.parts
            .iter()
            .filter(|p| other.parts.iter().any(|o| o.key == p.key))
    }

    fn near<'a>(&'a self, other: &'a Self) -> Option<(&'a Part, &'a Part)> {
        self.parts.iter().find_map(|p| {
            let near = |o: &&Part| !p.words.is_disjoint(&o.words);
            Some((p, other.parts.iter().find(near)?))
        })
    }

    fn felt(&self) -> String {
        let first = |p: &&Part| Mood::of_genre(&p.name).is_some();
        let part = self.parts.iter().find(first);
        part.map(|p| p.name.clone()).unwrap_or_default()
    }

    fn like(&self, other: &Self) -> f64 {
        let shared = self.shared(other).count();
        if shared > 0 {
            let least = self.parts.len().min(other.parts.len());
            GENRE / 2.0 * (1.0 + shared as f64 / least as f64)
        } else if self.near(other).is_some() {
            GENRE / 2.0
        } else {
            let moods = self.mood.zip(other.mood);
            moods.map_or(0.0, |(a, b)| a.like(b))
        }
    }

    fn why(&self, seed: &Self, year: Option<u16>) -> Why {
        if let Some(p) = self.shared(seed).next() {
            let name = p.name.clone();
            return Why::Genre { name, year };
        }
        match self.near(seed) {
            Some((p, o)) => Why::Near {
                name: p.name.clone(),
                to: o.name.clone(),
            },
            None => Why::Mood {
                name: self.felt(),
                to: seed.felt(),
            },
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
            for (t, track) in al.tracks.iter().enumerate() {
                let own = al.genres_of(track);
                let genre = if own.split(BETWEEN).all(|p| Part::of(p).is_none()) {
                    NONE
                } else {
                    genres.id(own)
                };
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
                songs.push(Song {
                    album: count(a),
                    track: count(t),
                    artist,
                    genre,
                    year: al.year.unwrap_or(0),
                    fits: MS.contains(&track.ms),
                    same: same_song(who, &track.title),
                    mood: None,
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
        let genres: Vec<Genre> = genres.shown.iter().map(|g| Genre::of(g)).collect();
        for s in &mut songs {
            let title = &index.albums[s.album as usize].tracks[s.track as usize].title;
            let genre = genres.get(s.genre as usize);
            s.mood = genre.and_then(|g| g.mood).map(|m| m.of_song(title));
        }
        Self {
            songs,
            starts,
            genres,
            artists: artists.shown,
        }
    }

    fn at(&self, s: &Song) -> usize {
        self.starts[s.album as usize] + s.track as usize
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

#[derive(Default)]
pub struct Known {
    ties: HashMap<u32, HashMap<u32, Tie>>,
    hearing: Hearing,
}

impl Known {
    pub fn new(ready: &Prepared, index: &Index, ties: &Ties, sounds: &Sounds) -> Self {
        let named = ready.artists.iter().enumerate();
        let ids: HashMap<String, u32> = named.map(|(i, a)| (fold(a), count(i))).collect();
        let of = |seed: &String| -> HashMap<u32, Tie> {
            let known = ties.of(seed);
            known.filter_map(|(a, t)| Some((*ids.get(a)?, t))).collect()
        };
        let all = ready.artists.iter().enumerate();
        let ties = all.map(|(i, a)| (count(i), of(a)));
        Self {
            ties: ties.filter(|(_, t)| !t.is_empty()).collect(),
            hearing: Hearing::new(ready.songs.iter().map(|s| sounds.get(uri(index, s)))),
        }
    }

    fn feel(&self, at: usize, s: &Song) -> Option<Feel> {
        let guessed = s.mood.map(Mood::feel);
        let Some(energy) = self.hearing.energy(at) else {
            return guessed;
        };
        let light = guessed.and_then(|g| g.light);
        Some(Feel { energy, light })
    }
}

struct Limits {
    tier: usize,
    one_per_album: bool,
    apart: usize,
    all_lately: bool,
}

const fn limits(tier: usize, one_per_album: bool, apart: usize, all_lately: bool) -> Limits {
    Limits {
        tier,
        one_per_album,
        apart,
        all_lately,
    }
}

const ANY: usize = 3;
const LOOSENING: [Limits; 10] = [
    limits(0, true, ARTIST_APART, true),
    limits(0, true, 8, true),
    limits(1, true, ARTIST_APART, true),
    limits(1, true, 8, true),
    limits(ANY, true, 8, true),
    limits(ANY, false, 8, true),
    limits(ANY, false, 4, true),
    limits(ANY, false, 2, true),
    limits(ANY, false, 1, true),
    limits(ANY, false, 1, false),
];
const LOOSENING_ALBUMS: [Limits; 6] = [
    limits(0, true, ALBUM_ARTIST_APART, true),
    limits(1, true, ALBUM_ARTIST_APART, true),
    limits(ANY, true, ALBUM_ARTIST_APART, true),
    limits(ANY, true, 2, true),
    limits(ANY, true, 1, true),
    limits(ANY, true, 1, false),
];

struct Scored {
    song: usize,
    tier: usize,
    luck: f64,
    weight: f64,
    cause: Cause,
}

#[derive(Clone, Copy)]
enum Cause {
    Seed(Signals),
    Liked,
    Random,
}

#[derive(Clone, Copy)]
struct Signals {
    seed: usize,
    genre: f64,
    artist: f64,
    link: f64,
    sound: f64,
    year: f64,
}

impl Signals {
    fn near(&self) -> f64 {
        self.genre.max(self.artist).max(self.link).max(self.sound)
    }

    fn points(&self) -> f64 {
        self.genre.max(self.artist) + self.link + self.sound + self.year
    }
}

struct Seeds<'a> {
    ready: &'a Prepared,
    known: &'a Known,
    index: &'a Index,
    songs: Vec<&'a Song>,
    genres: Vec<Vec<f64>>,
    ties: Vec<Option<&'a HashMap<u32, Tie>>>,
}

impl<'a> Seeds<'a> {
    fn new(ready: &'a Prepared, index: &'a Index, ask: &Ask<'a>) -> Self {
        let songs: Vec<&Song> = ask
            .seeds
            .iter()
            .filter_map(|u| ready.song(index, u))
            .collect();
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
        let ties = songs.iter().map(|s| ask.known.ties.get(&s.artist));
        Self {
            ready,
            known: ask.known,
            index,
            ties: ties.collect(),
            songs,
            genres,
        }
    }

    fn tie(&self, seed: usize, s: &Song) -> Option<Tie> {
        self.ties[seed]?.get(&s.artist).copied()
    }

    fn best(&self, at: usize, s: &Song) -> Option<Signals> {
        let song = at;
        let mut best: Option<Signals> = None;
        for (at, (seed, likeness)) in self.songs.iter().zip(&self.genres).enumerate() {
            let same_artist = s.artist != NONE && s.artist == seed.artist;
            let one = Signals {
                seed: at,
                genre: likeness.get(s.genre as usize).copied().unwrap_or(0.0),
                artist: if same_artist { ARTIST } else { 0.0 },
                link: self.tie(at, s).map_or(0.0, |t| LINK * t.weight),
                sound: SOUND * self.known.hearing.like(song, self.ready.at(seed)),
                year: year_points(s.year, seed.year),
            };
            if one.points() > best.map_or(0.0, |b| b.points()) {
                best = Some(one);
            }
        }
        best
    }

    fn rank(&self, at: usize, s: &Song, liked: bool) -> (usize, f64, Cause) {
        match self.best(at, s) {
            Some(b) => (usize::from(b.near() < CLOSE), b.points(), Cause::Seed(b)),
            None if liked => (2, 1.0, Cause::Liked),
            None => (ANY, 1.0, Cause::Random),
        }
    }

    fn energy(&self) -> f64 {
        let all: Vec<f64> = self
            .songs
            .iter()
            .filter_map(|s| self.known.feel(self.ready.at(s), s))
            .map(|m| m.energy)
            .collect();
        if all.is_empty() {
            return 0.5;
        }
        all.iter().sum::<f64>() / all.len() as f64
    }

    fn why(&self, s: &Song, cause: Cause) -> Why {
        let by = match cause {
            Cause::Seed(by) => by,
            Cause::Liked => return Why::Liked,
            Cause::Random => return Why::Random,
        };
        let seed = self.songs[by.seed];
        if by.link >= CLOSE
            && let Some(tie) = self.tie(by.seed, s)
        {
            let name = self.ready.artists.get(seed.artist as usize);
            let to = name.cloned().unwrap_or_default();
            return Why::Tied { tie, to };
        }
        if by.sound > by.genre.max(by.artist).max(by.year) {
            let title = &self.index.albums[seed.album as usize].tracks[seed.track as usize].title;
            return Why::Sounds(title.clone());
        }
        let of = |s: &Song| self.ready.genres.get(s.genre as usize);
        if by.genre >= by.artist.max(by.year)
            && let Some((own, theirs)) = of(s).zip(of(seed))
        {
            return own.why(theirs, (s.year > 0).then_some(s.year));
        }
        if by.artist >= by.year {
            let name = self.ready.artists.get(s.artist as usize);
            return Why::Artist(name.cloned().unwrap_or_default());
        }
        Why::Year(s.year)
    }
}

fn uri<'a>(index: &'a Index, s: &Song) -> &'a str {
    &index.albums[s.album as usize].tracks[s.track as usize].uri
}

fn dropped(ready: &Prepared, ask: &Ask) -> HashSet<u32> {
    let gone = |a: &str| ask.dropped.contains(&fold(a)) || ask.taste.artist_disliked(a);
    let artists = ready.artists.iter().enumerate();
    artists
        .filter(|(_, a)| gone(a))
        .map(|(i, _)| count(i))
        .collect()
}

struct Luck(u64);

impl Luck {
    fn draw(&mut self) -> f64 {
        self.0 = xorshift(self.0);
        (((self.0 >> 11) as f64 + 1.0) / ((1u64 << 53) as f64 + 1.0)).ln()
    }
}

fn score(seeds: &Seeds, index: &Index, ask: &Ask) -> Result<Vec<Scored>, TooFew> {
    let ready = seeds.ready;
    let dropped = dropped(ready, ask);
    let mut luck = Luck(ask.seed | 1);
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
        let liked = ask.taste.rating(uri) == Some(Rating::Like);
        let (tier, points, cause) = seeds.rank(i, s, liked);
        all.push(Scored {
            song: i,
            tier,
            luck: luck.draw(),
            weight: points * points * ask.taste.weight(uri) * ask.remembers(s),
            cause,
        });
    }
    if usable < MIN_SONGS {
        return Err(TooFew);
    }
    even_out(ready, index, ask, &mut all);
    Ok(all)
}

fn even_out(ready: &Prepared, index: &Index, ask: &Ask, all: &mut [Scored]) {
    let mut songs = vec![0.0f64; ready.artists.len()];
    for c in all.iter() {
        if let Some(n) = songs.get_mut(ready.songs[c.song].artist as usize) {
            *n += 1.0;
        }
    }
    let mut share: Vec<f64> = songs.iter().map(|n| 1.0 / n.sqrt()).collect();
    for uri in ask.lately.iter().rev().take(HEARD_COUNTED) {
        let artist = ready.song(index, uri).map(|s| s.artist as usize);
        if let Some(share) = artist.and_then(|a| share.get_mut(a)) {
            *share /= 2.0;
        }
    }
    for c in all.iter_mut() {
        let artist = ready.songs[c.song].artist as usize;
        c.weight *= share.get(artist).copied().unwrap_or(1.0);
    }
}

fn since<T: PartialEq>(list: &[T], wanted: &T) -> usize {
    let found = list.iter().rev().position(|a| a == wanted);
    found.map_or(usize::MAX, |n| n + 1)
}

pub fn pick(ready: &Prepared, index: &Index, ask: &Ask) -> Result<Vec<Pick>, TooFew> {
    let seeds = Seeds::new(ready, index, ask);
    let all = score(&seeds, index, ask)?;
    let known = |uris: &[String]| -> Vec<u64> {
        uris.iter()
            .filter_map(|u| ready.song(index, u))
            .map(|s| s.same)
            .collect()
    };
    let never: HashSet<u64> = known(ask.never).into_iter().collect();
    let lately = known(ask.lately);
    let latest = &lately[lately.len().saturating_sub(all.len() / 2)..];
    let latest: HashSet<u64> = latest.iter().copied().collect();
    let lately: HashSet<u64> = lately.into_iter().collect();
    let mut all: Vec<(bool, Scored)> = all
        .into_iter()
        .map(|c| (ready.songs[c.song].same, c))
        .filter(|(same, _)| !never.contains(same) && !latest.contains(same))
        .map(|(same, c)| (lately.contains(&same), c))
        .collect();
    let most = |c: &Scored| c.luck / c.weight;
    all.sort_by(|(_, a), (_, b)| a.tier.cmp(&b.tier).then(most(b).total_cmp(&most(a))));
    let mut last = ask.before.iter().map(|u| ready.song(index, u));
    let mut before: Vec<u32> = last.clone().map(|s| s.map_or(NONE, |s| s.artist)).collect();
    let last = last.next_back().flatten();
    let mut mood = last.and_then(|s| ask.known.feel(ready.at(s), s));
    let usual = seeds.energy();
    let (mut taken, mut albums) = (Vec::new(), Vec::new());
    let mut out = Vec::new();
    while out.len() < ask.want {
        let wanted = mood::wanted(usual, ask.played + out.len());
        let near = &before[before.len().saturating_sub(ARTIST_APART - 1)..];
        let step = |heard: bool, c: &Scored| {
            let s = &ready.songs[c.song];
            if taken.contains(&s.same) {
                return None;
            }
            let apart = if s.artist == NONE {
                usize::MAX
            } else {
                since(near, &s.artist)
            };
            let album = albums.contains(&s.album);
            LOOSENING.iter().position(|l| {
                c.tier <= l.tier
                    && apart >= l.apart
                    && !(l.one_per_album && album)
                    && !(l.all_lately && heard)
            })
        };
        let mut next: Option<((usize, usize), f64, &Scored)> = None;
        for (heard, c) in &all {
            let best = next.as_ref().map(|n| (n.0, n.1));
            let at_most = most(c);
            if best.is_some_and(|(r, key)| r.0 == 0 && (c.tier > r.1 || at_most <= key)) {
                break;
            }
            let Some(step) = step(*heard, c) else {
                continue;
            };
            let rank = (step, c.tier);
            if best.is_some_and(|(r, key)| rank > r || rank == r && at_most <= key) {
                continue;
            }
            let key =
                at_most / mood::fit(ask.known.feel(c.song, &ready.songs[c.song]), mood, wanted);
            if best.is_none_or(|(r, k)| rank < r || key > k) {
                next = Some((rank, key, c));
            }
        }
        let Some((_, _, next)) = next else { break };
        let s = &ready.songs[next.song];
        taken.push(s.same);
        albums.push(s.album);
        before.push(s.artist);
        mood = ask.known.feel(next.song, s).or(mood);
        out.push(Pick {
            uri: uri(index, s).to_owned(),
            why: seeds.why(s, next.cause),
        });
    }
    Ok(out)
}

fn is_whole(al: &Album) -> bool {
    let secs = al.secs();
    (al.tracks.len() >= WHOLE_SONGS || secs >= WHOLE_SECS) && secs <= LONGEST_SECS
}

fn heard_albums(index: &Index, lately: &[String], heard: &[u32]) -> Vec<u32> {
    let mut songs: HashMap<u32, HashSet<&str>> = HashMap::new();
    let mut order = heard.to_vec();
    for uri in lately {
        let Some((al, _)) = index.track(uri) else {
            continue;
        };
        let of_album = songs.entry(al.id).or_default();
        of_album.insert(uri);
        if of_album.len() * 2 >= al.tracks.len() && order.last() != Some(&al.id) {
            order.retain(|o| *o != al.id);
            order.push(al.id);
        }
    }
    order
}

pub fn pick_album(
    ready: &Prepared,
    index: &Index,
    ask: &Ask,
    heard: &[u32],
) -> Result<Vec<Pick>, TooFew> {
    let seeds = Seeds::new(ready, index, ask);
    let dropped = dropped(ready, ask);
    let of = |uris: &[String]| -> Vec<u32> {
        let albums = uris.iter().filter_map(|u| index.track(u));
        albums.map(|(al, _)| al.id).collect()
    };
    let never: HashSet<u32> = of(ask.never).into_iter().collect();
    let order = heard_albums(index, ask.lately, heard);
    let artist = |al: &Album| (!al.compilation).then_some(al.artist);
    let played = order.iter().copied().chain(of(ask.before));
    let known = played.filter_map(|id| index.album(id));
    let mut before: Vec<u32> = known.filter_map(artist).collect();
    before.dedup();
    let mut of_artist: HashMap<u32, f64> = HashMap::new();
    let liked = |al: &Album| {
        let rated = al.tracks.iter().map(|t| ask.taste.weight(&t.uri));
        rated.sum::<f64>() / al.tracks.len() as f64
    };
    let remembered = |start: usize, n: usize| {
        let songs = ready.songs[start..start + n].iter();
        songs.map(|s| ask.remembers(s)).sum::<f64>() / n as f64
    };
    let wanted = |uri: &str| ask.taste.rating(uri) != Some(Rating::Dislike);
    let mut luck = Luck(ask.seed | 1);
    let mut all = Vec::new();
    for (al, start) in index.albums.iter().zip(&ready.starts) {
        let s = &ready.songs[*start];
        let gone = ask.taste.artist_disliked(&al.artist_name)
            || ask.dropped.contains(&fold(&al.artist_name))
            || dropped.contains(&s.artist)
            || ask.taste.album_disliked(&al.artist_name, &al.title);
        let good = al.tracks.iter().filter(|t| wanted(&t.uri)).count();
        if gone || !is_whole(al) || good * 2 < al.tracks.len() {
            continue;
        }
        *of_artist.entry(al.artist).or_default() += 1.0;
        let (tier, points, cause) = seeds.rank(*start, s, false);
        let weight = points * points * liked(al) * remembered(*start, al.tracks.len());
        all.push((al, tier, luck.draw(), weight, cause));
    }
    if all.is_empty() {
        return Err(TooFew);
    }
    let latest = &order[order.len().saturating_sub(all.len() / 2)..];
    let next = all
        .iter()
        .filter_map(|(al, tier, luck, weight, cause)| {
            if never.contains(&al.id) || latest.contains(&al.id) {
                return None;
            }
            let apart = artist(al).map_or(usize::MAX, |a| since(&before, &a));
            let lately = order.contains(&al.id);
            let step = LOOSENING_ALBUMS
                .iter()
                .position(|l| *tier <= l.tier && apart >= l.apart && !(l.all_lately && lately))?;
            let key = luck * of_artist[&al.artist] / weight;
            Some((step, *tier, key, *al, *cause))
        })
        .min_by(|a, b| (a.0, a.1).cmp(&(b.0, b.1)).then(b.2.total_cmp(&a.2)));
    let Some((_, _, _, al, cause)) = next else {
        return Ok(Vec::new());
    };
    let first = index.place(&al.tracks[0].uri).map(|(a, _)| ready.starts[a]);
    let why = first.map_or(Why::Random, |i| seeds.why(&ready.songs[i], cause));
    let songs = al.tracks.iter().filter(|t| wanted(&t.uri));
    Ok(songs
        .map(|t| Pick {
            uri: t.uri.clone(),
            why: why.clone(),
        })
        .collect())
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
            Why::Mood { name, to } => {
                let moods = Mood::of_genre(name).zip(Mood::of_genre(to));
                name != to
                    && moods.is_some_and(|(a, b)| a.like(b) > 0.0)
                    && theirs(name)
                    && near(&|a, g, _| has(a, g, to))
            }
            Why::Artist(name) => name == artist && near(&|a, _, _| a == name),
            Why::Year(y) => *y == year && near(&|_, _, s| s > 0 && s.abs_diff(*y) < 20),
            Why::Tied { .. } | Why::Sounds(_) => false,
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
            let from = heard.len().saturating_sub(ARTIST_APART - 1);
            let ask = Ask {
                seeds: &seeds,
                before: &heard[from..],
                never: &heard[from..],
                lately: &heard,
                dropped: &dropped,
                taste,
                seed: xorshift(seed + heard.len() as u64),
                want: 10,
                played: heard.len() - 5,
                remembered: nothing(),
                known: unknown(),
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
                    heard[heard.len().saturating_sub(7)..]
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
            played: 0,
            remembered: nothing(),
            known: unknown(),
        }
    }

    fn unknown() -> &'static Known {
        static UNKNOWN: std::sync::LazyLock<Known> = std::sync::LazyLock::new(Known::default);
        &UNKNOWN
    }

    fn nothing() -> &'static HashMap<u64, f64> {
        static NOTHING: std::sync::LazyLock<HashMap<u64, f64>> =
            std::sync::LazyLock::new(HashMap::new);
        &NOTHING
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
            (
                Why::Mood {
                    name: "Funk".into(),
                    to: "Disco".into(),
                },
                "Funk, a mood like Disco",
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
        assert!(
            (600..950).contains(&close),
            "the seeds are all Krautrock, with a little around it: {close}"
        );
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
    fn a_song_skipped_before_is_drawn_less_often() {
        let songs = (0..100).map(|n| one(n, &format!("A{n}"), "X", "Dub", 1980));
        let lib = small(songs.collect());
        let ready = Prepared::new(&lib.index);
        let (taste, none) = (Taste::default(), HashSet::new());
        let (seeds, skipped) = (["A0/X/0.flac".to_owned()], "A7/X/7.flac");
        let remembered = HashMap::from([(same_song("A7", skipped), 0.25)]);
        let times = |remembered: &HashMap<u64, f64>| {
            let first = |seed: u64| {
                let asked = Ask {
                    seed: xorshift(seed + 1),
                    want: 1,
                    remembered,
                    ..ask(&seeds, &taste, &none)
                };
                pick(&ready, &lib.index, &asked).unwrap()[0].uri == skipped
            };
            (0..6000).filter(|n| first(*n)).count()
        };
        let (less, usual) = (times(&remembered), times(nothing()));
        assert!(less > 0 && less * 2 < usual, "{less} of {usual}");
    }

    #[test]
    fn two_songs_with_more_genres_in_common_are_closer() {
        let like = |a, b| Genre::of(a).like(&Genre::of(b));
        assert_eq!(like("Rock", "Rock"), GENRE);
        assert_eq!(like("Rock; Krautrock", "Krautrock"), GENRE);
        assert_eq!(like("Rock; Krautrock", "krautrock / ROCK"), GENRE);
        assert_eq!(like("Rock; Krautrock", "Rock; Pop"), GENRE * 0.75);
        assert_eq!(like("Rock; Other", "Jazz; Other"), like("Rock", "Jazz"));
        let why = Genre::of("Rock; Krautrock").why(&Genre::of("Ambient; Krautrock"), None);
        assert_eq!(why.text(), "Krautrock", "only what they share");
        let why = Genre::of("Folk; Deep House").why(&Genre::of("Jazz; House"), None);
        assert_eq!(why.text(), "Deep House, close to House");
    }

    fn station(lib: &Lib, start: &str, songs: usize) -> Vec<Pick> {
        let ready = Prepared::new(&lib.index);
        let (taste, none) = (Taste::default(), HashSet::new());
        let seeds = [start.to_owned()];
        let mut heard = seeds.to_vec();
        let mut all = Vec::new();
        while all.len() < songs {
            let picks = pick(
                &ready,
                &lib.index,
                &Ask {
                    before: &heard[heard.len().saturating_sub(ARTIST_APART - 1)..],
                    never: &seeds,
                    lately: &heard,
                    seed: xorshift(heard.len() as u64),
                    ..ask(&seeds, &taste, &none)
                },
            )
            .unwrap();
            heard.extend(picks.iter().map(|p| p.uri.clone()));
            all.extend(picks);
        }
        all
    }

    #[test]
    fn a_genre_of_three_artists_does_not_go_round_and_round() {
        let near = ["Post-Rock", "Psychedelic", "Ambient", "Metal"];
        let far = ["Ambient", "Gabber", "Drone", "Opera"];
        for others in [near, far] {
            let mut songs = Vec::new();
            for a in 0..3 {
                for n in 0..30 {
                    songs.push(one(n, &format!("Kraut {a}"), "K", "Krautrock", 0));
                }
            }
            for (g, genre) in others.iter().enumerate() {
                for a in 0..5 {
                    for n in 0..10 {
                        songs.push(one(n, &format!("Other {g}{a}"), "O", genre, 0));
                    }
                }
            }
            let picks = station(&small(songs), "Kraut 0/K/0.flac", 30);
            let mut times: HashMap<&str, usize> = HashMap::new();
            for p in &picks {
                *times.entry(p.uri.split('/').next().unwrap()).or_default() += 1;
            }
            assert!(times.len() >= 10, "few artists: {times:?}");
            assert!(times.values().all(|n| *n <= 4), "too often: {times:?}");
        }
    }

    #[test]
    fn a_station_climbs_to_a_peak_and_then_rests() {
        let mut songs = Vec::new();
        for genre in ["Ambient", "Downtempo", "Deep House", "House", "Techno"] {
            for a in 0..20 {
                for n in 0..10 {
                    songs.push(one(n, &format!("{genre} {a}"), "X", genre, 0));
                }
            }
        }
        let lib = small(songs);
        let ready = Prepared::new(&lib.index);
        let (taste, none) = (Taste::default(), HashSet::new());
        let seeds = ["Deep House 0/X/0.flac".to_owned()];
        let mut energy = [0.0; 12];
        for seed in 0..200 {
            let asked = Ask {
                never: &seeds,
                seed: xorshift(seed + 1),
                want: 12,
                ..ask(&seeds, &taste, &none)
            };
            for (at, p) in pick(&ready, &lib.index, &asked).unwrap().iter().enumerate() {
                let genre = about(&lib.index, &p.uri).1;
                energy[at] += Mood::of_genre(genre).unwrap().energy / 200.0;
            }
        }
        assert!(energy[5] > energy[0] + 0.1, "no peak: {energy:.2?}");
        assert!(energy[9] < energy[0] - 0.05, "no rest: {energy:.2?}");
    }

    fn albums_after(lib: &Lib, start: &str, n: usize, taste: &Taste) -> Vec<Vec<Pick>> {
        let ready = Prepared::new(&lib.index);
        let none = HashSet::new();
        let seeds = [start.to_owned()];
        let mut heard = vec![lib.index.track(start).unwrap().0.id];
        let mut before = seeds.to_vec();
        let mut all = Vec::new();
        for seed in 0..n {
            let asked = Ask {
                before: &before,
                seed: xorshift(seed as u64 + 1),
                ..ask(&seeds, taste, &none)
            };
            let picks = pick_album(&ready, &lib.index, &asked, &heard).unwrap();
            before = picks.iter().map(|p| p.uri.clone()).collect();
            heard.push(lib.index.track(&before[0]).unwrap().0.id);
            all.push(picks);
        }
        all
    }

    #[test]
    fn albums_play_whole_in_order_and_change_artist() {
        let mut songs = Vec::new();
        for (genre, artists) in [("Krautrock", 6), ("Metal", 6)] {
            for a in 0..artists {
                for al in 0..3 {
                    for n in 1..=6 {
                        let mut s = one(n, &format!("{genre} {a}"), &format!("A{al}"), genre, 0);
                        s.track = n as u16;
                        songs.push(s);
                    }
                }
            }
        }
        songs.push(one(1, "Single", "S", "Krautrock", 0));
        let lib = small(songs);
        let start = "Krautrock 0/A0/1.flac";
        let taste = Taste::rated([], ["Krautrock 1/A0/2.flac".to_owned()]);
        let albums = albums_after(&lib, start, 17, &taste);
        let mut artists = vec!["Krautrock 0"];
        let mut seen = HashSet::from(["Krautrock 0/A0"]);
        for picks in &albums {
            let (album, _) = picks[0].uri.rsplit_once('/').unwrap();
            let wanted: Vec<String> = (1..=6)
                .map(|n| format!("{album}/{n}.flac"))
                .filter(|u| u != "Krautrock 1/A0/2.flac")
                .collect();
            let got: Vec<&String> = picks.iter().map(|p| &p.uri).collect();
            assert_eq!(got, wanted.iter().collect::<Vec<_>>(), "whole, in order");
            assert!(album.starts_with("Krautrock"), "the same genre: {album}");
            assert!(seen.insert(album), "an album twice: {album}");
            artists.push(album.split('/').next().unwrap());
        }
        for w in artists.windows(2) {
            assert_ne!(w[0], w[1], "the same artist twice in a row");
        }
        for w in artists[..12].windows(4) {
            let n = w.iter().collect::<HashSet<_>>().len();
            assert_eq!(n, 4, "an artist too soon: {w:?}");
        }
        assert_eq!(albums[0][0].why.text(), "Krautrock");
    }

    #[test]
    fn one_song_from_an_album_is_not_the_album_heard() {
        let mut songs = Vec::new();
        for a in 0..3 {
            for n in 1..=6 {
                songs.push(one(n, &format!("A{a}"), "X", "Dub", 0));
            }
        }
        let lib = small(songs);
        let ready = Prepared::new(&lib.index);
        let (taste, none) = (Taste::default(), HashSet::new());
        let seeds = ["A0/X/1.flac".to_owned()];
        let after = |lately: &[String]| {
            let from = |seed: u64| Ask {
                never: &seeds,
                lately,
                seed: xorshift(seed + 1),
                ..ask(&seeds, &taste, &none)
            };
            (0..50)
                .map(|n| pick_album(&ready, &lib.index, &from(n), &[]).unwrap())
                .map(|p| p[0].uri.split('/').next().unwrap().to_owned())
                .collect::<HashSet<_>>()
        };
        let heard =
            |n: usize| -> Vec<String> { (1..=n).map(|n| format!("A1/X/{n}.flac")).collect() };
        assert_eq!(after(&heard(1)).len(), 2, "one song of it was heard");
        assert_eq!(
            after(&heard(3)),
            HashSet::from(["A2".to_owned()]),
            "half of it"
        );
    }

    #[test]
    fn a_library_without_whole_albums_has_none_to_follow() {
        let songs = (0..30).map(|a| one(1, &format!("A{a}"), "Single", "Dub", 0));
        let lib = small(songs.collect());
        let (taste, none) = (Taste::default(), HashSet::new());
        let seeds = ["A0/Single/1.flac".to_owned()];
        let ready = Prepared::new(&lib.index);
        let got = pick_album(&ready, &lib.index, &ask(&seeds, &taste, &none), &[]);
        assert_eq!(got, Err(TooFew));
    }

    #[test]
    fn a_small_library_plays_an_album_again_but_not_the_last_ones() {
        let mut songs = Vec::new();
        for a in 0..4 {
            for n in 1..=5 {
                songs.push(one(n, &format!("A{a}"), "X", "Dub", 0));
            }
        }
        let lib = small(songs);
        let albums = albums_after(&lib, "A0/X/1.flac", 12, &Taste::default());
        for w in albums.windows(2) {
            assert_ne!(w[0][0].uri, w[1][0].uri, "the same album again");
        }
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
