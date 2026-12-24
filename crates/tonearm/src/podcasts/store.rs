use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tonearm_proto::podcasts::{MAX_SHOWS, Show};

use crate::util::lock;

pub const FILE_NAME: &str = "podcasts.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_FILE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreError {
    Full,
    Blocked(String),
    Io(String),
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Full => write!(f, "the subscription list is full ({MAX_SHOWS} shows)"),
            Self::Blocked(why) => write!(
                f,
                "the subscription file cannot be used ({why}); fix or move {FILE_NAME} in the state directory"
            ),
            Self::Io(why) => write!(f, "cannot save the subscriptions: {why}"),
        }
    }
}

impl std::error::Error for StoreError {}

#[derive(Serialize, Deserialize)]
struct FileData {
    version: u32,
    shows: Vec<Show>,
}

#[derive(Debug)]
pub struct Subscriptions {
    path: Option<PathBuf>,
    shows: Mutex<Vec<Show>>,
    blocked: Option<String>,
}

impl Subscriptions {
    pub fn memory() -> Self {
        Self {
            path: None,
            shows: Mutex::new(Vec::new()),
            blocked: None,
        }
    }

    pub fn open(dir: Option<&std::path::Path>) -> Self {
        let Some(dir) = dir else {
            return Self::memory();
        };
        let path = dir.join(FILE_NAME);
        let (shows, blocked) = match crate::fsutil::read_limited(&path, MAX_FILE_BYTES) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (Vec::new(), None),
            Err(e) => (Vec::new(), Some(e.to_string())),
            Ok(bytes) => match serde_json::from_slice::<FileData>(&bytes) {
                Ok(data) if data.version == SCHEMA_VERSION => (data.shows, None),
                Ok(data) => (Vec::new(), Some(format!("version {}", data.version))),
                Err(e) => (Vec::new(), Some(e.to_string())),
            },
        };
        Self {
            path: Some(path),
            shows: Mutex::new(shows),
            blocked,
        }
    }

    pub fn list(&self) -> Vec<Show> {
        lock(&self.shows)
            .iter()
            .cloned()
            .map(|mut s| {
                s.subscribed = true;
                s
            })
            .collect()
    }

    pub fn get(&self, feed_id: u64) -> Option<Show> {
        lock(&self.shows)
            .iter()
            .find(|s| s.feed_id == feed_id)
            .cloned()
            .map(|mut s| {
                s.subscribed = true;
                s
            })
    }

    pub fn has(&self, feed_id: u64) -> bool {
        lock(&self.shows).iter().any(|s| s.feed_id == feed_id)
    }

    pub fn add(&self, show: Show) -> Result<(), StoreError> {
        let mut shows = lock(&self.shows);
        if let Some(why) = &self.blocked {
            return Err(StoreError::Blocked(why.clone()));
        }
        if let Some(existing) = shows.iter_mut().find(|s| s.feed_id == show.feed_id) {
            *existing = show;
        } else if shows.len() >= MAX_SHOWS {
            return Err(StoreError::Full);
        } else {
            shows.push(show);
        }
        self.save(&shows)
    }

    pub fn remove(&self, feed_id: u64) -> Result<bool, StoreError> {
        let mut shows = lock(&self.shows);
        if let Some(why) = &self.blocked {
            return Err(StoreError::Blocked(why.clone()));
        }
        let before = shows.len();
        shows.retain(|s| s.feed_id != feed_id);
        if shows.len() == before {
            return Ok(false);
        }
        self.save(&shows)?;
        Ok(true)
    }

    fn save(&self, shows: &[Show]) -> Result<(), StoreError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let data = FileData {
            version: SCHEMA_VERSION,
            shows: shows.to_vec(),
        };
        let json = serde_json::to_vec_pretty(&data).map_err(|e| StoreError::Io(e.to_string()))?;
        crate::fsutil::write_atomic(path, &json, 0o640).map_err(|e| StoreError::Io(e.to_string()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(id: u64) -> Show {
        Show {
            feed_id: id,
            title: format!("Show {id}"),
            feed_url: format!("https://feeds.example.com/{id}.xml"),
            ..Show::default()
        }
    }

    #[test]
    fn adding_twice_keeps_one_entry_and_remove_reports_what_happened() {
        let s = Subscriptions::memory();
        s.add(show(1)).unwrap();
        s.add(show(1)).unwrap();
        s.add(show(2)).unwrap();
        assert_eq!(s.list().len(), 2);
        assert!(s.list().iter().all(|x| x.subscribed));
        assert!(s.has(2));
        assert_eq!(s.remove(2), Ok(true));
        assert_eq!(s.remove(2), Ok(false));
        assert!(!s.has(2));
    }

    #[test]
    fn the_list_is_capped() {
        let s = Subscriptions::memory();
        for id in 1..=MAX_SHOWS as u64 {
            s.add(show(id)).unwrap();
        }
        assert_eq!(s.add(show(9999)), Err(StoreError::Full));
        s.add(show(1)).unwrap();
    }

    #[test]
    fn subscriptions_survive_a_restart_and_a_damaged_file_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("tonearm-podcasts-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let s = Subscriptions::open(Some(&dir));
        s.add(show(5)).unwrap();
        assert_eq!(Subscriptions::open(Some(&dir)).list()[0].feed_id, 5);
        std::fs::write(dir.join(FILE_NAME), b"{ broken").unwrap();
        let damaged = Subscriptions::open(Some(&dir));
        assert!(matches!(damaged.add(show(6)), Err(StoreError::Blocked(_))));
        assert_eq!(std::fs::read(dir.join(FILE_NAME)).unwrap(), b"{ broken");
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
