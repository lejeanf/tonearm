//! The duplicate finder's messages; paths are relative to the music root, as MPD knows them.

use serde::{Deserialize, Serialize};

/// Duplicates' To review heading, and Check this album's line.
pub fn songs_with_copies(n: u32) -> String {
    format!("{} with copies", crate::tidy::plural(n, "song"))
}

/// How sure the finder is that the copies of a group are the same recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

/// One copy of a track.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DupCopy {
    pub path: String,
    pub album: String,
    /// The library album that holds this file, a flagged one included.
    #[serde(default)]
    pub album_id: u32,
    /// "FLAC · 44.1 kHz · 16-bit".
    pub format: String,
    pub lossless: bool,
    /// Average bit rate in kbit/s, 0 when the file size is not known.
    pub kbps: u32,
    pub ms: u32,
    /// File size, 0 when it could not be read.
    pub bytes: u64,
    pub flagged: bool,
    /// Copies of the group with the same non-zero number hold the same audio (same format,
    /// same audio data); 0 when it matches no other copy or is not checked yet.
    pub same: u32,
    /// An exact copy of one the finder keeps: it can be set aside without a choice.
    pub spare: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DupGroup {
    /// Stable while the members stay the same.
    pub id: String,
    pub artist: String,
    pub title: String,
    pub confidence: Confidence,
    /// Why the copies were put together, in words.
    pub reasons: Vec<String>,
    pub copies: Vec<DupCopy>,
    /// Index into `copies` of the suggested keeper.
    pub keep: usize,
    pub keep_why: String,
    /// Bytes the open copies other than the keeper take.
    pub wasted: u64,
}

impl DupGroup {
    /// Every open copy holds the same audio: nothing to compare by ear.
    pub fn all_same(&self) -> bool {
        let open: Vec<&DupCopy> = self.copies.iter().filter(|c| !c.flagged).collect();
        open.first()
            .is_some_and(|f| f.same > 0 && open.iter().all(|c| c.same == f.same))
    }
}

/// `GET /api/duplicates`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DupOverview {
    /// The library has been read and looked through.
    pub ready: bool,
    /// The audio of the copies is still being compared: `done` of `total` files.
    pub checking: bool,
    pub done: u32,
    pub total: u32,
    /// The music folder can be written; otherwise `why`, and the page only previews.
    pub writable: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    /// Why exact copies cannot move to the trash although the folder can be written.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aside_blocked: String,
    /// What emptying the trash frees.
    #[serde(default)]
    pub trash_bytes: u64,
    /// Best first: confidence, then space.
    pub groups: Vec<DupGroup>,
    /// Exact copies that can be set aside, and their size.
    pub spares: u32,
    pub spare_bytes: u64,
    #[serde(default)]
    pub job: crate::tidy::WorkStatus,
    #[serde(default)]
    pub retry: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DupFix {
    #[serde(default)]
    pub flag: Vec<String>,
    #[serde(default)]
    pub aside: Vec<String>,
}

/// `POST /api/duplicates/flag`, `/unflag`, `/set-aside`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DupPaths {
    pub paths: Vec<String>,
}

/// `POST /api/duplicates/dismiss`: "Not duplicates".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DupDismiss {
    pub id: String,
}

/// A flagged copy.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DupItem {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub bytes: u64,
    pub since_ms: u64,
}

/// `GET /api/duplicates/flagged`.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DupList {
    pub items: Vec<DupItem>,
    pub bytes: u64,
}

/// What a write did: how many files, and those that failed, in words.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DupDone {
    pub done: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

/// Groups best first: by confidence, then wasted space, then artist and title.
pub fn sort_groups(groups: &mut [DupGroup]) {
    let key = |g: &DupGroup| {
        (
            crate::library::fold(&g.artist),
            crate::library::fold(&g.title),
        )
    };
    groups.sort_by(|a, b| {
        b.confidence
            .cmp(&a.confidence)
            .then(b.wasted.cmp(&a.wasted))
            .then_with(|| key(a).cmp(&key(b)))
    });
}

/// "12.3 MB", "850 KB".
pub fn fmt_bytes(b: u64) -> String {
    const KB: f64 = 1000.0;
    let f = b as f64;
    if f >= KB * KB * KB {
        format!("{:.1} GB", f / (KB * KB * KB))
    } else if f >= KB * KB {
        format!("{:.1} MB", f / (KB * KB))
    } else if f >= KB {
        format!("{:.0} KB", f / KB)
    } else {
        format!("{b} B")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn copy(same: u32, flagged: bool) -> DupCopy {
        DupCopy {
            path: String::new(),
            album: String::new(),
            album_id: 0,
            format: String::new(),
            lossless: true,
            kbps: 0,
            ms: 0,
            bytes: 0,
            flagged,
            same,
            spare: false,
        }
    }

    fn group(artist: &str, c: Confidence, wasted: u64, copies: Vec<DupCopy>) -> DupGroup {
        DupGroup {
            id: artist.into(),
            artist: artist.into(),
            title: "t".into(),
            confidence: c,
            reasons: Vec::new(),
            copies,
            keep: 0,
            keep_why: String::new(),
            wasted,
        }
    }

    #[test]
    fn groups_sort_by_confidence_then_space_then_artist() {
        let mut v = vec![
            group("Zed", Confidence::High, 10, vec![]),
            group("Amy", Confidence::Low, 99, vec![]),
            group("Bob", Confidence::High, 10, vec![]),
            group("Cat", Confidence::High, 50, vec![]),
        ];
        sort_groups(&mut v);
        let names: Vec<&str> = v.iter().map(|g| g.artist.as_str()).collect();
        assert_eq!(names, ["Cat", "Bob", "Zed", "Amy"]);
    }

    #[test]
    fn a_group_is_all_the_same_only_when_every_open_copy_matches() {
        let g = |c| group("a", Confidence::High, 0, c);
        assert!(g(vec![copy(1, false), copy(1, false), copy(2, true)]).all_same());
        assert!(!g(vec![copy(1, false), copy(0, false)]).all_same());
        assert!(!g(vec![copy(0, false), copy(0, false)]).all_same());
        assert!(!g(vec![copy(1, false), copy(1, false), copy(2, false)]).all_same());
    }

    #[test]
    fn sizes_read_plainly() {
        assert_eq!(fmt_bytes(999), "999 B");
        assert_eq!(fmt_bytes(850_000), "850 KB");
        assert_eq!(fmt_bytes(12_300_000), "12.3 MB");
        assert_eq!(fmt_bytes(4_560_000_000), "4.6 GB");
    }

    #[test]
    fn requests_refuse_unknown_fields() {
        assert!(serde_json::from_str::<DupPaths>(r#"{"paths":[],"x":1}"#).is_err());
        assert!(serde_json::from_str::<DupDismiss>(r#"{"id":"a","x":1}"#).is_err());
    }
}
