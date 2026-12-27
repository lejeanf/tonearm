use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};

use super::feed::Item;
use crate::util::lock;

pub const FILE_NAME: &str = "podcast-episodes.json";
const SCHEMA_VERSION: u32 = 1;
const MAX_FILE_BYTES: usize = 32 * 1024 * 1024;
pub const KEPT_PER_SHOW: usize = 200;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stored {
    pub id: String,
    pub title: String,
    #[serde(default)]
    pub published_ms: u64,
    #[serde(default)]
    pub duration_s: u32,
    #[serde(default)]
    pub bytes: u64,
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<String>,
    #[serde(default)]
    pub position_ms: u32,
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub listened_ms: u64,
}

pub fn episode_id(guid: &str) -> String {
    let digest = Sha1::digest(guid.as_bytes());
    digest.iter().take(8).map(|b| format!("{b:02x}")).collect()
}

pub fn valid_id(id: &str) -> bool {
    id.len() == 16
        && id
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

#[derive(Serialize, Deserialize)]
struct FileData {
    version: u32,
    feeds: BTreeMap<u64, Vec<Stored>>,
}

#[derive(Debug)]
pub struct Episodes {
    path: Option<PathBuf>,
    feeds: Mutex<BTreeMap<u64, Vec<Stored>>>,
    blocked: Option<String>,
}

impl Episodes {
    pub fn open(dir: Option<&std::path::Path>) -> Self {
        let Some(dir) = dir else {
            return Self {
                path: None,
                feeds: Mutex::new(BTreeMap::new()),
                blocked: None,
            };
        };
        let path = dir.join(FILE_NAME);
        let (feeds, blocked) = match crate::fsutil::read_limited(&path, MAX_FILE_BYTES) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => (BTreeMap::new(), None),
            Err(e) => (BTreeMap::new(), Some(e.to_string())),
            Ok(bytes) => match serde_json::from_slice::<FileData>(&bytes) {
                Ok(d) if d.version == SCHEMA_VERSION => (d.feeds, None),
                Ok(d) => (BTreeMap::new(), Some(format!("version {}", d.version))),
                Err(e) => (BTreeMap::new(), Some(e.to_string())),
            },
        };
        Self {
            path: Some(path),
            feeds: Mutex::new(feeds),
            blocked,
        }
    }

    pub fn list(&self, feed_id: u64) -> Vec<Stored> {
        lock(&self.feeds).get(&feed_id).cloned().unwrap_or_default()
    }

    pub fn get(&self, feed_id: u64, id: &str) -> Option<Stored> {
        lock(&self.feeds)
            .get(&feed_id)?
            .iter()
            .find(|e| e.id == id)
            .cloned()
    }

    pub fn merge(&self, feed_id: u64, items: &[Item]) -> Result<Vec<Stored>, String> {
        let mut feeds = lock(&self.feeds);
        if let Some(why) = &self.blocked {
            return Err(format!(
                "the episode file cannot be used ({why}); fix or move {FILE_NAME} in the state directory"
            ));
        }
        let list = feeds.entry(feed_id).or_default();
        for item in items {
            let id = episode_id(&item.guid);
            match list.iter_mut().find(|e| e.id == id) {
                Some(e) => {
                    e.title.clone_from(&item.title);
                    e.published_ms = item.published_ms;
                    if item.duration_s > 0 {
                        e.duration_s = item.duration_s;
                    }
                    e.bytes = item.bytes;
                    if e.file.is_none() {
                        e.url.clone_from(&item.url);
                    }
                }
                None => list.push(Stored {
                    id,
                    title: item.title.clone(),
                    published_ms: item.published_ms,
                    duration_s: item.duration_s,
                    bytes: item.bytes,
                    url: item.url.clone(),
                    ..Stored::default()
                }),
            }
        }
        list.sort_by(|a, b| b.published_ms.cmp(&a.published_ms).then(a.id.cmp(&b.id)));
        let mut seen = 0;
        list.retain(|e| {
            seen += 1;
            seen <= KEPT_PER_SHOW || e.file.is_some() || e.position_ms > 0
        });
        let out = list.clone();
        self.save(&feeds)?;
        Ok(out)
    }

    pub fn update(
        &self,
        feed_id: u64,
        id: &str,
        change: impl FnOnce(&mut Stored),
    ) -> Result<bool, String> {
        let mut feeds = lock(&self.feeds);
        let Some(e) = feeds
            .get_mut(&feed_id)
            .and_then(|l| l.iter_mut().find(|e| e.id == id))
        else {
            return Ok(false);
        };
        let before = e.clone();
        change(e);
        if *e != before {
            self.save(&feeds)?;
        }
        Ok(true)
    }

    pub fn find_file(&self, file: &str) -> Option<(u64, Stored)> {
        lock(&self.feeds).iter().find_map(|(feed, list)| {
            list.iter()
                .find(|e| e.file.as_deref() == Some(file))
                .map(|e| (*feed, e.clone()))
        })
    }

    fn save(&self, feeds: &BTreeMap<u64, Vec<Stored>>) -> Result<(), String> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        if let Some(why) = &self.blocked {
            return Err(why.clone());
        }
        let bytes = serde_json::to_vec(&FileData {
            version: SCHEMA_VERSION,
            feeds: feeds.clone(),
        })
        .map_err(|e| e.to_string())?;
        crate::fsutil::write_atomic(path, &bytes, 0o640)
            .map_err(|e| format!("cannot save the episodes: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(guid: &str, title: &str, when: u64) -> Item {
        Item {
            guid: guid.into(),
            title: title.into(),
            published_ms: when,
            duration_s: 60,
            url: format!("https://c.example.com/{guid}.mp3"),
            bytes: 5,
        }
    }

    #[test]
    fn ids_are_stable_and_checked() {
        assert_eq!(episode_id("g"), episode_id("g"));
        assert_ne!(episode_id("g"), episode_id("h"));
        assert!(valid_id(&episode_id("g")));
        assert!(!valid_id("../etc/passwd"));
        assert!(!valid_id(&"A".repeat(16)));
    }

    #[test]
    fn merging_keeps_progress_and_files_and_sorts_newest_first() {
        let eps = Episodes::open(None);
        eps.merge(1, &[item("a", "A", 10), item("b", "B", 20)])
            .unwrap();
        let a = episode_id("a");
        eps.update(1, &a, |e| {
            e.file = Some("Podcasts/s/a.mp3".into());
            e.position_ms = 4000;
            e.played = true;
        })
        .unwrap();
        let merged = eps
            .merge(1, &[item("a", "A renamed", 10), item("c", "C", 30)])
            .unwrap();
        let titles: Vec<&str> = merged.iter().map(|e| e.title.as_str()).collect();
        assert_eq!(titles, ["C", "B", "A renamed"]);
        let kept = eps.get(1, &a).unwrap();
        assert_eq!(kept.position_ms, 4000);
        assert!(kept.played);
        assert_eq!(kept.file.as_deref(), Some("Podcasts/s/a.mp3"));
        assert_eq!(eps.find_file("Podcasts/s/a.mp3").unwrap().0, 1);
        assert!(eps.find_file("Podcasts/other.mp3").is_none());
    }

    #[test]
    fn old_episodes_fall_off_unless_downloaded() {
        let eps = Episodes::open(None);
        let items: Vec<Item> = (0..KEPT_PER_SHOW as u64 + 5)
            .map(|n| item(&format!("g{n}"), "t", n + 1))
            .collect();
        eps.merge(1, &items[..1]).unwrap();
        eps.update(1, &episode_id("g0"), |e| {
            e.file = Some("Podcasts/x.mp3".into())
        })
        .unwrap();
        let merged = eps.merge(1, &items).unwrap();
        assert_eq!(merged.len(), KEPT_PER_SHOW + 1);
        assert!(merged.iter().any(|e| e.id == episode_id("g0")));
    }

    #[test]
    fn state_survives_a_restart_and_a_damaged_file_is_never_overwritten() {
        let dir = std::env::temp_dir().join(format!("tonearm-episodes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let eps = Episodes::open(Some(&dir));
        eps.merge(9, &[item("a", "A", 1)]).unwrap();
        eps.update(9, &episode_id("a"), |e| e.position_ms = 77)
            .unwrap();
        let again = Episodes::open(Some(&dir));
        assert_eq!(again.get(9, &episode_id("a")).unwrap().position_ms, 77);
        std::fs::write(dir.join(FILE_NAME), b"{broken").unwrap();
        let broken = Episodes::open(Some(&dir));
        assert!(broken.merge(9, &[item("a", "A", 1)]).is_err());
        let kept = std::fs::read(dir.join(FILE_NAME)).unwrap();
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(kept, b"{broken");
    }
}
