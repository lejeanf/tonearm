use crate::util::{now_ms, redact};
use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;
use tonearm_proto::lidarr::valid_mbid;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tonearm_proto::library::fold;

use super::art::{self, Store};
use crate::covers::image as cover_image;
use crate::covers::sources::{PACE, SourceUrls, Sources};
use crate::net::fetch::encode;
use crate::net::{Fetcher, Request};
use crate::settings::Settings;

pub const FILE_NAME: &str = "artist-photos.json";
pub const MISS_RETRY_MS: u64 = 30 * 24 * 60 * 60 * 1000;
const MIN_SIDE: u32 = 200;
const MAX_PHOTO_BYTES: usize = 8 * 1024 * 1024;
const PHOTO_TIMEOUT: Duration = Duration::from_secs(30);
pub const MAX_NAMESAKES: usize = 4;
const MAX_FAILURES: u32 = 5;
const DROPPED_SOURCE: &str = "Deezer";

pub const FANART: &str = "fanart.tv";
pub const LIDARR: &str = "Lidarr";

pub type Poster<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<(String, Vec<u8>)>, String>> + Send + 'a>>;

pub trait ArtistImages: Send + Sync {
    fn poster<'a>(&'a self, name: &'a str, mb: &'a str) -> Poster<'a>;
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Choice {
    pub v: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PhotoInfo {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub v: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    #[serde(default)]
    pub checked_ms: u64,
    #[serde(default)]
    pub key: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub album: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
}

pub fn load(store: &Store) -> HashMap<u32, PhotoInfo> {
    crate::fsutil::load_json(&store.dir().join(FILE_NAME))
}

pub fn forget_dropped(photos: &mut HashMap<u32, PhotoInfo>) -> HashSet<String> {
    let mut gone = HashSet::new();
    photos.retain(|_, info| {
        let had_choices = !info.choices.is_empty();
        info.choices.retain(|c| {
            let drop = c.source == DROPPED_SOURCE;
            if drop {
                gone.insert(c.v.clone());
            }
            !drop
        });
        if info.source == DROPPED_SOURCE {
            gone.insert(std::mem::take(&mut info.v));
            return false;
        }
        !(had_choices && info.choices.is_empty() && info.v.is_empty() && !info.album)
    });
    gone
}

pub fn save(store: &Store, photos: &HashMap<u32, PhotoInfo>) -> std::io::Result<()> {
    std::fs::create_dir_all(store.dir())?;
    let json = serde_json::to_vec(photos).map_err(std::io::Error::other)?;
    crate::fsutil::write_atomic_concurrent(&store.dir().join(FILE_NAME), &json, 0o640)
}

#[derive(Clone)]
pub struct PhotosConfig {
    pub http: Arc<Fetcher>,
    pub urls: SourceUrls,
    pub settings: Arc<Settings>,
    pub fanart_key: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    pub pace: Duration,
    pub start_delay: Duration,
    pub lidarr: Arc<OnceLock<Arc<dyn ArtistImages>>>,
}

impl PhotosConfig {
    pub fn new(http: Arc<Fetcher>, urls: SourceUrls, settings: Arc<Settings>) -> Self {
        Self {
            http,
            urls,
            settings,
            fanart_key: Arc::new(|| None),
            pace: PACE,
            start_delay: Duration::from_secs(20),
            lidarr: Arc::new(OnceLock::new()),
        }
    }

    pub fn enabled(&self) -> bool {
        self.settings.get(tonearm_proto::setting::ARTIST_PHOTOS) == "on"
    }
}

pub fn norm_name(s: &str) -> String {
    let folded = fold(s).replace('&', " and ");
    let words: Vec<&str> = folded
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    match words.split_first() {
        Some((&"the", rest)) if !rest.is_empty() => rest.join(" "),
        _ => words.join(" "),
    }
}

fn parse_fanart_thumbs(v: &Value) -> Vec<String> {
    v.get("artistthumb")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|t| t.get("url").and_then(Value::as_str))
                .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
                .take(2)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

#[derive(Debug, Clone, Default)]
pub struct Query {
    pub name: String,
    pub mb: String,
}

pub struct Found {
    pub v: String,
    pub source: &'static str,
    pub thumbs: art::Thumbs,
    pub label: String,
}

pub enum Outcome {
    Photo(Found),
    Choices(Vec<Found>),
    Nothing,
}

pub struct Finder {
    sources: Sources,
    http: Arc<Fetcher>,
    pace: Duration,
    fanart_key: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    lidarr: Option<Arc<dyn ArtistImages>>,
}

fn not_found(e: &str) -> bool {
    crate::net::status_in(e) == Some(404)
}

impl Finder {
    pub fn new(cfg: &PhotosConfig) -> Self {
        Self {
            sources: Sources::new(cfg.http.clone(), cfg.urls.clone()),
            http: cfg.http.clone(),
            pace: cfg.pace,
            fanart_key: cfg.fanart_key.clone(),
            lidarr: cfg.lidarr.get().cloned(),
        }
    }

    pub async fn find(&self, q: &Query) -> Result<Outcome, String> {
        let mut failure: Option<String> = None;
        let mut soft = |e: String| {
            if !not_found(&e) {
                failure = Some(e);
            }
        };
        let mb = q.mb.trim().to_ascii_lowercase();
        if let Some(lidarr) = &self.lidarr {
            match lidarr.poster(&q.name, &mb).await {
                Ok(posters) => {
                    let mut choices: Vec<Found> = Vec::new();
                    for (label, bytes) in posters {
                        if let Some(f) = Self::made(bytes, LIDARR, label).await?
                            && !choices.iter().any(|c| c.v == f.v)
                        {
                            choices.push(f);
                        }
                    }
                    match choices.len() {
                        0 => {}
                        1 => {
                            let mut f = choices.remove(0);
                            f.label.clear();
                            return Ok(Outcome::Photo(f));
                        }
                        _ => return Ok(Outcome::Choices(choices)),
                    }
                }
                Err(e) => tracing::debug!(error = %e, "Lidarr artist poster"),
            }
        }
        if valid_mbid(&mb)
            && let Some(key) = (self.fanart_key)()
        {
            match self.fanart(&mb, &key).await {
                Ok(urls) => {
                    for url in urls {
                        match self.make(&url, FANART).await {
                            Ok(Some(f)) => return Ok(Outcome::Photo(f)),
                            Ok(None) => {}
                            Err(e) => soft(redact(&e, &key)),
                        }
                    }
                }
                Err(e) => soft(redact(&e, &key)),
            }
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(Outcome::Nothing),
        }
    }

    async fn fanart(&self, mb: &str, key: &str) -> Result<Vec<String>, String> {
        let url = format!(
            "{}/v3/music/{mb}?api_key={}",
            self.sources.urls.fanart,
            encode(key)
        );
        Ok(parse_fanart_thumbs(
            &self.sources.json(&url, self.pace, &[]).await?,
        ))
    }

    async fn make(&self, url: &str, source: &'static str) -> Result<Option<Found>, String> {
        let req = Request {
            redirects: 3,
            pace: Some(self.pace),
            ..Request::image(url, cover_image::KINDS, MAX_PHOTO_BYTES, PHOTO_TIMEOUT)
        };
        let got = self.http.get(&req).await?;
        Self::made(got.body, source, String::new()).await
    }

    async fn made(
        body: Vec<u8>,
        source: &'static str,
        label: String,
    ) -> Result<Option<Found>, String> {
        let made = tokio::task::spawn_blocking(move || -> Result<(String, art::Thumbs), String> {
            let img = cover_image::decode(&body)?;
            if img.width().min(img.height()) < MIN_SIDE {
                return Err("the picture is too small".into());
            }
            Ok((art::version_of(&body), art::thumbs_of(&img)?))
        })
        .await
        .map_err(|e| e.to_string())?;
        match made {
            Ok((v, thumbs)) => Ok(Some(Found {
                v,
                source,
                thumbs,
                label,
            })),
            Err(why) => {
                tracing::debug!(%why, source, "artist photo could not be used");
                Ok(None)
            }
        }
    }
}

async fn keep(store: &Store, f: &Found) -> bool {
    let (s2, v, thumbs) = (store.clone(), f.v.clone(), f.thumbs.clone());
    let saved = tokio::task::spawn_blocking(move || s2.save(&v, &thumbs)).await;
    if matches!(saved, Ok(Ok(()))) {
        true
    } else {
        tracing::warn!("cannot save an artist photo");
        false
    }
}

#[derive(Debug, Clone)]
pub struct Todo {
    pub id: u32,
    pub query: Query,
    pub key: String,
}

pub fn key_of(name: &str, mb: &str) -> String {
    format!("{}|{}", norm_name(name), mb.trim().to_ascii_lowercase())
}

pub fn needs_lookup(
    info: Option<&PhotoInfo>,
    key: &str,
    now_ms: u64,
    has_thumbs: impl Fn(&str) -> bool,
) -> bool {
    let Some(i) = info else { return true };
    if i.album {
        return false;
    }
    if i.key != key {
        return true;
    }
    if i.v.is_empty() {
        now_ms.saturating_sub(i.checked_ms) >= MISS_RETRY_MS
    } else {
        !has_thumbs(&i.v)
    }
}

pub fn lookup_worthy(name: &str) -> bool {
    let n = norm_name(name);
    n.chars().count() >= 2
        && n != norm_name(super::model::VARIOUS)
        && n != norm_name(super::model::UNKNOWN_ARTIST)
        && n != "various"
}

pub enum PhotoMsg {
    Found(u32, PhotoInfo),
    Done,
}

pub async fn run_pass(
    cfg: PhotosConfig,
    store: Store,
    todo: Vec<Todo>,
    delay: Duration,
    tx: mpsc::Sender<PhotoMsg>,
) {
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let finder = Finder::new(&cfg);
    let started = std::time::Instant::now();
    let (mut hits, mut misses, mut failures) = (0u32, 0u32, 0u32);
    for t in todo {
        if !cfg.enabled() {
            break;
        }
        let info = match finder.find(&t.query).await {
            Ok(Outcome::Photo(f)) => {
                if !keep(&store, &f).await {
                    continue;
                }
                hits += 1;
                failures = 0;
                PhotoInfo {
                    v: f.v,
                    source: f.source.to_owned(),
                    checked_ms: now_ms(),
                    key: t.key,
                    ..PhotoInfo::default()
                }
            }
            Ok(Outcome::Choices(all)) => {
                let mut choices = Vec::new();
                for f in all {
                    if keep(&store, &f).await {
                        choices.push(Choice {
                            v: f.v,
                            source: f.source.to_owned(),
                            label: f.label,
                        });
                    }
                }
                misses += 1;
                failures = 0;
                PhotoInfo {
                    checked_ms: now_ms(),
                    key: t.key,
                    choices,
                    ..PhotoInfo::default()
                }
            }
            Ok(Outcome::Nothing) => {
                misses += 1;
                failures = 0;
                PhotoInfo {
                    checked_ms: now_ms(),
                    key: t.key,
                    ..PhotoInfo::default()
                }
            }
            Err(why) => {
                failures += 1;
                tracing::debug!(%why, "artist photo lookup failed");
                if failures >= MAX_FAILURES {
                    tracing::info!("artist photos: too many failures, trying again later");
                    break;
                }
                continue;
            }
        };
        if tx.send(PhotoMsg::Found(t.id, info)).await.is_err() {
            return;
        }
    }
    tracing::info!(
        hits,
        misses,
        secs = started.elapsed().as_secs(),
        "artist photo pass done"
    );
    let _ = tx.send(PhotoMsg::Done).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use serde_json::json;

    #[test]
    fn a_damaged_photo_list_is_kept_aside() {
        let dir = TempDir::new("photos-damaged");
        let store = Store::new(&dir);
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::write(store.dir().join(FILE_NAME), "{broken").unwrap();
        assert!(load(&store).is_empty());
        assert!(store.dir().join("artist-photos.json.damaged").exists());
    }

    #[test]
    fn names_match_without_case_accents_punctuation_or_the() {
        assert_eq!(norm_name("The Beatles"), "beatles");
        assert_eq!(norm_name("  BEATLES "), "beatles");
        assert_eq!(norm_name("Mötley Crüe"), norm_name("Motley Crue"));
        assert_eq!(
            norm_name("Simon & Garfunkel"),
            norm_name("Simon and Garfunkel")
        );
        assert_eq!(norm_name("AC/DC"), norm_name("ac-dc"));
        assert_eq!(norm_name("Guns N' Roses"), "guns n roses");
        assert_eq!(norm_name("Sigur Rós"), "sigur ros");
        assert_eq!(norm_name("The The"), "the");
        assert_eq!(norm_name("The"), "the");
        assert_eq!(norm_name("東京事変"), "東京事変");
        assert_ne!(norm_name("Air"), norm_name("Air Supply"));
    }

    #[test]
    fn fanart_thumbnails_are_https_addresses() {
        assert_eq!(
            parse_fanart_thumbs(
                &json!({"artistthumb": [{"url": "https://f/1.jpg"}, {"url": "ftp://x"}]})
            ),
            ["https://f/1.jpg"]
        );
    }

    #[test]
    fn lookups_are_redone_for_new_artists_old_misses_and_lost_files_only() {
        let day = 24 * 60 * 60 * 1000;
        let key = key_of("The Beatles", "");
        let hit = PhotoInfo {
            v: "0123456789abcdef".into(),
            source: LIDARR.into(),
            checked_ms: 1,
            key: key.clone(),
            ..PhotoInfo::default()
        };
        let miss = PhotoInfo {
            checked_ms: 10 * day,
            key: key.clone(),
            ..PhotoInfo::default()
        };
        let pinned = PhotoInfo {
            album: true,
            key: "other".into(),
            ..PhotoInfo::default()
        };
        let present = |_: &str| true;
        assert!(needs_lookup(None, &key, 0, present));
        assert!(!needs_lookup(Some(&hit), &key, 99 * day, present));
        assert!(
            needs_lookup(Some(&hit), &key, 99 * day, |_| false),
            "files are gone"
        );
        assert!(needs_lookup(Some(&hit), "renamed|", 99 * day, present));
        assert!(
            !needs_lookup(Some(&miss), &key, 39 * day, present),
            "a miss is remembered"
        );
        assert!(
            needs_lookup(Some(&miss), &key, 40 * day, present),
            "30 days later: again"
        );
        assert!(!needs_lookup(Some(&pinned), &key, 999 * day, present));
        assert!(lookup_worthy("Björk"));
        assert!(!lookup_worthy("Various Artists"));
        assert!(!lookup_worthy("Unknown artist"));
        assert!(!lookup_worthy("x"));
    }

    #[test]
    fn photos_from_a_dropped_source_are_forgotten() {
        let info = |v: &str, source: &str| PhotoInfo {
            v: v.into(),
            source: source.into(),
            checked_ms: 1,
            ..PhotoInfo::default()
        };
        let choice = |v: &str, source: &str| Choice {
            v: v.into(),
            source: source.into(),
            label: String::new(),
        };
        let mut photos = HashMap::from([
            (1, info("aaaa", DROPPED_SOURCE)),
            (2, info("bbbb", LIDARR)),
            (
                3,
                PhotoInfo {
                    choices: vec![
                        choice("cccc", DROPPED_SOURCE),
                        choice("dddd", DROPPED_SOURCE),
                    ],
                    ..PhotoInfo::default()
                },
            ),
            (
                4,
                PhotoInfo {
                    choices: vec![choice("eeee", DROPPED_SOURCE), choice("ffff", LIDARR)],
                    ..PhotoInfo::default()
                },
            ),
            (5, PhotoInfo::default()),
            (
                6,
                PhotoInfo {
                    album: true,
                    ..PhotoInfo::default()
                },
            ),
        ]);
        let gone = forget_dropped(&mut photos);
        let mut gone: Vec<_> = gone.into_iter().collect();
        gone.sort();
        assert_eq!(gone, ["aaaa", "cccc", "dddd", "eeee"]);
        let mut left: Vec<_> = photos.keys().copied().collect();
        left.sort_unstable();
        assert_eq!(left, [2, 4, 5, 6], "1 and 3 are looked up again");
        assert_eq!(photos[&4].choices, [choice("ffff", LIDARR)]);
    }
}
