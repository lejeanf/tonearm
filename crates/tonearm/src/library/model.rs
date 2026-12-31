use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tonearm_proto::library::{
    AlbumTracks, CoverFlag, IndexAlbum, IndexArtist, LibTrack, LibraryIndex, Query, bucket, fold,
    letter_rank, search_key, sort_key,
};

pub const FORMAT: u32 = 7;

pub const OWN_PREFIX: &str = ".tonearm-";

pub fn is_own(rel: &str) -> bool {
    let top = rel.split('/').next().unwrap_or(rel);
    top.starts_with(OWN_PREFIX)
        || top == crate::trash::TRASH_DIR
        || top == tonearm_proto::podcasts::PODCASTS_DIR
}
pub const VARIOUS: &str = "Various Artists";
pub const UNKNOWN_ARTIST: &str = "Unknown artist";
pub const UNKNOWN_ALBUM: &str = "Unknown album";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DbSong {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub artist_sort: String,
    pub album_artist: String,
    pub album_artist_sort: String,
    pub album: String,
    pub track: u16,
    pub disc: u16,
    pub year: Option<u16>,
    pub duration_ms: u32,
    pub format: String,
    pub mb_album: String,
    pub mb_track: String,
    pub genre: String,
    pub genres: String,
    pub mb_album_artist: String,
    pub mb_artist: String,
    pub modified: String,
    pub added: String,
}

impl DbSong {
    fn all_genres(&self) -> &str {
        if self.genres.is_empty() {
            &self.genre
        } else {
            &self.genres
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub disc: u16,
    pub no: u16,
    pub ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb_track: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fmt: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genres: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub id: u32,
    pub title: String,
    pub artist: u32,
    pub artist_name: String,
    pub year: Option<u16>,
    pub dir: String,
    pub first_dir: String,
    pub compilation: bool,
    pub discs: u16,
    pub format: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb_album: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genre: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub genres: String,
    pub modified: String,
    #[serde(default)]
    pub added: u64,
    pub tracks: Vec<Track>,
}

impl Album {
    pub fn genres_of<'a>(&'a self, track: &'a Track) -> &'a str {
        if track.genres.is_empty() {
            &self.genres
        } else {
            &track.genres
        }
    }

    pub fn secs(&self) -> u32 {
        let ms: u64 = self.tracks.iter().map(|t| u64::from(t.ms)).sum();
        u32::try_from(ms / 1000).unwrap_or(u32::MAX)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: u32,
    pub name: String,
    pub sort: String,
    pub albums: Vec<u32>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Index {
    pub format: u32,
    pub db_update: u64,
    pub built_ms: u64,
    pub build_ms: u32,
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
    #[serde(skip)]
    lookup: Lookup,
}

#[derive(Debug, Clone, Default)]
struct Lookup {
    album: HashMap<u32, usize>,
    artist: HashMap<u32, usize>,
    track: HashMap<String, (usize, usize)>,
    titles: Vec<Title>,
    about: Vec<String>,
}

#[derive(Debug, Clone, Default)]
struct Title {
    album: usize,
    track: usize,
    key: String,
    guest: String,
}

pub fn fnv(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

const CONTAINERS: [&str; 15] = [
    "cue", "flac", "ape", "wv", "wav", "tta", "m4a", "mp3", "ogg", "opus", "iso", "sid", "nsf",
    "gbs", "spc",
];

pub fn song_dir(uri: &str) -> &str {
    let dir = parent(uri);
    let last = dir.rsplit('/').next().unwrap_or(dir);
    let container = last.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && CONTAINERS.contains(&ext.to_ascii_lowercase().as_str())
    });
    if container { parent(dir) } else { dir }
}

fn is_disc_folder(name: &str) -> bool {
    let n = name.trim().to_ascii_lowercase();
    let rest = ["cd", "disc", "disk"]
        .iter()
        .find_map(|p| n.strip_prefix(p))
        .map(|r| r.trim_start_matches([' ', '_', '-', '.']));
    match rest {
        Some(r) => {
            let digits: String = r.chars().take_while(char::is_ascii_digit).collect();
            !digits.is_empty() && digits.len() <= 3
        }
        None => false,
    }
}

pub fn album_dir(file_dir: &str) -> &str {
    let last = file_dir.rsplit('/').next().unwrap_or(file_dir);
    if is_disc_folder(last) {
        parent(file_dir)
    } else {
        file_dir
    }
}

fn is_various(name: &str) -> bool {
    matches!(
        fold(name.trim()).as_str(),
        "various artists" | "various" | "va"
    )
}

pub fn describe_format(uri: &str, format: &str) -> String {
    let ext = uri
        .rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| e.len() <= 5 && !e.contains('/'))
        .unwrap_or("")
        .to_ascii_uppercase();
    let mut parts: Vec<String> = Vec::new();
    if !ext.is_empty() {
        parts.push(ext);
    }
    let mut f = format.split(':');
    if let Some(rate) = f.next().and_then(|r| r.parse::<u32>().ok())
        && rate > 0
    {
        let khz = f64::from(rate) / 1000.0;
        parts.push(if rate % 1000 == 0 {
            format!("{} kHz", rate / 1000)
        } else {
            format!("{khz:.1} kHz")
        });
        if let Some(bits) = f.next().and_then(|b| b.parse::<u32>().ok()) {
            parts.push(format!("{bits}-bit"));
        }
    }
    parts.join(" \u{b7} ")
}

fn most_common<'a>(values: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for v in values.filter(|v| !v.trim().is_empty()) {
        match counts.iter_mut().find(|(x, _)| *x == v) {
            Some((_, n)) => *n += 1,
            None => counts.push((v, 1)),
        }
    }
    let best = counts.iter().map(|(_, n)| *n).max()?;
    counts.into_iter().find(|(_, n)| *n == best).map(|(v, _)| v)
}

fn claim(want: u32, taken: &mut HashMap<u32, ()>) -> u32 {
    let mut id = want;
    while taken.contains_key(&id) {
        id = id.wrapping_add(1);
    }
    taken.insert(id, ());
    id
}

fn group_songs(songs: Vec<DbSong>) -> Vec<Vec<DbSong>> {
    let mut groups: Vec<Vec<DbSong>> = Vec::new();
    let mut by_key: HashMap<String, usize> = HashMap::new();
    for s in songs {
        if s.uri.contains("://") || is_own(&s.uri) {
            continue;
        }
        let dir = song_dir(&s.uri);
        let key = if !s.mb_album.trim().is_empty() {
            format!("mb\0{}", s.mb_album.trim().to_ascii_lowercase())
        } else if !s.album.trim().is_empty() {
            format!("t\0{}\0{}", fold(s.album.trim()), album_dir(dir))
        } else {
            format!("d\0{dir}")
        };
        let i = *by_key.entry(key).or_insert_with(|| {
            groups.push(Vec::new());
            groups.len() - 1
        });
        groups[i].push(s);
    }
    groups
}

struct Draft {
    base: u32,
    base_text: String,
    album: Album,
    artist_sort_tag: String,
    artist_mb: String,
}

fn draft_album(mut g: Vec<DbSong>) -> Draft {
    g.sort_by(|a, b| (a.disc.max(1), a.track, &a.uri).cmp(&(b.disc.max(1), b.track, &b.uri)));
    let first_dir = song_dir(&g[0].uri).to_owned();
    let dir = album_dir(&first_dir).to_owned();
    let tagged_aa = most_common(g.iter().map(|s| s.album_artist.as_str()));
    let artists: Vec<&str> = g
        .iter()
        .map(|s| s.artist.trim())
        .filter(|a| !a.is_empty())
        .collect();
    let one_artist = artists
        .first()
        .filter(|f| artists.iter().all(|a| fold(a) == fold(f)))
        .copied();
    let artist_mb = match (tagged_aa, one_artist) {
        (Some(_), _) => most_common(g.iter().map(|s| s.mb_album_artist.as_str())),
        (None, Some(_)) => most_common(g.iter().map(|s| s.mb_artist.as_str())),
        (None, None) => None,
    }
    .map(|m| m.trim().to_ascii_lowercase())
    .unwrap_or_default();
    let (artist_name, mut compilation, sort_tag) = match (tagged_aa, one_artist) {
        (Some(aa), _) => (
            aa.trim().to_owned(),
            false,
            most_common(g.iter().map(|s| s.album_artist_sort.as_str()))
                .unwrap_or("")
                .to_owned(),
        ),
        (None, Some(a)) => (
            a.to_owned(),
            false,
            most_common(g.iter().map(|s| s.artist_sort.as_str()))
                .unwrap_or("")
                .to_owned(),
        ),
        (None, None) if artists.is_empty() => (UNKNOWN_ARTIST.to_owned(), false, String::new()),
        (None, None) => (VARIOUS.to_owned(), true, String::new()),
    };
    if is_various(&artist_name) {
        compilation = true;
    }
    let title = most_common(g.iter().map(|s| s.album.as_str()))
        .map(|t| t.trim().to_owned())
        .unwrap_or_else(|| match dir.rsplit('/').next() {
            Some(name) if !name.is_empty() => name.to_owned(),
            _ => UNKNOWN_ALBUM.to_owned(),
        });
    let mb_album = g[0].mb_album.trim().to_owned();
    let year = g.iter().filter_map(|s| s.year).min();
    let discs = g.iter().map(|s| s.disc.max(1)).max().unwrap_or(1);
    let format = most_common(g.iter().map(|s| s.format.as_str()))
        .map(|f| describe_format(&g[0].uri, f))
        .unwrap_or_else(|| describe_format(&g[0].uri, ""));
    let genre = most_common(g.iter().map(|s| s.genre.as_str()))
        .map(|v| v.trim().to_owned())
        .unwrap_or_default();
    let genres = most_common(g.iter().map(|s| s.all_genres()))
        .map(|v| v.trim().to_owned())
        .unwrap_or_default();
    let modified = g
        .iter()
        .map(|s| s.modified.as_str())
        .max()
        .unwrap_or("")
        .to_owned();
    let base_text = if mb_album.is_empty() {
        format!("a\0{}\0{}", fold(&artist_name), fold(&title))
    } else {
        format!("mb\0{}", mb_album.to_ascii_lowercase())
    };
    let tracks = g
        .into_iter()
        .map(|s| Track {
            genres: if s.all_genres().trim() == genres {
                String::new()
            } else {
                s.all_genres().trim().to_owned()
            },
            title: if s.title.trim().is_empty() {
                file_stem(&s.uri).to_owned()
            } else {
                s.title
            },
            artist: s.artist,
            disc: s.disc.max(1),
            no: s.track,
            ms: s.duration_ms,
            mb_track: s.mb_track,
            fmt: s.format,
            uri: s.uri,
        })
        .collect();
    Draft {
        base: fnv(&base_text),
        base_text,
        album: Album {
            id: 0,
            title,
            artist: 0,
            artist_name,
            year,
            dir,
            first_dir,
            compilation,
            discs,
            format,
            mb_album,
            genre,
            genres,
            modified,
            added: 0,
            tracks,
        },
        artist_sort_tag: sort_tag,
        artist_mb,
    }
}

fn assign_album_ids(drafts: &mut [Draft]) {
    drafts.sort_by(|a, b| (&a.base_text, &a.album.dir).cmp(&(&b.base_text, &b.album.dir)));
    let mut taken = HashMap::new();
    let mut prev_text: Option<String> = None;
    for d in drafts {
        let want = if prev_text.as_deref() == Some(d.base_text.as_str()) {
            fnv(&format!("{}\0{}", d.base_text, d.album.dir))
        } else {
            d.base
        };
        prev_text = Some(d.base_text.clone());
        d.album.id = claim(want, &mut taken);
    }
}

fn derive_artists(drafts: &[Draft]) -> (Vec<Artist>, HashMap<String, usize>) {
    let mut artists: Vec<Artist> = Vec::new();
    let mut artist_of: HashMap<String, usize> = HashMap::new();
    let mut taken = HashMap::new();
    let mut spellings: HashMap<String, HashMap<(String, String), usize>> = HashMap::new();
    let mut mbs: HashMap<String, Vec<&str>> = HashMap::new();
    for d in drafts {
        let folded = fold(&d.album.artist_name);
        mbs.entry(folded.clone()).or_default().push(&d.artist_mb);
        *spellings
            .entry(folded)
            .or_default()
            .entry((d.album.artist_name.clone(), d.artist_sort_tag.clone()))
            .or_default() += 1;
    }
    let mbs: HashMap<String, String> = mbs
        .into_iter()
        .filter_map(|(k, v)| {
            let mb = most_common(v.into_iter())?;
            Some((k, mb.to_owned()))
        })
        .collect();
    let mut names: Vec<(String, String, String)> = spellings
        .into_iter()
        .filter_map(|(folded, v)| {
            let ((name, sort), _) = v.into_iter().max_by(|(a, na), (b, nb)| {
                na.cmp(nb).then(a.0.len().cmp(&b.0.len())).then(b.cmp(a))
            })?;
            Some((folded, name, sort))
        })
        .collect();
    names.sort();
    for (folded, name, sort_tag) in names {
        let id = claim(fnv(&format!("ar\0{folded}")), &mut taken);
        let mb = mbs.get(&folded).cloned().unwrap_or_default();
        artist_of.insert(folded, artists.len());
        artists.push(Artist {
            id,
            sort: sort_key(&name, &sort_tag),
            name,
            albums: Vec::new(),
            mb,
        });
    }
    (artists, artist_of)
}

fn order(
    drafts: Vec<Draft>,
    mut artists: Vec<Artist>,
    artist_of: &HashMap<String, usize>,
) -> (Vec<Artist>, Vec<Album>) {
    let mut albums: Vec<Album> = drafts
        .into_iter()
        .map(|mut d| {
            if let Some(&i) = artist_of.get(&fold(&d.album.artist_name)) {
                d.album.artist = artists[i].id;
                d.album.artist_name = artists[i].name.clone();
            }
            d.album
        })
        .collect();

    artists.sort_by_cached_key(|a| {
        (
            letter_rank(bucket(&a.sort)),
            a.sort.clone(),
            a.name.clone(),
            a.id,
        )
    });
    let rank: HashMap<u32, usize> = artists.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
    albums.sort_by_cached_key(|a| {
        (
            rank.get(&a.artist).copied().unwrap_or(usize::MAX),
            a.year.unwrap_or(u16::MAX),
            fold(&a.title),
            a.id,
        )
    });
    for al in &albums {
        if let Some(&i) = rank.get(&al.artist) {
            artists[i].albums.push(al.id);
        }
    }
    (artists, albums)
}

impl Index {
    pub fn build(songs: Vec<DbSong>, db_update: u64, built_ms: u64) -> Self {
        let mut drafts: Vec<Draft> = group_songs(songs).into_iter().map(draft_album).collect();
        assign_album_ids(&mut drafts);
        let (artists, artist_of) = derive_artists(&drafts);
        let (artists, albums) = order(drafts, artists, &artist_of);
        let mut idx = Index {
            format: FORMAT,
            db_update,
            built_ms,
            build_ms: 0,
            artists,
            albums,
            lookup: Lookup::default(),
        };
        idx.relink();
        idx
    }

    pub fn relink(&mut self) {
        let mut l = Lookup::default();
        for (i, a) in self.albums.iter().enumerate() {
            l.album.insert(a.id, i);
            l.about
                .push(search_key(&format!("{} {}", a.artist_name, a.title)));
            for (j, t) in a.tracks.iter().enumerate() {
                l.track.insert(t.uri.clone(), (i, j));
                l.titles.push(Title {
                    album: i,
                    track: j,
                    key: search_key(&t.title),
                    guest: guest(a, t).map(search_key).unwrap_or_default(),
                });
            }
        }
        for (i, a) in self.artists.iter().enumerate() {
            l.artist.insert(a.id, i);
        }
        self.lookup = l;
    }

    pub fn album(&self, id: u32) -> Option<&Album> {
        self.lookup.album.get(&id).map(|&i| &self.albums[i])
    }

    pub fn artist(&self, id: u32) -> Option<&Artist> {
        self.lookup.artist.get(&id).map(|&i| &self.artists[i])
    }

    pub fn track(&self, uri: &str) -> Option<(&Album, &Track)> {
        let &(i, j) = self.lookup.track.get(uri)?;
        let al = &self.albums[i];
        Some((al, &al.tracks[j]))
    }

    pub fn place(&self, uri: &str) -> Option<(usize, usize)> {
        self.lookup.track.get(uri).copied()
    }

    pub fn without(&self, hidden: &std::collections::HashSet<String>) -> Index {
        let albums: Vec<Album> = self
            .albums
            .iter()
            .filter_map(|a| {
                let tracks: Vec<Track> = a
                    .tracks
                    .iter()
                    .filter(|t| !hidden.contains(&t.uri))
                    .cloned()
                    .collect();
                (!tracks.is_empty()).then(|| Album {
                    tracks,
                    ..a.clone()
                })
            })
            .collect();
        let alive: std::collections::HashSet<u32> = albums.iter().map(|a| a.id).collect();
        let artists: Vec<Artist> = self
            .artists
            .iter()
            .filter_map(|a| {
                let ids: Vec<u32> = a
                    .albums
                    .iter()
                    .copied()
                    .filter(|i| alive.contains(i))
                    .collect();
                (!ids.is_empty()).then(|| Artist {
                    albums: ids,
                    ..a.clone()
                })
            })
            .collect();
        let mut out = Index {
            format: self.format,
            db_update: self.db_update,
            built_ms: self.built_ms,
            build_ms: self.build_ms,
            artists,
            albums,
            lookup: Lookup::default(),
        };
        out.relink();
        out
    }

    pub fn track_count(&self) -> usize {
        self.lookup.track.len()
    }

    pub fn album_tracks(&self, id: u32) -> Option<AlbumTracks> {
        let al = self.album(id)?;
        Some(AlbumTracks {
            album: id,
            tracks: al.tracks.iter().map(|t| lib_track(al, t)).collect(),
        })
    }

    pub fn search_tracks(&self, q: &str, limit: usize) -> Vec<(u32, LibTrack)> {
        let Some(q) = Query::new(q) else {
            return Vec::new();
        };
        let mut found: Vec<(u8, &Title)> = self
            .lookup
            .titles
            .iter()
            .filter_map(|t| {
                let rank = q.rank(&t.key, &t.guest, &self.lookup.about[t.album])?;
                Some((rank, t))
            })
            .collect();
        found.sort_by_key(|(rank, _)| *rank);
        found
            .into_iter()
            .take(limit)
            .map(|(_, t)| {
                let al = &self.albums[t.album];
                (al.id, lib_track(al, &al.tracks[t.track]))
            })
            .collect()
    }

    pub fn browser_copy(
        &self,
        cover: impl Fn(u32) -> (CoverFlag, String),
        photo: impl Fn(u32) -> String,
    ) -> LibraryIndex {
        let covers: Vec<(CoverFlag, String)> = self.albums.iter().map(|a| cover(a.id)).collect();
        LibraryIndex {
            hash: String::new(),
            artists: self
                .artists
                .iter()
                .map(|a| {
                    let photo = photo(a.id);
                    let fallback = if photo.is_empty() {
                        fallback_album(a.albums.iter().filter_map(|id| {
                            let i = *self.lookup.album.get(id)?;
                            let al = &self.albums[i];
                            (!covers[i].1.is_empty()).then_some((al.id, al.year, al.tracks.len()))
                        }))
                    } else {
                        None
                    };
                    IndexArtist {
                        id: a.id,
                        name: a.name.clone(),
                        sort: if a.sort == fold(&a.name) {
                            String::new()
                        } else {
                            a.sort.clone()
                        },
                        albums: a.albums.clone(),
                        photo,
                        fallback,
                    }
                })
                .collect(),
            albums: self
                .albums
                .iter()
                .zip(covers)
                .map(|(al, (flag, v))| IndexAlbum {
                    id: al.id,
                    title: al.title.clone(),
                    artist: al.artist,
                    year: al.year,
                    tracks: u16::try_from(al.tracks.len()).unwrap_or(u16::MAX),
                    multi_disc: al.discs > 1,
                    compilation: al.compilation,
                    secs: al.secs(),
                    format: al.format.clone(),
                    cover: flag,
                    cover_v: v,
                    added: al.added,
                })
                .collect(),
        }
    }
}

pub fn fallback_album(albums: impl Iterator<Item = (u32, Option<u16>, usize)>) -> Option<u32> {
    albums
        .max_by_key(|&(id, year, tracks)| (year.unwrap_or(0), tracks, std::cmp::Reverse(id)))
        .map(|(id, _, _)| id)
}

fn guest<'a>(al: &Album, t: &'a Track) -> Option<&'a str> {
    let other = !t.artist.is_empty() && fold(&t.artist) != fold(&al.artist_name);
    other.then_some(t.artist.as_str())
}

fn lib_track(al: &Album, t: &Track) -> LibTrack {
    LibTrack {
        uri: t.uri.clone(),
        title: t.title.clone(),
        disc: t.disc,
        no: t.no,
        ms: t.ms,
        artist: guest(al, t).unwrap_or_default().to_owned(),
    }
}

fn file_stem(uri: &str) -> &str {
    let name = uri.rsplit('/').next().unwrap_or(uri);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 5 => stem,
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn no_scan_lists_what_is_in_one_of_the_apps_own_folders() {
        for dir in [
            crate::duplicates::ASIDE_DIR,
            crate::trash::TRASH_DIR,
            crate::trash::OLD_DIR,
            tonearm_proto::podcasts::PODCASTS_DIR,
        ] {
            assert!(
                is_own(dir) && is_own(&format!("{dir}/1/A/01.flac")),
                "{dir}"
            );
        }
        for mine in [
            "_Tonearm_Trash 2/a.flac",
            "A/_Tonearm_Trash/a.flac",
            "Tonearm/a.flac",
            "Podcasts2/a.flac",
            "Band/Podcasts/a.flac",
        ] {
            assert!(!is_own(mine), "{mine}");
        }
        let songs = vec![
            song("_Tonearm_Trash/1/A/B/01.flac", "A", "B", 1),
            song(".tonearm-trash/1/A/B/01.flac", "A", "B", 1),
            song("A/B/01.flac", "A", "B", 1),
        ];
        let index = Index::build(songs, 0, 0);
        assert_eq!(
            index.albums.iter().map(|a| a.tracks.len()).sum::<usize>(),
            1
        );
    }

    use super::*;

    #[test]
    fn an_artist_takes_the_spelling_most_albums_use() {
        let index = Index::build(
            vec![
                song("a/1/01.flac", "abc", "One", 1),
                song("a/2/01.flac", "abc", "Two", 1),
                song("a/3/01.flac", "ABC", "Three", 1),
            ],
            0,
            0,
        );
        let names: Vec<&str> = index.artists.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["abc"]);
    }

    fn song(uri: &str, artist: &str, album: &str, track: u16) -> DbSong {
        DbSong {
            uri: uri.into(),
            title: format!("T{track}"),
            artist: artist.into(),
            album: album.into(),
            track,
            duration_ms: 100_000,
            ..DbSong::default()
        }
    }

    #[test]
    fn disc_folders_join_their_album() {
        assert!(is_disc_folder("CD1"));
        assert!(is_disc_folder("cd 2"));
        assert!(is_disc_folder("Disc 03"));
        assert!(is_disc_folder("disk_1"));
        assert!(!is_disc_folder("CDs"));
        assert!(!is_disc_folder("Discovery"));
        assert_eq!(album_dir("A/Album/CD2"), "A/Album");
        assert_eq!(album_dir("A/Album"), "A/Album");
        let mut a = song("A/Big/CD1/01.flac", "A", "Big", 1);
        a.disc = 1;
        let mut b = song("A/Big/CD2/01.flac", "A", "Big", 1);
        b.disc = 2;
        let idx = Index::build(vec![b, a], 1, 0);
        assert_eq!(idx.albums.len(), 1);
        let al = &idx.albums[0];
        assert_eq!(al.discs, 2);
        assert_eq!(al.dir, "A/Big");
        assert_eq!(al.tracks[0].uri, "A/Big/CD1/01.flac");
        assert_eq!(al.tracks[1].disc, 2);
    }

    #[test]
    fn cue_sheet_tracks_belong_to_the_sheets_folder() {
        assert_eq!(song_dir("A/Big/CD 1/Big (1).cue/track0001"), "A/Big/CD 1");
        assert_eq!(song_dir("A/Big/Big.FLAC/track0002"), "A/Big");
        assert_eq!(song_dir("A/Big/01.flac"), "A/Big");
        assert_eq!(song_dir("A/Vol. 2/01.flac"), "A/Vol. 2");
        assert_eq!(song_dir("A/.cue/01.flac"), "A/.cue");
        assert_eq!(song_dir("Big.cue/track0001"), "");
        let mut a = song("A/Big/CD 1/Big (1).cue/track0001", "A", "Big", 1);
        a.disc = 1;
        let mut b = song("A/Big/CD 2/Big (2).cue/track0001", "A", "Big", 1);
        b.disc = 2;
        let idx = Index::build(vec![a, b], 1, 0);
        assert_eq!(idx.albums.len(), 1);
        assert_eq!(idx.albums[0].dir, "A/Big");
        assert_eq!(idx.albums[0].first_dir, "A/Big/CD 1");
    }

    #[test]
    fn same_title_in_two_folders_is_two_albums_with_different_ids() {
        let idx = Index::build(
            vec![
                song("A/Hits 1990/01.flac", "A", "Greatest Hits", 1),
                song("A/Hits 2005/01.flac", "A", "Greatest Hits", 1),
            ],
            1,
            0,
        );
        assert_eq!(idx.albums.len(), 2);
        assert_ne!(idx.albums[0].id, idx.albums[1].id);
        assert_eq!(idx.artists.len(), 1);
        assert_eq!(idx.artists[0].albums.len(), 2);
    }

    #[test]
    fn musicbrainz_ids_group_across_folders() {
        let mut a = song("x/01.flac", "A", "One", 1);
        a.mb_album = "11111111-2222".into();
        let mut b = song("y/02.flac", "A", "One (disc 2)", 2);
        b.mb_album = "11111111-2222".into();
        let idx = Index::build(vec![a, b], 1, 0);
        assert_eq!(idx.albums.len(), 1);
        assert_eq!(idx.albums[0].id, fnv("mb\x0011111111-2222"));
    }

    #[test]
    fn album_artist_wins_and_compilations_are_found() {
        let mut a = song("c/01.flac", "Singer", "Mix", 1);
        a.album_artist = "DJ Example".into();
        let mut b = song("c/02.flac", "Other", "Mix", 2);
        b.album_artist = "DJ Example".into();
        let idx = Index::build(vec![a, b], 1, 0);
        assert_eq!(idx.albums[0].artist_name, "DJ Example");
        assert!(!idx.albums[0].compilation);
        let tracks = idx.album_tracks(idx.albums[0].id).unwrap();
        assert_eq!(tracks.tracks[0].artist, "Singer");

        let idx = Index::build(
            vec![
                song("v/01.flac", "One", "Hits", 1),
                song("v/02.flac", "Two", "Hits", 2),
            ],
            1,
            0,
        );
        assert_eq!(idx.albums[0].artist_name, VARIOUS);
        assert!(idx.albums[0].compilation);

        let mut c = song("w/01.flac", "Three", "More", 1);
        c.album_artist = "various artists".into();
        let idx = Index::build(
            vec![
                c,
                song("v/01.flac", "One", "Hits", 1),
                song("v/02.flac", "Two", "Hits", 2),
            ],
            1,
            0,
        );
        assert!(idx.albums.iter().all(|a| a.compilation));
        assert_eq!(idx.artists.len(), 1);
    }

    #[test]
    fn untagged_files_group_by_folder() {
        let idx = Index::build(
            vec![
                DbSong {
                    uri: "Loose/Field Recordings/a.mp3".into(),
                    ..DbSong::default()
                },
                DbSong {
                    uri: "Loose/Field Recordings/b.mp3".into(),
                    ..DbSong::default()
                },
                DbSong {
                    uri: "root.mp3".into(),
                    ..DbSong::default()
                },
            ],
            1,
            0,
        );
        assert_eq!(idx.albums.len(), 2);
        let fr = idx
            .albums
            .iter()
            .find(|a| a.title == "Field Recordings")
            .unwrap();
        assert_eq!(fr.artist_name, UNKNOWN_ARTIST);
        assert_eq!(fr.tracks[0].title, "a");
        assert!(idx.albums.iter().any(|a| a.title == UNKNOWN_ALBUM));
    }

    #[test]
    fn artists_sort_without_the_and_merge_by_folded_name() {
        let mut beatles = song("b/01.flac", "The Beatles", "Abbey Road", 1);
        beatles.year = Some(1969);
        let mut bowie = song("d/01.flac", "David Bowie", "Low", 1);
        bowie.artist_sort = "Bowie, David".into();
        let idx = Index::build(
            vec![
                song("z/01.flac", "Björk", "Post", 1),
                song("z2/01.flac", "Bjork", "Debut", 1),
                beatles,
                bowie,
                song("n/01.flac", "10cc", "Sheet Music", 1),
            ],
            1,
            0,
        );
        let names: Vec<&str> = idx.artists.iter().map(|a| a.name.as_str()).collect();
        assert_eq!(names, ["The Beatles", "Björk", "David Bowie", "10cc"]);
        assert_eq!(idx.artists[1].albums.len(), 2);
        let copy = idx.browser_copy(|_| (CoverFlag::Unchecked, String::new()), |_| String::new());
        assert_eq!(copy.artists[0].sort, "beatles");
        assert_eq!(
            copy.artists[3].sort, "",
            "same as the folded name: left out"
        );
    }

    #[test]
    fn the_fallback_album_is_the_newest_with_a_picture_then_the_longest() {
        let pick = |v: Vec<(u32, Option<u16>, usize)>| fallback_album(v.into_iter());
        assert_eq!(pick(vec![]), None);
        assert_eq!(
            pick(vec![(1, Some(1999), 12), (2, Some(2015), 8), (3, None, 30)]),
            Some(2)
        );
        assert_eq!(
            pick(vec![
                (5, Some(2001), 9),
                (6, Some(2001), 14),
                (7, Some(2001), 14)
            ]),
            Some(6)
        );
        assert_eq!(pick(vec![(1, None, 40), (2, Some(1970), 3)]), Some(2));
    }

    #[test]
    fn the_browser_copy_points_artists_at_a_photo_or_a_covered_album() {
        let mut a = song("a/old/01.flac", "A", "Old", 1);
        a.year = Some(1990);
        let mut b = song("a/new/01.flac", "A", "New", 1);
        b.year = Some(2010);
        let mut c = song("c/x/01.flac", "C", "X", 1);
        c.year = Some(2000);
        let idx = Index::build(vec![a, b, c], 1, 0);
        let id_of = |t: &str| idx.albums.iter().find(|al| al.title == t).map(|al| al.id);
        let (old, new) = (id_of("Old").unwrap(), id_of("New").unwrap());
        let covered = [old, new];
        let artist_c = idx.artists.iter().find(|a| a.name == "C").unwrap().id;
        let copy = idx.browser_copy(
            |id| {
                if covered.contains(&id) {
                    (CoverFlag::Ok, "0123456789abcdef".to_owned())
                } else {
                    (CoverFlag::Missing, String::new())
                }
            },
            |id| {
                if id == artist_c {
                    "fedcba9876543210".to_owned()
                } else {
                    String::new()
                }
            },
        );
        let by = |n: &str| copy.artists.iter().find(|a| a.name == n).unwrap().clone();
        assert_eq!((by("A").photo.as_str(), by("A").fallback), ("", Some(new)));
        assert_eq!(
            (by("C").photo.as_str(), by("C").fallback),
            ("fedcba9876543210", None)
        );
    }

    #[test]
    fn artist_musicbrainz_ids_come_from_the_album_artist_tag_then_the_track_artist() {
        let mbid = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";
        let mut tagged = song("a/one/01.flac", "A", "One", 1);
        tagged.album_artist = "A".into();
        tagged.mb_album_artist = mbid.to_uppercase();
        let mut plain = song("b/one/01.flac", "B", "Two", 1);
        plain.mb_artist = mbid.into();
        let mut none = song("c/one/01.flac", "C", "Three", 1);
        none.mb_artist = String::new();
        let idx = Index::build(vec![tagged, plain, none], 1, 0);
        let mb = |n: &str| idx.artists.iter().find(|a| a.name == n).unwrap().mb.clone();
        assert_eq!(mb("A"), mbid, "lowercased");
        assert_eq!(mb("B"), mbid);
        assert_eq!(mb("C"), "");
    }

    #[test]
    fn ids_are_stable_whatever_the_order() {
        let songs = vec![
            song("a/01.flac", "A", "One", 1),
            song("a/02.flac", "A", "One", 2),
            song("b/01.flac", "B", "Two", 1),
            song("c/01.flac", "C", "Three", 1),
        ];
        let one = Index::build(songs.clone(), 1, 0);
        let mut rev = songs;
        rev.reverse();
        let two = Index::build(rev, 1, 0);
        let ids = |i: &Index| {
            let mut v: Vec<(u32, String)> =
                i.albums.iter().map(|a| (a.id, a.title.clone())).collect();
            v.sort();
            v
        };
        assert_eq!(ids(&one), ids(&two));
        assert_eq!(one.albums[0].tracks[0].uri, "a/01.flac");
    }

    #[test]
    fn colliding_hashes_are_probed() {
        let mut taken = HashMap::new();
        assert_eq!(claim(5, &mut taken), 5);
        assert_eq!(claim(5, &mut taken), 6);
        assert_eq!(claim(u32::MAX, &mut taken), u32::MAX);
        assert_eq!(claim(u32::MAX, &mut taken), 0);
    }

    #[test]
    fn lookups_and_search_work_after_a_round_trip() {
        let idx = Index::build(
            vec![
                song("a/01.flac", "A", "One", 1),
                DbSong {
                    title: "Café Song".into(),
                    ..song("a/02.flac", "A", "One", 2)
                },
            ],
            7,
            0,
        );
        let json = serde_json::to_string(&idx).unwrap();
        let mut back: Index = serde_json::from_str(&json).unwrap();
        back.relink();
        assert_eq!(back.track_count(), 2);
        let (al, t) = back.track("a/02.flac").unwrap();
        assert_eq!((al.title.as_str(), t.no), ("One", 2));
        let hits = back.search_tracks("CAFE", 10);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].1.uri, "a/02.flac");
        assert!(back.search_tracks("  ", 10).is_empty());
    }

    fn titled(uri: &str, artist: &str, album_artist: &str, album: &str, title: &str) -> DbSong {
        DbSong {
            title: title.into(),
            album_artist: album_artist.into(),
            ..song(uri, artist, album, 1)
        }
    }

    fn hits(idx: &Index, q: &str) -> Vec<String> {
        idx.search_tracks(q, 30)
            .into_iter()
            .map(|(_, t)| t.title)
            .collect()
    }

    fn searchable() -> Index {
        let z = "Zo\u{eb} L\u{e9}v\u{ea}que";
        Index::build(
            vec![
                titled("a/1.flac", z, z, "\u{c9}t\u{e9} Indien", "Harbour Road"),
                titled(
                    "b/1.flac",
                    "Mixer 2",
                    "Various Artists",
                    "Mixed Up",
                    "Mixed 2",
                ),
                titled(
                    "b/2.flac",
                    "Mixer 0",
                    "Various Artists",
                    "Mixed Up",
                    "Mixed 3",
                ),
                titled("c/1.flac", "DJ", "DJ", "Se\u{f1}ales", "Ma\u{f1}ana Road"),
                titled("d/1.flac", "R", "R", "Live", "Rock 'n' Roll & Co."),
            ],
            1,
            0,
        )
    }

    #[test]
    fn track_words_match_in_any_order_and_spacing() {
        let idx = searchable();
        assert_eq!(hits(&idx, "road harbour"), ["Harbour Road"]);
        assert_eq!(hits(&idx, "harbour  road"), ["Harbour Road"]);
        assert_eq!(hits(&idx, "leveque harbour"), ["Harbour Road"]);
        assert_eq!(hits(&idx, "ete indien road"), ["Harbour Road"]);
        assert!(hits(&idx, "leveque").is_empty());
        assert!(hits(&idx, "ete indien").is_empty());
    }

    #[test]
    fn a_guest_artist_finds_the_track() {
        let idx = searchable();
        assert_eq!(hits(&idx, "mixer 2"), ["Mixed 2"]);
        assert_eq!(hits(&idx, "mixer"), ["Mixed 2", "Mixed 3"]);
    }

    #[test]
    fn track_punctuation_and_separate_accent_marks_do_not_matter() {
        let idx = searchable();
        assert_eq!(hits(&idx, "rock n roll and co"), ["Rock 'n' Roll & Co."]);
        assert_eq!(hits(&idx, "Man\u{303}ana Road"), ["Ma\u{f1}ana Road"]);
    }

    #[test]
    fn the_best_tracks_survive_the_limit() {
        let titles = ["Blue Road", "Roadside", "Road", "A Road"];
        let songs = titles
            .iter()
            .enumerate()
            .map(|(i, t)| titled(&format!("a/{i}.flac"), "X", "X", "Y", t))
            .collect();
        let idx = Index::build(songs, 1, 0);
        let got: Vec<String> = idx
            .search_tracks("road", 2)
            .into_iter()
            .map(|(_, t)| t.title)
            .collect();
        assert_eq!(got, ["Road", "Roadside"]);
    }

    #[test]
    fn ids_do_not_depend_on_how_search_reads_a_name() {
        let z = "Sigr\u{fa}n \u{de}\u{f3}rsd\u{f3}ttir & S\u{f8}n";
        let idx = Index::build(
            vec![titled("a/1.flac", z, z, "Rock 'n' Roll #1 [Live]", "T")],
            1,
            0,
        );
        assert_eq!(
            (idx.artists[0].id, idx.albums[0].id),
            (3_534_992_609, 200_596_971)
        );
    }

    #[test]
    fn formats_read_well() {
        assert_eq!(
            describe_format("a/b.flac", "44100:16:2"),
            "FLAC \u{b7} 44.1 kHz \u{b7} 16-bit"
        );
        assert_eq!(
            describe_format("a/b.flac", "96000:24:2"),
            "FLAC \u{b7} 96 kHz \u{b7} 24-bit"
        );
        assert_eq!(
            describe_format("a/b.mp3", "44100:f:2"),
            "MP3 \u{b7} 44.1 kHz"
        );
        assert_eq!(describe_format("a/b", ""), "");
    }
}
