//! Activity log: kept in memory, pushed to clients, saved across restarts; repeats merge.

use std::collections::VecDeque;
use std::path::Path;

use tonearm_proto::{ActivityEntry, Severity, Source};

pub const MAX_ENTRIES: usize = 1000;
pub const FILE_NAME: &str = "activity.json";
/// A longer text is cut: messages can carry text that came from MPD or a file name.
const MAX_TEXT: usize = 400;
/// Lines kept of each of an entry's lists; the rest is counted.
pub const MAX_ITEMS: usize = 100;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewEntry {
    pub severity: Severity,
    pub source: Source,
    pub code: &'static str,
    pub message: String,
    pub detail: Option<String>,
    pub items: Vec<String>,
    pub items_more: u32,
    pub failed: Vec<String>,
    pub failed_more: u32,
    pub retriable: bool,
    pub action: Option<&'static str>,
}

impl NewEntry {
    pub fn new(severity: Severity, source: Source, code: &'static str, message: &str) -> Self {
        Self {
            severity,
            source,
            code,
            message: clip(message),
            detail: None,
            items: Vec::new(),
            items_more: 0,
            failed: Vec::new(),
            failed_more: 0,
            retriable: false,
            action: None,
        }
    }

    pub fn detail(mut self, detail: &str) -> Self {
        self.detail = Some(clip(detail));
        self
    }

    /// `total` counts what `items` was taken from, which may already be cut.
    pub fn items(mut self, items: Vec<String>, total: usize) -> Self {
        (self.items, self.items_more) = cut(items, total);
        self
    }

    pub fn failed(mut self, failed: &[String]) -> Self {
        (self.failed, self.failed_more) = cut(failed.to_vec(), failed.len());
        self
    }

    pub fn retriable(mut self) -> Self {
        self.retriable = true;
        self
    }
}

fn cut(mut lines: Vec<String>, total: usize) -> (Vec<String>, u32) {
    lines.truncate(MAX_ITEMS);
    let more = total.saturating_sub(lines.len());
    let lines = lines.iter().map(|l| clip(l)).collect();
    (lines, u32::try_from(more).unwrap_or(u32::MAX))
}

fn clip(s: &str) -> String {
    if s.chars().count() <= MAX_TEXT {
        return s.to_owned();
    }
    let mut cut: String = s.chars().take(MAX_TEXT).collect();
    cut.push_str("...");
    cut
}

#[derive(Debug, Default)]
pub struct ActivityLog {
    entries: VecDeque<ActivityEntry>,
    next_id: u64,
    dirty: bool,
}

impl ActivityLog {
    pub fn new() -> Self {
        Self {
            next_id: 1,
            ..Self::default()
        }
    }

    /// Returns the new entry, or the merged one (same `id`, higher `count`).
    pub fn record(&mut self, new: NewEntry, now_ms: u64) -> ActivityEntry {
        self.dirty = true;
        if let Some(last) = self.entries.back_mut()
            && last.severity == new.severity
            && last.source == new.source
            && last.code == new.code
            && last.message == new.message
            && last.detail == new.detail
            && last.items == new.items
            && last.items_more == new.items_more
            && last.failed == new.failed
            && last.failed_more == new.failed_more
        {
            last.count = last.count.saturating_add(1);
            last.ts_ms = now_ms;
            return last.clone();
        }
        let entry = ActivityEntry {
            id: self.next_id,
            ts_ms: now_ms,
            severity: new.severity,
            source: new.source,
            code: new.code.to_owned(),
            message: new.message,
            detail: new.detail,
            items: new.items,
            items_more: new.items_more,
            failed: new.failed,
            failed_more: new.failed_more,
            retriable: new.retriable,
            action: new.action.map(str::to_owned),
            count: 1,
        };
        self.next_id += 1;
        self.entries.push_back(entry.clone());
        while self.entries.len() > MAX_ENTRIES {
            self.entries.pop_front();
        }
        entry
    }

    /// The latest `n` entries, oldest first.
    pub fn latest(&self, n: usize) -> Vec<ActivityEntry> {
        let skip = self.entries.len().saturating_sub(n);
        self.entries.iter().skip(skip).cloned().collect()
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn take_dirty_json(&mut self) -> Option<String> {
        if !self.dirty {
            return None;
        }
        self.dirty = false;
        serde_json::to_string(&self.entries).ok()
    }

    /// Anything unreadable gives an empty log: the file is never a reason not to start.
    pub fn from_json(text: &str) -> Self {
        let mut log = Self::new();
        if let Ok(entries) = serde_json::from_str::<Vec<ActivityEntry>>(text) {
            let skip = entries.len().saturating_sub(MAX_ENTRIES);
            log.entries = entries.into_iter().skip(skip).collect();
            log.next_id = log.entries.iter().map(|e| e.id).max().unwrap_or(0) + 1;
        }
        log
    }
}

pub fn save(dir: &Path, json: &str) -> std::io::Result<()> {
    crate::fsutil::write_atomic(&dir.join(FILE_NAME), json.as_bytes(), 0o600)
}

pub fn load(dir: &Path) -> ActivityLog {
    match std::fs::read_to_string(dir.join(FILE_NAME)) {
        Ok(text) => ActivityLog::from_json(&text),
        Err(_) => ActivityLog::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn warn(msg: &str) -> NewEntry {
        NewEntry::new(Severity::Warn, Source::Mpd, "mpd.disconnected", msg).retriable()
    }

    #[test]
    fn identical_consecutive_entries_merge() {
        let mut log = ActivityLog::new();
        let a = log.record(warn("lost"), 100);
        let b = log.record(warn("lost"), 200);
        assert_eq!((a.id, a.count), (1, 1));
        assert_eq!((b.id, b.count, b.ts_ms), (1, 2, 200));
        assert_eq!(log.len(), 1);
        let c = log.record(warn("lost again"), 300);
        assert_eq!(c.id, 2);
        let d = log.record(
            NewEntry::new(Severity::Info, Source::Mpd, "mpd.connected", "up"),
            400,
        );
        let e = log.record(warn("lost again"), 500);
        assert_eq!((d.id, e.id, e.count), (3, 4, 1));
    }

    #[test]
    fn a_long_list_is_cut_and_the_rest_counted() {
        let names: Vec<String> = (0..MAX_ITEMS + 40).map(|i| format!("{i}.mp3")).collect();
        let entry = warn("moved")
            .items(names.clone(), names.len())
            .failed(&["x.mp3: gone".to_owned()]);
        assert_eq!((entry.items.len(), entry.items_more), (MAX_ITEMS, 40));
        assert_eq!((entry.failed.len(), entry.failed_more), (1, 0));
    }

    #[test]
    fn only_the_last_thousand_are_kept() {
        let mut log = ActivityLog::new();
        for i in 0..(MAX_ENTRIES + 50) {
            log.record(warn(&format!("m{i}")), i as u64);
        }
        assert_eq!(log.len(), MAX_ENTRIES);
        let all = log.latest(usize::MAX);
        assert_eq!(all.first().map(|e| e.message.as_str()), Some("m50"));
        assert_eq!(log.latest(3).len(), 3);
        assert_eq!(
            log.latest(1).first().map(|e| e.message.clone()),
            Some(format!("m{}", MAX_ENTRIES + 49))
        );
    }

    #[test]
    fn the_log_survives_a_restart_and_ids_continue() {
        let mut log = ActivityLog::new();
        log.record(warn("one"), 1);
        log.record(warn("two"), 2);
        let json = log.take_dirty_json().unwrap();
        assert_eq!(log.take_dirty_json(), None, "nothing new to save");
        let mut again = ActivityLog::from_json(&json);
        assert_eq!(again.len(), 2);
        assert_eq!(again.record(warn("three"), 3).id, 3);
    }

    #[test]
    fn a_damaged_file_starts_an_empty_log() {
        assert!(ActivityLog::from_json("{not json").is_empty());
        assert!(ActivityLog::from_json("[{\"id\":1}]").is_empty());
    }

    #[test]
    fn long_texts_are_cut() {
        let e = NewEntry::new(Severity::Error, Source::Mpd, "x", &"y".repeat(5000));
        assert!(e.message.len() < 500);
    }

    #[test]
    fn saving_and_loading_use_the_state_directory() {
        let dir = std::env::temp_dir().join(format!("tonearm-activity-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut log = ActivityLog::new();
        log.record(warn("saved"), 1);
        save(&dir, &log.take_dirty_json().unwrap()).unwrap();
        assert_eq!(load(&dir).len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(dir.join(FILE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(load(&dir).is_empty());
    }
}
