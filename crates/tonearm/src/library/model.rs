//! The index itself, built from MPD's song list. Pure: no I/O, so the grouping rules are
//! unit-tested on made-up songs.
//!
//! Rules:
//! - **Albums** are grouped by MusicBrainz release id when the files have one; otherwise by
//!   the `Album` tag *and* the album folder (a disc folder such as `CD2` or `Disc 2` counts as
//!   its parent), so the discs of one album join while two albums of the same name in
//!   different folders stay apart. A file without an `Album` tag is grouped by its folder.
//! - The **album artist** is the most common `AlbumArtist` tag; without one it is the
//!   `Artist` when all tracks agree, else "Various Artists" (a compilation). An album artist
//!   named "Various Artists" (or "Various") also marks a compilation.
//! - **Ids** are stable across rebuilds and restarts: an album's is a hash of its
//!   MusicBrainz release id, or of its folded album artist and title (a second album of the
//!   same artist and title adds its folder to the hash); an artist's is a hash of the folded
//!   name, so "Björk" and "Bjork" are one artist. Hash collisions are resolved by probing in a
//!   fixed order.
//! - **Sort names**: the `AlbumArtistSort` / `ArtistSort` tag when present, else the folded
//!   name with a leading "The" moved away.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use tonearm_proto::library::{
    AlbumTracks, CoverFlag, IndexAlbum, IndexArtist, LibTrack, LibraryIndex, bucket, fold,
    letter_rank, sort_key,
};

/// Bumped when the snapshot's shape or the grouping rules change: an older snapshot is
/// rebuilt instead of loaded.
pub const FORMAT: u32 = 4;
/// The album artist of a compilation without an `AlbumArtist` tag.
pub const VARIOUS: &str = "Various Artists";
pub const UNKNOWN_ARTIST: &str = "Unknown artist";
pub const UNKNOWN_ALBUM: &str = "Unknown album";

/// One file of MPD's database, with the tags the index uses.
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
    /// MPD's `Format`: `44100:16:2`.
    pub format: String,
    pub mb_album: String,
    pub mb_track: String,
    pub genre: String,
    /// `MUSICBRAINZ_ALBUMARTISTID` and `MUSICBRAINZ_ARTISTID`.
    pub mb_album_artist: String,
    pub mb_artist: String,
    /// `Last-Modified` as MPD writes it (ISO 8601).
    pub modified: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    pub uri: String,
    pub title: String,
    /// The track's artist (may differ from the album artist).
    pub artist: String,
    pub disc: u16,
    pub no: u16,
    pub ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb_track: String,
    /// MPD's `Format` (`44100:16:2`), for the duplicate finder's quality ranking.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub fmt: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Album {
    pub id: u32,
    pub title: String,
    pub artist: u32,
    pub artist_name: String,
    pub year: Option<u16>,
    /// The album's folder (relative to the music root; the parent of disc folders).
    pub dir: String,
    /// The folder of its first track (where an embedded or folder picture is looked for first).
    pub first_dir: String,
    pub compilation: bool,
    pub discs: u16,
    pub format: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb_album: String,
    /// Latest `Last-Modified` of its files (what the cover cache is keyed by).
    pub modified: String,
    /// In disc and track order.
    pub tracks: Vec<Track>,
}

impl Album {
    pub fn secs(&self) -> u32 {
        let ms: u64 = self.tracks.iter().map(|t| u64::from(t.ms)).sum();
        u32::try_from(ms / 1000).unwrap_or(u32::MAX)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Artist {
    pub id: u32,
    pub name: String,
    /// Sort key ([`sort_key`]); the A-Z order.
    pub sort: String,
    /// Oldest first.
    pub albums: Vec<u32>,
    /// The artist's MusicBrainz id when the files carry one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb: String,
}

/// The whole library. Serialised as the disk snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Index {
    pub format: u32,
    /// MPD's `db_update` (`stats`) when it was built: unchanged means the snapshot is current.
    pub db_update: u64,
    /// Unix time in ms.
    pub built_ms: u64,
    pub build_ms: u32,
    /// In A-Z order.
    pub artists: Vec<Artist>,
    /// In artist order, then oldest first.
    pub albums: Vec<Album>,
    #[serde(skip)]
    lookup: Lookup,
}

/// Lookups rebuilt after loading (never saved).
#[derive(Debug, Clone, Default)]
struct Lookup {
    album: HashMap<u32, usize>,
    artist: HashMap<u32, usize>,
    /// uri -> (album index, track index)
    track: HashMap<String, (usize, usize)>,
    /// Folded track titles, in (album, track) order, for search.
    titles: Vec<(usize, usize, String)>,
}

/// 32-bit FNV-1a: small, stable, and the same on every platform.
pub fn fnv(s: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in s.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// The folder of a path (`""` for a file at the root).
pub fn parent(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// Files MPD opens as a folder of tracks: a CUE sheet (`Album.cue/track0001`), a cue sheet
/// embedded in the audio file (`Album.flac/track0001`), game music.
const CONTAINERS: [&str; 15] = [
    "cue", "flac", "ape", "wv", "wav", "tta", "m4a", "mp3", "ogg", "opus", "iso", "sid", "nsf",
    "gbs", "spc",
];

/// The folder a song's file is in. A track of a CUE sheet (or of a cue sheet embedded in the
/// file) is listed under the sheet as if it were a folder: its folder is the sheet's.
pub fn song_dir(uri: &str) -> &str {
    let dir = parent(uri);
    let last = dir.rsplit('/').next().unwrap_or(dir);
    let container = last.rsplit_once('.').is_some_and(|(stem, ext)| {
        !stem.is_empty() && CONTAINERS.contains(&ext.to_ascii_lowercase().as_str())
    });
    if container { parent(dir) } else { dir }
}

/// `CD2`, `cd 1`, `Disc 2`, `Disk03`, `disc_1`: a disc folder inside an album folder.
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

/// An album's folder: the folder of its files, or the parent of a disc folder.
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

/// "FLAC · 44.1 kHz · 16-bit" from an extension and MPD's `Format`.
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

/// The most common non-empty value (the first seen wins a tie).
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

/// Resolve `want` against `taken` by probing, in a fixed order.
fn claim(want: u32, taken: &mut HashMap<u32, ()>) -> u32 {
    let mut id = want;
    while taken.contains_key(&id) {
        id = id.wrapping_add(1);
    }
    taken.insert(id, ());
    id
}

impl Index {
    /// Build the index from MPD's songs (any order).
    pub fn build(songs: Vec<DbSong>, db_update: u64, built_ms: u64) -> Self {
        // 1. Group into albums.
        let mut groups: Vec<Vec<DbSong>> = Vec::new();
        let mut by_key: HashMap<String, usize> = HashMap::new();
        for s in songs {
            if s.uri.contains("://") {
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

        // 2. Each group becomes an album (ids are given below).
        struct Draft {
            base: u32,
            base_text: String,
            album: Album,
            artist_sort_tag: String,
            artist_mb: String,
        }
        let mut drafts: Vec<Draft> = groups
            .into_iter()
            .map(|mut g| {
                g.sort_by(|a, b| {
                    (a.disc.max(1), a.track, &a.uri).cmp(&(b.disc.max(1), b.track, &b.uri))
                });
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
                    (None, None) if artists.is_empty() => {
                        (UNKNOWN_ARTIST.to_owned(), false, String::new())
                    }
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
                        modified,
                        tracks,
                    },
                    artist_sort_tag: sort_tag,
                    artist_mb,
                }
            })
            .collect();

        // 3. Album ids: in a fixed order, so the same library always gets the same ids.
        drafts.sort_by(|a, b| (&a.base_text, &a.album.dir).cmp(&(&b.base_text, &b.album.dir)));
        let mut taken = HashMap::new();
        let mut prev_text: Option<String> = None;
        for d in &mut drafts {
            let want = if prev_text.as_deref() == Some(d.base_text.as_str()) {
                // Same artist and title as the album before: the folder tells them apart.
                fnv(&format!("{}\0{}", d.base_text, d.album.dir))
            } else {
                d.base
            };
            prev_text = Some(d.base_text.clone());
            d.album.id = claim(want, &mut taken);
        }

        // 4. Artists (album artists), merged by folded name.
        let mut artists: Vec<Artist> = Vec::new();
        let mut artist_of: HashMap<String, usize> = HashMap::new();
        let mut taken = HashMap::new();
        // Spellings of one folded name: the most used wins, then the one with accents
        // ("Björk" over "Bjork"), then the first in byte order. A fixed order for the ids too.
        let mut spellings: HashMap<String, HashMap<(String, String), usize>> = HashMap::new();
        let mut mbs: HashMap<String, Vec<&str>> = HashMap::new();
        for d in &drafts {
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

        // 5. Order: artists in rail order (A-Z, then `#` for names that do not start with a
        // letter), albums by artist then year then title.
        artists.sort_by_cached_key(|a| {
            (
                letter_rank(bucket(&a.sort)),
                a.sort.clone(),
                a.name.clone(),
                a.id,
            )
        });
        let rank: HashMap<u32, usize> =
            artists.iter().enumerate().map(|(i, a)| (a.id, i)).collect();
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

    /// Rebuild the lookups (after [`Self::build`] or loading a snapshot).
    pub fn relink(&mut self) {
        let mut l = Lookup::default();
        for (i, a) in self.albums.iter().enumerate() {
            l.album.insert(a.id, i);
            for (j, t) in a.tracks.iter().enumerate() {
                l.track.insert(t.uri.clone(), (i, j));
                l.titles.push((i, j, fold(&t.title)));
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

    /// The album and track of a path.
    pub fn track(&self, uri: &str) -> Option<(&Album, &Track)> {
        let &(i, j) = self.lookup.track.get(uri)?;
        let al = &self.albums[i];
        Some((al, &al.tracks[j]))
    }

    /// The index without the tracks at `hidden` paths: albums left empty and artists left
    /// without albums go too. Ids stay what they were.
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

    /// The tracks of an album as the browser gets them.
    pub fn album_tracks(&self, id: u32) -> Option<AlbumTracks> {
        let al = self.album(id)?;
        Some(AlbumTracks {
            album: id,
            tracks: al.tracks.iter().map(|t| lib_track(al, t)).collect(),
        })
    }

    /// Tracks whose folded title contains the folded query, at most `limit`.
    pub fn search_tracks(&self, q: &str, limit: usize) -> Vec<(u32, LibTrack)> {
        let q = fold(q.trim());
        if q.is_empty() {
            return Vec::new();
        }
        self.lookup
            .titles
            .iter()
            .filter(|(_, _, t)| t.contains(&q))
            .take(limit)
            .map(|&(i, j, _)| {
                let al = &self.albums[i];
                (al.id, lib_track(al, &al.tracks[j]))
            })
            .collect()
    }

    /// The browser copy (no tracks); `cover` gives each album's cover state and version,
    /// `photo` each artist's photo version (empty for none).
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
                })
                .collect(),
        }
    }
}

/// The album whose cover stands in for an artist's photo, from `(id, year, tracks)` of the
/// albums that have a picture: the newest by year (an album without a year is the oldest),
/// ties by most tracks, then by the lower id so the choice never flips.
pub fn fallback_album(albums: impl Iterator<Item = (u32, Option<u16>, usize)>) -> Option<u32> {
    albums
        .max_by_key(|&(id, year, tracks)| (year.unwrap_or(0), tracks, std::cmp::Reverse(id)))
        .map(|(id, _, _)| id)
}

fn lib_track(al: &Album, t: &Track) -> LibTrack {
    LibTrack {
        uri: t.uri.clone(),
        title: t.title.clone(),
        disc: t.disc,
        no: t.no,
        ms: t.ms,
        artist: if t.artist.is_empty() || fold(&t.artist) == fold(&al.artist_name) {
            String::new()
        } else {
            t.artist.clone()
        },
    }
}

/// File name without folders and extension.
fn file_stem(uri: &str) -> &str {
    let name = uri.rsplit('/').next().unwrap_or(uri);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 5 => stem,
        _ => name,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    /// MPD lists the tracks of a CUE sheet under the sheet, as if it were a folder (seen on a
    /// real library: `Album/CD 1/Album (1).cue/track0001`).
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
        // Each track names its own artist, since it is not the album artist.
        assert_eq!(tracks.tracks[0].artist, "Singer");

        // No album artist, several artists: a compilation.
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

        // "Various" as album artist is a compilation too, and merges with "Various Artists".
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
        // Rail order: names that do not start with a letter come last, under `#`.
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
        // Same year: the album with more tracks; still tied: the lower id.
        assert_eq!(
            pick(vec![
                (5, Some(2001), 9),
                (6, Some(2001), 14),
                (7, Some(2001), 14)
            ]),
            Some(6)
        );
        // An album without a year is the oldest.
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
        // A photo wins; the fallback is left out. (C's only album has no picture anyway.)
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
