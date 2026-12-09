//! `ratings.json`: what was liked and disliked, and how to find it again.

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tonearm_proto::Rating;
use tonearm_proto::library::fold;

use crate::library::model::{Album, Track};

pub const FILE_NAME: &str = "ratings.json";
pub const MAX_ENTRIES: usize = 100_000;

/// What identifies a track: the path, the MusicBrainz recording id and the tags.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackKey {
    pub uri: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    #[serde(default)]
    pub disc: u16,
    #[serde(default)]
    pub no: u16,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumKey {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub mb: String,
    pub dir: String,
    pub title: String,
    pub artist: String,
}

impl TrackKey {
    pub fn of(al: &Album, t: &Track) -> Self {
        Self {
            uri: t.uri.clone(),
            mb: t.mb_track.trim().to_ascii_lowercase(),
            title: t.title.clone(),
            artist: if t.artist.trim().is_empty() {
                al.artist_name.clone()
            } else {
                t.artist.clone()
            },
            album: al.title.clone(),
            disc: t.disc,
            no: t.no,
        }
    }

    /// The tags as one comparable string.
    pub fn print(&self) -> String {
        format!(
            "{}\0{}\0{}\0{}\0{}",
            fold(&self.artist),
            fold(&self.album),
            fold(&self.title),
            self.disc,
            self.no
        )
    }
}

impl AlbumKey {
    pub fn of(al: &Album) -> Self {
        Self {
            mb: al.mb_album.trim().to_ascii_lowercase(),
            dir: al.dir.clone(),
            title: al.title.clone(),
            artist: al.artist_name.clone(),
        }
    }

    pub fn print(&self) -> String {
        format!("{}\0{}", fold(&self.artist), fold(&self.title))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Saved<K> {
    pub rating: Rating,
    pub at_ms: u64,
    #[serde(flatten)]
    pub key: K,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Data {
    #[serde(default)]
    pub tracks: Vec<Saved<TrackKey>>,
    #[serde(default)]
    pub albums: Vec<Saved<AlbumKey>>,
}

/// A missing file is no ratings. A damaged one is kept as `ratings.json.damaged`, so the next
/// rating does not overwrite it.
pub fn load(path: &Path) -> Data {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Data::default();
    };
    match serde_json::from_str(&text) {
        Ok(d) => d,
        Err(e) => {
            let aside = path.with_extension("json.damaged");
            tracing::warn!(error = %e, kept = %aside.display(), "ratings.json is damaged");
            let _ = std::fs::rename(path, aside);
            Data::default()
        }
    }
}

pub fn save(path: Option<&PathBuf>, data: &Data) -> Result<(), String> {
    let Some(path) = path else { return Ok(()) };
    let json = serde_json::to_vec_pretty(data).map_err(|e| e.to_string())?;
    crate::secrets::write_private(path, &json).map_err(|e| e.to_string())
}
