//! Made-up sample data for the design previews. Every name is invented. It is generated
//! from small word lists so it costs few bytes; M2 replaces it with real library queries
//! behind the same shapes, and the "Preview" pill in the top bar goes away with it.

use std::sync::OnceLock;

pub struct Artist {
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
pub fn library() -> &'static Library {
    static LIB: OnceLock<Library> = OnceLock::new();
    LIB.get_or_init(|| {
        let mut albums = Vec::new();
        for (i, _) in ARTISTS.iter().enumerate() {
            for j in 0..1 + (i * 7) % 5 {
                let k = albums.len();
                albums.push(Album {
                    id: k as u32,
                    artist: i as u32,
                    title: format!("{} {}", ADJ[(k * 7 + j * 3) % 12], NOUN[(k * 5 + i) % 12]),
                });
            }
        }
        let artists = ARTISTS.iter().map(|name| Artist { name }).collect();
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

/// "1 h 12 min" / "42 min".
pub fn fmt_total(secs: u32) -> String {
    let m = (secs + 30) / 60;
    if m >= 60 {
        format!("{} h {:02} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_library_has_the_advertised_shape() {
        let lib = library();
        assert_eq!(lib.artists.len(), 40);
        assert_eq!(lib.albums.len(), 120);
        // Ids are indices, which `artist()` / `album()` rely on.
        assert!(
            lib.albums
                .iter()
                .enumerate()
                .all(|(i, a)| a.id as usize == i)
        );
    }

    #[test]
    fn initials_and_hues() {
        assert_eq!(initials("Blue Cairn"), "BC");
        assert_eq!(initials("Cedar & Salt"), "CS");
        assert_eq!(initials("Osier"), "O");
        assert_eq!(hue("Blue Cairn"), hue("Blue Cairn"));
    }

    #[test]
    fn durations_are_formatted() {
        assert_eq!(fmt_total(72 * 60), "1 h 12 min");
        assert_eq!(fmt_total(42 * 60 + 20), "42 min");
    }

    #[test]
    fn playlists_have_tracks_that_exist() {
        let lib = library();
        for (_, items) in playlist_seeds() {
            assert!(playlist_secs(&items) > 0);
            for (al, n) in items {
                assert!(lib.album(al).is_some() && (1..=6).contains(&n));
            }
        }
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
