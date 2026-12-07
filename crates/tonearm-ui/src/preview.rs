//! Made-up sample data for the design previews. Every name is invented. It is generated
//! from small word lists so it costs few bytes; M2 replaces it with real library queries
//! behind the same shapes, and the "Preview" pill in the top bar goes away with it.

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

/// Names of the sample playlists the automations preview offers.
pub const PLAYLIST_SEEDS: [&str; 4] = ["Morning", "Dinner", "Long drive", "Focus"];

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
/// Tonearm's managed MPD config and restarts MPD (M6).
pub const BROWSE_ROOTS: [&str; 2] = ["/srv", "/mnt/share"];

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
    fn initials_and_hues() {
        assert_eq!(initials("Blue Cairn"), "BC");
        assert_eq!(initials("Cedar & Salt"), "CS");
        assert_eq!(initials("Osier"), "O");
        assert_eq!(hue("Blue Cairn"), hue("Blue Cairn"));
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
