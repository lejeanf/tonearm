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
