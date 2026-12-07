//! Playlists (M4): MPD's stored playlists as the interface sees them. The list is pushed to
//! every client (`ServerMsg::Playlists`) whenever MPD reports a `stored_playlist` change; one
//! playlist's tracks are fetched with `GET /api/playlists/tracks?name=` when its page is open
//! and fetched again when the list's `rev` moves.

use serde::{Deserialize, Serialize};

/// The longest playlist name, in characters.
pub const MAX_NAME_CHARS: usize = 100;
/// Most tracks one add, play or queue command handles.
pub const MAX_TRACKS: usize = 5000;

/// A new playlist's name, trimmed, or why it cannot be used. The name becomes a file name in
/// MPD's playlist folder, so path separators, control characters and a leading dot are out.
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

/// Whether `name` can be sent to MPD as the name of an *existing* playlist (looser than
/// [`clean_name`]: such playlists may have been made elsewhere).
pub fn existing_name_ok(name: &str) -> bool {
    !name.is_empty()
        && name.chars().count() <= 255
        && !name.chars().any(|c| c.is_control() || c == '/')
}

/// A playlist's stable id: a hash of its name (the route and automations use it).
pub fn playlist_id(name: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in name.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

/// Whether an address is a stream (not a file of the music folder).
pub fn is_stream(uri: &str) -> bool {
    uri.contains("://")
}

/// What `PlaylistAdd` appends. Paths never come from the client: library items are checked
/// against the index, queue entries are read from MPD's queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum AddSource {
    Library {
        item: crate::library::LibItem,
    },
    /// The whole queue.
    Queue,
    /// One queue entry, by its MPD song id (the current track, a radio stream).
    QueueEntry {
        id: u32,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistInfo {
    /// [`playlist_id`] of the name (bumped on the rare clash).
    pub id: u32,
    pub name: String,
    pub tracks: u32,
    /// Total of the lengths that are known, in seconds (streams have none).
    pub secs: u32,
    /// Last change, Unix seconds; 0 when MPD did not say.
    pub modified: u64,
}

/// All stored playlists, sorted by name.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PlaylistList {
    /// False until the first read of MPD succeeded.
    pub loaded: bool,
    /// Moves on every `stored_playlist` event, even when the summary looks the same (a track
    /// moved inside a playlist): an open playlist is fetched again when it changes.
    pub rev: u32,
    pub playlists: Vec<PlaylistInfo>,
}

impl PlaylistList {
    pub fn find(&self, id: u32) -> Option<&PlaylistInfo> {
        self.playlists.iter().find(|p| p.id == id)
    }
}

/// One entry of a playlist.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PlaylistTrack {
    /// Path in the music folder, or a stream address.
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    /// Length in milliseconds; 0 when unknown.
    pub ms: u32,
    /// The library album the track belongs to, when the index knows it (for the cover).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album_id: Option<u32>,
    /// A file that is not in the library (any more): shown dimmed, never dropped.
    #[serde(default, skip_serializing_if = "is_false")]
    pub missing: bool,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// `GET /api/playlists/tracks?name=`.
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
