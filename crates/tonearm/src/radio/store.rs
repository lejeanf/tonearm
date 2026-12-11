//! The favourites list in `radios.json`. See docs/ARCHITECTURE.md, "Radio favourites file".

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::SystemTime;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tonearm_proto::{ImportProblem, ImportResult, Station, StationDraft};

use super::validate::{self, stream_key};

pub const FILE_NAME: &str = "radios.json";
pub const SCHEMA_VERSION: u32 = 1;
/// Upper bound on the list (keeps the snapshot sent to every client small).
pub const MAX_STATIONS: usize = 500;

/// Why a change was refused. `Display` is shown to the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RadioError {
    Invalid(String),
    Duplicate(String),
    NotFound,
    Full,
    /// The file on disk cannot be used; nothing is written until it is fixed.
    Blocked(String),
    Io(String),
}

impl std::fmt::Display for RadioError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(why) => write!(f, "{why}"),
            Self::Duplicate(name) => write!(f, "already in your favourites as {name}"),
            Self::NotFound => write!(f, "that station is not in your favourites any more"),
            Self::Full => write!(f, "the favourites list is full ({MAX_STATIONS} stations)"),
            Self::Blocked(why) => write!(
                f,
                "the favourites file cannot be used ({why}); fix or move {FILE_NAME} in the state directory"
            ),
            Self::Io(why) => write!(f, "cannot save the favourites: {why}"),
        }
    }
}

impl std::error::Error for RadioError {}

#[derive(Debug, Serialize, Deserialize)]
struct FileData {
    version: u32,
    next_id: u32,
    stations: Vec<Station>,
}

/// What the file looked like when it was last read or written.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

#[derive(Debug)]
struct Inner {
    stations: Vec<Station>,
    next_id: u32,
    seen: Option<Stamp>,
    blocked: Option<String>,
}

#[derive(Debug)]
pub struct RadioStore {
    /// `None`: kept in memory only (tests, and a state directory that does not exist).
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
    tx: watch::Sender<Arc<Vec<Station>>>,
}

impl RadioStore {
    /// A store that is never written to disk.
    pub fn memory() -> Arc<Self> {
        Self::build(None)
    }

    /// A missing file is an empty list; an unreadable one blocks changes. `None` is [`Self::memory`].
    pub fn open(dir: Option<&Path>) -> Arc<Self> {
        Self::build(dir.map(|d| d.join(FILE_NAME)))
    }

    fn build(path: Option<PathBuf>) -> Arc<Self> {
        let (tx, _) = watch::channel(Arc::new(Vec::new()));
        let store = Self {
            path,
            inner: Mutex::new(Inner {
                stations: Vec::new(),
                next_id: 1,
                seen: None,
                blocked: None,
            }),
            tx,
        };
        {
            let mut inner = store.lock();
            store.reload(&mut inner, false);
            store.tx.send_replace(Arc::new(inner.stations.clone()));
        }
        Arc::new(store)
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn stamp(path: &Path) -> Option<Stamp> {
        let m = std::fs::metadata(path).ok()?;
        Some(Stamp {
            modified: m.modified().ok(),
            len: m.len(),
        })
    }

    /// Reads the file when it differs from what was last seen. Returns whether the list
    /// changed. A failure blocks changes and keeps the list in memory.
    fn reload(&self, inner: &mut Inner, force: bool) -> bool {
        let Some(path) = &self.path else { return false };
        let now = Self::stamp(path);
        if !force && now == inner.seen {
            return false;
        }
        inner.seen = now.clone();
        let Some(_) = now else {
            // The file went away (or never existed): an empty list, ready for the first save.
            let changed = !inner.stations.is_empty();
            inner.stations.clear();
            inner.blocked = None;
            return changed;
        };
        match read_file(path) {
            Ok(data) => {
                let changed = data.stations != inner.stations;
                inner.next_id = data
                    .next_id
                    .max(data.stations.iter().map(|s| s.id).max().unwrap_or(0) + 1);
                inner.stations = data.stations;
                inner.blocked = None;
                changed
            }
            Err(why) => {
                tracing::error!(path = %path.display(), %why, "cannot read the radio favourites; changes are refused until the file is fixed");
                inner.blocked = Some(why);
                false
            }
        }
    }

    /// Picks up an edit made on disk, and tells the subscribers about it.
    fn sync(&self, inner: &mut Inner) {
        if self.reload(inner, false) {
            self.tx.send_replace(Arc::new(inner.stations.clone()));
        }
    }

    /// Before a change: locks the file against the other processes that write it
    /// (`tonearm import-mympd`), then reads it whatever its time stamp says. The lock is
    /// dropped after the save. Never held across an `.await`.
    fn begin_change(&self, inner: &mut Inner) -> Result<Option<crate::fsutil::Locked>, RadioError> {
        let Some(path) = &self.path else {
            return Ok(None);
        };
        let lock = crate::fsutil::locked(path).map_err(|e| {
            tracing::warn!(file = %path.display(), error = %e, "radio favourites not saved: the file cannot be locked");
            RadioError::Io(format!("cannot lock the radio favourites: {e}"))
        })?;
        if self.reload(inner, true) {
            self.tx.send_replace(Arc::new(inner.stations.clone()));
        }
        Ok(Some(lock))
    }

    fn publish(&self, inner: &Inner) {
        self.tx.send_replace(Arc::new(inner.stations.clone()));
    }

    fn save(&self, inner: &mut Inner) -> Result<(), RadioError> {
        if let Some(why) = &inner.blocked {
            return Err(RadioError::Blocked(why.clone()));
        }
        let Some(path) = &self.path else {
            return Ok(());
        };
        let data = FileData {
            version: SCHEMA_VERSION,
            next_id: inner.next_id,
            stations: inner.stations.clone(),
        };
        let json = serde_json::to_vec_pretty(&data).map_err(|e| RadioError::Io(e.to_string()))?;
        crate::fsutil::write_atomic(path, &json, 0o640)
            .map_err(|e| RadioError::Io(e.to_string()))?;
        inner.seen = Self::stamp(path);
        Ok(())
    }

    pub fn list(&self) -> Vec<Station> {
        let mut inner = self.lock();
        self.sync(&mut inner);
        inner.stations.clone()
    }

    pub fn blocked(&self) -> Option<String> {
        let mut inner = self.lock();
        self.sync(&mut inner);
        inner.blocked.clone()
    }

    /// A receiver that sees the list after every change (including edits made on disk, which
    /// are noticed when something reads or changes the store).
    pub fn subscribe(&self) -> watch::Receiver<Arc<Vec<Station>>> {
        self.tx.subscribe()
    }

    pub fn get(&self, id: u32) -> Option<Station> {
        self.list().into_iter().find(|s| s.id == id)
    }

    /// The name of the station that already has one of these streams.
    fn find_duplicate<'a>(stations: &'a [Station], draft: &StationDraft) -> Option<&'a Station> {
        let keys: Vec<String> = draft.streams.iter().map(|s| stream_key(s)).collect();
        stations.iter().find(|s| {
            s.station
                .streams
                .iter()
                .any(|x| keys.contains(&stream_key(x)))
        })
    }

    /// For the import preview: which of these (already cleaned) drafts the list has, or an
    /// earlier draft of the same batch has.
    pub fn mark_duplicates(&self, drafts: &[StationDraft]) -> Vec<bool> {
        let mut inner = self.lock();
        self.sync(&mut inner);
        let mut seen: Vec<String> = inner
            .stations
            .iter()
            .flat_map(|s| s.station.streams.iter().map(|x| stream_key(x)))
            .collect();
        drafts
            .iter()
            .map(|d| {
                let keys: Vec<String> = d.streams.iter().map(|s| stream_key(s)).collect();
                let dup = keys.iter().any(|k| seen.contains(k));
                seen.extend(keys);
                dup
            })
            .collect()
    }

    /// Adds a station at the end. Refused when invalid, when one of its streams is already a
    /// favourite, or when the list is full.
    pub fn add(&self, draft: StationDraft) -> Result<Station, RadioError> {
        let draft = validate::clean(draft).map_err(RadioError::Invalid)?;
        let mut inner = self.lock();
        let _file = self.begin_change(&mut inner)?;
        if let Some(blocked) = &inner.blocked {
            return Err(RadioError::Blocked(blocked.clone()));
        }
        if let Some(dup) = Self::find_duplicate(&inner.stations, &draft) {
            return Err(RadioError::Duplicate(dup.station.name.clone()));
        }
        if inner.stations.len() >= MAX_STATIONS {
            return Err(RadioError::Full);
        }
        let station = Station {
            id: inner.next_id,
            station: draft,
        };
        inner.next_id += 1;
        inner.stations.push(station.clone());
        if let Err(e) = self.save(&mut inner) {
            inner.stations.pop();
            inner.next_id -= 1;
            return Err(e);
        }
        self.publish(&inner);
        Ok(station)
    }

    /// Adds many at once (one write): duplicates are skipped and counted, invalid ones are
    /// reported, and the list stops growing at [`MAX_STATIONS`].
    pub fn add_many(&self, drafts: Vec<StationDraft>) -> Result<ImportResult, RadioError> {
        let mut inner = self.lock();
        let _file = self.begin_change(&mut inner)?;
        if let Some(blocked) = &inner.blocked {
            return Err(RadioError::Blocked(blocked.clone()));
        }
        let before = (inner.stations.clone(), inner.next_id);
        let mut result = ImportResult::default();
        for draft in drafts {
            let label = draft.name.clone();
            match validate::clean(draft) {
                Err(reason) => result.problems.push(ImportProblem { label, reason }),
                Ok(d) if Self::find_duplicate(&inner.stations, &d).is_some() => result.skipped += 1,
                Ok(_) if inner.stations.len() >= MAX_STATIONS => {
                    result.problems.push(ImportProblem {
                        label,
                        reason: RadioError::Full.to_string(),
                    });
                }
                Ok(d) => {
                    let id = inner.next_id;
                    inner.next_id += 1;
                    inner.stations.push(Station { id, station: d });
                    result.added += 1;
                }
            }
        }
        if result.added > 0 {
            if let Err(e) = self.save(&mut inner) {
                (inner.stations, inner.next_id) = before;
                return Err(e);
            }
            self.publish(&inner);
        }
        Ok(result)
    }

    /// Moves a station by `delta` places (negative = towards the top), stopping at the ends.
    pub fn move_by(&self, id: u32, delta: i32) -> Result<(), RadioError> {
        let mut inner = self.lock();
        let _file = self.begin_change(&mut inner)?;
        let from = inner
            .stations
            .iter()
            .position(|s| s.id == id)
            .ok_or(RadioError::NotFound)?;
        let last = inner.stations.len() - 1;
        let to = i64::try_from(from)
            .unwrap_or(0)
            .saturating_add(i64::from(delta))
            .clamp(0, i64::try_from(last).unwrap_or(0));
        let to = usize::try_from(to).unwrap_or(from);
        if to == from {
            return Ok(());
        }
        let before = inner.stations.clone();
        let item = inner.stations.remove(from);
        inner.stations.insert(to, item);
        if let Err(e) = self.save(&mut inner) {
            inner.stations = before;
            return Err(e);
        }
        self.publish(&inner);
        Ok(())
    }

    pub fn remove(&self, id: u32) -> Result<(), RadioError> {
        let mut inner = self.lock();
        let _file = self.begin_change(&mut inner)?;
        let at = inner
            .stations
            .iter()
            .position(|s| s.id == id)
            .ok_or(RadioError::NotFound)?;
        let removed = inner.stations.remove(at);
        if let Err(e) = self.save(&mut inner) {
            inner.stations.insert(at, removed);
            return Err(e);
        }
        self.publish(&inner);
        Ok(())
    }
}

fn read_file(path: &Path) -> Result<FileData, String> {
    let bytes = std::fs::read(path).map_err(|e| e.to_string())?;
    // The version first, so a newer layout is named as such instead of "missing field".
    #[derive(Deserialize)]
    struct Head {
        version: u32,
    }
    let head: Head =
        serde_json::from_slice(&bytes).map_err(|e| format!("not a favourites file: {e}"))?;
    if head.version != SCHEMA_VERSION {
        return Err(format!(
            "schema version {} is not the one this Tonearm understands ({SCHEMA_VERSION})",
            head.version
        ));
    }
    serde_json::from_slice(&bytes).map_err(|e| format!("damaged: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(name: &str) -> StationDraft {
        StationDraft {
            name: name.into(),
            streams: vec![format!(
                "https://stream.example.com/{}",
                name.to_lowercase().replace(' ', "-")
            )],
            ..StationDraft::default()
        }
    }

    fn names(s: &RadioStore) -> Vec<String> {
        s.list().into_iter().map(|x| x.station.name).collect()
    }

    fn tmp() -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "tonearm-radio-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map_or(0, |t| t.as_nanos())
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn add_keeps_order_and_ids_are_stable_and_never_reused() {
        let s = RadioStore::memory();
        let a = s.add(d("Alpha")).unwrap();
        let b = s.add(d("Bravo")).unwrap();
        let c = s.add(d("Charlie")).unwrap();
        assert_eq!([a.id, b.id, c.id], [1, 2, 3]);
        s.remove(b.id).unwrap();
        let e = s.add(d("Echo")).unwrap();
        assert_eq!(e.id, 4, "a removed id is not handed out again");
        assert_eq!(names(&s), ["Alpha", "Charlie", "Echo"]);
    }

    #[test]
    fn move_by_stops_at_the_ends_and_unknown_ids_fail() {
        let s = RadioStore::memory();
        let ids: Vec<u32> = ["A", "B", "C", "D"]
            .iter()
            .map(|n| s.add(d(n)).unwrap().id)
            .collect();
        s.move_by(ids[0], 1).unwrap();
        assert_eq!(names(&s), ["B", "A", "C", "D"]);
        s.move_by(ids[3], -2).unwrap();
        assert_eq!(names(&s), ["B", "D", "A", "C"]);
        s.move_by(ids[1], -5).unwrap();
        assert_eq!(names(&s), ["B", "D", "A", "C"], "already first");
        s.move_by(ids[2], 99).unwrap();
        assert_eq!(names(&s), ["B", "D", "A", "C"], "already last");
        s.move_by(ids[0], 99).unwrap();
        assert_eq!(names(&s), ["B", "D", "C", "A"]);
        assert_eq!(s.move_by(77, 1), Err(RadioError::NotFound));
        assert_eq!(s.remove(77), Err(RadioError::NotFound));
    }

    #[test]
    fn invalid_and_duplicate_stations_are_refused() {
        let s = RadioStore::memory();
        s.add(d("Alpha")).unwrap();
        assert!(matches!(s.add(d("Alpha")), Err(RadioError::Duplicate(n)) if n == "Alpha"));
        let mut same_stream = d("Other name");
        same_stream.streams = vec!["HTTPS://STREAM.example.com/alpha".into()];
        assert!(matches!(s.add(same_stream), Err(RadioError::Duplicate(_))));
        let mut bad = d("Bad");
        bad.streams = vec!["http://localhost/x".into()];
        assert!(matches!(s.add(bad), Err(RadioError::Invalid(_))));
        assert_eq!(names(&s), ["Alpha"]);
    }

    #[test]
    fn the_list_is_capped() {
        let s = RadioStore::memory();
        let many: Vec<StationDraft> = (0..MAX_STATIONS + 3).map(|i| d(&format!("S{i}"))).collect();
        let r = s.add_many(many).unwrap();
        assert_eq!(r.added as usize, MAX_STATIONS);
        assert_eq!(r.problems.len(), 3);
        assert!(matches!(s.add(d("One more")), Err(RadioError::Full)));
    }

    #[test]
    fn add_many_counts_added_skipped_and_problems_with_one_write() {
        let dir = tmp();
        let s = RadioStore::open(Some(&dir));
        s.add(d("Alpha")).unwrap();
        let mut bad = d("Broken");
        bad.streams = vec!["ftp://example.com/x".into()];
        let r = s
            .add_many(vec![d("Alpha"), d("Bravo"), bad, d("Bravo"), d("Charlie")])
            .unwrap();
        assert_eq!((r.added, r.skipped), (2, 2));
        assert_eq!(r.problems.len(), 1);
        assert_eq!(r.problems[0].label, "Broken");
        assert_eq!(names(&s), ["Alpha", "Bravo", "Charlie"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn mark_duplicates_sees_the_list_and_earlier_items_of_the_batch() {
        let s = RadioStore::memory();
        s.add(d("Alpha")).unwrap();
        let marks = s.mark_duplicates(&[d("Alpha"), d("Bravo"), d("Bravo"), d("Charlie")]);
        assert_eq!(marks, [true, false, true, false]);
    }

    #[test]
    fn the_list_survives_a_restart_with_ids_order_and_every_field() {
        let dir = tmp();
        {
            let s = RadioStore::open(Some(&dir));
            let mut full = d("Alpha");
            full.logo = "https://img.example.com/a.webp".into();
            full.homepage = "https://alpha.example.com/".into();
            full.country = "France".into();
            full.language = "French".into();
            full.codec = "AAC".into();
            full.bitrate = 192;
            full.tags = vec!["Jazz".into(), "Live".into()];
            full.description = "A station".into();
            s.add(full).unwrap();
            let b = s.add(d("Bravo")).unwrap();
            s.add(d("Charlie")).unwrap();
            s.move_by(b.id, -1).unwrap();
            s.remove(3).unwrap();
        }
        let s = RadioStore::open(Some(&dir));
        let list = s.list();
        assert_eq!(names(&s), ["Bravo", "Alpha"]);
        assert_eq!(list[1].station.bitrate, 192);
        assert_eq!(list[1].station.tags, ["Jazz", "Live"]);
        assert_eq!(list[1].station.logo, "https://img.example.com/a.webp");
        assert_eq!(
            s.add(d("Delta")).unwrap().id,
            4,
            "next_id survives, 3 is not reused"
        );
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(text.contains("\"version\": 1"), "{text}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_damaged_or_newer_file_blocks_changes_and_is_left_alone() {
        for (content, expect) in [
            ("{ not json", "not a favourites file"),
            (
                r#"{"version":2,"next_id":1,"stations":[]}"#,
                "schema version 2",
            ),
            (r#"{"version":1,"stations":"nope"}"#, "damaged"),
        ] {
            let dir = tmp();
            std::fs::write(dir.join(FILE_NAME), content).unwrap();
            let s = RadioStore::open(Some(&dir));
            assert!(s.list().is_empty());
            assert!(s.blocked().is_some_and(|b| b.contains(expect)), "{content}");
            let err = s.add(d("Alpha")).unwrap_err();
            assert!(matches!(err, RadioError::Blocked(_)), "{content}");
            assert!(err.to_string().contains(FILE_NAME));
            assert_eq!(s.add_many(vec![d("Alpha")]).unwrap_err(), err);
            assert_eq!(
                std::fs::read_to_string(dir.join(FILE_NAME)).unwrap(),
                content
            );
            std::fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn an_edit_on_disk_is_picked_up_and_published() {
        let dir = tmp();
        let s = RadioStore::open(Some(&dir));
        let mut rx = s.subscribe();
        s.add(d("Alpha")).unwrap();
        assert!(rx.has_changed().unwrap());
        rx.borrow_and_update();
        // Another process (the command line import) rewrites the file.
        let other = RadioStore::open(Some(&dir));
        other.add_many(vec![d("Bravo")]).unwrap();
        assert_eq!(names(&s), ["Alpha", "Bravo"]);
        assert!(rx.has_changed().unwrap(), "subscribers hear about it");
        assert_eq!(rx.borrow_and_update().len(), 2);
        // A later change builds on it instead of overwriting it.
        s.add(d("Charlie")).unwrap();
        assert_eq!(names(&other), ["Alpha", "Bravo", "Charlie"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_processes_adding_at_once_lose_nothing() {
        let dir = tmp();
        let threads: Vec<_> = (0..2)
            .map(|t| {
                let dir = dir.clone();
                std::thread::spawn(move || {
                    let s = RadioStore::open(Some(&dir));
                    for i in 0..20 {
                        s.add(d(&format!("t{t}-{i}"))).unwrap();
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        let all = RadioStore::open(Some(&dir)).list();
        assert_eq!(all.len(), 40);
        let ids: std::collections::BTreeSet<u32> = all.iter().map(|s| s.id).collect();
        assert_eq!(ids.len(), 40, "no id given twice");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_write_that_fails_is_reported_and_adds_nothing() {
        let dir = tmp();
        let s = RadioStore::open(Some(&dir));
        s.add(d("Alpha")).unwrap();
        // The state directory disappears: the temp file cannot be created.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(matches!(s.add(d("Bravo")), Err(RadioError::Io(_))));
        assert!(!names(&s).contains(&"Bravo".to_owned()));
    }
}
