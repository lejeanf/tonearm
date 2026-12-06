//! Made-up sample data for the design previews. Every name is invented. It is generated
//! from small word lists so it costs few bytes; M2 replaces it with real library queries
//! behind the same shapes, and the "Preview" pill in the top bar goes away with it.

use std::sync::OnceLock;

pub struct Artist {
    pub id: u32,
    pub name: &'static str,
}

/// What the cover finder works on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CoverState {
    Ok,
    Missing,
    LowRes,
    /// Missing and queued for the weekly re-check.
    Wanted,
    /// Marked by the user: there is no cover to find.
    NoCover,
}

impl CoverState {
    pub fn has_image(self) -> bool {
        matches!(self, CoverState::Ok | CoverState::LowRes)
    }
}

pub struct Album {
    pub id: u32,
    pub artist: u32,
    pub title: String,
    pub year: u16,
    pub cover: CoverState,
    pub format: &'static str,
    pub tracks: u8,
}

pub struct Library {
    pub artists: Vec<Artist>,
    pub albums: Vec<Album>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Track {
    pub no: u8,
    pub title: String,
    pub secs: u16,
}

const ARTISTS: [&str; 40] = [
    "Aurelia Vance",
    "Amber Hollow",
    "Bellwether",
    "Blue Cairn",
    "Cedar & Salt",
    "Corvid Park",
    "Dorothea Lane",
    "Drift Meridian",
    "Elm Station",
    "Ember Quartet",
    "Fable Harbour",
    "Fenwick Trio",
    "Gilded Moth",
    "Grey Lantern",
    "Halcyon Row",
    "Hollis Marsh",
    "Isla Brandt",
    "Ivory Tide",
    "Juniper Wells",
    "Jory & the Kites",
    "Kestrel Hill",
    "Kiln Orchestra",
    "Lumen Park",
    "Lowtide",
    "Marlowe Finch",
    "Moss Cathedral",
    "Nine Orchard",
    "Nova Pell",
    "Orla Keene",
    "Osier",
    "Pale Meridian",
    "Pinewood Set",
    "Quill & Anchor",
    "Rowan Fields",
    "Saffron Day",
    "Thistle Hart",
    "Umber Choir",
    "Vesper Lane",
    "Wren Atlas",
    "3 Fathoms",
];

const ADJ: [&str; 12] = [
    "Quiet", "Golden", "Paper", "Northern", "Slow", "Glass", "Hollow", "Evening", "Salt",
    "Distant", "Velvet", "Winter",
];
const NOUN: [&str; 12] = [
    "Harbour", "Orchard", "Signals", "Weather", "Rooms", "Meadow", "Lantern", "Letters", "Tides",
    "Gardens", "Atlas", "Hours",
];
const FORMATS: [&str; 4] = [
    "FLAC · 44.1 kHz · 16-bit",
    "FLAC · 96 kHz · 24-bit",
    "FLAC · 48 kHz · 24-bit",
    "MP3 · 320 kbps",
];

pub fn library() -> &'static Library {
    static LIB: OnceLock<Library> = OnceLock::new();
    LIB.get_or_init(|| {
        let mut albums = Vec::new();
        for (i, _) in ARTISTS.iter().enumerate() {
            for j in 0..1 + (i * 7) % 5 {
                let k = albums.len();
                // Exactly 12 missing, 4 low-res, 2 wanted and 2 "no cover exists" out of 120.
                let cover = match (k % 10, k % 30, k % 60) {
                    (3, _, _) => CoverState::Missing,
                    (_, 7, _) => CoverState::LowRes,
                    (_, _, 11) => CoverState::Wanted,
                    (_, _, 25) => CoverState::NoCover,
                    _ => CoverState::Ok,
                };
                albums.push(Album {
                    id: k as u32,
                    artist: i as u32,
                    title: format!("{} {}", ADJ[(k * 7 + j * 3) % 12], NOUN[(k * 5 + i) % 12]),
                    year: 1970 + ((i * 13 + j * 17) % 50) as u16,
                    cover,
                    format: FORMATS[if k % 7 == 0 {
                        1
                    } else if k % 11 == 0 {
                        3
                    } else {
                        0
                    }],
                    tracks: 6 + ((k * 5) % 7) as u8,
                });
            }
        }
        let artists = ARTISTS
            .iter()
            .enumerate()
            .map(|(i, name)| Artist { id: i as u32, name })
            .collect();
        Library { artists, albums }
    })
}

impl Library {
    pub fn artist(&self, id: u32) -> Option<&Artist> {
        self.artists.get(id as usize)
    }

    pub fn album(&self, id: u32) -> Option<&Album> {
        self.albums.get(id as usize)
    }

    /// Oldest first, which is how the artist page lists them.
    pub fn albums_of(&self, artist: u32) -> Vec<&Album> {
        let mut v: Vec<&Album> = self.albums.iter().filter(|a| a.artist == artist).collect();
        v.sort_by_key(|a| (a.year, a.id));
        v
    }

    pub fn artist_name(&self, id: u32) -> &'static str {
        self.artist(id).map_or("Unknown", |a| a.name)
    }
}

pub fn track(album: &Album, no: u8) -> Track {
    let a = album.id as usize;
    let n = no as usize;
    Track {
        no,
        title: format!("{} {}", ADJ[(a * 3 + n * 7) % 12], NOUN[(a + n * 5) % 12]),
        secs: 150 + ((a * 37 + n * 53) % 210) as u16,
    }
}

pub fn tracks(album: &Album) -> Vec<Track> {
    (1..=album.tracks).map(|n| track(album, n)).collect()
}

/// "3:07".
pub fn fmt_secs(s: u16) -> String {
    format!("{}:{:02}", s / 60, s % 60)
}

/// "1 h 12 min" / "42 min".
pub fn fmt_total(secs: u32) -> String {
    let m = (secs + 30) / 60;
    if m >= 60 {
        format!("{} h {:02} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

pub const LETTERS: [char; 27] = [
    'A', 'B', 'C', 'D', 'E', 'F', 'G', 'H', 'I', 'J', 'K', 'L', 'M', 'N', 'O', 'P', 'Q', 'R', 'S',
    'T', 'U', 'V', 'W', 'X', 'Y', 'Z', '#',
];

/// The rail letter an artist is filed under; everything that is not a letter goes to `#`.
pub fn letter(name: &str) -> char {
    match name.chars().next() {
        Some(c) if c.is_ascii_alphabetic() => c.to_ascii_uppercase(),
        _ => '#',
    }
}

/// First artist at or after `letter` in rail order, so tapping a dimmed letter still jumps.
pub fn first_artist_from(lib: &Library, letter_idx: usize) -> Option<u32> {
    let rank = |c: char| LETTERS.iter().position(|&l| l == c).unwrap_or(26);
    lib.artists
        .iter()
        .find(|a| rank(letter(a.name)) >= letter_idx)
        .map(|a| a.id)
}

/// Two initials for avatars and cover placeholders.
pub fn initials(name: &str) -> String {
    name.split_whitespace()
        .filter(|w| w.chars().next().is_some_and(char::is_alphanumeric))
        .take(2)
        .filter_map(|w| w.chars().next())
        .flat_map(char::to_uppercase)
        .collect()
}

/// Stable colour from a name: the same artist always gets the same hue.
pub fn hue(name: &str) -> u32 {
    name.bytes()
        .fold(7u32, |h, b| h.wrapping_mul(31).wrapping_add(u32::from(b)))
        % 360
}

pub struct Hits<'a> {
    pub artists: Vec<&'a Artist>,
    pub albums: Vec<&'a Album>,
    pub tracks: Vec<(&'a Album, Track)>,
}

/// Case-insensitive substring search, at most `LIMIT` per group.
pub fn search<'a>(lib: &'a Library, q: &str) -> Hits<'a> {
    const LIMIT: usize = 5;
    let q = q.trim().to_lowercase();
    let hit = |s: &str| s.to_lowercase().contains(&q);
    let artists = lib
        .artists
        .iter()
        .filter(|a| hit(a.name))
        .take(LIMIT)
        .collect();
    let albums = lib
        .albums
        .iter()
        .filter(|a| hit(&a.title))
        .take(LIMIT)
        .collect();
    let mut tracks = Vec::new();
    // Tracks are only searched from two characters on: one letter matches almost everything.
    if q.chars().count() >= 2 {
        'outer: for al in &lib.albums {
            for n in 1..=al.tracks {
                let t = track(al, n);
                if hit(&t.title) {
                    tracks.push((al, t));
                    if tracks.len() == LIMIT {
                        break 'outer;
                    }
                }
            }
        }
    }
    Hits {
        artists,
        albums,
        tracks,
    }
}

/// (name, (album, track) pairs) for the starting playlists.
pub fn playlist_seeds() -> Vec<(&'static str, Vec<(u32, u8)>)> {
    [
        ("Morning", 12, 3),
        ("Dinner", 18, 7),
        ("Long drive", 25, 11),
        ("Focus", 9, 5),
    ]
    .into_iter()
    .map(|(name, n, step)| {
        let items = (0..n)
            .map(|i| {
                let al = (i * step + n) % library().albums.len();
                (al as u32, 1 + (i % 6) as u8)
            })
            .collect();
        (name, items)
    })
    .collect()
}

pub fn playlist_secs(items: &[(u32, u8)]) -> u32 {
    let lib = library();
    items
        .iter()
        .filter_map(|&(al, n)| lib.album(al).map(|a| u32::from(track(a, n).secs)))
        .sum()
}

/// Lidarr search results: (name, "Artist" | "Album", year).
pub const CATALOGUE: [(&str, &str, u16); 8] = [
    ("Aster Quill", "Artist", 0),
    ("Salt Meadow", "Album", 2019),
    ("Brindle Coast", "Artist", 0),
    ("Low Water Letters", "Album", 2007),
    ("Marlowe Finch", "Artist", 0),
    ("Orchard Weather", "Album", 1994),
    ("Pale Lantern", "Album", 2015),
    ("The Hollow Kites", "Artist", 0),
];

/// One release in an artist's discography (sample data for the album picker).
/// `kind` indexes `RELEASE_KINDS`; `status` is 0 free, 1 already in the library, 2 requested.
#[derive(Clone, Copy)]
pub struct Release {
    pub title: &'static str,
    pub kind: u8,
    pub year: u16,
    pub tracks: u8,
    pub status: u8,
}

pub const RELEASE_KINDS: [&str; 4] = ["Albums", "EPs", "Singles", "Live / compilations"];

const fn rel(title: &'static str, kind: u8, year: u16, tracks: u8, status: u8) -> Release {
    Release {
        title,
        kind,
        year,
        tracks,
        status,
    }
}

const DISCO_A: [Release; 11] = [
    rel("First Light", 0, 2004, 11, 1),
    rel("Paper Orchard", 0, 2008, 12, 0),
    rel("The Long Thaw", 0, 2013, 10, 0),
    rel("Harbour Songs", 0, 2019, 13, 0),
    rel("Small Hours", 1, 2010, 5, 0),
    rel("Winter Sketches", 1, 2016, 6, 0),
    rel("Lantern", 2, 2012, 2, 0),
    rel("Salt Road", 2, 2018, 2, 0),
    rel("Live at the Granary", 3, 2015, 14, 0),
    rel("Rarities 2004-2014", 3, 2017, 18, 0),
    rel("Radio Sessions", 3, 2021, 8, 2),
];

const DISCO_B: [Release; 9] = [
    rel("Brindle", 0, 1999, 10, 0),
    rel("Low Tide Radio", 0, 2003, 12, 0),
    rel("Cartography", 0, 2011, 11, 0),
    rel("Evenfall", 1, 2001, 4, 0),
    rel("Margins", 1, 2007, 6, 0),
    rel("Wren", 2, 2000, 2, 0),
    rel("Greatest Tides", 3, 2014, 20, 0),
    rel("Live in Dunmore", 3, 2016, 12, 0),
    rel("Unplugged", 3, 2020, 9, 0),
];

/// Sample discography for catalogue entry `i` (only two artists have one; the rest reuse it).
pub fn discography(i: usize) -> &'static [Release] {
    if i == 2 { &DISCO_B } else { &DISCO_A }
}

/// In progress: (name, step 0..=3, download percent).
pub const IN_PROGRESS: [(&str, u8, u8); 3] = [
    ("Velvet Atlas · Marlowe Finch", 1, 63),
    ("Glass Tides · Nova Pell", 2, 100),
    ("Quiet Gardens · Elm Station", 0, 0),
];

/// (time, source, message) for the activity log.
pub const ACTIVITY: [(&str, &str, &str); 12] = [
    (
        "07:42",
        "Automations",
        "Coffee rule: monitors on, playing Morning",
    ),
    (
        "07:41",
        "Room audio",
        "Monitors on (cuemix-web answered in 38 ms)",
    ),
    (
        "07:12",
        "Library",
        "Rescan finished: 40 artists, 120 albums",
    ),
    ("07:10", "Library", "Rescan started (every 6 hours)"),
    (
        "Yesterday 22:05",
        "Room audio",
        "Headphones off: faded to silence",
    ),
    (
        "Yesterday 21:30",
        "Requests",
        "Imported: Salt Meadow · Aster Quill",
    ),
    (
        "Yesterday 21:14",
        "Requests",
        "Downloading: Salt Meadow (63 %)",
    ),
    (
        "Yesterday 20:58",
        "Player",
        "Playing Long drive on Analog output",
    ),
    (
        "Yesterday 20:57",
        "Requests",
        "Requested: Salt Meadow · Aster Quill",
    ),
    (
        "Yesterday 09:00",
        "Library",
        "Weekly cover re-check: 2 wanted albums, 0 found",
    ),
    (
        "Mon 07:30",
        "Automations",
        "Coffee rule skipped: already ran today",
    ),
    ("Mon 06:00", "Player", "Server started"),
];
pub const SOURCES: [&str; 5] = ["Player", "Library", "Requests", "Automations", "Room audio"];

// ---------------------------------------------------------------- radio directory

/// (name, genre, country, language, codec) of the sample radio-browser results.
pub const STATIONS: [(&str, &str, &str, &str, &str); 16] = [
    ("Harbour FM", "Jazz", "Norway", "Norwegian", "AAC 128 kbps"),
    (
        "Night Signal",
        "Electronic",
        "Germany",
        "German",
        "MP3 192 kbps",
    ),
    ("Morning Radio", "Pop", "France", "French", "AAC 96 kbps"),
    (
        "Lantern Classical",
        "Classical",
        "Austria",
        "German",
        "FLAC",
    ),
    (
        "Salt Marsh Radio",
        "Folk",
        "Ireland",
        "English",
        "MP3 128 kbps",
    ),
    (
        "Velvet Hour",
        "Soul",
        "United Kingdom",
        "English",
        "AAC 128 kbps",
    ),
    ("Paper Moon", "Jazz", "France", "French", "MP3 128 kbps"),
    (
        "Slow Orchard",
        "Ambient",
        "Netherlands",
        "Dutch",
        "AAC 64 kbps",
    ),
    (
        "Glass Wave",
        "Electronic",
        "Netherlands",
        "Dutch",
        "AAC 128 kbps",
    ),
    (
        "Northern Rooms",
        "Rock",
        "Sweden",
        "Swedish",
        "MP3 192 kbps",
    ),
    (
        "Winter Garden",
        "Classical",
        "Germany",
        "German",
        "AAC 256 kbps",
    ),
    ("Golden Tides", "Pop", "Spain", "Spanish", "MP3 128 kbps"),
    (
        "Distant Letters",
        "Talk",
        "United Kingdom",
        "English",
        "AAC 64 kbps",
    ),
    ("Hollow Atlas", "Rock", "Ireland", "English", "MP3 128 kbps"),
    (
        "Evening Meadow",
        "Folk",
        "Norway",
        "Norwegian",
        "AAC 96 kbps",
    ),
    ("Quiet Signals", "Ambient", "Sweden", "Swedish", "FLAC"),
];

/// "Jazz · Norway · AAC 128 kbps".
pub fn station_meta(i: usize) -> String {
    let (_, genre, country, _, codec) = STATIONS[i];
    format!("{genre} · {country} · {codec}")
}

/// What the directory would hand over for a station (sample values, documentation names only).
pub struct StationDetail {
    pub name: String,
    pub url: String,
    /// Set when the directory listed a playlist (.pls / .m3u) that was resolved to `url`.
    pub resolved_from: Option<String>,
    pub homepage: String,
    pub tags: String,
    pub country: String,
    pub language: String,
    pub codec: String,
    pub bitrate: String,
}

pub fn station_detail(i: usize) -> StationDetail {
    let (name, genre, country, language, codec) = STATIONS[i];
    let slug: String = name
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    let mut parts = codec.split(' ');
    let c = parts.next().unwrap_or("MP3").to_owned();
    let bitrate = parts.next().unwrap_or("").to_owned();
    StationDetail {
        name: name.to_owned(),
        url: format!("https://stream.example.com/{slug}"),
        resolved_from: i
            .is_multiple_of(3)
            .then(|| format!("https://stream.example.com/{slug}.pls")),
        homepage: format!("https://www.example.com/{slug}"),
        tags: genre.to_lowercase(),
        country: country.to_owned(),
        language: language.to_owned(),
        codec: c,
        bitrate,
    }
}

// ---------------------------------------------------------------- versions

/// One entry of the version list on the Updates page.
///
/// M2/M6: this maps to cuemix-style update endpoints plus the signed updater. The list comes
/// from GitHub releases, filtered by channel (Stable hides pre-releases), and only signed
/// releases are installable. Everything here is sample data; the real build version is
/// shown on About only.
pub struct Version {
    pub version: &'static str,
    pub date: &'static str,
    pub beta: bool,
    /// "Latest", "Previous" or empty; the Beta tag follows `beta`.
    pub tag: &'static str,
    pub summary: &'static str,
    pub notes: &'static [&'static str],
}

/// Newest first. Index of the sample installed version: `INSTALLED`.
pub const VERSIONS: [Version; 7] = [
    Version {
        version: "0.8.0-beta.2",
        date: "2026-12-01",
        beta: true,
        tag: "",
        summary: "Cover finder from the album page and radio lookups",
        notes: &[
            "Find or replace a cover straight from the album header",
            "Paste a stream address to find a radio",
            "Folder browser for the music root",
        ],
    },
    Version {
        version: "0.7.1-beta.1",
        date: "2026-11-24",
        beta: true,
        tag: "",
        summary: "Faster library scan",
        notes: &[
            "Scans only changed folders",
            "Fixes a crash on empty playlists",
        ],
    },
    Version {
        version: "0.7.0",
        date: "2026-11-10",
        beta: false,
        tag: "Latest",
        summary: "Queue page and automations",
        notes: &[
            "New Queue page with history",
            "Automations with a plain-English summary",
            "Devices page for Shelly plugs",
        ],
    },
    Version {
        version: "0.6.0",
        date: "2026-10-06",
        beta: false,
        tag: "",
        summary: "Radios and requests",
        notes: &[
            "Radio favourites and directory search",
            "Request albums through Lidarr",
        ],
    },
    Version {
        version: "0.5.2",
        date: "2026-09-15",
        beta: false,
        tag: "Previous",
        summary: "Bug fixes",
        notes: &[
            "Fixes reconnect after a Wi-Fi drop",
            "Fixes the volume knob on iOS",
        ],
    },
    Version {
        version: "0.5.0",
        date: "2026-08-20",
        beta: false,
        tag: "",
        summary: "Cover art overview",
        notes: &["Missing covers overview", "Cover sources settings"],
    },
    Version {
        version: "0.4.0",
        date: "2026-07-02",
        beta: false,
        tag: "",
        summary: "First library browser",
        notes: &["Artists, albums and playlists", "Search"],
    },
];

/// Index into `VERSIONS` of the version installed at the start.
pub const INSTALLED: usize = 3;

// ---------------------------------------------------------------- root folder browser

/// Sample folder tree for the root folder browser.
///
/// Later milestones: the server lists directories only below configured **browse roots**
/// (the mounted share paths), never the whole filesystem, and only for an admin when an
/// admin token is set. Applying a new root rewrites MPD's `music_directory` through
/// Tonearm's managed MPD config and restarts MPD (M6). Lidarr's root folder must match;
/// the UI warns when it does not.
pub const BROWSE_ROOTS: [&str; 2] = ["/srv", "/mnt/share"];
/// The root folder Lidarr is configured with (sample).
pub const LIDARR_ROOT: &str = "/srv/music";

const TREE: [(&str, &[&str]); 7] = [
    ("/srv", &["music", "music2"]),
    (
        "/srv/music",
        &["Albums", "Compilations", "Live", "Podcasts"],
    ),
    ("/srv/music2", &["Jazz", "Rock"]),
    ("/mnt/share", &["Music", "Backups"]),
    ("/mnt/share/Music", &["Classical", "Pop"]),
    ("/srv/music/Albums", &[]),
    ("/mnt/share/Backups", &[]),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FolderCheck {
    Ok,
    NotFound,
    NotReadable,
    /// Not below a browse root.
    Outside,
}

/// Trim, drop trailing slashes.
pub fn normalize_path(p: &str) -> String {
    let t = p.trim().trim_end_matches('/');
    if t.is_empty() {
        "/".to_owned()
    } else {
        t.to_owned()
    }
}

fn exists(p: &str) -> bool {
    TREE.iter()
        .any(|(k, kids)| *k == p || kids.iter().any(|c| format!("{k}/{c}") == p))
}

pub fn check_folder(raw: &str) -> FolderCheck {
    let p = normalize_path(raw);
    let inside = BROWSE_ROOTS
        .iter()
        .any(|r| p == *r || p.starts_with(&format!("{r}/")));
    if !inside {
        FolderCheck::Outside
    } else if !exists(&p) {
        FolderCheck::NotFound
    } else if p == "/mnt/share/Backups" {
        FolderCheck::NotReadable
    } else {
        FolderCheck::Ok
    }
}

pub fn subfolders(raw: &str) -> Vec<&'static str> {
    let p = normalize_path(raw);
    TREE.iter()
        .find(|(k, _)| *k == p)
        .map(|(_, kids)| kids.to_vec())
        .unwrap_or_default()
}

/// The folder above, unless `raw` is a browse root (the browser never goes higher).
pub fn folder_parent(raw: &str) -> Option<String> {
    let p = normalize_path(raw);
    if BROWSE_ROOTS.contains(&p.as_str()) {
        return None;
    }
    p.rfind('/').filter(|&i| i > 0).map(|i| p[..i].to_owned())
}

pub fn free_space(raw: &str) -> &'static str {
    if normalize_path(raw).starts_with("/mnt/share") {
        "3.4 TB free"
    } else {
        "1.2 TB free"
    }
}

const STREAM_EXTS: [&str; 8] = [
    ".mp3", ".aac", ".pls", ".m3u", ".m3u8", ".ogg", ".opus", ".flac",
];

/// Does the search text look like a stream address? Accepts surrounding whitespace (a paste),
/// any `scheme://host...`, or a bare `host/path` ending in a stream-ish extension.
/// Returns the trimmed text.
pub fn looks_like_url(q: &str) -> Option<String> {
    let t = q.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    let l = t.to_lowercase();
    let scheme = l
        .find("://")
        .is_some_and(|i| i > 0 && l[..i].chars().all(|c| c.is_ascii_alphabetic()));
    let bare = l.contains('.')
        && STREAM_EXTS
            .iter()
            .any(|e| l.split(['?', '#']).next().is_some_and(|p| p.ends_with(e)));
    (scheme || bare).then(|| t.to_owned())
}

/// Host part of a URL, lowercase, without scheme, credentials, port or path.
pub fn url_host(u: &str) -> String {
    let l = u.trim().to_lowercase();
    let rest = l.split("://").last().unwrap_or("");
    let auth = rest.split(['/', '?', '#']).next().unwrap_or("");
    let auth = auth.rsplit('@').next().unwrap_or("");
    if auth.starts_with('[') {
        return auth
            .split(']')
            .next()
            .map_or(String::new(), |h| format!("{h}]"));
    }
    auth.split(':').next().unwrap_or("").to_owned()
}

/// Local-network hosts that streams must never point at (the server refuses these too).
pub fn is_local_host(h: &str) -> bool {
    if h == "localhost" || h.ends_with(".local") || h.ends_with(".localhost") || h == "[::1]" {
        return true;
    }
    let o: Vec<u8> = h.split('.').filter_map(|p| p.parse().ok()).collect();
    o.len() == 4
        && (o[0] == 10
            || o[0] == 127
            || o[0] == 0
            || (o[0] == 192 && o[1] == 168)
            || (o[0] == 169 && o[1] == 254)
            || (o[0] == 172 && (16..32).contains(&o[1])))
}

/// What Tonearm could read from a stream that is not in the directory.
#[derive(Clone, PartialEq)]
pub struct Detected {
    pub url: String,
    pub name: String,
    pub genre: String,
    pub homepage: String,
    pub codec: String,
    pub bitrate: String,
}

impl Detected {
    /// "Unknown station · AAC 128 kbps".
    pub fn summary(&self) -> String {
        let n = if self.name.is_empty() {
            "Unknown station"
        } else {
            &self.name
        };
        format!("{n} \u{b7} {} {} kbps", self.codec, self.bitrate)
    }
}

pub enum Lookup {
    /// Index into `STATIONS`.
    Match(usize),
    Unknown(Detected),
    Refused(&'static str),
}

/// Look a pasted stream URL up. Shaped like the future server call.
///
/// M5: the server does all of this through its SSRF guard; the browser never contacts the
/// stream. Order: refuse non-http(s) and local hosts; resolve a `.pls`/`.m3u` to its first
/// stream; ask radio-browser `stations/byurl` for the stream URL and the resolved one; if it
/// is unknown, open the stream once and read the ICY headers (`icy-name`, `icy-genre`,
/// `icy-url`, `icy-br`) and the Content-Type (-> codec). Here: sample data only.
pub fn lookup_url(raw: &str) -> Lookup {
    let u = raw.trim();
    let l = u.to_lowercase();
    let full = if l.contains("://") {
        u.to_owned()
    } else {
        format!("https://{u}")
    };
    let lf = full.to_lowercase();
    if !(lf.starts_with("http://") || lf.starts_with("https://")) {
        return Lookup::Refused("Only http and https streams are supported");
    }
    if is_local_host(&url_host(&full)) {
        return Lookup::Refused("Local network addresses are refused");
    }
    let key = lf.trim_end_matches('/');
    for i in 0..STATIONS.len() {
        let d = station_detail(i);
        if d.url == key || d.resolved_from.as_deref() == Some(key) {
            return Lookup::Match(i);
        }
    }
    let path = lf.split(['?', '#']).next().unwrap_or("");
    let codec = if path.ends_with(".mp3") {
        "MP3"
    } else if path.ends_with(".ogg") || path.ends_with(".opus") {
        "OPUS"
    } else if path.ends_with(".flac") {
        "FLAC"
    } else {
        "AAC"
    };
    Lookup::Unknown(Detected {
        url: full,
        name: String::new(),
        genre: String::new(),
        homepage: String::new(),
        codec: codec.to_owned(),
        bitrate: "128".to_owned(),
    })
}

/// Distinct values of one column (0 genre, 1 country, 2 language), sorted.
pub fn station_values(col: usize) -> Vec<&'static str> {
    let mut v: Vec<&str> = STATIONS.iter().map(|s| [s.1, s.2, s.3][col]).collect();
    v.sort_unstable();
    v.dedup();
    v
}

// ---------------------------------------------------------------- devices and automations
// Shaped like the future wire types (M9): Trigger / Condition / Action are plain enums.

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub id: u32,
    pub model: String,
    pub name: String,
    pub addr: String,
    pub watts: u32,
    pub online: bool,
}

/// What "Find on network" shows in the preview (documentation addresses only).
pub const SAMPLE_FOUND: [(&str, &str); 2] = [
    ("Shelly Plug S Gen3", "192.0.2.41"),
    ("Shelly 1PM Mini Gen3", "192.0.2.42"),
];

pub fn sample_devices() -> Vec<Device> {
    let d = |id, model: &str, name: &str, addr: &str, watts, online| Device {
        id,
        model: model.into(),
        name: name.into(),
        addr: addr.into(),
        watts,
        online,
    };
    vec![
        d(
            0,
            "Shelly Plug S Gen3",
            "Coffee machine",
            "192.0.2.40",
            3,
            true,
        ),
        d(1, "Shelly Plus Plug S", "Amplifier", "192.0.2.43", 38, true),
        d(
            2,
            "Shelly 1PM Mini Gen3",
            "Desk lamp",
            "192.0.2.44",
            0,
            false,
        ),
    ]
}

/// Last minutes of power for the sparkline: a quiet baseline with one bump.
pub fn sparkline(seed: u32, base: u32) -> Vec<u32> {
    (0..60u32)
        .map(|i| {
            let bump = if (30..38).contains(&i) {
                1200 - i.abs_diff(34) * 250
            } else {
                0
            };
            base + (i * 7 + seed * 13) % 5 + bump
        })
        .collect()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Days {
    Every,
    Weekdays,
    Weekends,
}

impl Days {
    pub const ALL: [Days; 3] = [Days::Every, Days::Weekdays, Days::Weekends];

    pub fn text(self) -> &'static str {
        match self {
            Days::Every => "every day",
            Days::Weekdays => "on weekdays",
            Days::Weekends => "on weekends",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Days::Every => "Every day",
            Days::Weekdays => "Weekdays",
            Days::Weekends => "Weekends",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    PowerAbove { device: u32, watts: u32, secs: u32 },
    PowerBelow { device: u32, watts: u32, secs: u32 },
    SwitchOn(u32),
    SwitchOff(u32),
    At { time: String, days: Days },
    PlaybackStarts,
    PlaybackStops,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Condition {
    Between { from: String, to: String },
    Days(Days),
    OncePerDay,
    NothingPlaying,
    MonitorsOff,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    MonitorsOn,
    MonitorsOff,
    HeadphonesOn,
    HeadphonesOff,
    MonitorVolume(i32),
    PlayPlaylist { id: u32, shuffle: bool },
    PlayRadio(String),
    Pause,
    Stop,
    FadeOut(u32),
    Wait(u32),
}

/// (title, one-line description) of every option, in picker order; the index is `kind()`.
pub const TRIGGER_KINDS: [(&str, &str); 7] = [
    (
        "Device power goes above…",
        "A plug reads more than some watts, for some seconds. Good for a coffee machine.",
    ),
    (
        "Device power drops below…",
        "A plug reads less than some watts, for some seconds. Good for \"the amp went quiet\".",
    ),
    ("Device turns on", "A Shelly switch is switched on."),
    ("Device turns off", "A Shelly switch is switched off."),
    (
        "At a time",
        "A time of day, on every day, weekdays or weekends.",
    ),
    ("Playback starts", "Anything starts playing."),
    ("Playback stops", "Playback stops or the queue ends."),
];
pub const CONDITION_KINDS: [(&str, &str); 5] = [
    ("Between two times", "Only run inside a time window."),
    (
        "On certain days",
        "Only run every day, on weekdays or on weekends.",
    ),
    ("At most once a day", "Skip if it already ran today."),
    ("Nothing is playing", "Only run when the player is idle."),
    (
        "Monitors are off",
        "Only run while the monitors are switched off.",
    ),
];
pub const ACTION_KINDS: [(&str, &str); 11] = [
    (
        "Turn monitors on",
        "Switches the monitors on through cuemix-web.",
    ),
    ("Turn monitors off", "Switches the monitors off."),
    ("Turn headphones on", "Switches the headphones output on."),
    ("Turn headphones off", "Switches the headphones output off."),
    ("Set monitor volume", "Sets the monitor level in dB."),
    (
        "Play a playlist",
        "Starts one of your playlists, optionally shuffled.",
    ),
    ("Play a radio station", "Starts a favourite radio station."),
    (
        "Pause playback",
        "Pauses; playing resumes from the same place.",
    ),
    ("Stop playback", "Stops and clears the current song."),
    ("Fade out", "Lowers the volume slowly, then stops."),
    ("Wait", "Pauses the steps below for some seconds."),
];

impl Trigger {
    pub fn kind(&self) -> usize {
        match self {
            Trigger::PowerAbove { .. } => 0,
            Trigger::PowerBelow { .. } => 1,
            Trigger::SwitchOn(_) => 2,
            Trigger::SwitchOff(_) => 3,
            Trigger::At { .. } => 4,
            Trigger::PlaybackStarts => 5,
            Trigger::PlaybackStops => 6,
        }
    }

    /// A new trigger of `kind` with sensible values; `device` is the first known device.
    pub fn new(kind: usize, device: u32) -> Trigger {
        match kind {
            0 => Trigger::PowerAbove {
                device,
                watts: 1000,
                secs: 10,
            },
            1 => Trigger::PowerBelow {
                device,
                watts: 5,
                secs: 60,
            },
            2 => Trigger::SwitchOn(device),
            3 => Trigger::SwitchOff(device),
            4 => Trigger::At {
                time: "07:30".into(),
                days: Days::Weekdays,
            },
            5 => Trigger::PlaybackStarts,
            _ => Trigger::PlaybackStops,
        }
    }
}

impl Condition {
    pub fn kind(&self) -> usize {
        match self {
            Condition::Between { .. } => 0,
            Condition::Days(_) => 1,
            Condition::OncePerDay => 2,
            Condition::NothingPlaying => 3,
            Condition::MonitorsOff => 4,
        }
    }

    pub fn new(kind: usize) -> Condition {
        match kind {
            0 => Condition::Between {
                from: "07:30".into(),
                to: "11:00".into(),
            },
            1 => Condition::Days(Days::Weekdays),
            2 => Condition::OncePerDay,
            3 => Condition::NothingPlaying,
            _ => Condition::MonitorsOff,
        }
    }
}

impl Action {
    pub fn kind(&self) -> usize {
        match self {
            Action::MonitorsOn => 0,
            Action::MonitorsOff => 1,
            Action::HeadphonesOn => 2,
            Action::HeadphonesOff => 3,
            Action::MonitorVolume(_) => 4,
            Action::PlayPlaylist { .. } => 5,
            Action::PlayRadio(_) => 6,
            Action::Pause => 7,
            Action::Stop => 8,
            Action::FadeOut(_) => 9,
            Action::Wait(_) => 10,
        }
    }

    pub fn new(kind: usize, playlist: u32) -> Action {
        match kind {
            0 => Action::MonitorsOn,
            1 => Action::MonitorsOff,
            2 => Action::HeadphonesOn,
            3 => Action::HeadphonesOff,
            4 => Action::MonitorVolume(-30),
            5 => Action::PlayPlaylist {
                id: playlist,
                shuffle: false,
            },
            6 => Action::PlayRadio(STATIONS[0].0.into()),
            7 => Action::Pause,
            8 => Action::Stop,
            9 => Action::FadeOut(5),
            _ => Action::Wait(10),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Automation {
    pub id: u32,
    pub name: String,
    pub enabled: bool,
    pub trigger: Trigger,
    pub conditions: Vec<Condition>,
    pub actions: Vec<Action>,
    pub last_run: String,
}

/// Starting points offered by "New automation": (title, description).
pub const TEMPLATES: [(&str, &str); 4] = [
    (
        "Coffee → morning music",
        "When the coffee machine starts, turn the monitors on and play a playlist.",
    ),
    (
        "Bedtime fade-out",
        "At a time, fade the music out and stop.",
    ),
    (
        "Stop everything when leaving",
        "When a device turns off, stop playback and turn the outputs off.",
    ),
    ("Blank", "Start from nothing."),
];

pub fn template(i: usize, id: u32, device: u32, playlist: u32) -> Automation {
    let (name, trigger, conditions, actions) = match i {
        0 => (
            "Coffee → morning music",
            Trigger::PowerAbove {
                device,
                watts: 1000,
                secs: 10,
            },
            vec![
                Condition::Between {
                    from: "07:30".into(),
                    to: "11:00".into(),
                },
                Condition::Days(Days::Weekdays),
                Condition::OncePerDay,
            ],
            vec![
                Action::MonitorsOn,
                Action::PlayPlaylist {
                    id: playlist,
                    shuffle: true,
                },
            ],
        ),
        1 => (
            "Bedtime fade-out",
            Trigger::At {
                time: "23:00".into(),
                days: Days::Every,
            },
            vec![],
            vec![Action::FadeOut(20), Action::Stop, Action::MonitorsOff],
        ),
        2 => (
            "Stop everything when leaving",
            Trigger::SwitchOff(device),
            vec![],
            vec![Action::Stop, Action::MonitorsOff, Action::HeadphonesOff],
        ),
        _ => ("New automation", Trigger::PlaybackStarts, vec![], vec![]),
    };
    Automation {
        id,
        name: name.into(),
        enabled: false,
        trigger,
        conditions,
        actions,
        last_run: "Never run".into(),
    }
}

pub fn sample_automations() -> Vec<Automation> {
    let mut coffee = template(0, 0, 0, 0);
    coffee.name = "Coffee".into();
    coffee.enabled = true;
    coffee.last_run = "Today 07:42 · ran".into();
    let mut bed = template(1, 1, 0, 0);
    bed.enabled = true;
    bed.last_run = "Yesterday 23:00 · ran".into();
    let leave = template(2, 2, 1, 0);
    vec![coffee, bed, leave]
}

/// Names the sentence needs; the UI builds it from its live lists.
pub struct Names<'a> {
    pub devices: &'a [Device],
    pub playlists: &'a [(u32, String)],
}

impl Names<'_> {
    pub fn device(&self, id: u32) -> String {
        self.devices
            .iter()
            .find(|d| d.id == id)
            .map_or("a removed device".into(), |d| d.name.clone())
    }

    pub fn playlist(&self, id: u32) -> String {
        self.playlists
            .iter()
            .find(|p| p.0 == id)
            .map_or("a removed playlist".into(), |p| p.1.clone())
    }
}

/// 1350 -> "1,350".
pub fn fmt_w(w: u32) -> String {
    let s = w.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

/// A threshold a bit under the sampled peak, in steps of 50 W, so the rule fires reliably.
pub fn suggest_threshold(peak: u32) -> u32 {
    (peak * 3 / 4) / 50 * 50
}

pub fn trigger_text(t: &Trigger, n: &Names) -> String {
    match t {
        Trigger::PowerAbove {
            device,
            watts,
            secs,
        } => {
            format!(
                "{} uses more than {} W for {secs} s",
                n.device(*device),
                fmt_w(*watts)
            )
        }
        Trigger::PowerBelow {
            device,
            watts,
            secs,
        } => {
            format!(
                "{} uses less than {} W for {secs} s",
                n.device(*device),
                fmt_w(*watts)
            )
        }
        Trigger::SwitchOn(d) => format!("{} turns on", n.device(*d)),
        Trigger::SwitchOff(d) => format!("{} turns off", n.device(*d)),
        Trigger::At { time, days } => format!("it is {time} {}", days.text()),
        Trigger::PlaybackStarts => "playback starts".into(),
        Trigger::PlaybackStops => "playback stops".into(),
    }
}

pub fn action_text(a: &Action, n: &Names) -> String {
    match a {
        Action::MonitorsOn => "turn monitors on".into(),
        Action::MonitorsOff => "turn monitors off".into(),
        Action::HeadphonesOn => "turn headphones on".into(),
        Action::HeadphonesOff => "turn headphones off".into(),
        Action::MonitorVolume(v) => {
            format!(
                "set monitor volume to {}{} dB",
                if *v < 0 { "\u{2212}" } else { "" },
                v.abs()
            )
        }
        Action::PlayPlaylist { id, shuffle } => {
            format!(
                "play '{}'{}",
                n.playlist(*id),
                if *shuffle { " (shuffle)" } else { "" }
            )
        }
        Action::PlayRadio(s) => format!("play radio '{s}'"),
        Action::Pause => "pause playback".into(),
        Action::Stop => "stop playback".into(),
        Action::FadeOut(m) => format!("fade out over {m} min"),
        Action::Wait(s) => format!("wait {s} s"),
    }
}

/// The plain-English sentence shown on cards and at the top of the editor.
pub fn summary(a: &Automation, n: &Names) -> String {
    let mut s = format!("When {}", trigger_text(&a.trigger, n));
    for c in &a.conditions {
        match c {
            Condition::Between { from, to } => s.push_str(&format!(", between {from} and {to}")),
            Condition::Days(d) => {
                s.push(' ');
                s.push_str(d.text());
            }
            Condition::NothingPlaying => s.push_str(", if nothing is playing"),
            Condition::MonitorsOff => s.push_str(", if the monitors are off"),
            Condition::OncePerDay => {}
        }
    }
    s.push_str(" → ");
    if a.actions.is_empty() {
        s.push_str("do nothing");
    } else {
        let parts: Vec<String> = a.actions.iter().map(|x| action_text(x, n)).collect();
        s.push_str(&parts.join(", "));
    }
    s.push('.');
    if a.conditions.contains(&Condition::OncePerDay) {
        s.push_str(" At most once a day.");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_library_has_the_advertised_shape() {
        let lib = library();
        assert_eq!(lib.artists.len(), 40);
        assert_eq!(lib.albums.len(), 120);
        let count = |s| lib.albums.iter().filter(|a| a.cover == s).count();
        assert_eq!(count(CoverState::Missing), 12);
        assert_eq!(count(CoverState::LowRes), 4);
        assert_eq!(count(CoverState::Wanted), 2);
        assert_eq!(count(CoverState::NoCover), 2);
        // Ids are indices, which `artist()` / `album()` rely on.
        assert!(
            lib.albums
                .iter()
                .enumerate()
                .all(|(i, a)| a.id as usize == i)
        );
        assert!(lib.artists.iter().all(|a| !lib.albums_of(a.id).is_empty()));
    }

    #[test]
    fn artists_are_sorted_and_cover_most_letters() {
        let lib = library();
        let letters: Vec<char> = lib.artists.iter().map(|a| letter(a.name)).collect();
        assert!(letters.contains(&'#'));
        let missing = LETTERS.iter().filter(|l| !letters.contains(l)).count();
        assert!(
            (3..=9).contains(&missing),
            "some, not all, letters are empty"
        );
    }

    #[test]
    fn albums_are_listed_oldest_first() {
        let lib = library();
        for a in &lib.artists {
            let years: Vec<u16> = lib.albums_of(a.id).iter().map(|x| x.year).collect();
            assert!(years.windows(2).all(|w| w[0] <= w[1]));
        }
    }

    #[test]
    fn letters_and_initials() {
        assert_eq!(letter("Blue Cairn"), 'B');
        assert_eq!(letter("3 Fathoms"), '#');
        assert_eq!(letter(""), '#');
        assert_eq!(initials("Blue Cairn"), "BC");
        assert_eq!(initials("Cedar & Salt"), "CS");
        assert_eq!(initials("Osier"), "O");
        assert_eq!(hue("Blue Cairn"), hue("Blue Cairn"));
    }

    #[test]
    fn a_dimmed_letter_jumps_to_the_next_artist() {
        let lib = library();
        // No artist starts with X, Y or Z in the sample set: X jumps on to `#`.
        let x = LETTERS.iter().position(|&l| l == 'X').unwrap_or(0);
        assert_eq!(first_artist_from(lib, x), Some(39));
        assert_eq!(first_artist_from(lib, 0), Some(0));
    }

    #[test]
    fn search_is_case_insensitive_and_limited() {
        let lib = library();
        let h = search(lib, "BLUE");
        assert!(h.artists.iter().any(|a| a.name == "Blue Cairn"));
        let all = search(lib, "a");
        assert!(all.artists.len() <= 5 && all.albums.len() <= 5);
        assert!(
            all.tracks.is_empty(),
            "one character does not search tracks"
        );
        assert!(!search(lib, "harbour").tracks.is_empty());
        assert!(search(lib, "zzzzqq").artists.is_empty());
    }

    #[test]
    fn durations_are_formatted() {
        assert_eq!(fmt_secs(187), "3:07");
        assert_eq!(fmt_total(72 * 60), "1 h 12 min");
        assert_eq!(fmt_total(42 * 60 + 20), "42 min");
    }

    #[test]
    fn playlists_have_tracks_that_exist() {
        let lib = library();
        for (_, items) in playlist_seeds() {
            assert!(playlist_secs(&items) > 0);
            for (al, n) in items {
                let a = lib.album(al).map(|a| a.tracks);
                assert!(a.is_some_and(|t| n <= t));
            }
        }
    }

    fn names<'a>(d: &'a [Device], p: &'a [(u32, String)]) -> Names<'a> {
        Names {
            devices: d,
            playlists: p,
        }
    }

    #[test]
    fn the_coffee_rule_reads_as_a_sentence() {
        let d = sample_devices();
        let p = vec![(0, "Morning".to_owned())];
        let a = sample_automations().remove(0);
        assert_eq!(
            summary(&a, &names(&d, &p)),
            "When Coffee machine uses more than 1,000 W for 10 s, between 07:30 and 11:00 \
             on weekdays → turn monitors on, play 'Morning' (shuffle). At most once a day."
        );
    }

    #[test]
    fn empty_and_simple_rules_still_read_well() {
        let d = sample_devices();
        let p = vec![];
        let mut a = template(3, 9, 0, 0);
        assert_eq!(
            summary(&a, &names(&d, &p)),
            "When playback starts → do nothing."
        );
        a = template(1, 9, 0, 0);
        assert_eq!(
            summary(&a, &names(&d, &p)),
            "When it is 23:00 every day → fade out over 20 min, stop playback, turn monitors off."
        );
        a.trigger = Trigger::SwitchOff(77);
        assert!(summary(&a, &names(&d, &p)).starts_with("When a removed device turns off"));
    }

    #[test]
    fn kinds_round_trip_through_the_constructors() {
        for k in 0..TRIGGER_KINDS.len() {
            assert_eq!(Trigger::new(k, 0).kind(), k);
        }
        for k in 0..CONDITION_KINDS.len() {
            assert_eq!(Condition::new(k).kind(), k);
        }
        for k in 0..ACTION_KINDS.len() {
            assert_eq!(Action::new(k, 0).kind(), k);
        }
    }

    #[test]
    fn watts_and_thresholds() {
        assert_eq!(fmt_w(3), "3");
        assert_eq!(fmt_w(1000), "1,000");
        assert_eq!(fmt_w(1350), "1,350");
        assert_eq!(suggest_threshold(1350), 1000);
        assert_eq!(sparkline(1, 3).len(), 60);
    }

    #[test]
    fn sample_addresses_are_documentation_addresses() {
        let all: Vec<String> = sample_devices()
            .into_iter()
            .map(|d| d.addr)
            .chain(SAMPLE_FOUND.iter().map(|f| f.1.to_owned()))
            .collect();
        assert!(all.iter().all(|a| a.starts_with("192.0.2.")));
    }

    #[test]
    fn radio_filters_have_values() {
        assert!(station_values(0).contains(&"Jazz"));
        assert_eq!(station_meta(0), "Jazz · Norway · AAC 128 kbps");
    }

    #[test]
    fn url_detector_handles_pastes_and_rejects_words() {
        assert_eq!(
            looks_like_url("  https://radio.example.org/live  ").as_deref(),
            Some("https://radio.example.org/live")
        );
        assert_eq!(
            looks_like_url("HTTP://x.example/a").as_deref(),
            Some("HTTP://x.example/a")
        );
        assert!(looks_like_url("radio.example.org/live.mp3").is_some());
        assert!(looks_like_url("radio.example.org/live.mp3?x=1").is_some());
        assert!(looks_like_url("ftp://x.example/a").is_some());
        assert!(looks_like_url("jazz").is_none());
        assert!(looks_like_url("smooth jazz radio").is_none());
        assert!(looks_like_url("example.org").is_none());
        assert!(looks_like_url("   ").is_none());
    }

    #[test]
    fn local_hosts_are_refused() {
        for u in [
            concat!("http://192.", "168.1.5/x"),
            concat!("http://10.", "0.0.2/x"),
            "http://localhost:8000/x",
            concat!("http://user@172.", "20.1.1/x"),
            "http://[::1]/x",
        ] {
            assert!(is_local_host(&url_host(u)), "{u}");
        }
        assert!(!is_local_host(&url_host(
            "https://stream.example.com:443/x"
        )));
        assert!(!is_local_host(&url_host("http://172.32.0.1/x")));
    }

    #[test]
    fn lookup_matches_resolves_and_refuses() {
        let d = station_detail(1);
        assert!(matches!(
            lookup_url(&format!(" {} ", d.url)),
            Lookup::Match(1)
        ));
        let p = station_detail(0);
        assert!(matches!(
            lookup_url(&p.resolved_from.unwrap()),
            Lookup::Match(0)
        ));
        assert!(
            matches!(lookup_url("https://radio.example.org/live.mp3"), Lookup::Unknown(d) if d.codec == "MP3")
        );
        assert!(matches!(
            lookup_url(concat!("http://192.", "168.1.5/live")),
            Lookup::Refused(_)
        ));
        assert!(matches!(
            lookup_url("ftp://radio.example.org/live"),
            Lookup::Refused(_)
        ));
    }

    #[test]
    fn folder_browser_rules() {
        assert_eq!(check_folder("/srv/music/"), FolderCheck::Ok);
        assert_eq!(check_folder(" /srv/music/Albums "), FolderCheck::Ok);
        assert_eq!(check_folder("/srv/nope"), FolderCheck::NotFound);
        assert_eq!(check_folder("/mnt/share/Backups"), FolderCheck::NotReadable);
        assert_eq!(check_folder("/etc"), FolderCheck::Outside);
        assert_eq!(check_folder("/srvx"), FolderCheck::Outside);
        assert_eq!(
            folder_parent("/srv/music/Albums").as_deref(),
            Some("/srv/music")
        );
        assert_eq!(folder_parent("/srv"), None);
        assert_eq!(subfolders("/srv/music2"), ["Jazz", "Rock"]);
    }
}
