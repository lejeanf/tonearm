use serde::{Deserialize, Serialize};

pub const MAX_NAME_CHARS: usize = 100;
pub const MAX_TRACKS: usize = 5000;

/// The name becomes a file in MPD's playlist folder: no separators, controls or leading dot.
pub fn clean_name(raw: &str) -> Result<String, &'static str> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Give the playlist a name");
    }
    if name.chars().count() > MAX_NAME_CHARS {
        return Err("A playlist name has at most 100 characters");
    }
    if name
        .chars()
        .any(|c| c.is_control() || c == '/' || c == '\\')
    {
        return Err("A playlist name cannot contain a slash or control characters");
    }
    if name.starts_with('.') {
        return Err("A playlist name cannot start with a dot");
    }
    Ok(name.to_owned())
}

/// Looser than [`clean_name`]: existing playlists may have been made elsewhere.
pub fn existing_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 255
        && !name.chars().any(|c| c.is_control() || c == '/')
}

/// Routes and automations rely on it staying a hash of the name.
pub fn playlist_id(name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

pub fn is_stream(uri: &str) -> bool {
    uri.contains("://")
}

/// Paths never come from the client: they are checked against the index or MPD's queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum AddSource {
    Library { item: crate::library::LibItem },
    Queue,
    QueueEntry { id: u32 },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistInfo {
    /// [`playlist_id`] of the name, bumped on a clash.
    pub id: u32,
    pub name: String,
    pub tracks: u32,
    /// Known lengths only, in seconds.
    pub secs: u32,
    /// Unix seconds; 0 when MPD did not say.
    pub modified: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlaylistList {
    pub loaded: bool,
    /// Moves on every `stored_playlist` event, even for a reorder that leaves the summary equal.
    pub rev: u32,
    pub playlists: Vec<PlaylistInfo>,
}

impl PlaylistList {
    pub fn find(&self, id: u32) -> Option<&PlaylistInfo> {
        self.playlists.iter().find(|p| p.id == id)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistTrack {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// 0 when unknown.
    pub ms: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<u32>,
    /// Not in the library: shown dimmed, never dropped.
    #[serde(default, skip_serializing_if = "is_false")]
    pub missing: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlaylistTracks {
    pub name: String,
    pub tracks: Vec<PlaylistTrack>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_trimmed_and_checked() {
        assert_eq!(clean_name("  Morning mix ").as_deref(), Ok("Morning mix"));
        assert_eq!(clean_name("Café \"live\"").as_deref(), Ok("Café \"live\""));
        for bad in [
            "",
            "   ",
            "a/b",
            "a\\b",
            "a\nb",
            ".hidden",
            &"x".repeat(MAX_NAME_CHARS + 1),
        ] {
            assert!(clean_name(bad).is_err(), "{bad:?}");
        }
        assert!(clean_name(&"x".repeat(MAX_NAME_CHARS)).is_ok());
        assert!(existing_name_ok(".old but real"));
        assert!(!existing_name_ok("a/b") && !existing_name_ok(""));
    }

    #[test]
    fn ids_are_stable() {
        assert_eq!(playlist_id("Morning"), playlist_id("Morning"));
        assert_ne!(playlist_id("Morning"), playlist_id("Evening"));
        assert!(is_stream("http://radio.example/s") && !is_stream("a/b.flac"));
    }
}
