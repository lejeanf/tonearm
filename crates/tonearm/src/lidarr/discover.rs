//! Discover, on the Requests page: new releases by your artists, adding the library's other
//! artists to Lidarr (unmonitored), "you might like", and the album cover proxy. See "Discover"
//! in docs/ARCHITECTURE.md.

use std::collections::{HashMap, HashSet};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tonearm_proto::library::fold;
use tonearm_proto::lidarr::{
    AddJob, DiscoverData, LibraryArtists, NewRelease, ReleaseKind, Suggestion, valid_mbid,
};
use tonearm_proto::setting;

use super::client::Client;
use super::model::{Album, Artist};
use super::related::{self, Related};
use super::{Inner, Lidarr, LidarrError, already_there, clip, lock, now_ms};
use crate::net::fetch::encode;
use crate::net::{Fetcher, Kind, Request};
use crate::ratings::Taste;

/// How long what was read from Lidarr is used before it is read again.
const SNAPSHOT_TTL: Duration = Duration::from_secs(6 * 3600);
/// Releases from this long ago are listed.
const RECENT_DAYS: i64 = 365;
const MAX_RELEASES: usize = 60;
/// The answer allowed for the two big reads (every artist; a year each way of releases).
pub(super) const BIG_ANSWER: usize = 48 * 1024 * 1024;
/// The pause between two artists added.
const ADD_PAUSE: Duration = Duration::from_millis(300);

pub const LISTENBRAINZ_HOST: &str = "labs.api.listenbrainz.org";
const LISTENBRAINZ_URL: &str = "https://labs.api.listenbrainz.org";
const ALGORITHM: &str =
    "session_based_days_1825_session_300_contribution_3_threshold_10_limit_100_filter_True_skip_30";
const SEEDS: usize = 20;
const SUGGESTIONS_TTL_MS: u64 = 24 * 3600 * 1000;
const SIMILAR_SHOWN: usize = 12;
const SIMILAR_KEPT: usize = 60;
const PER_SEED: usize = 30;
const LB_MAX_BODY: usize = 512 * 1024;
const LB_TIMEOUT: Duration = Duration::from_secs(20);
const SIMILAR_FILE: &str = "listenbrainz-similar.json";
const RELATED_FILE: &str = "musicbrainz-related.json";
/// Related artists kept from a walk (before what the user has is left out).
const RELATED_KEPT: usize = 200;
/// A suggestion reached from a liked artist counts this much more.
const FROM_LIKED: f64 = 1.5;

/// Where covers are fetched from: the Cover Art Archive and the Internet Archive it
/// redirects to, fanart.tv and Lidarr's own image cache.
pub const COVER_HOSTS: &[&str] = &[
    "coverartarchive.org",
    "archive.org",
    "assets.fanart.tv",
    "imagecache.lidarr.audio",
    "images.lidarr.audio",
];
const COVER_MAX: usize = 2 * 1024 * 1024;
const COVER_TIMEOUT: Duration = Duration::from_secs(15);
const COVER_DIR: &str = "lidarr-covers";
const COVER_DISK_CAP: u64 = 40 * 1024 * 1024;
const COVER_RETRY: Duration = Duration::from_secs(15 * 60);
const COVER_KINDS: &[Kind] = &[Kind::Png, Kind::Jpeg, Kind::Webp];

pub(super) struct Snapshot {
    at: Instant,
    pub(super) artists: Vec<Artist>,
    pub(super) albums: Vec<Album>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Candidate {
    id: String,
    name: String,
    comment: String,
    score: f64,
    similar_to: Vec<String>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct SimilarCache {
    at_ms: u64,
    candidates: Vec<Candidate>,
}

/// What the related walk finds changes with this number: a ranking kept by an older walk is
/// redone at once, not served for the rest of its day.
const RELATED_VERSION: u32 = 3;

#[derive(Debug, Default, Serialize, Deserialize)]
struct RelatedCache {
    /// [`RELATED_VERSION`] of the walk that made it; absent (0) before versions.
    #[serde(default)]
    version: u32,
    at_ms: u64,
    candidates: Vec<Related>,
}

impl RelatedCache {
    fn stale(&self, now: u64) -> bool {
        self.version != RELATED_VERSION || now.saturating_sub(self.at_ms) > SUGGESTIONS_TTL_MS
    }
}

pub struct Discover {
    covers: Arc<Fetcher>,
    lb: Arc<Fetcher>,
    lb_url: String,
    /// Tests only: plain http is fetched (the fetchers connect to a fake server).
    plain_ok: bool,
    /// The fetcher shared with the cover finder: every MusicBrainz request goes through it.
    pub(super) mb: Arc<Fetcher>,
    pub(super) mb_url: String,
    /// `mb_url` is the administrator's own mirror, which may be on the local network.
    pub(super) mb_mirror: bool,
    pub(super) state_dir: Option<PathBuf>,
    /// What was read from MusicBrainz (see [`super::mb`]), loaded from disk on first use.
    pub(super) mb_cache: Mutex<Option<super::mb::Cache>>,
    /// Held while the MusicBrainz cache file is written.
    pub(super) cache_file: Mutex<()>,
    pub(super) label_searches: Mutex<super::mb::LabelSearches>,
    related: Mutex<Option<RelatedCache>>,
    related_busy: AtomicBool,
    snapshot: Mutex<Option<Arc<Snapshot>>>,
    job: Mutex<AddJob>,
    similar: Mutex<Option<SimilarCache>>,
    similar_busy: AtomicBool,
    cover_failed: Mutex<HashMap<String, Instant>>,
}

impl Discover {
    pub fn new(
        state_dir: Option<&Path>,
        connect_to: Option<SocketAddr>,
        listenbrainz_url: Option<String>,
        mb: Arc<Fetcher>,
        mb_url: String,
        mb_mirror: bool,
    ) -> Self {
        Self {
            covers: Fetcher::restricted(connect_to, COVER_HOSTS),
            lb: Fetcher::restricted(connect_to, &[LISTENBRAINZ_HOST]),
            plain_ok: connect_to.is_some(),
            lb_url: listenbrainz_url.unwrap_or_else(|| LISTENBRAINZ_URL.to_owned()),
            mb,
            mb_url: mb_url.trim_end_matches('/').to_owned(),
            mb_mirror,
            state_dir: state_dir.map(Path::to_path_buf),
            mb_cache: Mutex::new(None),
            cache_file: Mutex::new(()),
            label_searches: Mutex::new(super::mb::LabelSearches::default()),
            related: Mutex::new(None),
            related_busy: AtomicBool::new(false),
            snapshot: Mutex::new(None),
            job: Mutex::new(AddJob::default()),
            similar: Mutex::new(None),
            similar_busy: AtomicBool::new(false),
            cover_failed: Mutex::new(HashMap::new()),
        }
    }
}

pub(super) struct LibArtist {
    name: String,
    albums: usize,
}

/// The library's album artists (compilations' "Various Artists" left out), by folded name.
pub(super) fn library_artists(index: &crate::library::model::Index) -> HashMap<String, LibArtist> {
    let mut out = HashMap::new();
    for a in &index.artists {
        let key = fold(&a.name);
        if matches!(key.as_str(), "" | "various artists" | "various" | "va") {
            continue;
        }
        let all_compilations = !a.albums.is_empty()
            && a.albums.iter().all(|id| {
                index
                    .albums
                    .iter()
                    .find(|al| al.id == *id)
                    .is_some_and(|al| al.compilation)
            });
        if all_compilations {
            continue;
        }
        out.insert(
            key,
            LibArtist {
                name: a.name.clone(),
                albums: a.albums.len(),
            },
        );
    }
    out
}

impl Lidarr {
    pub async fn discover(&self, refresh: bool) -> Result<DiscoverData, LidarrError> {
        let client = self.inner.client()?;
        let snap = self.inner.snapshot(&client, refresh).await?;
        let index = self
            .inner
            .library
            .as_ref()
            .map(crate::library::Handle::index);
        let lib = index.as_deref().map(library_artists).unwrap_or_default();
        let lidarr_names: HashMap<String, &Artist> = snap
            .artists
            .iter()
            .map(|a| (fold(&a.artist_name), a))
            .collect();
        let have: HashSet<(String, String)> = index
            .iter()
            .flat_map(|i| i.albums.iter())
            .map(|a| (fold(&a.artist_name), fold(&a.title)))
            .collect();
        let tracked = self.inner.tracked();
        let by_id: HashMap<i64, &Artist> = snap.artists.iter().map(|a| (a.id, a)).collect();

        let today = today_iso();
        let cutoff = days_ago_iso(RECENT_DAYS);
        let taste = self
            .inner
            .ratings
            .get()
            .map(|r| r.taste())
            .unwrap_or_default();
        let mut releases: Vec<NewRelease> = Vec::new();
        for a in &snap.albums {
            let Some(owner) = a
                .artist
                .as_ref()
                .filter(|o| !o.artist_name.is_empty())
                .or_else(|| by_id.get(&a.artist_id).copied())
            else {
                continue;
            };
            let name = fold(&owner.artist_name);
            let kind = a.kind();
            let date: String = a
                .release_date
                .as_deref()
                .unwrap_or_default()
                .chars()
                .take(10)
                .collect();
            if kind == ReleaseKind::Other
                || date.len() != 10
                || date < cutoff
                || !lib.contains_key(&name)
                || !valid_mbid(&a.foreign_album_id)
                || !valid_mbid(&owner.foreign_artist_id)
                || a.complete()
                || (a.id > 0 && a.monitored)
                || tracked.contains(&a.foreign_album_id.to_ascii_lowercase())
                || have.contains(&(name.clone(), fold(&a.title)))
                || taste.artist_disliked(&owner.artist_name)
                || taste.album_disliked(&owner.artist_name, &a.title)
            {
                continue;
            }
            releases.push(NewRelease {
                id: a.foreign_album_id.clone(),
                title: clip(&a.title, 160),
                artist: clip(&owner.artist_name, 120),
                artist_id: owner.foreign_artist_id.clone(),
                upcoming: date > today,
                date,
                kind,
                cover: a.cover_url().is_some(),
            });
        }
        // Liked artists first, newest first within each.
        releases.sort_by(|a, b| {
            (taste.likes_of(&a.artist) == 0)
                .cmp(&(taste.likes_of(&b.artist) == 0))
                .then_with(|| b.date.cmp(&a.date))
                .then_with(|| a.title.cmp(&b.title))
        });
        releases.truncate(MAX_RELEASES);

        let artists = LibraryArtists {
            total: u32::try_from(lib.len()).unwrap_or(u32::MAX),
            in_lidarr: u32::try_from(lib.keys().filter(|k| lidarr_names.contains_key(*k)).count())
                .unwrap_or(u32::MAX),
        };

        let want_similar = self.inner.settings.get(setting::DISCOVER_SIMILAR) == "on";
        let want_related = self.inner.settings.get(setting::DISCOVER_RELATED) == "on";
        let similar = if want_similar || want_related {
            let mut seeds: Vec<(String, String, usize)> = lib
                .iter()
                .filter_map(|(k, l)| {
                    let a = lidarr_names
                        .get(k)
                        .filter(|_| !taste.artist_disliked(&l.name))?;
                    valid_mbid(&a.foreign_artist_id)
                        .then(|| (a.foreign_artist_id.clone(), l.name.clone(), l.albums))
                })
                .collect();
            seeds.sort_by(|a, b| {
                taste
                    .likes_of(&b.1)
                    .cmp(&taste.likes_of(&a.1))
                    .then_with(|| b.2.cmp(&a.2))
                    .then_with(|| a.1.cmp(&b.1))
            });
            seeds.truncate(SEEDS);
            let known_ids: HashSet<String> = snap
                .artists
                .iter()
                .map(|a| a.foreign_artist_id.to_ascii_lowercase())
                .collect();
            let seeds: Vec<(String, String)> =
                seeds.into_iter().map(|(id, n, _)| (id, n)).collect();
            let lb = if want_similar {
                self.inner.similar(seeds.clone())
            } else {
                Vec::new()
            };
            let mb = if want_related {
                self.inner.related(seeds)
            } else {
                Vec::new()
            };
            merge(lb, mb, &known_ids, &lib, &taste)
        } else {
            Vec::new()
        };

        Ok(DiscoverData {
            releases,
            artists,
            similar,
            job: lock(&self.inner.discover.job).clone(),
        })
    }

    /// Starts adding the library's other artists to Lidarr, unmonitored.
    pub async fn add_library_artists(&self) -> Result<AddJob, LidarrError> {
        let client = self.inner.client()?;
        if lock(&self.inner.discover.job).running {
            return Err(LidarrError::Invalid(
                "artists are being added already".into(),
            ));
        }
        let snap = self.inner.snapshot(&client, true).await?;
        let index = self
            .inner
            .library
            .as_ref()
            .map(crate::library::Handle::index);
        let lib = index.as_deref().map(library_artists).unwrap_or_default();
        let known: HashSet<String> = snap.artists.iter().map(|a| fold(&a.artist_name)).collect();
        let mut names: Vec<String> = lib
            .iter()
            .filter(|(k, _)| !known.contains(*k))
            .map(|(_, l)| l.name.clone())
            .collect();
        names.sort();
        let (root, quality, metadata) = self.inner.defaults(&client).await?;
        let known_ids: HashSet<String> = snap
            .artists
            .iter()
            .map(|a| a.foreign_artist_id.to_ascii_lowercase())
            .collect();
        let job = {
            let mut j = lock(&self.inner.discover.job);
            if j.running {
                return Err(LidarrError::Invalid(
                    "artists are being added already".into(),
                ));
            }
            *j = AddJob {
                started: true,
                running: !names.is_empty(),
                total: u32::try_from(names.len()).unwrap_or(u32::MAX),
                ..AddJob::default()
            };
            j.clone()
        };
        if !names.is_empty() {
            let inner = self.inner.clone();
            tokio::spawn(async move {
                inner
                    .add_all(&client, names, known_ids, (root, quality, metadata))
                    .await;
            });
        }
        Ok(job)
    }

    /// The cover of an album: from the disk cache, else fetched from the address Lidarr
    /// gives for it. `None` when there is none, or it cannot be had.
    pub async fn cover(&self, id: &str) -> Option<(Kind, Vec<u8>)> {
        if !valid_mbid(id) {
            return None;
        }
        let id = id.to_ascii_lowercase();
        let d = &self.inner.discover;
        let path = d.state_dir.as_ref().map(|s| s.join(COVER_DIR).join(&id));
        if let Some(p) = &path
            && let Ok(bytes) = tokio::fs::read(p).await
            && bytes.len() <= COVER_MAX
            && let Some(kind) = Kind::sniff(&bytes)
        {
            return Some((kind, bytes));
        }
        if lock(&d.cover_failed)
            .get(&id)
            .is_some_and(|t| t.elapsed() < COVER_RETRY)
        {
            return None;
        }
        let got = self.fetch_cover(&id).await;
        let Some((kind, bytes)) = got else {
            let mut failed = lock(&d.cover_failed);
            if failed.len() > 2048 {
                failed.clear();
            }
            failed.insert(id, Instant::now());
            return None;
        };
        if let Some(p) = path {
            keep_cover(&p, &bytes).await;
        }
        Some((kind, bytes))
    }

    async fn fetch_cover(&self, id: &str) -> Option<(Kind, Vec<u8>)> {
        let cached = lock(&self.inner.discover.snapshot).as_ref().and_then(|s| {
            s.albums
                .iter()
                .find(|a| a.foreign_album_id.eq_ignore_ascii_case(id))
                .and_then(|a| a.cover_url().map(str::to_owned))
        });
        let url = match cached {
            Some(u) => u,
            None => {
                let client = self.inner.client().ok()?;
                let found: Vec<Album> = client
                    .get(&format!(
                        "/album/lookup?term={}",
                        encode(&format!("lidarr:{id}"))
                    ))
                    .await
                    .inspect_err(|e| tracing::warn!(error = %e, "Lidarr cover: lookup failed"))
                    .ok()?;
                let Some(album) = found
                    .iter()
                    .find(|a| a.foreign_album_id.eq_ignore_ascii_case(id))
                else {
                    tracing::warn!("Lidarr cover: Lidarr does not know the album");
                    return None;
                };
                let Some(u) = album.cover_url() else {
                    tracing::warn!("Lidarr cover: the album has no cover address");
                    return None;
                };
                u.to_owned()
            }
        };
        let host = host_of(&url);
        let url = if self.inner.discover.plain_ok {
            url
        } else {
            upgrade_https(&url)
        };
        let req = Request {
            redirects: 3,
            ..Request::image(&url, COVER_KINDS, COVER_MAX, COVER_TIMEOUT)
        };
        match self.inner.discover.covers.get(&req).await {
            Ok(f) => {
                if f.kind.is_none() {
                    tracing::warn!(%host, "Lidarr cover: not a PNG, JPEG or WebP picture");
                }
                f.kind.map(|k| (k, f.body))
            }
            Err(why) => {
                tracing::warn!(%host, %why, "Lidarr cover: not fetched");
                None
            }
        }
    }
}

/// The host of an address, for the log (never the path or the query).
fn host_of(url: &str) -> String {
    url.split("://")
        .nth(1)
        .and_then(|r| r.split(['/', '?', '#']).next())
        .unwrap_or("?")
        .chars()
        .take(80)
        .collect()
}

/// `http://` becomes `https://` (the hosts covers come from all serve https).
fn upgrade_https(url: &str) -> String {
    match url.get(..7) {
        Some(p) if p.eq_ignore_ascii_case("http://") => format!("https://{}", &url[7..]),
        _ => url.to_owned(),
    }
}

/// Keeps a cover on disk, and the folder under [`COVER_DISK_CAP`] by dropping the oldest.
async fn keep_cover(path: &Path, bytes: &[u8]) {
    let Some(dir) = path.parent() else { return };
    let result = async {
        tokio::fs::create_dir_all(dir).await?;
        // Several covers are fetched at once: each write has its own temporary file.
        let (to, data) = (path.to_path_buf(), bytes.to_vec());
        tokio::task::spawn_blocking(move || crate::library::write_atomic(&to, &data))
            .await
            .map_err(std::io::Error::other)??;
        let mut files = Vec::new();
        let mut total = 0u64;
        let mut rd = tokio::fs::read_dir(dir).await?;
        while let Some(e) = rd.next_entry().await? {
            let m = e.metadata().await?;
            total += m.len();
            files.push((m.modified().ok(), m.len(), e.path()));
        }
        if total > COVER_DISK_CAP {
            files.sort_by_key(|f| f.0);
            for (_, len, p) in files {
                if total <= COVER_DISK_CAP * 3 / 4 {
                    break;
                }
                if tokio::fs::remove_file(&p).await.is_ok() {
                    total -= len;
                }
            }
        }
        Ok::<_, std::io::Error>(())
    }
    .await;
    if let Err(e) = result {
        tracing::warn!(error = %e, "cannot keep an album cover");
    }
}

impl Inner {
    /// Lidarr's artists and albums, read at most every [`SNAPSHOT_TTL`] unless `refresh`.
    pub(super) async fn snapshot(
        &self,
        client: &Client,
        refresh: bool,
    ) -> Result<Arc<Snapshot>, LidarrError> {
        if !refresh
            && let Some(s) = lock(&self.discover.snapshot)
                .as_ref()
                .filter(|s| s.at.elapsed() < SNAPSHOT_TTL)
        {
            return Ok(s.clone());
        }
        let artists: Vec<Artist> = client.get_max("/artist", BIG_ANSWER).await?;
        let (from, to) = (days_ago_iso(RECENT_DAYS), days_ago_iso(-RECENT_DAYS));
        let albums: Vec<Album> = client
            .get_max(
                &format!(
                    "/calendar?start={}&end={}&unmonitored=true&includeArtist=true",
                    encode(&format!("{from}T00:00:00Z")),
                    encode(&format!("{to}T00:00:00Z"))
                ),
                BIG_ANSWER,
            )
            .await?;
        let snap = Arc::new(Snapshot {
            at: Instant::now(),
            artists,
            albums,
        });
        *lock(&self.discover.snapshot) = Some(snap.clone());
        Ok(snap)
    }

    /// Adds each name found by Lidarr's lookup, one at a time.
    async fn add_all(
        &self,
        client: &Client,
        names: Vec<String>,
        mut known_ids: HashSet<String>,
        (root, quality, metadata): (String, i64, i64),
    ) {
        let mut stop: Option<String> = None;
        for name in names {
            let step = self
                .add_one(client, &name, &mut known_ids, &root, quality, metadata)
                .await;
            stop = self.record(&name, step);
            if stop.is_some() {
                break;
            }
            tokio::time::sleep(ADD_PAUSE).await;
        }
        {
            let mut j = lock(&self.discover.job);
            j.running = false;
            if let Some(e) = stop {
                j.error = e;
            }
        }
        *lock(&self.discover.snapshot) = None;
    }

    /// Counts one step of the job; `Some` (the reason) when the job must stop.
    fn record(&self, name: &str, step: Result<Added, LidarrError>) -> Option<String> {
        let mut j = lock(&self.discover.job);
        j.done += 1;
        match step {
            Ok(Added::New) => j.added += 1,
            Ok(Added::Already) => j.already += 1,
            Ok(Added::NoMatch) => j.not_matched.push(clip(name, 120)),
            Err(
                e @ (LidarrError::Unreachable(_)
                | LidarrError::Slow
                | LidarrError::Unauthorized
                | LidarrError::Refused(_)
                | LidarrError::NotLidarr),
            ) => return Some(e.to_string()),
            Err(e) => {
                tracing::debug!(error = %e, "Lidarr: an artist was not added");
                j.not_matched.push(clip(name, 120));
            }
        }
        None
    }

    async fn add_one(
        &self,
        client: &Client,
        name: &str,
        known_ids: &mut HashSet<String>,
        root: &str,
        quality: i64,
        metadata: i64,
    ) -> Result<Added, LidarrError> {
        let found: Vec<Value> = client
            .get(&format!("/artist/lookup?term={}", encode(name)))
            .await?;
        let wanted = name.to_lowercase();
        let Some(mut body) = found.into_iter().find(|v| {
            v.get("artistName")
                .and_then(Value::as_str)
                .is_some_and(|n| n.to_lowercase() == wanted)
                && v.get("foreignArtistId")
                    .and_then(Value::as_str)
                    .is_some_and(valid_mbid)
        }) else {
            return Ok(Added::NoMatch);
        };
        let id = body["foreignArtistId"]
            .as_str()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if known_ids.contains(&id) {
            return Ok(Added::Already);
        }
        let Some(obj) = body.as_object_mut() else {
            return Ok(Added::NoMatch);
        };
        obj.insert("qualityProfileId".into(), json!(quality));
        obj.insert("metadataProfileId".into(), json!(metadata));
        obj.insert("rootFolderPath".into(), json!(root));
        obj.insert("monitored".into(), json!(false));
        obj.insert("monitorNewItems".into(), json!("none"));
        obj.insert(
            "addOptions".into(),
            json!({"monitor": "none", "searchForMissingAlbums": false}),
        );
        match client.post("/artist", &body).await {
            Ok(_) => {
                known_ids.insert(id);
                Ok(Added::New)
            }
            Err(LidarrError::Failed(m)) if already_there(&m) => Ok(Added::Already),
            Err(e) => Err(e),
        }
    }

    /// The ListenBrainz suggestions kept; starts a refresh when they are older than a day.
    fn similar(self: &Arc<Self>, seeds: Vec<(String, String)>) -> Vec<Candidate> {
        let d = &self.discover;
        let now = now_ms();
        let mut cache = lock(&d.similar);
        if cache.is_none() {
            *cache = d
                .state_dir
                .as_ref()
                .and_then(|s| std::fs::read(s.join(SIMILAR_FILE)).ok())
                .and_then(|b| serde_json::from_slice(&b).ok());
        }
        let stale = cache
            .as_ref()
            .is_none_or(|c| now.saturating_sub(c.at_ms) > SUGGESTIONS_TTL_MS);
        if stale
            && !seeds.is_empty()
            && d.similar_busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            let inner = self.clone();
            tokio::spawn(async move {
                let found = inner.fetch_similar(&seeds).await;
                if let Some(c) = found {
                    if let Some(dir) = &inner.discover.state_dir
                        && let Ok(b) = serde_json::to_vec(&c)
                    {
                        let _ = std::fs::write(dir.join(SIMILAR_FILE), b);
                    }
                    *lock(&inner.discover.similar) = Some(c);
                }
                inner.discover.similar_busy.store(false, Ordering::SeqCst);
            });
        }
        cache
            .as_ref()
            .map(|c| c.candidates.clone())
            .unwrap_or_default()
    }

    /// The MusicBrainz related artists kept; starts a walk when they are older than a day.
    fn related(self: &Arc<Self>, seeds: Vec<(String, String)>) -> Vec<Related> {
        let d = &self.discover;
        let now = now_ms();
        let mut cache = lock(&d.related);
        if cache.is_none() {
            *cache = d
                .state_dir
                .as_ref()
                .and_then(|s| std::fs::read(s.join(RELATED_FILE)).ok())
                .and_then(|b| serde_json::from_slice(&b).ok());
        }
        let stale = cache.as_ref().is_none_or(|c| c.stale(now));
        if stale
            && !seeds.is_empty()
            && d.related_busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            let inner = self.clone();
            tokio::spawn(async move {
                if let Some(mut candidates) = related::walk(&inner.discover, &seeds).await {
                    candidates.truncate(RELATED_KEPT);
                    let c = RelatedCache {
                        version: RELATED_VERSION,
                        at_ms: now_ms(),
                        candidates,
                    };
                    if let Some(dir) = &inner.discover.state_dir
                        && let Ok(b) = serde_json::to_vec(&c)
                    {
                        let _ = std::fs::write(dir.join(RELATED_FILE), b);
                    }
                    *lock(&inner.discover.related) = Some(c);
                }
                inner.discover.related_busy.store(false, Ordering::SeqCst);
            });
        }
        cache
            .as_ref()
            .map(|c| c.candidates.clone())
            .unwrap_or_default()
    }

    /// Asks ListenBrainz about each seed (one request a second) and adds the scores up.
    /// `None` when nothing could be read: nothing is shown and nothing is kept.
    async fn fetch_similar(&self, seeds: &[(String, String)]) -> Option<SimilarCache> {
        let mut total: HashMap<String, Candidate> = HashMap::new();
        let mut failures = 0;
        let mut answered = false;
        for (mbid, name) in seeds {
            let url = format!(
                "{}/similar-artists/json?artist_mbids={mbid}&algorithm={ALGORITHM}",
                self.discover.lb_url
            );
            let req = Request {
                pace: Some(Duration::from_secs(1)),
                ..Request::json(&url, LB_MAX_BODY, LB_TIMEOUT)
            };
            let list: Vec<Value> = match self.discover.lb.get(&req).await {
                Ok(f) => match serde_json::from_slice(&f.body) {
                    Ok(v) => v,
                    Err(e) => {
                        tracing::warn!(error = %e, "ListenBrainz: unexpected answer");
                        failures += 1;
                        if failures >= 2 {
                            break;
                        }
                        continue;
                    }
                },
                Err(why) => {
                    tracing::warn!(%why, "ListenBrainz: no suggestions");
                    failures += 1;
                    if failures >= 2 {
                        break;
                    }
                    continue;
                }
            };
            answered = true;
            for v in list.iter().take(PER_SEED) {
                let (Some(id), Some(n)) = (
                    v.get("artist_mbid").and_then(Value::as_str),
                    v.get("name").and_then(Value::as_str),
                ) else {
                    continue;
                };
                if !valid_mbid(id) || id.eq_ignore_ascii_case(mbid) {
                    continue;
                }
                let score = v.get("score").and_then(Value::as_f64).unwrap_or(0.0);
                let c = total
                    .entry(id.to_ascii_lowercase())
                    .or_insert_with(|| Candidate {
                        id: id.to_ascii_lowercase(),
                        name: clip(n, 120),
                        comment: clip(
                            v.get("comment").and_then(Value::as_str).unwrap_or_default(),
                            120,
                        ),
                        score: 0.0,
                        similar_to: Vec::new(),
                    });
                c.score += score;
                if c.similar_to.len() < 2 && !c.similar_to.contains(name) {
                    c.similar_to.push(name.clone());
                }
            }
        }
        if !answered {
            return None;
        }
        let mut candidates: Vec<Candidate> = total.into_values().collect();
        candidates.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.cmp(&b.name))
        });
        candidates.truncate(SIMILAR_KEPT);
        Some(SimilarCache {
            at_ms: now_ms(),
            candidates,
        })
    }
}

/// Added to an artist that both MusicBrainz and ListenBrainz suggest.
const BOTH_SOURCES: f64 = 0.5;

fn merge(
    similar: Vec<Candidate>,
    related: Vec<Related>,
    known_ids: &HashSet<String>,
    lib: &HashMap<String, LibArtist>,
    taste: &Taste,
) -> Vec<Suggestion> {
    let new_to_user = |id: &str, name: &str| {
        valid_mbid(id)
            && !taste.artist_disliked(name)
            && !known_ids.contains(&id.to_ascii_lowercase())
            && !lib.contains_key(&fold(name))
    };
    let similar: Vec<Candidate> = similar
        .into_iter()
        .filter(|c| new_to_user(&c.id, &c.name))
        .collect();
    let best = similar.iter().map(|c| c.score).fold(0.0_f64, f64::max);
    let mut all: HashMap<String, Related> = HashMap::new();
    for r in related.into_iter().filter(|r| new_to_user(&r.id, &r.name)) {
        all.insert(r.id.to_ascii_lowercase(), r);
    }
    for c in similar {
        let e = all
            .entry(c.id.to_ascii_lowercase())
            .or_insert_with(|| Related {
                id: c.id.clone(),
                name: c.name.clone(),
                comment: c.comment.clone(),
                ..Related::default()
            });
        // Found on MusicBrainz too: one more kind of path.
        if e.score > 0.0 {
            e.score += BOTH_SOURCES;
        }
        if best > 0.0 {
            e.score += c.score / best;
        }
        if !c.similar_to.is_empty() {
            e.reasons
                .push(format!("Similar to {}", c.similar_to.join(", ")));
        }
        if e.comment.is_empty() {
            e.comment = c.comment;
        }
    }
    let mut out: Vec<Related> = all.into_values().collect();
    let liked: Vec<&str> = lib
        .values()
        .map(|a| a.name.as_str())
        .filter(|n| taste.likes_of(n) > 0)
        .collect();
    for r in &mut out {
        if r.reasons
            .iter()
            .any(|why| liked.iter().any(|n| why.contains(n)))
        {
            r.score *= FROM_LIKED;
        }
    }
    out.sort_by(|a, b| {
        b.score
            .partial_cmp(&a.score)
            .unwrap_or(std::cmp::Ordering::Equal)
            .then_with(|| a.name.cmp(&b.name))
    });
    out.into_iter()
        .take(SIMILAR_SHOWN)
        .map(|x| Suggestion {
            id: x.id,
            name: clip(&x.name, 120),
            comment: clip(&x.comment, 120),
            reasons: x.reasons.iter().take(3).map(|r| clip(r, 160)).collect(),
        })
        .collect()
}

enum Added {
    New,
    Already,
    NoMatch,
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
fn civil(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or(1);
    let m = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or(1);
    (if m <= 2 { y + 1 } else { y }, m, d)
}

fn iso_of_days(days: i64) -> String {
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}")
}

fn today_days() -> i64 {
    i64::try_from(now_ms() / 86_400_000).unwrap_or(0)
}

fn today_iso() -> String {
    iso_of_days(today_days())
}

/// Tests only.
#[doc(hidden)]
pub fn days_ago_iso(n: i64) -> String {
    iso_of_days(today_days() - n)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn covers_kept_at_the_same_time_each_keep_their_own_picture() {
        let dir =
            std::env::temp_dir().join(format!("tonearm-lidarr-covers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let albums: Vec<(PathBuf, Vec<u8>)> = (0..64u8)
            .map(|i| (dir.join(format!("album-{i}")), vec![i; 64 * 1024]))
            .collect();
        let keeps: Vec<_> = albums
            .iter()
            .cloned()
            .map(|(p, b)| tokio::spawn(async move { keep_cover(&p, &b).await }))
            .collect();
        for k in keeps {
            k.await.unwrap();
        }
        for (p, b) in &albums {
            let got = std::fs::read(p).unwrap_or_default();
            assert!(got == *b, "{} holds another album's picture", p.display());
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_ranking_from_an_older_walk_is_redone_at_once() {
        let older: RelatedCache =
            serde_json::from_str(r#"{"at_ms": 1000, "candidates": []}"#).unwrap();
        assert!(older.stale(2000));
        let current = RelatedCache {
            version: RELATED_VERSION,
            at_ms: 1000,
            candidates: Vec::new(),
        };
        assert!(!current.stale(2000));
        assert!(current.stale(1000 + SUGGESTIONS_TTL_MS + 1));
    }

    #[test]
    fn dates_are_worked_out_by_hand_correctly() {
        assert_eq!(iso_of_days(0), "1970-01-01");
        assert_eq!(iso_of_days(19_723), "2024-01-01");
        assert_eq!(iso_of_days(19_782), "2024-02-29");
        assert_eq!(today_iso().len(), 10);
        assert!(days_ago_iso(365) < today_iso());
    }

    #[test]
    fn plain_http_cover_addresses_are_fetched_over_https() {
        assert_eq!(
            upgrade_https("http://coverartarchive.org/release/x/front.jpg"),
            "https://coverartarchive.org/release/x/front.jpg"
        );
        assert_eq!(
            upgrade_https("HTTP://assets.fanart.tv/a.jpg"),
            "https://assets.fanart.tv/a.jpg"
        );
        assert_eq!(
            upgrade_https("https://archive.org/a.jpg"),
            "https://archive.org/a.jpg"
        );
        assert_eq!(
            host_of("http://coverartarchive.org/a.jpg?token=1"),
            "coverartarchive.org"
        );
        let f = Fetcher::restricted(None, COVER_HOSTS);
        assert!(!f.allows("http://coverartarchive.org/a.jpg"));
        assert!(f.allows(&upgrade_https("http://coverartarchive.org/a.jpg")));
    }

    #[test]
    fn only_the_listed_cover_hosts_are_fetched() {
        let f = Fetcher::restricted(None, COVER_HOSTS);
        let ok = |u: &str| f.allows(u);
        assert!(ok("https://coverartarchive.org/release/x/front.jpg"));
        assert!(ok("https://ia800000.us.archive.org/1/items/x.jpg"));
        assert!(ok("https://assets.fanart.tv/a.jpg"));
        assert!(ok("https://imagecache.lidarr.audio/v1/caa/x.jpg"));
        assert!(ok("https://images.lidarr.audio/v1/caa/x.jpg"));
        assert!(!ok("https://evilarchive.org/x.jpg"));
        assert!(!ok("https://archive.org.evil.example/x.jpg"));
        assert!(!ok("https://example.com/x.jpg"));
        assert!(!ok("http://coverartarchive.org/x.jpg"));
    }
}
