use serde::{Deserialize, Serialize};

pub fn songs_with_copies(n: u32) -> String {
    format!("{} with copies", crate::tidy::plural(n, "song"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    Low,
    Medium,
    High,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DupCopy {
    pub path: String,
    pub album: String,
    #[serde(default)]
    pub album_id: u32,
    pub format: String,
    pub lossless: bool,
    pub kbps: u32,
    pub ms: u32,
    pub bytes: u64,
    pub flagged: bool,
    pub same: u32,
    pub spare: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DupGroup {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub confidence: Confidence,
    pub reasons: Vec<String>,
    pub copies: Vec<DupCopy>,
    pub keep: usize,
    pub keep_why: String,
    pub wasted: u64,
}

impl DupGroup {
    pub fn all_same(&self) -> bool {
        let open: Vec<&DupCopy> = self.copies.iter().filter(|c| !c.flagged).collect();
        open.first()
            .is_some_and(|f| f.same > 0 && open.iter().all(|c| c.same == f.same))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DupOverview {
    pub ready: bool,
    pub checking: bool,
    pub done: u32,
    pub total: u32,
    pub writable: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub why: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub aside_blocked: String,
    #[serde(default)]
    pub trash_bytes: u64,
    pub groups: Vec<DupGroup>,
    pub spares: u32,
    pub spare_bytes: u64,
    #[serde(default)]
    pub job: crate::tidy::WorkStatus,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DupFix {
    #[serde(default)]
    pub flag: Vec<String>,
    #[serde(default)]
    pub aside: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DupPaths {
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DupDismiss {
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DupItem {
    pub path: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub bytes: u64,
    pub since_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DupList {
    pub items: Vec<DupItem>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct DupDone {
    pub done: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
}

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
