//! Requests through Lidarr: search, request, follow each request to the import, then rescan
//! the library (docs/ARCHITECTURE.md, "Requests (Lidarr)").

pub mod client;
mod complete;
pub mod discover;
mod explore;
mod mb;
pub mod model;
mod related;
mod slskd;
pub mod store;
mod unstick;
mod unzip;

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use tokio::sync::{Notify, watch};
use tonearm_proto::library::fold;
use tonearm_proto::lidarr::{
    AlbumHit, ArtistDetail, ArtistHit, LidarrState, Options, Presence, Problem, Profile,
    RequestBody, RequestItem, RootFolder as RootFolderMsg, SearchResults, Stage, TestResult,
    valid_mbid,
};
use tonearm_proto::setting;

use self::client::Client;
use self::model::{Album, Artist, SearchItem};
use self::store::{Entry, Store};
use self::unstick::Unstick;
use crate::net::fetch::encode;
use crate::secrets::{Secret, Secrets};
use crate::settings::Settings;
use crate::tidy::journal::ArtistMove;

pub const KEY_NAME: &str = "lidarr_api_key";
pub use self::unstick::SLSKD_KEY_NAME;
const MAX_KEY_LEN: usize = 128;
/// How often something that is downloading or being set up is looked at; a request that only
/// waits for Lidarr to find a release is looked at six times less often.
const FAST: Duration = Duration::from_secs(5);
/// A request nobody has seen a download for after this long is no longer polled.
const STALL_AFTER_MS: u64 = 3 * 24 * 3600 * 1000;
/// An album Lidarr has not listed this long after its artist was added is given up on.
const LIST_GIVE_UP_MS: u64 = 10 * 60 * 1000;
const MAX_ALBUMS_PER_REQUEST: usize = 100;
/// How long the list of Lidarr's artists is reused by the artist pictures.
const ARTISTS_FOR: Duration = Duration::from_secs(10 * 60);

/// What went wrong, in words for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LidarrError {
    NotConfigured,
    /// Nothing answered at the address (refused, timed out, no route, name not found).
    Unreachable(String),
    /// Connected, but no answer in time.
    Slow,
    Unauthorized,
    /// The address refused this server with a status that is not Lidarr's own (403).
    Refused(u16),
    /// Something answered, but not with Lidarr's API.
    NotLidarr,
    Invalid(String),
    Failed(String),
}

impl LidarrError {
    /// The typed reason sent to clients, for the errors worth telling apart.
    pub fn problem(&self) -> Problem {
        match self {
            Self::Unreachable(address) => Problem::Unreachable {
                address: address.clone(),
            },
            Self::Slow => Problem::Slow,
            Self::Unauthorized => Problem::Unauthorized,
            Self::Refused(status) => Problem::Refused { status: *status },
            Self::NotLidarr => Problem::NotLidarr,
            other => Problem::Other {
                message: other.to_string(),
            },
        }
    }
}

impl fmt::Display for LidarrError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotConfigured => {
                f.write_str("Lidarr is not set up: add its address and API key in Settings")
            }
            Self::Unreachable(_)
            | Self::Slow
            | Self::Unauthorized
            | Self::Refused(_)
            | Self::NotLidarr => f.write_str(&self.problem().words()),
            Self::Invalid(m) | Self::Failed(m) => f.write_str(m),
        }
    }
}

pub struct LidarrConfig {
    pub settings: Arc<Settings>,
    /// Where the API key is kept; `None` keeps it in memory (tests).
    pub secrets: Option<Arc<Mutex<Secrets>>>,
    pub state_dir: Option<std::path::PathBuf>,
    pub library: Option<crate::library::Handle>,
    /// `[library] music_root`: what the chosen Lidarr root folder stands for.
    pub music_root: std::path::PathBuf,
    /// Tests only: how often a download is looked at (the default is [`FAST`]).
    #[doc(hidden)]
    pub poll: Option<Duration>,
    /// Tests only: where the cover and ListenBrainz fetches connect, and ListenBrainz's address.
    #[doc(hidden)]
    pub connect_to: Option<std::net::SocketAddr>,
    #[doc(hidden)]
    pub listenbrainz_url: Option<String>,
    /// The fetcher every MusicBrainz request goes through, shared with the cover finder so
    /// its pacing (one request a second) holds for all of them; and MusicBrainz's address.
    pub musicbrainz: Arc<crate::net::Fetcher>,
    pub musicbrainz_url: String,
    /// `musicbrainz_url` is the administrator's mirror (`[library] musicbrainz_url`), which
    /// may be on the local network.
    pub musicbrainz_mirror: bool,
    /// Where searches, grabs, blocklists and link imports are logged.
    pub activity: Option<crate::engine::Handle>,
    /// `[lidarr] import_dir`: the folder direct links are downloaded into, and the same
    /// folder as Lidarr sees it.
    pub import: Option<(std::path::PathBuf, String)>,
    /// Where the earlier copies of a completed album are set aside.
    pub duplicates: Option<Arc<crate::duplicates::Duplicates>>,
    /// Tests only: how long an imported album may take to show in the library before its
    /// earlier copies are kept (the default is ten minutes).
    #[doc(hidden)]
    pub arrival_wait: Option<Duration>,
}

/// What the last look at Lidarr said about one request.
#[derive(Debug, Clone)]
struct Seen {
    stage: Stage,
    pct: u8,
    note: String,
    last_search_ms: Option<u64>,
}

impl Seen {
    fn new(stage: Stage, pct: u8, note: impl Into<String>) -> Self {
        Self {
            stage,
            pct,
            note: note.into(),
            last_search_ms: None,
        }
    }
}

struct Inner {
    settings: Arc<Settings>,
    secrets: Option<Arc<Mutex<Secrets>>>,
    memory_key: Mutex<Option<Secret>>,
    library: Option<crate::library::Handle>,
    duplicates: Option<Arc<crate::duplicates::Duplicates>>,
    arrival_wait_ms: u64,
    music_root: std::path::PathBuf,
    fast: Duration,
    slow: Duration,
    add_after: Duration,
    store: Mutex<Store>,
    seen: Mutex<HashMap<String, Seen>>,
    error: Mutex<Option<Problem>>,
    state: watch::Sender<LidarrState>,
    kick: Notify,
    discover: discover::Discover,
    /// Plugged in once the ratings are loaded.
    ratings: std::sync::OnceLock<Arc<crate::ratings::Ratings>>,
    unstick: Unstick,
    /// Lidarr's artists, read at most every [`ARTISTS_FOR`] for the artist pictures.
    artists: tokio::sync::Mutex<Option<(std::time::Instant, Arc<Vec<Artist>>)>>,
}

#[derive(Clone)]
pub struct Lidarr {
    inner: Arc<Inner>,
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

impl Lidarr {
    /// Starts the task that follows the requests. Needs a Tokio runtime.
    pub fn start(cfg: LidarrConfig) -> Self {
        let fast = cfg.poll.unwrap_or(FAST);
        let (state, _) = watch::channel(LidarrState::default());
        let inner = Arc::new(Inner {
            settings: cfg.settings,
            secrets: cfg.secrets,
            memory_key: Mutex::new(None),
            library: cfg.library,
            duplicates: cfg.duplicates,
            arrival_wait_ms: u64::try_from(
                cfg.arrival_wait
                    .unwrap_or(complete::ARRIVAL_WAIT)
                    .as_millis(),
            )
            .unwrap_or(u64::MAX),
            music_root: cfg.music_root,
            store: Mutex::new(Store::open(cfg.state_dir.as_deref())),
            seen: Mutex::new(HashMap::new()),
            error: Mutex::new(None),
            state,
            kick: Notify::new(),
            discover: discover::Discover::new(
                cfg.state_dir.as_deref(),
                cfg.connect_to,
                cfg.listenbrainz_url,
                cfg.musicbrainz,
                cfg.musicbrainz_url,
                cfg.musicbrainz_mirror,
            ),
            artists: tokio::sync::Mutex::new(None),
            ratings: std::sync::OnceLock::new(),
            unstick: Unstick::new(cfg.activity, cfg.connect_to, cfg.import),
            fast,
            slow: fast * 6,
            add_after: fast * 2,
        });
        inner.publish();
        tokio::spawn(run(inner.clone()));
        Self { inner }
    }

    pub fn subscribe(&self) -> watch::Receiver<LidarrState> {
        self.inner.state.subscribe()
    }

    /// Ratings, for Discover from now on.
    pub fn use_ratings(&self, ratings: Arc<crate::ratings::Ratings>) {
        let _ = self.inner.ratings.set(ratings);
    }

    /// Lidarr's id of this album when it monitors it (and would download it again once the
    /// files are gone). `None` also when Lidarr is not set up.
    pub async fn monitored_album(
        &self,
        artist: &str,
        title: &str,
    ) -> Result<Option<i64>, LidarrError> {
        let Ok(client) = self.inner.client() else {
            return Ok(None);
        };
        let artists: Vec<Artist> = client.get_max("/artist", discover::BIG_ANSWER).await?;
        let wanted = fold(artist);
        let Some(owner) = artists.iter().find(|a| fold(&a.artist_name) == wanted) else {
            return Ok(None);
        };
        let albums: Vec<Album> = client.get(&format!("/album?artistId={}", owner.id)).await?;
        let wanted = fold(title);
        Ok(albums
            .iter()
            .find(|a| a.monitored && fold(&a.title) == wanted)
            .map(|a| a.id))
    }

    pub async fn set_monitored(&self, album: i64, on: bool) -> Result<(), LidarrError> {
        let client = self.inner.client()?;
        self.inner.monitor(&client, &[album], on).await
    }

    /// Sets the API key; empty clears it. The key never leaves the server.
    pub fn set_key(&self, key: &str) -> Result<(), LidarrError> {
        let key = key.trim();
        if key.len() > MAX_KEY_LEN || !key.bytes().all(|b| b.is_ascii_graphic()) {
            return Err(LidarrError::Invalid(
                "the API key may only contain letters, digits and punctuation".into(),
            ));
        }
        match &self.inner.secrets {
            Some(s) => {
                let mut s = lock(s);
                if s.is_provisioned(KEY_NAME) {
                    return Err(LidarrError::Invalid(
                        "the API key is set as a systemd credential: change it there".into(),
                    ));
                }
                let result = if key.is_empty() {
                    s.remove(KEY_NAME)
                } else {
                    s.set(KEY_NAME, Secret::new(key))
                };
                result.map_err(|_| LidarrError::Failed("the key could not be saved".into()))?;
            }
            None => {
                *lock(&self.inner.memory_key) = (!key.is_empty()).then(|| Secret::new(key));
            }
        }
        self.inner.publish();
        self.inner.kick.notify_one();
        Ok(())
    }

    pub async fn test(&self) -> TestResult {
        let result = async {
            let client = self.inner.client()?;
            let status: model::SystemStatus = client.get("/system/status").await?;
            Ok::<_, LidarrError>(status)
        }
        .await;
        match result {
            Ok(s) if s.version.is_empty() => TestResult {
                ok: false,
                version: None,
                problem: Some(Problem::NotLidarr),
            },
            Ok(s) => TestResult {
                ok: true,
                version: Some(s.version.chars().take(40).collect()),
                problem: None,
            },
            Err(e) => TestResult {
                ok: false,
                version: None,
                problem: Some(e.problem()),
            },
        }
    }

    /// The naming and tag-writing settings, as Lidarr sends them. `None` when not set up.
    pub async fn naming(&self) -> Result<Option<(Value, Value)>, LidarrError> {
        if !self.inner.configured() {
            return Ok(None);
        }
        let client = self.inner.client()?;
        let naming = client.get("/config/naming").await?;
        let tags = client
            .get("/config/metadataprovider")
            .await
            .unwrap_or_default();
        Ok(Some((naming, tags)))
    }

    /// Sets these naming settings, leaving every other one as Lidarr has it.
    pub async fn set_naming(&self, values: Vec<(&str, Value)>) -> Result<(), LidarrError> {
        let client = self.inner.client()?;
        let mut naming: Value = client.get("/config/naming").await?;
        let id = naming.get("id").and_then(Value::as_i64).unwrap_or(1);
        let Some(object) = naming.as_object_mut() else {
            return Err(LidarrError::Failed("unexpected answer from Lidarr".into()));
        };
        for (key, value) in values {
            object.insert(key.to_owned(), value);
        }
        client.put(&format!("/config/naming/{id}"), &naming).await?;
        Ok(())
    }

    async fn artists_by_folder(
        &self,
        client: &Client,
    ) -> Result<(String, Vec<(i64, String)>), LidarrError> {
        let (root, ..) = self.inner.defaults(client).await?;
        let artists: Vec<Value> = client.get("/artist").await?;
        let artists = artists
            .iter()
            .filter_map(|a| {
                let id = a.get("id")?.as_i64()?;
                let path = a.get("path")?.as_str()?;
                Some((id, model::map_to_library(&root, path)?))
            })
            .collect();
        Ok((root, artists))
    }

    pub async fn artist_folders(&self) -> Result<BTreeSet<String>, LidarrError> {
        let client = self.inner.client()?;
        let (_, artists) = self.artists_by_folder(&client).await?;
        Ok(artists.into_iter().map(|(_, folder)| folder).collect())
    }

    async fn move_artist(&self, client: &Client, id: i64, path: &str) -> Result<(), LidarrError> {
        let mut v: Value = client.get(&format!("/artist/{id}")).await?;
        let Some(object) = v.as_object_mut() else {
            return Err(LidarrError::Failed("unexpected answer from Lidarr".into()));
        };
        object.insert("path".into(), json!(path));
        client
            .put(&format!("/artist/{id}?moveFiles=false"), &v)
            .await?;
        Ok(())
    }

    async fn rescan_folders(client: &Client, folders: Vec<&str>) -> Result<(), LidarrError> {
        if !folders.is_empty() {
            client
                .post(
                    "/command",
                    &json!({"name": "RescanFolders", "folders": folders}),
                )
                .await?;
        }
        Ok(())
    }

    /// After files were renamed (`(from, to)` library paths): an artist whose whole folder
    /// moved gets its new path, and Lidarr rescans the folders. Returns what was touched.
    pub async fn follow_renames(
        &self,
        music_root: &std::path::Path,
        renames: &[(String, String)],
    ) -> Result<Vec<ArtistMove>, LidarrError> {
        if !self.inner.configured() {
            return Ok(Vec::new());
        }
        let client = self.inner.client()?;
        let (root, artists) = self.artists_by_folder(&client).await?;
        let root = root.trim_end_matches('/');
        let mut touched = Vec::new();
        for (id, folder) in artists {
            let inside = format!("{folder}/");
            let targets: BTreeSet<&str> = renames
                .iter()
                .filter(|(from, _)| from.starts_with(&inside))
                .map(|(_, to)| to.split_once('/').map_or("", |(first, _)| first))
                .collect();
            let Some(first) = targets.first().copied() else {
                continue;
            };
            let moved = targets.len() == 1 && first != folder && !music_root.join(&folder).exists();
            let from = format!("{root}/{folder}");
            let to = if moved {
                format!("{root}/{first}")
            } else {
                from.clone()
            };
            if moved {
                self.move_artist(&client, id, &to).await?;
            }
            touched.push(ArtistMove { id, from, to });
        }
        Self::rescan_folders(&client, touched.iter().map(|a| a.to.as_str()).collect()).await?;
        Ok(touched)
    }

    /// The reverse of [`Self::follow_renames`], after the files are back.
    pub async fn restore_folders(&self, touched: &[ArtistMove]) -> Result<(), LidarrError> {
        if touched.is_empty() || !self.inner.configured() {
            return Ok(());
        }
        let client = self.inner.client()?;
        for a in touched.iter().filter(|a| a.from != a.to) {
            self.move_artist(&client, a.id, &a.from).await?;
        }
        Self::rescan_folders(&client, touched.iter().map(|a| a.from.as_str()).collect()).await
    }

    pub async fn options(&self) -> Result<Options, LidarrError> {
        let client = self.inner.client()?;
        let roots: Vec<model::RootFolder> = client.get("/rootfolder").await?;
        let quality: Vec<model::Profile> = client.get("/qualityprofile").await?;
        let metadata: Vec<model::Profile> = client.get("/metadataprofile").await?;
        let profiles = |v: Vec<model::Profile>| {
            v.into_iter()
                .map(|p| Profile {
                    id: p.id,
                    name: p.name.chars().take(80).collect(),
                })
                .collect()
        };
        Ok(Options {
            music_root: self.inner.music_root.to_string_lossy().into_owned(),
            root_folders: roots
                .into_iter()
                .map(|r| RootFolderMsg { path: r.path })
                .collect(),
            quality_profiles: profiles(quality),
            metadata_profiles: profiles(metadata),
        })
    }

    pub async fn search(&self, q: &str) -> Result<SearchResults, LidarrError> {
        let q = q.trim();
        if q.is_empty() || q.chars().count() > 100 || q.chars().any(char::is_control) {
            return Err(LidarrError::Invalid(
                "search for 1 to 100 characters".into(),
            ));
        }
        let client = self.inner.client()?;
        let items: Vec<SearchItem> = client.get(&format!("/search?term={}", encode(q))).await?;
        let tracked = self.inner.tracked();
        let mut out = SearchResults::default();
        let mut seen_artists = HashSet::new();
        for item in items {
            if let Some(a) = item.artist
                && valid_mbid(&a.foreign_artist_id)
                && out.artists.len() < 20
                && seen_artists.insert(a.foreign_artist_id.clone())
            {
                out.artists.push(ArtistHit {
                    id: a.foreign_artist_id,
                    name: clip(&a.artist_name, 120),
                    disambiguation: clip(&a.disambiguation, 120),
                    in_lidarr: a.id > 0,
                });
            }
            if let Some(a) = item.album
                && out.albums.len() < 30
                && let Some(hit) = album_hit(&a, None, &tracked)
            {
                out.albums.push(hit);
            }
        }
        Ok(out)
    }

    /// An artist and its releases. An artist Lidarr does not hold yet has none to list.
    pub async fn artist(&self, mbid: &str) -> Result<ArtistDetail, LidarrError> {
        check_mbid(mbid)?;
        let client = self.inner.client()?;
        let tracked = self.inner.tracked();
        match find_artist(&client, mbid).await? {
            Some(a) => {
                let albums: Vec<Album> = client.get(&format!("/album?artistId={}", a.id)).await?;
                let mut releases: Vec<AlbumHit> = albums
                    .iter()
                    .filter_map(|al| album_hit(al, Some(&a), &tracked))
                    .collect();
                releases.sort_by(|x, y| y.year.cmp(&x.year).then_with(|| x.title.cmp(&y.title)));
                Ok(ArtistDetail {
                    id: mbid.to_owned(),
                    name: clip(&a.artist_name, 120),
                    in_lidarr: true,
                    future: a.monitored && a.monitor_new_items.eq_ignore_ascii_case("all"),
                    releases,
                })
            }
            None => {
                let found = lookup_artist(&client, mbid).await?;
                let name = serde_json::from_value::<Artist>(found)
                    .map(|a| a.artist_name)
                    .unwrap_or_default();
                Ok(ArtistDetail {
                    id: mbid.to_owned(),
                    name: clip(&name, 120),
                    in_lidarr: false,
                    future: false,
                    releases: Vec::new(),
                })
            }
        }
    }

    /// Adds the artist to Lidarr with nothing monitored, so its releases can be listed.
    pub async fn add_artist(&self, mbid: &str) -> Result<ArtistDetail, LidarrError> {
        check_mbid(mbid)?;
        let client = self.inner.client()?;
        self.inner.ensure_artist(&client, mbid, false).await?;
        self.artist(mbid).await
    }

    /// Asks for an album, or for some albums of an artist. Returns how many were requested.
    pub async fn request(&self, body: RequestBody) -> Result<usize, LidarrError> {
        let client = self.inner.client()?;
        match body {
            RequestBody::Album {
                artist,
                album,
                completes,
            } => {
                check_mbid(&artist)?;
                check_mbid(&album)?;
                let found: Vec<Album> = client
                    .get(&format!(
                        "/album/lookup?term={}",
                        encode(&format!("lidarr:{album}"))
                    ))
                    .await?;
                let a = found
                    .into_iter()
                    .find(|a| a.foreign_album_id.eq_ignore_ascii_case(&album))
                    .ok_or_else(|| {
                        LidarrError::Invalid("Lidarr does not know that album".into())
                    })?;
                let owner = a.artist.clone().unwrap_or_default();
                if !owner.foreign_artist_id.eq_ignore_ascii_case(&artist) {
                    return Err(LidarrError::Invalid(
                        "that album is not by that artist".into(),
                    ));
                }
                if a.complete() {
                    return Ok(0);
                }
                self.inner.ensure_artist(&client, &artist, false).await?;
                let entry = entry_for(&a, &artist, &owner.artist_name, None);
                let id = entry.id.clone();
                self.inner.track(entry);
                if let Some(album) = completes {
                    self.inner.remember_completes(&id, album);
                }
                Ok(1)
            }
            RequestBody::Artist {
                artist,
                albums,
                future,
            } => {
                check_mbid(&artist)?;
                if albums.len() > MAX_ALBUMS_PER_REQUEST {
                    return Err(LidarrError::Invalid("too many albums at once".into()));
                }
                if albums.is_empty() && !future {
                    return Err(LidarrError::Invalid("pick at least one album".into()));
                }
                for id in &albums {
                    check_mbid(id)?;
                }
                let known = self.inner.ensure_artist(&client, &artist, future).await?;
                let listed: Vec<Album> =
                    client.get(&format!("/album?artistId={}", known.id)).await?;
                let mut count = 0;
                for id in &albums {
                    let a = listed
                        .iter()
                        .find(|a| a.foreign_album_id.eq_ignore_ascii_case(id))
                        .ok_or_else(|| {
                            LidarrError::Invalid(
                                "Lidarr does not list that album for this artist (yet)".into(),
                            )
                        })?;
                    if a.complete() {
                        continue;
                    }
                    self.inner
                        .track(entry_for(a, &artist, &known.artist_name, Some(a.id)));
                    count += 1;
                }
                Ok(count)
            }
        }
    }

    /// Search again for a request that failed.
    pub fn retry(&self, id: &str) -> Result<(), LidarrError> {
        {
            let mut store = lock(&self.inner.store);
            let e = store
                .get_mut(id)
                .ok_or_else(|| LidarrError::Invalid("that request is not followed".into()))?;
            e.error = None;
            e.setup = false;
            e.added = false;
            store.save();
        }
        self.inner.publish();
        self.inner.kick.notify_one();
        Ok(())
    }

    /// Stop following a request (Lidarr keeps whatever it already did).
    pub fn dismiss(&self, id: &str) -> Result<(), LidarrError> {
        {
            let mut store = lock(&self.inner.store);
            let e = store
                .get_mut(id)
                .filter(|e| e.removed_ms.is_none())
                .ok_or_else(|| LidarrError::Invalid("that request is not followed".into()))?;
            e.removed_ms = Some(now_ms());
            store.save();
        }
        lock(&self.inner.seen).remove(id);
        self.inner.unstick.forget(id);
        self.inner.publish();
        Ok(())
    }
}

fn check_mbid(s: &str) -> Result<(), LidarrError> {
    if valid_mbid(s) {
        Ok(())
    } else {
        Err(LidarrError::Invalid("unexpected id".into()))
    }
}

fn clip(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

fn entry_for(a: &Album, artist_id: &str, artist: &str, album_id: Option<i64>) -> Entry {
    Entry {
        id: a.foreign_album_id.to_ascii_lowercase(),
        artist: clip(artist, 120),
        artist_id: artist_id.to_ascii_lowercase(),
        title: clip(&a.title, 160),
        year: a.year(),
        album_id: album_id.or((a.id > 0).then_some(a.id)),
        added: false,
        setup: false,
        at_ms: now_ms(),
        rescanned: false,
        library_dir: None,
        error: None,
        finished_ms: None,
        setup_ms: None,
        removed_ms: None,
        soulseek: None,
        completes: None,
    }
}

/// An album as a search result or release list shows it; `None` when it has no usable ids.
fn album_hit(a: &Album, owner: Option<&Artist>, tracked: &HashSet<String>) -> Option<AlbumHit> {
    let artist = a.artist.as_ref().or(owner)?;
    if !valid_mbid(&a.foreign_album_id) || !valid_mbid(&artist.foreign_artist_id) {
        return None;
    }
    let presence = if a.complete() {
        Presence::InLibrary
    } else if tracked.contains(&a.foreign_album_id.to_ascii_lowercase())
        || (a.id > 0 && a.monitored)
    {
        Presence::Requested
    } else if a.id > 0 {
        Presence::InLidarr
    } else {
        Presence::New
    };
    Some(AlbumHit {
        id: a.foreign_album_id.clone(),
        title: clip(&a.title, 160),
        artist: clip(&artist.artist_name, 120),
        artist_id: artist.foreign_artist_id.clone(),
        year: a.year(),
        kind: a.kind(),
        tracks: a.statistics.map_or(0, |s| s.tracks()),
        presence,
        cover: a.cover_url().is_some(),
    })
}

async fn find_artist(client: &Client, mbid: &str) -> Result<Option<Artist>, LidarrError> {
    let found: Vec<Artist> = client.get(&format!("/artist?mbId={mbid}")).await?;
    Ok(found
        .into_iter()
        .find(|a| a.foreign_artist_id.eq_ignore_ascii_case(mbid)))
}

/// Lidarr's own lookup of an artist, as the raw object (it is posted back to add the artist).
async fn lookup_artist(client: &Client, mbid: &str) -> Result<Value, LidarrError> {
    let found: Vec<Value> = client
        .get(&format!(
            "/artist/lookup?term={}",
            encode(&format!("lidarr:{mbid}"))
        ))
        .await?;
    found
        .into_iter()
        .find(|v| {
            v.get("foreignArtistId")
                .and_then(Value::as_str)
                .is_some_and(|f| f.eq_ignore_ascii_case(mbid))
        })
        .ok_or_else(|| LidarrError::Invalid("Lidarr does not know that artist".into()))
}

impl crate::library::photos::ArtistImages for Lidarr {
    fn poster<'a>(&'a self, name: &'a str, mb: &'a str) -> crate::library::photos::Poster<'a> {
        Box::pin(async move {
            let inner = &self.inner;
            if !inner.configured() {
                return Ok(Vec::new());
            }
            let client = inner.client().map_err(|e| e.to_string())?;
            let artists = {
                let mut cache = inner.artists.lock().await;
                match &*cache {
                    Some((at, list)) if at.elapsed() < ARTISTS_FOR => list.clone(),
                    _ => {
                        let list: Arc<Vec<Artist>> =
                            Arc::new(client.get("/artist").await.map_err(|e| e.to_string())?);
                        *cache = Some((std::time::Instant::now(), list.clone()));
                        list
                    }
                }
            };
            let mut out = Vec::new();
            for (id, label) in posters_of(&artists, name, mb) {
                let bytes = client
                    .get_bytes(&format!("/mediacover/artist/{id}/poster.jpg"))
                    .await
                    .map_err(|e| e.to_string())?;
                out.push((label, bytes));
            }
            Ok(out)
        })
    }
}

/// The Lidarr ids (with what tells them apart) of the artists whose poster may be the
/// artist's: the one with this MusicBrainz id, or else those of exactly that name (namesakes,
/// at most [`crate::library::photos::MAX_NAMESAKES`]).
fn posters_of(artists: &[Artist], name: &str, mb: &str) -> Vec<(i64, String)> {
    let has_poster = |a: &&Artist| a.images.iter().any(|i| i.cover_type == "poster");
    let label = |a: &Artist| a.disambiguation.trim().to_owned();
    if !mb.is_empty()
        && let Some(a) = artists
            .iter()
            .find(|a| a.foreign_artist_id.eq_ignore_ascii_case(mb))
    {
        return has_poster(&a)
            .then(|| (a.id, label(a)))
            .into_iter()
            .collect();
    }
    let want = crate::library::photos::norm_name(name);
    if want.is_empty() {
        return Vec::new();
    }
    artists
        .iter()
        .filter(|a| crate::library::photos::norm_name(&a.artist_name) == want)
        .filter(has_poster)
        .take(crate::library::photos::MAX_NAMESAKES)
        .map(|a| (a.id, label(a)))
        .collect()
}

impl Inner {
    /// Has Lidarr monitor the albums, or stop.
    async fn monitor(&self, client: &Client, albums: &[i64], on: bool) -> Result<(), LidarrError> {
        client
            .put(
                "/album/monitor",
                &serde_json::json!({ "albumIds": albums, "monitored": on }),
            )
            .await
            .map(|_| ())
    }

    fn key(&self) -> Option<Secret> {
        match &self.secrets {
            Some(s) => lock(s)
                .get(KEY_NAME)
                .filter(|k| !k.expose().is_empty())
                .cloned(),
            None => lock(&self.memory_key).clone(),
        }
    }

    fn client(&self) -> Result<Client, LidarrError> {
        let key = self.key().ok_or(LidarrError::NotConfigured)?;
        Client::new(&self.settings.get(setting::LIDARR_URL), &key)
    }

    fn configured(&self) -> bool {
        !self.settings.get(setting::LIDARR_URL).is_empty() && self.key().is_some()
    }

    /// The ids of the requests being followed, which are not failed.
    fn tracked(&self) -> HashSet<String> {
        lock(&self.store)
            .entries
            .iter()
            .filter(|e| e.error.is_none() && e.removed_ms.is_none())
            .map(|e| e.id.clone())
            .collect()
    }

    fn track(&self, entry: Entry) {
        {
            let mut store = lock(&self.store);
            store.prune(now_ms());
            if store
                .get(&entry.id)
                .is_some_and(|e| e.error.is_none() && e.removed_ms.is_none())
            {
                return;
            }
            store.put(entry);
            store.save();
        }
        self.publish();
        self.kick.notify_one();
    }

    /// Builds what the interfaces see from the stored requests and the last look at Lidarr.
    fn publish(&self) {
        let seen = lock(&self.seen).clone();
        let index = self.library.as_ref().map(crate::library::Handle::index);
        let requests: Vec<RequestItem> = lock(&self.store)
            .entries
            .iter()
            .map(|e| {
                let s = match (&e.error, seen.get(&e.id)) {
                    (Some(err), _) => Seen::new(Stage::Failed, 0, err.clone()),
                    (None, Some(s)) => s.clone(),
                    (None, None) => Seen::new(
                        Stage::Requested,
                        0,
                        if e.setup { "" } else { "Adding to Lidarr" },
                    ),
                };
                let in_library = s.stage == Stage::Imported
                    && match (&index, &e.library_dir) {
                        (Some(i), Some(dir)) => i.albums.iter().any(|a| &a.dir == dir),
                        _ => false,
                    };
                let note = match e.completes.as_ref().and_then(|c| c.done.as_ref()) {
                    Some(done) if s.stage == Stage::Imported && !done.is_empty() => done.clone(),
                    _ => s.note,
                };
                RequestItem {
                    id: e.id.clone(),
                    artist: e.artist.clone(),
                    title: e.title.clone(),
                    year: e.year,
                    stage: s.stage,
                    pct: s.pct,
                    note,
                    last_search_ms: s.last_search_ms,
                    finished_ms: e.finished_ms,
                    removed_ms: e.removed_ms,
                    in_library,
                    at_ms: e.at_ms,
                }
            })
            .collect();
        let configured = self.configured();
        let next = LidarrState {
            configured,
            key_set: self.key().is_some(),
            problem: lock(&self.error).clone().filter(|_| configured),
            requests: if configured { requests } else { Vec::new() },
            rev: self.unstick.rev(),
        };
        self.state.send_if_modified(|cur| {
            if *cur == next {
                false
            } else {
                *cur = next;
                true
            }
        });
    }

    /// The artist as Lidarr has it, added first (nothing monitored) when it is missing.
    /// `future` also has Lidarr request the artist's new releases.
    async fn ensure_artist(
        &self,
        client: &Client,
        mbid: &str,
        future: bool,
    ) -> Result<Artist, LidarrError> {
        if let Some(found) = find_artist(client, mbid).await? {
            if future && !(found.monitored && found.monitor_new_items.eq_ignore_ascii_case("all")) {
                self.update_artist(client, found.id, true).await?;
            }
            return Ok(found);
        }
        let (root, quality, metadata) = self.defaults(client).await?;
        let mut body = lookup_artist(client, mbid).await?;
        let Some(obj) = body.as_object_mut() else {
            return Err(LidarrError::Failed("unexpected answer from Lidarr".into()));
        };
        obj.insert("qualityProfileId".into(), json!(quality));
        obj.insert("metadataProfileId".into(), json!(metadata));
        obj.insert("rootFolderPath".into(), json!(root));
        obj.insert("monitored".into(), json!(true));
        obj.insert(
            "monitorNewItems".into(),
            json!(if future { "all" } else { "none" }),
        );
        obj.insert(
            "addOptions".into(),
            json!({"monitor": "none", "searchForMissingAlbums": false}),
        );
        match client.post("/artist", &body).await {
            Ok(answer) => model::parse::<Artist>(&answer).map_err(LidarrError::Failed),
            Err(LidarrError::Failed(m)) if already_there(&m) => find_artist(client, mbid)
                .await?
                .ok_or(LidarrError::Failed(m)),
            Err(e) => Err(e),
        }
    }

    async fn update_artist(
        &self,
        client: &Client,
        id: i64,
        future: bool,
    ) -> Result<(), LidarrError> {
        let mut v: Value = client.get(&format!("/artist/{id}")).await?;
        let Some(obj) = v.as_object_mut() else {
            return Err(LidarrError::Failed("unexpected answer from Lidarr".into()));
        };
        obj.insert("monitored".into(), json!(true));
        if future {
            obj.insert("monitorNewItems".into(), json!("all"));
        }
        client
            .put(&format!("/artist/{id}?moveFiles=false"), &v)
            .await?;
        Ok(())
    }

    /// The root folder, quality profile and metadata profile to add artists with: the ones
    /// chosen in the settings when Lidarr still has them, else the first of each.
    async fn defaults(&self, client: &Client) -> Result<(String, i64, i64), LidarrError> {
        let roots: Vec<model::RootFolder> = client.get("/rootfolder").await?;
        let quality: Vec<model::Profile> = client.get("/qualityprofile").await?;
        let metadata: Vec<model::Profile> = client.get("/metadataprofile").await?;
        let root = self.chosen_root(&roots).ok_or_else(|| {
            LidarrError::Invalid("Lidarr has no root folder: add one in Lidarr first".into())
        })?;
        let pick = |list: &[model::Profile], key: &str, what: &str| {
            let want: Option<i64> = self.settings.get(key).parse().ok();
            list.iter()
                .find(|p| Some(p.id) == want)
                .or_else(|| list.first())
                .map(|p| p.id)
                .ok_or_else(|| LidarrError::Invalid(format!("Lidarr has no {what} profile")))
        };
        Ok((
            root,
            pick(&quality, setting::LIDARR_QUALITY_PROFILE, "quality")?,
            pick(&metadata, setting::LIDARR_METADATA_PROFILE, "metadata")?,
        ))
    }

    /// One pass: finish what requests started, read Lidarr's view of them, react to imports.
    /// Returns when to look again (`None`: nothing is in flight).
    async fn cycle(self: &Arc<Self>) -> Option<Duration> {
        if !self.configured() {
            lock(&self.seen).clear();
            *lock(&self.error) = None;
            self.publish();
            return None;
        }
        let result = match self.client() {
            Ok(client) => self.reconcile(&client).await,
            Err(e) => Err(e),
        };
        let next = match result {
            Ok(next) => {
                *lock(&self.error) = None;
                next
            }
            Err(e) => {
                tracing::debug!(error = %e, "Lidarr: could not follow the requests");
                *lock(&self.error) = Some(e.problem());
                Some(self.slow)
            }
        };
        self.publish();
        next
    }

    async fn reconcile(self: &Arc<Self>, client: &Client) -> Result<Option<Duration>, LidarrError> {
        if lock(&self.store).entries.is_empty() {
            lock(&self.seen).clear();
            return Ok(None);
        }
        let pending: Vec<Entry> = lock(&self.store)
            .entries
            .iter()
            .filter(|e| !e.setup && e.error.is_none() && e.removed_ms.is_none())
            .cloned()
            .collect();
        for e in pending {
            self.set_up(client, e).await?;
        }
        let entries: Vec<Entry> = lock(&self.store)
            .entries
            .iter()
            .filter(|e| e.removed_ms.is_none())
            .cloned()
            .collect();
        let ids: Vec<i64> = entries.iter().filter_map(|e| e.album_id).collect();
        let (albums, queue) = if ids.is_empty() {
            (Vec::new(), model::Queue::default())
        } else {
            let query: Vec<String> = ids.iter().map(|i| format!("albumIds={i}")).collect();
            let albums: Vec<Album> = client.get(&format!("/album?{}", query.join("&"))).await?;
            let queue = client
                .get("/queue?page=1&pageSize=200&includeUnknownArtistItems=false")
                .await?;
            (albums, queue)
        };
        let mut seen = HashMap::new();
        for e in &entries {
            let s = observe(e, &albums, &queue, now_ms());
            seen.insert(e.id.clone(), s);
        }
        *lock(&self.seen) = seen.clone();
        self.publish();
        let stages: HashMap<String, Stage> =
            seen.iter().map(|(k, s)| (k.clone(), s.stage)).collect();
        self.follow_stuck(client, &entries, &queue, &stages).await;
        for e in entries
            .iter()
            .filter(|e| !e.rescanned && seen.get(&e.id).is_some_and(|s| s.stage == Stage::Imported))
        {
            self.imported(client, e).await;
        }
        for e in entries.iter().filter(|e| Self::pending_aside(e)) {
            self.set_aside_earlier(client, e).await;
        }
        let now = now_ms();
        let mut next = None;
        for e in lock(&self.store)
            .entries
            .iter()
            .filter(|e| e.removed_ms.is_none())
        {
            let want = match (e.error.is_some(), seen.get(&e.id)) {
                (true, _) | (_, None) => None,
                (false, Some(s)) if !e.setup => (s.stage != Stage::Failed).then_some(self.fast),
                (false, Some(_)) if e.soulseek.is_some() => Some(self.slow),
                (false, Some(s)) => match s.stage {
                    Stage::Downloading | Stage::Importing => Some(self.fast),
                    Stage::Imported if !e.rescanned || Self::pending_aside(e) => Some(self.fast),
                    Stage::Requested if now.saturating_sub(e.at_ms) < STALL_AFTER_MS => {
                        Some(self.slow)
                    }
                    Stage::Requested => Some(Duration::from_millis(unstick::RECHECK_MS)),
                    _ => None,
                },
            };
            let want = if self.unstick.searching() {
                Some(self.fast)
            } else {
                want
            };
            next = match (next, want) {
                (Some(a), Some(b)) => Some(std::cmp::min(a, b)),
                (a, b) => a.or(b),
            };
        }
        Ok(next)
    }

    /// Monitors the album and asks Lidarr to search for it. Waits (without failing) for
    /// Lidarr to list an album of an artist it has just added.
    async fn set_up(&self, client: &Client, e: Entry) -> Result<(), LidarrError> {
        let album_id = match e.album_id {
            Some(id) => id,
            None => {
                let found: Vec<Album> = client
                    .get(&format!("/album?foreignAlbumId={}", e.id))
                    .await?;
                match found
                    .iter()
                    .find(|a| a.foreign_album_id.eq_ignore_ascii_case(&e.id))
                {
                    Some(a) => a.id,
                    None => match self.add_unlisted(client, &e).await? {
                        Some(id) => id,
                        None => return Ok(()),
                    },
                }
            }
        };
        let album: Album = client.get(&format!("/album/{album_id}")).await?;
        client
            .put(
                "/album/monitor",
                &json!({"albumIds": [album_id], "monitored": true}),
            )
            .await?;
        // An unmonitored artist is skipped by Lidarr's own searches for new releases.
        let artist: Value = client.get(&format!("/artist/{}", album.artist_id)).await?;
        if artist.get("monitored").and_then(Value::as_bool) == Some(false) {
            self.update_artist(client, album.artist_id, false).await?;
        }
        let command = client
            .post(
                "/command",
                &json!({"name": "AlbumSearch", "albumIds": [album_id]}),
            )
            .await?;
        self.unstick.search_sent(&e.id, &command);
        self.update_entry(&e.id, |x| {
            x.album_id = Some(album_id);
            x.setup = true;
            x.setup_ms = Some(now_ms());
        });
        Ok(())
    }

    /// Lidarr does not list the album: its metadata profile may skip that kind of release
    /// (singles, EPs, live). After a short wait for a just-added artist, the album is added
    /// through `POST /album`, which keeps it whatever the profile. Returns its id when known;
    /// `None` means look again later (or the request was ended with a reason).
    async fn add_unlisted(&self, client: &Client, e: &Entry) -> Result<Option<i64>, LidarrError> {
        let age = now_ms().saturating_sub(e.at_ms);
        if e.added {
            if listing_stalled(age) {
                self.give_up(client, e, "").await;
            }
            return Ok(None);
        }
        if u128::from(age) < self.add_after.as_millis() {
            return Ok(None);
        }
        let (root, quality, metadata) = self.defaults(client).await?;
        let found: Vec<Value> = client
            .get(&format!(
                "/album/lookup?term={}",
                encode(&format!("lidarr:{}", e.id))
            ))
            .await?;
        let Some(mut body) = found.into_iter().find(|v| {
            v.get("foreignAlbumId")
                .and_then(Value::as_str)
                .is_some_and(|f| f.eq_ignore_ascii_case(&e.id))
        }) else {
            self.give_up(client, e, "Lidarr does not know this album anymore")
                .await;
            return Ok(None);
        };
        let Some(obj) = body.as_object_mut() else {
            return Err(LidarrError::Failed("unexpected answer from Lidarr".into()));
        };
        obj.insert("monitored".into(), json!(true));
        obj.insert("addOptions".into(), json!({"searchForNewAlbum": true}));
        let artist = obj.entry("artist").or_insert_with(|| json!({}));
        if let Some(a) = artist.as_object_mut() {
            a.entry("foreignArtistId")
                .or_insert_with(|| json!(e.artist_id));
            a.insert("qualityProfileId".into(), json!(quality));
            a.insert("metadataProfileId".into(), json!(metadata));
            a.insert("rootFolderPath".into(), json!(root));
            a.insert("monitored".into(), json!(true));
        }
        match client.post("/album", &body).await {
            Ok(answer) => {
                self.update_entry(&e.id, |x| x.added = true);
                Ok(model::parse::<Album>(&answer)
                    .ok()
                    .filter(|a| a.id > 0)
                    .map(|a| a.id))
            }
            Err(LidarrError::Failed(m)) if already_there(&m) => {
                self.update_entry(&e.id, |x| x.added = true);
                Ok(None)
            }
            Err(LidarrError::Failed(m) | LidarrError::Invalid(m)) => {
                self.give_up(client, e, &m).await;
                Ok(None)
            }
            Err(other) => Err(other),
        }
    }

    /// Ends a request whose album Lidarr will not list, naming the metadata profile.
    async fn give_up(&self, client: &Client, e: &Entry, said: &str) {
        let profiles: Vec<model::Profile> =
            client.get("/metadataprofile").await.unwrap_or_default();
        let id: Option<i64> = self
            .settings
            .get(setting::LIDARR_METADATA_PROFILE)
            .parse()
            .ok();
        let name = profiles
            .iter()
            .find(|p| Some(p.id) == id)
            .or_else(|| profiles.first())
            .map(|p| p.name.chars().take(80).collect::<String>());
        let mut note = match name {
            Some(n) => format!(
                "Lidarr does not list this album: its metadata profile {n} probably skips this kind of release (singles, EPs, live). Choose another metadata profile in Settings, Requests"
            ),
            None => "Lidarr does not list this album".to_owned(),
        };
        if !said.is_empty() {
            note.push_str(&format!(
                " ({})",
                said.chars().take(120).collect::<String>()
            ));
        }
        self.update_entry(&e.id, |x| x.error = Some(note));
    }

    fn update_entry(&self, id: &str, change: impl FnOnce(&mut Entry)) {
        let mut store = lock(&self.store);
        if let Some(e) = store.get_mut(id) {
            change(e);
            store.save();
        }
    }

    /// An import was seen: work out the album's folder and rescan the library once.
    async fn imported(&self, client: &Client, e: &Entry) {
        let Some(album_id) = e.album_id else { return };
        let dir = match self.album_dir(client, album_id).await {
            Ok(d) => d,
            Err(err) => {
                tracing::debug!(error = %err, "Lidarr: cannot find the imported files");
                None
            }
        };
        let rescan = match &self.library {
            Some(lib) => lib.rescan().await,
            None => Ok(()),
        };
        match rescan {
            Ok(()) => self.update_entry(&e.id, |x| {
                x.rescanned = true;
                x.finished_ms = Some(now_ms());
                x.library_dir = dir;
            }),
            Err(err) => {
                tracing::warn!(error = %err, "Lidarr: the library rescan after an import failed")
            }
        }
        self.publish();
    }

    /// The album's folder under the music root, from where Lidarr put its first file.
    async fn album_dir(
        &self,
        client: &Client,
        album_id: i64,
    ) -> Result<Option<String>, LidarrError> {
        let files: Vec<model::TrackFile> = client
            .get(&format!("/trackfile?albumId={album_id}"))
            .await?;
        let Some(file) = files.first() else {
            return Ok(None);
        };
        let roots: Vec<model::RootFolder> = client.get("/rootfolder").await?;
        let Some(root) = self.chosen_root(&roots) else {
            return Ok(None);
        };
        Ok(model::map_to_library(&root, &file.path).map(|rel| {
            crate::library::model::album_dir(crate::library::model::parent(&rel)).to_owned()
        }))
    }

    /// The Lidarr root folder that stands for Tonearm's music root: the one chosen in the
    /// settings while Lidarr still has it, else the first.
    fn chosen_root(&self, roots: &[model::RootFolder]) -> Option<String> {
        let want = self.settings.get(setting::LIDARR_ROOT_FOLDER);
        roots
            .iter()
            .find(|r| trim_slash(&r.path) == trim_slash(&want))
            .or_else(|| roots.first())
            .map(|r| r.path.clone())
    }
}

/// Lidarr's refusal of something it already holds ("has already been added", "already exists").
fn already_there(message: &str) -> bool {
    let m = message.to_ascii_lowercase();
    ["already been added", "already exists", "already exist"]
        .iter()
        .any(|p| m.contains(p))
}

/// Setup waits this long before an unmonitored album counts as the user's doing.
const MONITOR_GRACE_MS: u64 = 30_000;

/// An album Lidarr still does not list, after this long since the request, is given up on.
fn listing_stalled(age_ms: u64) -> bool {
    age_ms > LIST_GIVE_UP_MS
}

fn trim_slash(s: &str) -> String {
    s.replace('\\', "/").trim_end_matches('/').to_owned()
}

/// What one request looks like in Lidarr's current answers.
fn observe(e: &Entry, albums: &[Album], queue: &model::Queue, now: u64) -> Seen {
    if let Some(err) = &e.error {
        return Seen::new(Stage::Failed, 0, err.clone());
    }
    let Some(id) = e.album_id else {
        return Seen::new(Stage::Requested, 0, "Adding to Lidarr");
    };
    let Some(album) = albums.iter().find(|a| a.id == id) else {
        return Seen::new(Stage::Failed, 0, "Lidarr no longer has this album");
    };
    if album.complete() {
        return Seen::new(Stage::Imported, 100, "");
    }
    if let Some(r) = queue.records.iter().find(|r| r.album_id == Some(id)) {
        let (stage, pct, note) = model::queue_stage(r);
        return Seen::new(stage, pct, note);
    }
    if e.setup
        && !album.monitored
        && e.setup_ms
            .is_some_and(|t| now.saturating_sub(t) > MONITOR_GRACE_MS)
    {
        return Seen::new(
            Stage::Failed,
            0,
            "Lidarr is not monitoring this album, so it is not looking for it. Search again turns monitoring back on",
        );
    }
    let mut seen = if e.setup {
        Seen::new(Stage::Requested, 0, "")
    } else {
        Seen::new(Stage::Requested, 0, "Adding to Lidarr")
    };
    seen.last_search_ms = album
        .last_search_time
        .as_deref()
        .and_then(crate::mpd::protocol::parse_iso_secs)
        .map(|s| s * 1000);
    seen
}

async fn next_library(
    rx: &mut Option<watch::Receiver<tonearm_proto::library::LibraryStatus>>,
) -> Result<(), watch::error::RecvError> {
    match rx {
        Some(rx) => rx.changed().await,
        None => std::future::pending().await,
    }
}

async fn run(inner: Arc<Inner>) {
    let mut settings = inner.settings.subscribe();
    let mut library = inner
        .library
        .as_ref()
        .map(crate::library::Handle::subscribe);
    loop {
        let wait = inner.cycle().await;
        loop {
            tokio::select! {
                () = inner.kick.notified() => break,
                _ = settings.changed() => break,
                changed = next_library(&mut library) => {
                    if changed.is_err() {
                        library = None;
                    }
                    inner.publish();
                }
                () = async {
                    match wait {
                        Some(d) => tokio::time::sleep(d).await,
                        None => std::future::pending::<()>().await,
                    }
                } => break,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lidarr::model::{Stats, parse};

    #[test]
    fn the_posters_are_lidarrs_artist_by_musicbrainz_id_or_its_namesakes() {
        let artists: Vec<Artist> = parse(
            br#"[
              {"id": 1, "artistName": "The Beatles", "foreignArtistId": "b10bbbfc-cf9e-42e0-be17-e2c3e1d2600d",
               "images": [{"coverType": "poster", "url": "/MediaCover/1/poster.jpg"}]},
              {"id": 2, "artistName": "Nirvana", "disambiguation": "60s band", "images": [{"coverType": "poster"}]},
              {"id": 3, "artistName": "Nirvana", "disambiguation": "90s US grunge band", "images": [{"coverType": "poster"}]},
              {"id": 4, "artistName": "Air", "images": [{"coverType": "fanart"}]},
              {"id": 5, "artistName": "Moderat", "images": null}
            ]"#,
        )
        .unwrap();
        let beatles = "B10BBBFC-CF9E-42E0-BE17-E2C3E1D2600D".to_ascii_lowercase();
        let ids = |name: &str, mb: &str| -> Vec<i64> {
            posters_of(&artists, name, mb)
                .into_iter()
                .map(|p| p.0)
                .collect()
        };
        assert_eq!(ids("whatever", &beatles), [1]);
        assert_eq!(ids("Beatles", ""), [1], "names are compared loosely");
        assert_eq!(
            posters_of(&artists, "Nirvana", ""),
            [
                (2, "60s band".to_owned()),
                (3, "90s US grunge band".to_owned())
            ],
            "namesakes, each with what tells it apart"
        );
        assert!(ids("Air", "").is_empty(), "no poster");
        assert!(ids("Moderat", "").is_empty());
        assert!(ids("Unknown", "").is_empty());
    }

    fn entry(album_id: Option<i64>, setup: bool) -> Entry {
        Entry {
            id: "22222222-aaaa-4bbb-8ccc-000000000002".into(),
            artist: "A".into(),
            artist_id: "11111111-aaaa-4bbb-8ccc-000000000001".into(),
            title: "T".into(),
            year: None,
            album_id,
            added: false,
            setup,
            at_ms: 1,
            rescanned: false,
            library_dir: None,
            error: None,
            finished_ms: None,
            setup_ms: None,
            removed_ms: None,
            soulseek: None,
            completes: None,
        }
    }

    fn album(id: i64, files: u32, total: u32) -> Album {
        Album {
            id,
            monitored: true,
            statistics: Some(Stats {
                track_file_count: files,
                track_count: total,
                total_track_count: total,
            }),
            ..Album::default()
        }
    }

    #[test]
    fn a_request_moves_from_requested_to_imported() {
        let queue: model::Queue = parse(
            br#"{"records":[{"albumId": 5, "size": 100.0, "sizeleft": 25.0, "status": "downloading",
                "trackedDownloadStatus": "ok", "trackedDownloadState": "downloading"}]}"#,
        )
        .unwrap();
        let none = model::Queue::default();
        let e = entry(Some(5), true);
        let s = observe(&e, &[album(5, 0, 10)], &none, 2_000_000);
        assert_eq!((s.stage, s.pct), (Stage::Requested, 0));
        let s = observe(&e, &[album(5, 0, 10)], &queue, 2_000_000);
        assert_eq!((s.stage, s.pct), (Stage::Downloading, 75));
        let s = observe(&e, &[album(5, 9, 10)], &none, 2_000_000);
        assert_eq!(
            s.stage,
            Stage::Requested,
            "nine of ten tracks is not imported"
        );
        let s = observe(&e, &[album(5, 10, 10)], &queue, 2_000_000);
        assert_eq!(s.stage, Stage::Imported);
        let s = observe(&e, &[], &none, 2_000_000);
        assert_eq!(s.stage, Stage::Failed);
        let s = observe(&entry(None, false), &[], &none, 2_000_000);
        assert_eq!(
            (s.stage, s.note.as_str()),
            (Stage::Requested, "Adding to Lidarr")
        );
    }

    #[test]
    fn only_lidarrs_own_phrases_count_as_already_there() {
        assert!(already_there("This artist has already been added"));
        assert!(already_there("Album already exists"));
        assert!(!already_there(
            "Path is already configured for another artist"
        ));
        assert!(!already_there("Folder does not exist"));
        assert!(!listing_stalled(LIST_GIVE_UP_MS));
        assert!(listing_stalled(LIST_GIVE_UP_MS + 1));
    }

    #[test]
    fn an_unmonitored_album_fails_only_after_the_grace() {
        let mut a = album(5, 0, 10);
        a.monitored = false;
        let none = model::Queue::default();
        let mut e = entry(Some(5), true);
        e.setup_ms = Some(1_000_000);
        let s = observe(&e, std::slice::from_ref(&a), &none, 1_000_000 + 1000);
        assert_eq!(s.stage, Stage::Requested);
        let s = observe(
            &e,
            std::slice::from_ref(&a),
            &none,
            1_000_000 + MONITOR_GRACE_MS + 1,
        );
        assert_eq!(s.stage, Stage::Failed);
        assert!(s.note.contains("not monitoring"));
    }

    #[test]
    fn presence_in_results() {
        let id = "22222222-aaaa-4bbb-8ccc-000000000002";
        let artist = Artist {
            foreign_artist_id: "11111111-aaaa-4bbb-8ccc-000000000001".into(),
            artist_name: "A".into(),
            ..Artist::default()
        };
        let mut a = album(0, 0, 0);
        a.monitored = false;
        a.foreign_album_id = id.into();
        a.artist = Some(artist.clone());
        let none = HashSet::new();
        let p = |a: &Album, t: &HashSet<String>| album_hit(a, None, t).map(|h| h.presence);
        assert_eq!(p(&a, &none), Some(Presence::New));
        assert_eq!(
            p(&a, &HashSet::from([id.to_owned()])),
            Some(Presence::Requested)
        );
        a.id = 3;
        assert_eq!(p(&a, &none), Some(Presence::InLidarr));
        a.monitored = true;
        assert_eq!(p(&a, &none), Some(Presence::Requested));
        let mut done = album(3, 10, 10);
        done.foreign_album_id = id.into();
        done.artist = Some(artist);
        assert_eq!(p(&done, &none), Some(Presence::InLibrary));
        a.foreign_album_id = "not-an-id".into();
        assert_eq!(p(&a, &none), None);
    }
}
