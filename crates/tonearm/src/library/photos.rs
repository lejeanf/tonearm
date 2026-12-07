//! Artist photos (see docs/ARCHITECTURE.md, "Artist images").
//!
//! A background pass, after the index is built, looks for a photo of every album artist, one
//! artist at a time and at most one request a second to each host:
//! 1. Lidarr's artist poster, when Lidarr is set up and holds the artist;
//! 2. with a MusicBrainz artist id in the tags: MusicBrainz's links to the artist's Deezer
//!    page, then Deezer's artist by id;
//! 3. with a fanart.tv key and an id: fanart.tv's artist thumbnails;
//! 4. Deezer's artist search, accepting only a candidate whose normalised name is exactly the
//!    artist's; with several, the one whose albums overlap the library's. When none stands
//!    out, the namesakes' photos are kept as choices for the user.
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
/// Namesakes compared by their albums.
const MAX_NAMESAKES: usize = 4;
/// Stop a pass after this many failures in a row (the network is down, or Deezer is angry).
const MAX_FAILURES: u32 = 5;
/// Deezer's picture for an artist without one: the md5 of the empty string in the path, or an
/// empty path segment (`/images/artist//1000x1000...`).
const DEEZER_EMPTY_HASH: &str = "d41d8cd98f00b204e9800998ecf8427e";

pub const DEEZER: &str = "Deezer";
pub const FANART: &str = "fanart.tv";
pub const LIDARR: &str = "Lidarr";

/// The bytes of one picture, or `None` when there is none.
pub type Poster<'a> = Pin<Box<dyn Future<Output = Result<Option<Vec<u8>>, String>> + Send + 'a>>;

/// Lidarr's artist pictures, when Lidarr is set up (the library starts before Lidarr, which
/// fills this in).
pub trait ArtistImages: Send + Sync {
    /// The poster of the artist Lidarr holds under this MusicBrainz id, or else under exactly
    /// this name; `Ok(None)` when Lidarr is not set up or does not hold the artist.
    fn poster<'a>(&'a self, name: &'a str, mb: &'a str) -> Poster<'a>;
}

/// One namesake's photo the user can choose.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Choice {
    pub v: String,
    pub source: String,
    /// What tells the namesakes apart ("12 albums · 40 000 fans").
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
        self.settings.get(tonearm_proto::setting::ARTIST_PHOTOS) != "off"
    }
}

// ------------------------------------------------------------------ names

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

/// An album title for comparing: what is in brackets ("(Deluxe Edition)") is dropped.
pub fn norm_title(s: &str) -> String {
    let mut depth = 0u32;
    let plain: String = s
        .chars()
        .filter(|c| match c {
            '(' | '[' => {
                depth += 1;
                false
            }
            ')' | ']' => {
                depth = depth.saturating_sub(1);
                false
            }
            _ => depth == 0,
        })
        .collect();
    norm_name(&plain)
}

/// Deezer's stand-in for an artist without a picture (or no address at all).
pub fn is_placeholder(url: &str) -> bool {
    let u = url.trim();
    u.is_empty()
        || !(u.starts_with("https://") || u.starts_with("http://"))
        || u.contains("/artist//")
        || u.to_ascii_lowercase().contains(DEEZER_EMPTY_HASH)
}

/// The Deezer artist id in a link such as `https://www.deezer.com/en/artist/27`.
pub fn deezer_id_from_url(url: &str) -> Option<u64> {
    let rest = url.split_once("deezer.com/")?.1;
    let mut segs = rest.split(['/', '?', '#']);
    segs.find(|s| *s == "artist")?;
    segs.next()?.parse().ok()
}

/// A Deezer artist as the API describes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DzArtist {
    pub id: u64,
    pub name: String,
    pub picture: String,
    pub albums: u64,
    pub fans: u64,
}

impl DzArtist {
    /// What tells namesakes apart.
    fn label(&self) -> String {
        let n = |v: u64, one: &str, many: &str| format!("{v} {}", if v == 1 { one } else { many });
        format!(
            "{} · {}",
            n(self.albums, "album", "albums"),
            n(self.fans, "fan", "fans")
        )
    }
}

fn dz_artist(v: &Value) -> Option<DzArtist> {
    let s = |p: &str| v.get(p).and_then(Value::as_str).unwrap_or_default();
    let picture = [s("picture_xl"), s("picture_big")]
        .into_iter()
        .find(|u| !u.is_empty())
        .unwrap_or_default();
    let n = |p: &str| v.get(p).and_then(Value::as_u64).unwrap_or_default();
    Some(DzArtist {
        id: v.get("id")?.as_u64()?,
        name: s("name").to_owned(),
        picture: picture.to_owned(),
        albums: n("nb_album"),
        fans: n("nb_fan"),
    })
}

/// `data` of an artist search.
pub fn parse_deezer_search(v: &Value) -> Vec<DzArtist> {
    v.get("data")
        .and_then(Value::as_array)
        .map(|a| a.iter().filter_map(dz_artist).collect())
        .unwrap_or_default()
}

/// The candidates whose normalised name is the artist's.
pub fn exact_matches<'a>(cands: &'a [DzArtist], name: &str) -> Vec<&'a DzArtist> {
    let want = norm_name(name);
    if want.is_empty() {
        return Vec::new();
    }
    cands
        .iter()
        .filter(|c| norm_name(&c.name) == want)
        .collect()
}

/// Titles of a Deezer artist's albums (`data[].title`).
fn parse_deezer_albums(v: &Value) -> Vec<String> {
    v.get("data")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|x| x.get("title").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// How many of the library's albums a candidate also has.
pub fn overlap(library: &HashSet<String>, theirs: &[String]) -> usize {
    let theirs: HashSet<String> = theirs.iter().map(|t| norm_title(t)).collect();
    library.iter().filter(|t| theirs.contains(*t)).count()
}

/// The index of the one best score, when it is above zero and nobody ties it.
pub fn unique_best(scores: &[usize]) -> Option<usize> {
    let best = *scores.iter().max()?;
    if best == 0 || scores.iter().filter(|&&s| s == best).count() > 1 {
        return None;
    }
    scores.iter().position(|&s| s == best)
}

/// Deezer artist ids MusicBrainz links the artist to.
fn parse_mb_deezer(v: &Value) -> Option<u64> {
    v.get("relations")?
        .as_array()?
        .iter()
        .filter_map(|r| r.pointer("/url/resource").and_then(Value::as_str))
        .find_map(deezer_id_from_url)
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

// ------------------------------------------------------------------ finding

/// What to look for.
#[derive(Debug, Clone, Default)]
pub struct Query {
    pub name: String,
    pub mb: String,
    /// The folded titles ([`norm_title`]) of the artist's albums in the library.
    pub albums: HashSet<String>,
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

/// What Deezer's search by name gave.
enum ByName {
    One(DzArtist),
    Namesakes(Vec<DzArtist>),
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
    e.contains(" 404")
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
                Ok(Some(bytes)) => {
                    if let Some(f) = Self::made(bytes, LIDARR, String::new()).await? {
                        return Ok(Outcome::Photo(f));
                    }
                }
                Ok(None) => {}
                // Lidarr down is no reason to skip the other sources.
                Err(e) => tracing::debug!(error = %e, "Lidarr artist poster"),
            }
        }
        if is_mbid(&mb) {
            match self.mb_deezer(&mb).await {
                Ok(Some(id)) => match self.deezer_artist(id).await {
                    Ok(a) if !is_placeholder(&a.picture) => {
                        match self.make(&a.picture, DEEZER).await {
                            Ok(Some(f)) => return Ok(Outcome::Photo(f)),
                            Ok(None) => {}
                            Err(e) => soft(e),
                        }
                    }
                    Ok(_) => {}
                    Err(e) => soft(e),
                },
                Ok(None) => {}
                Err(e) => soft(e),
            }
            if let Some(key) = (self.fanart_key)() {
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
        }
        match self.deezer_by_name(q).await {
            Ok(ByName::One(a)) if !is_placeholder(&a.picture) => {
                match self.make(&a.picture, DEEZER).await {
                    Ok(Some(f)) => return Ok(Outcome::Photo(f)),
                    Ok(None) => {}
                    Err(e) => soft(e),
                }
            }
            Ok(ByName::Namesakes(all)) => {
                let mut choices = Vec::new();
                for a in all.iter().filter(|a| !is_placeholder(&a.picture)) {
                    match self.make(&a.picture, DEEZER).await {
                        Ok(Some(mut f)) => {
                            f.label = a.label();
                            if !choices.iter().any(|c: &Found| c.v == f.v) {
                                choices.push(f);
                            }
                        }
                        Ok(None) => {}
                        Err(e) => soft(e),
                    }
                }
                match choices.len() {
                    0 => {}
                    1 => return Ok(Outcome::Photo(choices.remove(0))),
                    _ => return Ok(Outcome::Choices(choices)),
                }
            }
            Ok(_) => {}
            Err(e) => soft(e),
        }
        match failure {
            Some(e) => Err(e),
            None => Ok(Outcome::Nothing),
        }
    }

    async fn mb_deezer(&self, mb: &str) -> Result<Option<u64>, String> {
        let url = format!(
            "{}/ws/2/artist/{mb}?inc=url-rels&fmt=json",
            self.sources.urls.musicbrainz
        );
        Ok(parse_mb_deezer(
            &self.sources.json(&url, self.pace, &[]).await?,
        ))
    }

    async fn deezer_artist(&self, id: u64) -> Result<DzArtist, String> {
        let url = format!("{}/artist/{id}", self.sources.urls.deezer);
        let v = self.sources.json(&url, self.pace, &[]).await?;
        dz_artist(&v).ok_or_else(|| "the answer is not an artist".to_owned())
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

    /// The one confident Deezer match: a single exact name, or among several the one whose
    /// albums overlap the library's. Several with none standing out are namesakes.
    async fn deezer_by_name(&self, q: &Query) -> Result<ByName, String> {
        let url = format!(
            "{}/search/artist?q={}&limit=10",
            self.sources.urls.deezer,
            encode(q.name.trim())
        );
        let found = parse_deezer_search(&self.sources.json(&url, self.pace, &[]).await?);
        let mut exact = exact_matches(&found, &q.name);
        match exact.len() {
            0 => return Ok(ByName::Nothing),
            1 => return Ok(exact.pop().cloned().map_or(ByName::Nothing, ByName::One)),
            _ => {}
        }
        exact.truncate(MAX_NAMESAKES);
        let namesakes = || ByName::Namesakes(exact.iter().map(|c| (*c).clone()).collect());
        if q.albums.is_empty() {
            return Ok(namesakes());
        }
        let mut scores = Vec::with_capacity(exact.len());
        for c in &exact {
            let url = format!(
                "{}/artist/{}/albums?limit=100",
                self.sources.urls.deezer, c.id
            );
            let v = self.sources.json(&url, self.pace, &[]).await?;
            scores.push(overlap(&q.albums, &parse_deezer_albums(&v)));
        }
        Ok(match unique_best(&scores).and_then(|i| exact.get(i)) {
            Some(c) => ByName::One((*c).clone()),
            None => namesakes(),
        })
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

// ------------------------------------------------------------------ the pass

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

    fn dz(id: u64, name: &str, picture: &str) -> DzArtist {
        DzArtist {
            id,
            name: name.into(),
            picture: picture.into(),
            albums: 0,
            fans: 0,
        }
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
        // "The" alone is a name.
        assert_eq!(norm_name("The The"), "the");
        assert_eq!(norm_name("The"), "the");
        assert_eq!(norm_name("東京事変"), "東京事変");
        assert_ne!(norm_name("Air"), norm_name("Air Supply"));
        assert_eq!(norm_title("OK Computer (Deluxe Edition)"), "ok computer");
        assert_eq!(norm_title("Kid A [Remastered] "), "kid a");
    }

    #[test]
    fn only_exact_names_are_candidates() {
        let found = vec![
            dz(1, "Air Supply", "https://x/a.jpg"),
            dz(2, "Air", "https://x/b.jpg"),
            dz(3, "AIR", "https://x/c.jpg"),
            dz(4, "Airs", "https://x/d.jpg"),
        ];
        let ids: Vec<u64> = exact_matches(&found, "Air").iter().map(|a| a.id).collect();
        assert_eq!(ids, [2, 3]);
        assert!(exact_matches(&found, "").is_empty());
        assert!(exact_matches(&found, "Nobody").is_empty());
    }

    #[test]
    fn namesakes_are_told_apart_by_their_albums() {
        let library: HashSet<String> = ["moon safari", "talkie walkie"]
            .into_iter()
            .map(str::to_owned)
            .collect();
        let theirs = |t: &[&str]| t.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let french = overlap(
            &library,
            &theirs(&["Moon Safari (Remastered)", "Talkie Walkie"]),
        );
        let other = overlap(&library, &theirs(&["Greatest Hits"]));
        assert_eq!((french, other), (2, 0));
        assert_eq!(unique_best(&[other, french]), Some(1));
        assert_eq!(unique_best(&[0, 0]), None, "no overlap at all: skip");
        assert_eq!(unique_best(&[2, 2]), None, "a tie: skip");
        assert_eq!(unique_best(&[]), None);
    }

    #[test]
    fn deezers_empty_picture_is_rejected() {
        assert!(is_placeholder(""));
        assert!(is_placeholder(
            "https://cdn-images.dzcdn.net/images/artist//1000x1000-000000-80-0-0.jpg"
        ));
        assert!(is_placeholder(
            "https://e-cdns-images.dzcdn.net/images/artist/d41d8cd98f00b204e9800998ecf8427e/1000x1000-000000-80-0-0.jpg"
        ));
        assert!(is_placeholder("javascript:alert(1)"));
        assert!(!is_placeholder(
            "https://cdn-images.dzcdn.net/images/artist/0a1b2c3d4e5f60718293a4b5c6d7e8f9/1000x1000-000000-80-0-0.jpg"
        ));
    }

    #[test]
    fn deezer_answers_are_read_defensively() {
        let v = json!({"data": [
            {"id": 7, "name": "Air", "picture_xl": "https://x/xl.jpg", "picture_big": "https://x/big.jpg"},
            {"id": 8, "name": "Air", "picture_big": "https://x/big8.jpg"},
            {"name": "no id"},
            "junk"
        ]});
        let got = parse_deezer_search(&v);
        assert_eq!(got.len(), 2);
        assert_eq!(got[0].picture, "https://x/xl.jpg");
        assert_eq!(got[1].picture, "https://x/big8.jpg");
        assert!(parse_deezer_search(&json!({"error": {}})).is_empty());
        assert!(parse_deezer_search(&json!(null)).is_empty());
    }

    #[test]
    fn musicbrainz_links_name_the_deezer_artist() {
        for (url, id) in [
            ("https://www.deezer.com/artist/1234", Some(1234)),
            ("https://www.deezer.com/en/artist/55?utm=1", Some(55)),
            ("https://deezer.com/fr/artist/9/", Some(9)),
            ("https://www.deezer.com/album/1", None),
            ("https://www.deezer.com/artist/abc", None),
            ("https://example.com/artist/1", None),
        ] {
            assert_eq!(deezer_id_from_url(url), id, "{url}");
        }
        let v = json!({"relations": [
            {"type": "official homepage", "url": {"resource": "https://air.example"}},
            {"type": "streaming", "url": {"resource": "https://www.deezer.com/artist/1234"}}
        ]});
        assert_eq!(parse_mb_deezer(&v), Some(1234));
        assert_eq!(parse_mb_deezer(&json!({"relations": []})), None);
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
            source: "Deezer".into(),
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
}
