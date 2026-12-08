//! Artist photos (see docs/ARCHITECTURE.md, "Artist images").
//!
//! A background pass, after the index is built, looks for a photo of every album artist, one
//! artist at a time and at most one request a second to each host:
//! 1. Lidarr's artist poster, when Lidarr is set up and holds the artist (by MusicBrainz id,
//!    else by exact name; several namesakes are kept as choices for the user);
//! 2. with a fanart.tv key and a MusicBrainz artist id in the tags: fanart.tv's artist
//!    thumbnails.
//!
//! Otherwise the artist keeps its album cover.
//!
//! The picture goes through the same decode and re-encode as covers and is kept as square
//! thumbnails next to the album ones (`<state>/thumbs/<v>-<size>.jpg`). What was decided,
//! hits and misses alike, is in `<state>/thumbs/artist-photos.json`: a miss is tried again
//! after [`MISS_RETRY_MS`]. Nothing is ever written to the music share.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tonearm_proto::library::fold;

use super::art::{self, Store};
use crate::covers::image as cover_image;
use crate::covers::sources::{PACE, SourceUrls, Sources, is_mbid};
use crate::net::fetch::encode;
use crate::net::{Fetcher, Request};
use crate::settings::Settings;

pub const FILE_NAME: &str = "artist-photos.json";
/// A miss is looked at again after this long (30 days).
pub const MISS_RETRY_MS: u64 = 30 * 24 * 60 * 60 * 1000;
/// Smaller pictures would be blurry in the large circle.
const MIN_SIDE: u32 = 200;
/// Largest photo downloaded.
const MAX_PHOTO_BYTES: usize = 8 * 1024 * 1024;
const PHOTO_TIMEOUT: Duration = Duration::from_secs(30);
/// Namesakes offered to choose from.
pub const MAX_NAMESAKES: usize = 4;
/// Stop a pass after this many failures in a row (the network or Lidarr is down).
const MAX_FAILURES: u32 = 5;
/// The source of photos kept before 0.1.6, whose terms do not allow keeping copies: dropped
/// at start (see [`load`]).
const DROPPED_SOURCE: &str = "Deezer";

pub const FANART: &str = "fanart.tv";
pub const LIDARR: &str = "Lidarr";

/// The pictures found, each with what tells it apart from its namesakes.
pub type Poster<'a> =
    Pin<Box<dyn Future<Output = Result<Vec<(String, Vec<u8>)>, String>> + Send + 'a>>;

/// Lidarr's artist pictures, when Lidarr is set up (the library starts before Lidarr, which
/// fills this in).
pub trait ArtistImages: Send + Sync {
    /// The poster of the artist Lidarr holds under this MusicBrainz id, or else those of the
    /// artists of exactly this name; empty when Lidarr is not set up or holds none.
    fn poster<'a>(&'a self, name: &'a str, mb: &'a str) -> Poster<'a>;
}

/// One namesake's photo the user can choose.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Choice {
    pub v: String,
    pub source: String,
    /// What tells the namesakes apart (Lidarr's disambiguation, "90s US grunge band").
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
}

fn is_false(b: &bool) -> bool {
    !*b
}

/// What is known about one artist's photo.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct PhotoInfo {
    /// Version of the thumbnails; empty for a miss.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub v: String,
    /// Where the photo came from; empty for a miss.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub source: String,
    /// Unix time (ms) of the decision.
    #[serde(default)]
    pub checked_ms: u64,
    /// The name and id it was decided for (redone when they change).
    #[serde(default)]
    pub key: String,
    /// The user chose the album cover: no photo is shown or looked for.
    #[serde(default, skip_serializing_if = "is_false")]
    pub album: bool,
    /// Without a photo: the namesakes found, for the user to choose from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub choices: Vec<Choice>,
}

pub fn load(store: &Store) -> HashMap<u32, PhotoInfo> {
    std::fs::read(store.dir().join(FILE_NAME))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default()
}

/// Forgets the photos and choices of a dropped source, so those artists are looked up again;
/// returns their versions, whose thumbnails the caller deletes.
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
    super::write_atomic(&store.dir().join(FILE_NAME), &json)
}

/// What the library needs for the photo pass.
#[derive(Clone)]
pub struct PhotosConfig {
    pub http: Arc<Fetcher>,
    pub urls: SourceUrls,
    /// `library.artist_photos` is read from here, and followed when it changes.
    pub settings: Arc<Settings>,
    /// The fanart.tv key, when the user set one for covers.
    pub fanart_key: Arc<dyn Fn() -> Option<String> + Send + Sync>,
    /// Wait between two requests to one host (tests shorten it).
    pub pace: Duration,
    /// Wait before a pass that nobody asked for starts, so a start-up is left alone.
    pub start_delay: Duration,
    /// Lidarr, once it is started.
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

/// A name for comparing: folded, `&` as "and", punctuation as spaces, a leading "the" dropped.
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

/// What to look for.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub name: String,
    pub mb: String,
}

/// A photo found and made: its version, source and thumbnails.
pub struct Found {
    pub v: String,
    pub source: &'static str,
    pub thumbs: art::Thumbs,
    /// For a namesake: what tells it apart.
    pub label: String,
}

/// What a lookup decided.
pub enum Outcome {
    Photo(Found),
    /// Several namesakes, none standing out: the user chooses.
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

/// An error that is a plain "no such thing" rather than a failure.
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

    /// A photo for the artist: `Ok(Outcome::Nothing)` is a decision (nothing confident),
    /// `Err` a failure to be tried again later (nothing is remembered).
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
        if is_mbid(&mb)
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

    /// Download one picture and make its thumbnails. `Ok(None)`: not usable (too small, not
    /// an image the decoder accepts).
    async fn make(&self, url: &str, source: &'static str) -> Result<Option<Found>, String> {
        let req = Request {
            redirects: 3,
            pace: Some(self.pace),
            ..Request::image(url, cover_image::KINDS, MAX_PHOTO_BYTES, PHOTO_TIMEOUT)
        };
        let got = self.http.get(&req).await?;
        Self::made(got.body, source, String::new()).await
    }

    /// Thumbnails of a downloaded picture; `Ok(None)` when it is not usable.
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

fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        text.to_owned()
    } else {
        text.replace(key, "…")
    }
}

/// Saves a photo's thumbnails; false when they could not be written.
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

/// One artist the pass looks for.
#[derive(Debug, Clone)]
pub struct Todo {
    pub id: u32,
    pub query: Query,
    pub key: String,
}

/// The cache key of an artist: its normalised name and MusicBrainz id.
pub fn key_of(name: &str, mb: &str) -> String {
    format!("{}|{}", norm_name(name), mb.trim().to_ascii_lowercase())
}

/// Whether an artist has to be looked up: no decision yet, a hit whose thumbnails are gone or
/// whose name changed, or a miss older than [`MISS_RETRY_MS`]. The user's choice of the album
/// cover is never redone.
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

/// Names that are not a person or a band: nothing to look up.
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

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Look up every artist of `todo` in order; `on` is asked before each one (the setting may
/// have been switched off meanwhile).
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
    use serde_json::json;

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
        // "The" alone is a name.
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
