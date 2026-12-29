use std::collections::{BTreeMap, BTreeSet, HashMap};

use tonearm_proto::library::fold;
use tonearm_proto::tidy::{Issue, Spelling, SpellingGroup};

use super::parse::{embedded, unscrambled};
use crate::library::model::{DbSong, album_dir, fnv, song_dir};
use crate::library::names::without_contact;

#[derive(Debug, Clone)]
pub struct Group {
    pub id: String,
    pub dir: String,
    pub album: String,
    pub album_artist: String,
    pub artist: String,
    pub year: Option<u16>,
    pub songs: Vec<DbSong>,
    pub issues: BTreeSet<Issue>,
    pub swapped: bool,
}

impl Group {
    pub fn filing_artist(&self) -> &str {
        if self.album_artist.is_empty() {
            &self.artist
        } else {
            &self.album_artist
        }
    }

    pub fn multi_disc(&self) -> bool {
        self.songs.iter().any(|s| s.disc > 1)
    }
}

pub fn is_placeholder(v: &str) -> bool {
    let t = fold(v.trim());
    let t = t.trim_matches(['<', '>', '[', ']', '(', ')']).trim();
    if matches!(
        t,
        "unknown"
            | "unknown artist"
            | "unknown album"
            | "unknown title"
            | "unknown genre"
            | "no artist"
            | "no album"
            | "no title"
            | "untitled"
            | "artist"
            | "album"
            | "title"
            | "new artist"
            | "new title"
            | "album inconnu"
            | "artiste inconnu"
    ) {
        return true;
    }
    ["audio track", "track", "piste"].iter().any(|p| {
        t.strip_prefix(p)
            .map(|r| r.trim_start_matches([' ', '_', '-']))
            .is_some_and(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()))
    })
}

fn no_artist_id(s: &DbSong) -> bool {
    s.mb_album_artist.is_empty() && (!s.album_artist.trim().is_empty() || s.mb_artist.is_empty())
}

pub fn same_words(a: &str, b: &str) -> bool {
    let (x, y) = (spelling_key(a), spelling_key(b));
    if x.is_empty() && y.is_empty() {
        !a.trim().is_empty() && fold(a.trim()) == fold(b.trim())
    } else {
        x == y
    }
}

pub fn known_artist<'a>(song: &'a DbSong, dir: &'a str, name: &str) -> Option<&'a str> {
    let key = spelling_key(name);
    let mut folders = dir.rsplit('/');
    let folder = folders.next().unwrap_or_default();
    let above = folders.next().unwrap_or_default();
    let in_folder = folder.split_once(" - ").map_or("", |(a, _)| a);
    [
        song.album_artist.as_str(),
        song.artist.as_str(),
        above,
        in_folder,
    ]
    .into_iter()
    .map(str::trim)
    .find(|a| !is_placeholder(a) && !key.is_empty() && spelling_key(a) == key)
}

pub(super) fn common<'a>(values: impl Iterator<Item = &'a str>) -> (String, usize) {
    let mut seen: BTreeMap<&str, usize> = BTreeMap::new();
    for v in values.filter(|v| !v.trim().is_empty()) {
        *seen.entry(v).or_default() += 1;
    }
    let distinct = seen.len();
    let best = seen
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map(|(v, _)| (*v).to_owned())
        .unwrap_or_default();
    (best, distinct)
}

pub fn spelling_key(name: &str) -> String {
    let folded = fold(name.trim()).replace('&', " and ");
    let words: Vec<String> = folded
        .split(|c: char| c.is_whitespace() || matches!(c, '-' | '_'))
        .map(|w| {
            w.chars()
                .filter(|c| c.is_alphanumeric())
                .collect::<String>()
        })
        .filter(|w| !w.is_empty())
        .collect();
    let skip = usize::from(words.len() > 1 && words[0] == "the");
    words[skip..].concat()
}

fn spellings(songs: &[DbSong]) -> Vec<SpellingGroup> {
    let mut by_key: BTreeMap<String, HashMap<&str, u32>> = BTreeMap::new();
    for s in songs {
        let mut names = vec![s.album_artist.trim(), s.artist.trim()];
        names.dedup();
        for n in names {
            let key = spelling_key(n);
            if !key.is_empty() {
                *by_key.entry(key).or_default().entry(n).or_default() += 1;
            }
        }
    }
    by_key
        .into_values()
        .filter(|names| names.len() > 1)
        .map(|names| {
            let mut names: Vec<Spelling> = names
                .into_iter()
                .map(|(name, tracks)| Spelling {
                    name: name.to_owned(),
                    tracks,
                })
                .collect();
            names.sort_by(|a, b| b.tracks.cmp(&a.tracks).then(a.name.cmp(&b.name)));
            SpellingGroup { names }
        })
        .collect()
}

fn issues_of(g: &Group, misspelled: &BTreeSet<&str>) -> BTreeSet<Issue> {
    let mut out = BTreeSet::new();
    let multi = g.multi_disc();
    for s in &g.songs {
        let mut miss = |empty: bool, i: Issue| {
            if empty {
                out.insert(i);
            }
        };
        miss(s.title.trim().is_empty(), Issue::Title);
        miss(s.artist.trim().is_empty(), Issue::Artist);
        miss(s.album_artist.trim().is_empty(), Issue::AlbumArtist);
        miss(s.album.trim().is_empty(), Issue::Album);
        miss(s.track == 0, Issue::Track);
        miss(multi && s.disc == 0, Issue::Disc);
        miss(s.year.is_none(), Issue::Year);
        miss(s.genre.trim().is_empty(), Issue::Genre);
        miss(
            s.mb_track.is_empty() || s.mb_album.is_empty() || no_artist_id(s),
            Issue::MbId,
        );
        miss(
            [&s.title, &s.artist, &s.album_artist, &s.album]
                .iter()
                .any(|v| is_placeholder(v)),
            Issue::Placeholder,
        );
        miss(
            embedded(&s.title)
                .is_some_and(|(_, artist, _)| known_artist(s, &g.dir, &artist).is_some()),
            Issue::TitlePattern,
        );
        miss(
            [&s.title, &s.artist, &s.album_artist, &s.album, &s.genre]
                .iter()
                .any(|v| unscrambled(v).is_some()),
            Issue::Garbled,
        );
        miss(
            [&s.title, &s.artist, &s.album_artist, &s.album]
                .iter()
                .any(|v| without_contact(v).is_some()),
            Issue::Contact,
        );
        miss(
            misspelled.contains(s.artist.trim()) || misspelled.contains(s.album_artist.trim()),
            Issue::Spelling,
        );
    }
    if common(g.songs.iter().map(|s| s.album_artist.as_str())).1 > 1 {
        out.insert(Issue::MixedAlbumArtist);
    }
    let years: BTreeSet<u16> = g.songs.iter().filter_map(|s| s.year).collect();
    if years.len() > 1 {
        out.insert(Issue::MixedYear);
    }
    out
}

pub fn analyze(songs: Vec<DbSong>) -> (Vec<Group>, Vec<SpellingGroup>) {
    let spellings = spellings(&songs);
    let misspelled: BTreeSet<&str> = spellings
        .iter()
        .flat_map(|g| g.names.iter().skip(1).map(|n| n.name.as_str()))
        .collect();

    let mut folders: BTreeMap<String, Vec<DbSong>> = BTreeMap::new();
    for s in songs {
        folders
            .entry(album_dir(song_dir(&s.uri)).to_owned())
            .or_default()
            .push(s);
    }
    let mut out = Vec::new();
    for (dir, songs) in folders {
        let main = fold(&common(songs.iter().map(|s| s.album.as_str())).0);
        let mut albums: BTreeMap<String, Vec<DbSong>> = BTreeMap::new();
        for s in songs {
            let key = if s.album.trim().is_empty() {
                main.clone()
            } else {
                fold(&s.album)
            };
            albums.entry(key).or_default().push(s);
        }
        for (key, mut songs) in albums {
            songs.sort_by(|a, b| (a.disc, a.track, &a.uri).cmp(&(b.disc, b.track, &b.uri)));
            let years: Vec<String> = songs
                .iter()
                .filter_map(|s| s.year.map(|y| y.to_string()))
                .collect();
            let artists = common(songs.iter().map(|s| s.artist.as_str()));
            let mut g = Group {
                id: format!("{:08x}{:08x}", fnv(&dir), fnv(&format!("{dir}\u{1f}{key}"))),
                dir: dir.clone(),
                album: common(songs.iter().map(|s| s.album.as_str())).0,
                album_artist: common(songs.iter().map(|s| s.album_artist.as_str())).0,
                artist: if artists.1 == 1 {
                    artists.0
                } else {
                    String::new()
                },
                year: common(years.iter().map(String::as_str)).0.parse().ok(),
                songs,
                issues: BTreeSet::new(),
                swapped: false,
            };
            g.issues = issues_of(&g, &misspelled);
            out.push(g);
        }
    }
    mark_swapped(&mut out);
    (out, spellings)
}

fn mark_swapped(groups: &mut [Group]) {
    let above = |g: &Group| g.dir.rsplit_once('/').map_or("", |d| d.0).to_owned();
    let mut alike: BTreeMap<(String, String), Vec<usize>> = BTreeMap::new();
    let mut beside: BTreeMap<(String, String), BTreeSet<&str>> = BTreeMap::new();
    let mut dated: BTreeMap<(String, u16), BTreeSet<&str>> = BTreeMap::new();
    for (i, g) in groups.iter().enumerate() {
        let album = fold(g.album.trim());
        if let Some(year) = g.year {
            dated
                .entry((album.clone(), year))
                .or_default()
                .insert(&g.id);
        }
        beside.entry((above(g), album)).or_default().insert(&g.id);
        if let [s] = g.songs.as_slice()
            && s.track > 0
            && [&s.title, &s.album].iter().all(|v| !v.trim().is_empty())
        {
            alike
                .entry((above(g), fold(s.title.trim())))
                .or_default()
                .push(i);
        }
    }
    let mut swapped = Vec::new();
    for ((dir, title), members) in alike {
        let numbers: BTreeSet<_> = members
            .iter()
            .map(|i| (groups[*i].songs[0].disc.max(1), groups[*i].songs[0].track))
            .collect();
        let albums: BTreeSet<String> = members
            .iter()
            .map(|i| fold(groups[*i].album.trim()))
            .collect();
        let repeated = numbers.len() > 1 && albums.len() > 1;
        for i in members {
            let g = &groups[i];
            let other = |ids: Option<&BTreeSet<&str>>| {
                ids.is_some_and(|ids| ids.iter().any(|id| *id != g.id))
            };
            let put_right = other(beside.get(&(dir.clone(), title.clone())))
                || g.year
                    .is_some_and(|y| other(dated.get(&(title.clone(), y))));
            if repeated || put_right {
                swapped.push(i);
            }
        }
    }
    for i in swapped {
        groups[i].swapped = true;
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn song(uri: &str, artist: &str, album: &str, track: u16, title: &str) -> DbSong {
        DbSong {
            uri: uri.into(),
            artist: artist.into(),
            album_artist: artist.into(),
            album: album.into(),
            title: title.into(),
            track,
            year: Some(2001),
            genre: "Rock".into(),
            mb_track: "t".into(),
            mb_album: "a".into(),
            mb_album_artist: "i".into(),
            ..DbSong::default()
        }
    }

    #[test]
    fn a_complete_album_has_nothing_to_fix() {
        let (g, s) = analyze(vec![
            song("A/B/01.flac", "A", "B", 1, "One"),
            song("A/B/02.flac", "A", "B", 2, "Two"),
        ]);
        assert_eq!(g.len(), 1);
        assert!(g[0].issues.is_empty(), "{:?}", g[0].issues);
        assert!(s.is_empty());
    }

    #[test]
    fn missing_and_mixed_tags_are_named() {
        let mut one = song("X/CD1/01.mp3", "A", "Unknown Album", 0, "");
        one.disc = 0;
        one.genre.clear();
        one.year = None;
        let mut two = song("X/CD2/02.mp3", "A", "Unknown Album", 2, "Track 02");
        two.disc = 2;
        two.album_artist = "Someone else".into();
        two.mb_track.clear();
        let (g, _) = analyze(vec![one, two]);
        assert_eq!(g.len(), 1, "disc folders are one album");
        let want = [
            Issue::Title,
            Issue::Track,
            Issue::Disc,
            Issue::Year,
            Issue::Genre,
            Issue::MbId,
            Issue::MixedAlbumArtist,
            Issue::Placeholder,
        ];
        for i in want {
            assert!(g[0].issues.contains(&i), "{i:?} in {:?}", g[0].issues);
        }
    }

    #[test]
    fn spellings_of_one_artist_are_grouped() {
        let (g, s) = analyze(vec![
            song("a/1.flac", "The Cure", "A", 1, "x"),
            song("a/2.flac", "The Cure", "A", 2, "x"),
            song("b/1.flac", "Cure", "B", 1, "x"),
            song("c/1.flac", "Simon & Garfunkel", "C", 1, "x"),
            song("d/1.flac", "Simon and Garfunkel", "D", 1, "x"),
            song("e/1.flac", "The The", "E", 1, "x"),
        ]);
        assert_eq!(s.len(), 2, "{s:?}");
        assert_eq!(s[0].names[0].name, "The Cure");
        assert!(!g[0].issues.contains(&Issue::Spelling), "the usual one");
        assert!(g[1].issues.contains(&Issue::Spelling));
    }

    #[test]
    fn placeholders() {
        for v in [
            "Unknown Album",
            "<unknown>",
            "Track 01",
            "AudioTrack 3",
            "Untitled",
        ] {
            assert_eq!(is_placeholder(v), v != "AudioTrack 3", "{v}");
        }
        assert!(is_placeholder("Audio Track 3"));
        assert!(!is_placeholder("Tracks of My Tears"));
        assert!(!is_placeholder(""));
    }
}
