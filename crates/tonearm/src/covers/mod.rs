//! The cover finder: find, review and save album covers (docs/ARCHITECTURE.md, "Cover
//! finder"). Candidates are kept already re-encoded, so saving one writes bytes Tonearm made.

pub mod album;
pub mod custom;
pub mod image;
pub mod sources;
pub mod store;
pub mod write;

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, broadcast, watch};
use tonearm_proto::covers::{
    BulkJob, BulkRequest, Candidate, CoverAlbum, CoverCounts, CoverOverview, CoverSearch,
    CoverState, CoverStatus, KeysRequest, KeysStatus, LOW_RES_PX, Mark, SaveResult, SearchRequest,
    Suggestion,
};
use tonearm_proto::{Severity, Source};

pub use album::{
    AlbumInfo, AlbumSource, CoverFlag, FolderScan, Library, LibrarySource, ScanSource,
};
use sources::{Found, Keys, Query, SourceUrls, Sources};

use crate::engine::activity::NewEntry;
use crate::net::Fetcher;
use crate::secrets::{Secret, Secrets};

/// Background jobs keep up to [`MAX_CHOICES`] per album.
const MAX_CANDIDATES_DISK: usize = 4000;
const MAX_CANDIDATES_MEMORY: usize = 64;
/// Latest search results kept (one per album).
const MAX_SEARCHES: usize = 64;
/// Searches running at once (each is paced per host anyway).
const MAX_RUNNING_SEARCHES: usize = 4;
/// A pasted address gets this long, so the answer fits in the request time limit.
const URL_TIMEOUT: Duration = Duration::from_secs(12);
/// How often the counts are compared with the library once it is read (new albums, rescans).
const COUNTS_EVERY: Duration = Duration::from_secs(60);
const RECHECK_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
/// How often the re-check looks for due albums, and how many it takes each time.
const RECHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
const RECHECK_BATCH: usize = 50;
/// Reasons kept for approved covers that could not be written.
const MAX_FAILED_SHOWN: usize = 5;
/// Covers offered for one album when they look different (the best one included).
const MAX_CHOICES: usize = 4;
const KEY_FANART: &str = "covers_fanart_tv";
const KEY_DISCOGS: &str = "covers_discogs";
const KEY_LASTFM: &str = "covers_lastfm";

/// The fanart.tv key the user set for covers, if any (artist photos use it too).
pub fn fanart_key(secrets: &Mutex<Secrets>) -> Option<String> {
    let s = secrets.lock().unwrap_or_else(|e| e.into_inner());
    s.get(KEY_FANART)
        .map(|v| v.expose().to_owned())
        .filter(|v| !v.is_empty())
}
const MAX_KEY_LEN: usize = 200;
pub const CANDIDATE_DIR: &str = "cover-candidates";
pub const SUGGESTIONS_FILE: &str = "cover-suggestions.json";
/// Suggestions are saved this long after they last changed (an approval of hundreds changes
/// them hundreds of times).
const SAVE_SUGGESTIONS_AFTER: Duration = Duration::from_secs(2);
const MAX_SUGGESTIONS_FILE: u64 = 16 * 1024 * 1024;
/// The running bulk search: what is left and what it found, so a restart resumes it.
pub const JOB_FILE: &str = "cover-search-job.json";
const MAX_JOB_FILE: u64 = 8 * 1024 * 1024;
/// Albums one request may name (far more than any library here has).
const MAX_JOB_ALBUMS: usize = 100_000;
pub const BACKUP_DIR: &str = "cover-backups";
/// Their terms do not allow keeping copies (dropped in 0.1.6).
const DROPPED_SOURCES: [&str; 2] = ["Deezer", "iTunes"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoverError {
    NotFound(String),
    Invalid(String),
    /// A `cover.jpg` exists and replacing it was not confirmed.
    Exists,
    Busy(String),
    Failed(String),
    /// The music folder cannot be written: no album will take a cover.
    ReadOnly,
}

impl std::fmt::Display for CoverError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound(s) | Self::Invalid(s) | Self::Busy(s) | Self::Failed(s) => {
                f.write_str(s)
            }
            Self::Exists => f.write_str(&write::WriteError::Exists.to_string()),
            Self::ReadOnly => f.write_str(&write::WriteError::ReadOnly.to_string()),
        }
    }
}

impl std::error::Error for CoverError {}

impl From<write::WriteError> for CoverError {
    fn from(e: write::WriteError) -> Self {
        match e {
            write::WriteError::Exists => Self::Exists,
            write::WriteError::ReadOnly => Self::ReadOnly,
            write::WriteError::Changed => Self::Busy(e.to_string()),
            write::WriteError::Outside | write::WriteError::NotAFile => {
                Self::Invalid(e.to_string())
            }
            other => Self::Failed(other.to_string()),
        }
    }
}

pub fn valid_album_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b':'))
}

/// A candidate id (16 hex characters).
pub fn valid_candidate_id(id: &str) -> bool {
    id.len() == 16 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn hex16(parts: &[&[u8]]) -> String {
    let mut h = Sha256::new();
    for p in parts {
        h.update(p);
        h.update([0]);
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

pub struct CoversConfig {
    pub music_root: PathBuf,
    /// Candidates, backups and `covers.json`; `None` keeps everything in memory (tests).
    pub state_dir: Option<PathBuf>,
    pub library: Arc<dyn AlbumSource>,
    pub http: Arc<Fetcher>,
    pub urls: SourceUrls,
    pub custom: Vec<custom::CustomSource>,
    /// False: no source is asked (`[library] cover_sources = false`); uploads and pasted
    /// addresses still work.
    pub online: bool,
    /// Where the optional keys are kept; `None` keeps them in memory.
    pub secrets: Option<Arc<Mutex<Secrets>>>,
    pub activity: Option<crate::engine::Handle>,
}

/// A candidate's picture held in memory: the cover and its thumbnail.
type InMemory = (Arc<Vec<u8>>, Arc<Vec<u8>>);

struct Kept {
    album: String,
    cand: Candidate,
    /// In memory when there is no state directory.
    bytes: Option<InMemory>,
    /// Where the source's picture is: a candidate kept as a thumbnail only is fetched again
    /// from here when it is chosen.
    url: Option<String>,
    /// [`image::look`] of the picture (0 when unknown).
    look: u64,
}

struct Candidates {
    dir: Option<PathBuf>,
    kept: Mutex<(HashMap<String, Kept>, VecDeque<String>)>,
}

impl Candidates {
    /// The candidates of the saved suggestions are kept (their files stay); the other files
    /// of a previous run are removed, nothing refers to them.
    fn new(state_dir: Option<&Path>, saved: &[Saved]) -> Self {
        let dir = state_dir.map(|d| d.join(CANDIDATE_DIR));
        let mut map = HashMap::new();
        let mut order = VecDeque::new();
        if let Some(d) = &dir {
            if let Err(e) = std::fs::create_dir_all(d) {
                tracing::warn!(error = %e, "cannot create the cover candidate folder");
            }
            for s in saved {
                let id = &s.suggestion.candidate.id;
                if valid_candidate_id(id) && d.join(format!("{id}.jpg")).is_file() {
                    let kept = Kept {
                        album: s.suggestion.album.id.clone(),
                        cand: s.suggestion.candidate.clone(),
                        bytes: None,
                        url: s.urls.get(id).cloned(),
                        look: 0,
                    };
                    if map.insert(id.clone(), kept).is_none() {
                        order.push_back(id.clone());
                    }
                }
                for c in &s.suggestion.others {
                    let Some(url) = s.urls.get(&c.id) else {
                        continue;
                    };
                    if valid_candidate_id(&c.id) && d.join(format!("{}.thumb.jpg", c.id)).is_file()
                    {
                        let kept = Kept {
                            album: s.suggestion.album.id.clone(),
                            cand: c.clone(),
                            bytes: None,
                            url: Some(url.clone()),
                            look: 0,
                        };
                        if map.insert(c.id.clone(), kept).is_none() {
                            order.push_back(c.id.clone());
                        }
                    }
                }
            }
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                let name = e.file_name();
                let id = name
                    .to_str()
                    .and_then(|n| n.split('.').next())
                    .unwrap_or("");
                if !map.contains_key(id) {
                    let _ = std::fs::remove_file(e.path());
                }
            }
        }
        Self {
            dir,
            kept: Mutex::new((map, order)),
        }
    }

    /// Drops every candidate of `album` but `keep`, and keeps only the thumbnail of `slim`
    /// (the bulk job keeps only what it suggests: a library of thousands of albums would
    /// otherwise fill the store). Blocking.
    fn keep_only(&self, album: &str, keep: Option<&str>, slim: &[String]) {
        for id in slim {
            if let Some(f) = self.file(id, false) {
                let _ = std::fs::remove_file(f);
            }
        }
        let gone: Vec<String> = {
            let mut guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            let (map, order) = &mut *guard;
            for id in slim {
                if let Some(k) = map.get_mut(id)
                    && let Some((_, thumb)) = k.bytes.take()
                {
                    k.bytes = Some((Arc::new(Vec::new()), thumb));
                }
            }
            let gone: Vec<String> = map
                .iter()
                .filter(|(id, k)| {
                    k.album == album && Some(id.as_str()) != keep && !slim.contains(id)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for id in &gone {
                map.remove(id);
            }
            order.retain(|id| !gone.contains(id));
            gone
        };
        for id in gone {
            for thumb in [false, true] {
                if let Some(f) = self.file(&id, thumb) {
                    let _ = std::fs::remove_file(f);
                }
            }
        }
    }

    fn has(&self, id: &str) -> bool {
        self.kept
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .contains_key(id)
    }

    fn file(&self, id: &str, thumb: bool) -> Option<PathBuf> {
        let ext = if thumb { "thumb.jpg" } else { "jpg" };
        self.dir.as_ref().map(|d| d.join(format!("{id}.{ext}")))
    }

    /// Blocking (writes files).
    fn put(&self, album: &str, cand: Candidate, made: &image::Made, url: Option<String>) {
        let bytes = match (self.file(&cand.id, false), self.file(&cand.id, true)) {
            (Some(c), Some(t)) => {
                if std::fs::write(&c, &made.cover)
                    .and_then(|()| std::fs::write(&t, &made.thumb))
                    .is_err()
                {
                    tracing::warn!("cannot keep a cover candidate");
                    return;
                }
                None
            }
            _ => Some((Arc::new(made.cover.clone()), Arc::new(made.thumb.clone()))),
        };
        let cap = if self.dir.is_some() {
            MAX_CANDIDATES_DISK
        } else {
            MAX_CANDIDATES_MEMORY
        };
        let mut guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *guard;
        let id = cand.id.clone();
        if map
            .insert(
                id.clone(),
                Kept {
                    album: album.to_owned(),
                    cand,
                    bytes,
                    url,
                    look: made.look,
                },
            )
            .is_none()
        {
            order.push_back(id);
        }
        while order.len() > cap {
            if let Some(old) = order.pop_front() {
                map.remove(&old);
                for thumb in [false, true] {
                    if let Some(f) = self.file(&old, thumb) {
                        let _ = std::fs::remove_file(f);
                    }
                }
            }
        }
    }

    fn meta(&self, id: &str) -> Option<(String, Candidate)> {
        let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(id).map(|k| (k.album.clone(), k.cand.clone()))
    }

    fn look(&self, id: &str) -> u64 {
        let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(id).map_or(0, |k| k.look)
    }

    fn url(&self, id: &str) -> Option<String> {
        let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
        guard.0.get(id).and_then(|k| k.url.clone())
    }

    /// Blocking (reads a file).
    fn bytes(&self, id: &str, thumb: bool) -> Option<Vec<u8>> {
        {
            let guard = self.kept.lock().unwrap_or_else(|e| e.into_inner());
            let kept = guard.0.get(id)?;
            if let Some((c, t)) = &kept.bytes {
                let b = if thumb { t } else { c };
                return (!b.is_empty()).then(|| b.to_vec());
            }
        }
        std::fs::read(self.file(id, thumb)?).ok()
    }
}

/// The last write of an album, for undo.
struct UndoEntry {
    written: Vec<u8>,
    previous: Option<Vec<u8>>,
}

pub struct Covers {
    root: PathBuf,
    state_dir: Option<PathBuf>,
    library: Arc<dyn AlbumSource>,
    sources: Sources,
    online: bool,
    secrets: Option<Arc<Mutex<Secrets>>>,
    memory_keys: Mutex<Keys>,
    marks: store::MarkStore,
    candidates: Arc<Candidates>,
    undo: Mutex<HashMap<String, UndoEntry>>,
    activity: Option<crate::engine::Handle>,
    status: watch::Sender<CoverStatus>,
    searches: broadcast::Sender<CoverSearch>,
    latest: Mutex<(HashMap<String, CoverSearch>, VecDeque<String>)>,
    search_seq: AtomicU32,
    running_searches: Arc<Semaphore>,
    /// Decoding is CPU and memory heavy: one picture at a time.
    decoding: Semaphore,
    bulk_cancel: Mutex<Option<Arc<AtomicBool>>>,
    approving: AtomicBool,
    /// Serialises writes into the library.
    writing: tokio::sync::Mutex<()>,
}

impl Covers {
    /// Builds the finder and starts the weekly re-check of the Wanted list, and a watch on
    /// the library that publishes the counts once it is read and whenever they change.
    pub fn start(cfg: CoversConfig) -> Arc<Self> {
        let me = Self::new(cfg);
        let weak = Arc::downgrade(&me);
        tokio::spawn(async move {
            let mut tick = Duration::from_millis(200);
            let mut seen: Option<u64> = None;
            let mut counted = tokio::time::Instant::now();
            loop {
                tokio::time::sleep(tick).await;
                let Some(me) = weak.upgrade() else { return };
                let version = me.library.version();
                if seen != Some(version) || counted.elapsed() >= COUNTS_EVERY {
                    seen = Some(version);
                    counted = tokio::time::Instant::now();
                    let counts = me.overview_blocking().await.counts;
                    let stale = if me.library.ready() {
                        me.stale_suggestions().await
                    } else {
                        Vec::new()
                    };
                    if !stale.is_empty() {
                        tracing::info!(
                            albums = stale.len(),
                            "suggestions for albums that have a cover now dropped"
                        );
                        me.publish(|st| {
                            st.bulk.suggestions.retain(|s| !stale.contains(&s.album.id))
                        });
                    } else if counts != me.status.borrow().counts {
                        me.publish(|_| {});
                    }
                }
                if me.library.ready() {
                    tick = Duration::from_secs(1);
                }
            }
        });
        // The suggestions to review are kept across restarts (a bulk job over a large library
        // takes hours; the review may take days). Saved a moment after they change.
        if let Some(file) = me.state_dir.as_ref().map(|d| d.join(SUGGESTIONS_FILE)) {
            let mut rx = me.status.subscribe();
            let weak_saver = Arc::downgrade(&me);
            tokio::spawn(async move {
                let mut saved = rx.borrow_and_update().bulk.suggestions.clone();
                while rx.changed().await.is_ok() {
                    tokio::time::sleep(SAVE_SUGGESTIONS_AFTER).await;
                    let now = rx.borrow_and_update().bulk.suggestions.clone();
                    if now != saved {
                        let Some(me) = weak_saver.upgrade() else {
                            return;
                        };
                        save_suggestions(&file, &me.to_save(&now)).await;
                        saved = now;
                    }
                }
            });
        }
        let queue = load_job(me.state_dir.as_deref()).queue;
        if !queue.is_empty() {
            let weak = Arc::downgrade(&me);
            tokio::spawn(async move {
                // The queue names albums by id: they are known once the library is read.
                loop {
                    let Some(me) = weak.upgrade() else { return };
                    if me.library.ready() {
                        if let Ok(cancel) = me.claim_bulk() {
                            me.run_bulk(queue, true, cancel).await;
                        }
                        return;
                    }
                    drop(me);
                    tokio::time::sleep(Duration::from_secs(1)).await;
                }
            });
        }
        let weak = Arc::downgrade(&me);
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(10 * 60)).await;
            loop {
                let Some(me) = weak.upgrade() else { return };
                me.recheck_wanted().await;
                drop(me);
                tokio::time::sleep(RECHECK_EVERY).await;
            }
        });
        me
    }

    /// Builds the finder without background work (tests).
    pub fn new(cfg: CoversConfig) -> Arc<Self> {
        let saved = load_suggestions(cfg.state_dir.as_deref());
        let candidates = Candidates::new(cfg.state_dir.as_deref(), &saved);
        let saved: Vec<Suggestion> = saved
            .into_iter()
            .filter_map(|s| without_dropped_sources(s.suggestion, &cfg.custom))
            .filter(|s| candidates.has(&s.candidate.id))
            .map(|mut s| {
                s.others.retain(|c| candidates.has(&c.id));
                s
            })
            .collect();
        let job = load_job(cfg.state_dir.as_deref());
        let (status, _) = watch::channel(CoverStatus {
            bulk: BulkJob {
                suggestions: saved,
                done: job.done,
                total: job.total,
                found: job.found,
                not_found: job.not_found,
                nothing: job.nothing,
                ..BulkJob::default()
            },
            ..CoverStatus::default()
        });
        let (searches, _) = broadcast::channel(64);
        let me = Arc::new(Self {
            root: cfg.music_root,
            candidates: Arc::new(candidates),
            marks: store::MarkStore::open(cfg.state_dir.as_deref()),
            state_dir: cfg.state_dir,
            library: cfg.library,
            sources: Sources::new(cfg.http, cfg.urls).with_custom(cfg.custom),
            online: cfg.online,
            secrets: cfg.secrets,
            memory_keys: Mutex::new(Keys::default()),
            undo: Mutex::new(HashMap::new()),
            activity: cfg.activity,
            status,
            searches,
            latest: Mutex::new((HashMap::new(), VecDeque::new())),
            search_seq: AtomicU32::new(0),
            running_searches: Arc::new(Semaphore::new(MAX_RUNNING_SEARCHES)),
            decoding: Semaphore::new(1),
            bulk_cancel: Mutex::new(None),
            approving: AtomicBool::new(false),
            writing: tokio::sync::Mutex::new(()),
        });
        me.publish(|_| {});
        me
    }

    pub fn subscribe_status(&self) -> watch::Receiver<CoverStatus> {
        self.status.subscribe()
    }

    pub fn subscribe_searches(&self) -> broadcast::Receiver<CoverSearch> {
        self.searches.subscribe()
    }

    fn state_of(&self, a: &AlbumInfo, marks: &store::Marks) -> CoverState {
        if marks.no_cover.contains(&a.id) {
            CoverState::NoCover
        } else if marks.wanted.contains_key(&a.id) {
            CoverState::Wanted
        } else {
            match a.cover {
                CoverFlag::Missing => CoverState::Missing,
                CoverFlag::Present { px } if px < LOW_RES_PX => CoverState::LowRes,
                CoverFlag::Present { .. } => CoverState::Ok,
            }
        }
    }

    fn view(&self, a: &AlbumInfo, marks: &store::Marks) -> CoverAlbum {
        CoverAlbum {
            id: a.id.clone(),
            artist: a.artist.clone(),
            title: a.title.clone(),
            state: self.state_of(a, marks),
            px: match a.cover {
                CoverFlag::Present { px } => Some(px),
                CoverFlag::Missing => None,
            },
            has_mbid: a.mb_release_id.as_deref().is_some_and(sources::is_mbid),
            search: Some(sources::search_names(&a.artist, &a.title))
                .filter(|(artist, album)| *artist != a.artist || *album != a.title),
        }
    }

    /// A saved suggestion for an album that has a cover by now would make Fix fail on it.
    async fn stale_suggestions(self: &Arc<Self>) -> Vec<String> {
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            let marks = me.marks.get();
            let ids: Vec<String> = me
                .status
                .borrow()
                .bulk
                .suggestions
                .iter()
                .map(|s| s.album.id.clone())
                .collect();
            ids.into_iter()
                .filter(|id| match me.library.album(id) {
                    None => true,
                    Some(a) => {
                        me.state_of(&a, &marks) == CoverState::Ok && me.library.cover_known(id)
                    }
                })
                .collect()
        })
        .await
        .unwrap_or_default()
    }

    /// Every album that needs attention, and the counts.
    pub fn overview(&self) -> CoverOverview {
        let marks = self.marks.get();
        let albums: Vec<CoverAlbum> = self
            .library
            .albums_missing_covers()
            .iter()
            .map(|a| self.view(a, &marks))
            .filter(|a| a.state != CoverState::Ok)
            .collect();
        CoverOverview {
            counts: count(&albums),
            albums,
            ready: self.library.ready(),
        }
    }

    /// [`Self::overview`] off the async workers (the library may read files).
    pub async fn overview_blocking(self: &Arc<Self>) -> CoverOverview {
        let me = self.clone();
        tokio::task::spawn_blocking(move || me.overview())
            .await
            .unwrap_or_default()
    }

    pub fn album(&self, id: &str) -> Option<CoverAlbum> {
        let a = self.library.album(id)?;
        Some(self.view(&a, &self.marks.get()))
    }

    /// Recomputes the counts, applies `f` to the status, and tells the subscribers.
    fn publish(&self, f: impl FnOnce(&mut CoverStatus)) {
        let counts = self.overview().counts;
        self.status.send_modify(|s| {
            s.counts = counts;
            f(s);
            s.revision = s.revision.wrapping_add(1);
        });
    }

    async fn log(&self, severity: Severity, code: &'static str, message: &str) {
        if let Some(a) = &self.activity {
            a.log(NewEntry::new(severity, Source::Cover, code, message))
                .await;
        }
    }

    fn keys(&self) -> Keys {
        match &self.secrets {
            Some(s) => {
                let s = s.lock().unwrap_or_else(|e| e.into_inner());
                let get = |n: &str| {
                    s.get(n)
                        .map(|v| v.expose().to_owned())
                        .filter(|v| !v.is_empty())
                };
                Keys {
                    fanart_tv: get(KEY_FANART),
                    discogs: get(KEY_DISCOGS),
                    lastfm: get(KEY_LASTFM),
                }
            }
            None => self
                .memory_keys
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone(),
        }
    }

    /// Which keys are set; the keys themselves never leave the server.
    pub fn keys_status(&self) -> KeysStatus {
        let k = self.keys();
        KeysStatus {
            fanart_tv: k.fanart_tv.is_some(),
            discogs: k.discogs.is_some(),
            lastfm: k.lastfm.is_some(),
        }
    }

    pub fn set_keys(&self, req: KeysRequest) -> Result<KeysStatus, CoverError> {
        let fields = [
            (KEY_FANART, req.fanart_tv),
            (KEY_DISCOGS, req.discogs),
            (KEY_LASTFM, req.lastfm),
        ];
        for (_, v) in &fields {
            if let Some(v) = v {
                let v = v.trim();
                if v.len() > MAX_KEY_LEN || !v.bytes().all(|b| b.is_ascii_graphic()) {
                    return Err(CoverError::Invalid(
                        "a key may only contain letters, digits and punctuation".into(),
                    ));
                }
            }
        }
        for (name, value) in fields {
            let Some(value) = value else { continue };
            let value = value.trim().to_owned();
            match &self.secrets {
                Some(s) => {
                    let mut s = s.lock().unwrap_or_else(|e| e.into_inner());
                    if s.is_provisioned(name) {
                        return Err(CoverError::Invalid(format!(
                            "{name} is set as a systemd credential: change it there"
                        )));
                    }
                    let result = if value.is_empty() {
                        s.remove(name)
                    } else {
                        s.set(name, Secret::new(value))
                    };
                    result.map_err(|_| CoverError::Failed("the key could not be saved".into()))?;
                }
                None => {
                    let mut k = self.memory_keys.lock().unwrap_or_else(|e| e.into_inner());
                    let v = (!value.is_empty()).then_some(value);
                    match name {
                        KEY_FANART => k.fanart_tv = v,
                        KEY_DISCOGS => k.discogs = v,
                        _ => k.lastfm = v,
                    }
                }
            }
        }
        Ok(self.keys_status())
    }

    fn query_of(a: &AlbumInfo, req: &SearchRequest) -> Query {
        let pick = |given: &Option<String>, default: &str| {
            given
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
        };
        let mbid = req
            .mbid
            .as_deref()
            .map(|m| m.trim().to_ascii_lowercase())
            .filter(|m| sources::is_mbid(m));
        // Typed words are searched as typed; the library's names without "CD1", "[FLAC]"...
        let (artist, album) = sources::search_names(&a.artist, &a.title);
        Query {
            artist: pick(&req.artist, &artist),
            album: pick(&req.album, &album),
            // A release id typed in wins; edited words drop the tags' ids (the user is
            // searching for something else).
            mb_release_id: mbid.clone().or_else(|| {
                (req.artist.is_none() && req.album.is_none())
                    .then(|| a.mb_release_id.clone())
                    .flatten()
            }),
            mb_release_group_id: if mbid.is_some() || req.artist.is_some() || req.album.is_some() {
                None
            } else {
                a.mb_release_group_id.clone()
            },
        }
    }

    /// Starts a search for album `id`; the results are pushed as they come. Returns the
    /// search number.
    pub fn start_search(self: &Arc<Self>, id: &str, req: SearchRequest) -> Result<u32, CoverError> {
        let album = self
            .library
            .album(id)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        if req.mbid.as_deref().is_some_and(|m| {
            !m.trim().is_empty() && !sources::is_mbid(&m.trim().to_ascii_lowercase())
        }) {
            return Err(CoverError::Invalid(
                "a MusicBrainz release id looks like 0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab".into(),
            ));
        }
        let permit = self
            .running_searches
            .clone()
            .try_acquire_owned()
            .map_err(|_| CoverError::Busy("too many searches at once: try again shortly".into()))?;
        let search = self.search_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let query = Self::query_of(&album, &req);
        let me = self.clone();
        let current = CoverSearch {
            album: album.id.clone(),
            search,
            running: true,
            candidates: Vec::new(),
            notes: Vec::new(),
        };
        self.remember(current.clone());
        tokio::spawn(async move {
            let floor = match album.cover {
                CoverFlag::Present { px } => px,
                CoverFlag::Missing => 0,
            };
            let mut state = current;
            let (cands, notes) = me
                .find(&album.id, &query, floor, |cands, notes| {
                    state.candidates = cands.to_vec();
                    state.notes = notes.to_vec();
                    me.remember(state.clone());
                })
                .await;
            state.candidates = cands;
            state.notes = notes;
            state.running = false;
            me.remember(state);
            drop(permit);
        });
        Ok(search)
    }

    /// Keeps the latest result of an album and pushes it to the subscribers.
    fn remember(&self, s: CoverSearch) {
        {
            let mut guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            let (map, order) = &mut *guard;
            let newer = map.get(&s.album).is_none_or(|old| old.search <= s.search);
            if !newer {
                return;
            }
            if map.insert(s.album.clone(), s.clone()).is_none() {
                order.push_back(s.album.clone());
            }
            while order.len() > MAX_SEARCHES {
                if let Some(old) = order.pop_front() {
                    map.remove(&old);
                }
            }
        }
        let _ = self.searches.send(s);
    }

    pub fn latest_search(&self, id: &str) -> Option<CoverSearch> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .get(id)
            .cloned()
    }

    /// The finder's steps for one album: by id, then by name, then the keyed sources, each
    /// only when the steps before found nothing usable. `progress` sees the candidates so far.
    async fn find(
        &self,
        album: &str,
        q: &Query,
        floor_px: u32,
        mut progress: impl FnMut(&[Candidate], &[String]),
    ) -> (Vec<Candidate>, Vec<String>) {
        let mut cands: Vec<Candidate> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        if !self.online {
            notes.push(
                "Online sources are turned off on this server: upload a photo instead.".to_owned(),
            );
            return (cands, notes);
        }
        let usable = |cands: &[Candidate]| {
            cands.iter().any(|c| {
                let px = c.source_width.min(c.source_height);
                px >= LOW_RES_PX && px > floor_px
            })
        };
        let step1 = self.sources.by_id(q).await;
        notes.extend(step1.notes);
        let mut group = step1.release_group;
        self.collect(
            album,
            &q.album,
            step1.found,
            &mut cands,
            &mut notes,
            &mut progress,
        )
        .await;
        if !usable(&cands) {
            let step2 = self.sources.by_name(q).await;
            notes.extend(step2.notes);
            group = group.or(step2.release_group);
            self.collect(
                album,
                &q.album,
                step2.found,
                &mut cands,
                &mut notes,
                &mut progress,
            )
            .await;
        }
        let keys = self.keys();
        let any_key = keys.fanart_tv.is_some() || keys.discogs.is_some() || keys.lastfm.is_some();
        if !usable(&cands) && any_key {
            let step3 = self.sources.keyed(q, &keys, group.as_deref()).await;
            notes.extend(step3.notes);
            self.collect(
                album,
                &q.album,
                step3.found,
                &mut cands,
                &mut notes,
                &mut progress,
            )
            .await;
        }
        if !usable(&cands) && !self.sources.custom.is_empty() {
            let step4 = self.sources.custom(q, LOW_RES_PX).await;
            notes.extend(step4.notes);
            self.collect(
                album,
                &q.album,
                step4.found,
                &mut cands,
                &mut notes,
                &mut progress,
            )
            .await;
        }
        if cands.is_empty() && notes.is_empty() {
            notes.push("No source knows this album".into());
        }
        (cands, notes)
    }

    /// Fetches and re-encodes every found image (in parallel; each host is paced), adding
    /// the good ones to `cands` best first.
    async fn collect(
        &self,
        album: &str,
        title: &str,
        found: Vec<Found>,
        cands: &mut Vec<Candidate>,
        notes: &mut Vec<String>,
        progress: &mut impl FnMut(&[Candidate], &[String]),
    ) {
        let mut pending: FuturesUnordered<_> = found
            .into_iter()
            .filter(|f| {
                let id = hex16(&[album.as_bytes(), f.url.as_bytes()]);
                !cands.iter().any(|c| c.id == id)
            })
            .map(|f| async move {
                let result = self.materialize(album, &f).await;
                (f, result)
            })
            .collect();
        while let Some((f, result)) = pending.next().await {
            match result {
                Ok(mut c) => {
                    c.exact = f.by_id || label_names(&f.label, title);
                    if !cands.iter().any(|x| x.id == c.id) {
                        cands.push(c);
                        sort(cands);
                    }
                }
                // A release without a front image is the common case: not worth a note.
                Err(e) if f.by_id || f.source == sources::CAA => {
                    tracing::debug!(error = %e, "no Cover Art Archive image");
                }
                Err(e) => {
                    let note = format!("{}: {e}", f.source);
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
            }
            progress(cands, notes);
        }
    }

    async fn materialize(&self, album: &str, f: &Found) -> Result<Candidate, String> {
        let fetched = self.sources.fetch_image(&f.url).await?;
        let id = hex16(&[album.as_bytes(), f.url.as_bytes()]);
        self.keep(
            album,
            id,
            &f.source,
            f.by_id,
            &f.label,
            fetched.body,
            None,
            Some(&f.url),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn keep(
        &self,
        album: &str,
        id: String,
        source: &str,
        by_id: bool,
        label: &str,
        bytes: Vec<u8>,
        crop: Option<image::Crop>,
        url: Option<&str>,
    ) -> Result<Candidate, String> {
        let _turn = self
            .decoding
            .acquire()
            .await
            .map_err(|_| "shutting down".to_owned())?;
        let made = tokio::task::spawn_blocking(move || image::make(&bytes, crop))
            .await
            .map_err(|_| "the image could not be processed".to_owned())??;
        let cand = Candidate {
            id,
            source: source.to_owned(),
            width: made.width,
            height: made.height,
            source_width: made.source_width,
            source_height: made.source_height,
            by_id,
            exact: by_id,
            label: label.chars().take(120).collect(),
        };
        let album_owned = album.to_owned();
        let kept = cand.clone();
        let store = self.candidates.clone();
        let url = url.map(str::to_owned);
        tokio::task::spawn_blocking(move || store.put(&album_owned, kept, &made, url))
            .await
            .map_err(|_| "the image could not be kept".to_owned())?;
        Ok(cand)
    }

    /// Adds a candidate (from a URL or an upload) to the album's latest search.
    fn add_to_search(&self, album: &str, cand: &Candidate) {
        let mut s = self.latest_search(album).unwrap_or(CoverSearch {
            album: album.to_owned(),
            search: self.search_seq.fetch_add(1, Ordering::Relaxed) + 1,
            running: false,
            candidates: Vec::new(),
            notes: Vec::new(),
        });
        s.candidates.retain(|c| c.id != cand.id);
        s.candidates.insert(0, cand.clone());
        self.remember(s);
    }

    /// Fetches a pasted image address (through the same guard as every other fetch).
    pub async fn add_url(&self, album: &str, url: &str) -> Result<Candidate, CoverError> {
        self.library
            .album(album)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        crate::radio::ssrf::check_url(url).map_err(CoverError::Invalid)?;
        let url = url.trim();
        let fetched = tokio::time::timeout(URL_TIMEOUT, self.sources.fetch_image(url))
            .await
            .map_err(|_| CoverError::Failed("the image took too long to download".into()))?
            .map_err(|e| CoverError::Failed(format!("the image could not be used: {e}")))?;
        let id = hex16(&[album.as_bytes(), url.as_bytes()]);
        let cand = self
            .keep(album, id, "Your link", false, "", fetched.body, None, None)
            .await
            .map_err(|e| CoverError::Invalid(format!("the image could not be used: {e}")))?;
        self.add_to_search(album, &cand);
        Ok(cand)
    }

    /// An uploaded picture, cropped to a square.
    pub async fn add_upload(
        &self,
        album: &str,
        bytes: Vec<u8>,
        crop: Option<image::Crop>,
    ) -> Result<Candidate, CoverError> {
        self.library
            .album(album)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        let crop_text = crop
            .map(|c| format!("{}:{}:{}", c.x, c.y, c.zoom))
            .unwrap_or_default();
        let id = hex16(&[album.as_bytes(), b"upload", &bytes, crop_text.as_bytes()]);
        let cand = self
            .keep(album, id, "Your upload", false, "", bytes, crop, None)
            .await
            .map_err(CoverError::Invalid)?;
        self.add_to_search(album, &cand);
        Ok(cand)
    }

    /// Keeps only `best` of the album's candidates (background jobs), and the thumbnails of
    /// `others`, and forgets its last search, whose other candidates are gone.
    async fn forget_others(&self, album: &str, best: Option<&Candidate>, others: &[Candidate]) {
        let store = self.candidates.clone();
        let (album_id, keep) = (album.to_owned(), best.map(|c| c.id.clone()));
        let slim: Vec<String> = others.iter().map(|c| c.id.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            store.keep_only(&album_id, keep.as_deref(), &slim);
        })
        .await;
        let mut guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *guard;
        if map.remove(album).is_some() {
            order.retain(|a| a != album);
        }
    }

    /// The suggestion of a background search: the best suitable cover, and the suitable ones
    /// that look different from it and from each other. When the best names the album
    /// exactly, only exact ones are offered beside it.
    fn pick(&self, cands: Vec<Candidate>, floor_px: u32) -> Option<(Candidate, Vec<Candidate>)> {
        let mut suitable = cands
            .into_iter()
            .filter(|c| c.source_width.min(c.source_height) >= LOW_RES_PX.max(floor_px + 1));
        let best = suitable.next()?;
        let mut looks = vec![self.candidates.look(&best.id)];
        let mut others = Vec::new();
        for c in suitable {
            if others.len() >= MAX_CHOICES - 1 || (best.exact && !c.exact) {
                continue;
            }
            let look = self.candidates.look(&c.id);
            if looks.iter().all(|l| !image::same_look(*l, look)) {
                looks.push(look);
                others.push(c);
            }
        }
        Some((best, others))
    }

    /// The suggestions as they are saved: with the addresses to fetch the other choices from.
    fn to_save(&self, suggestions: &[Suggestion]) -> Vec<Saved> {
        suggestions
            .iter()
            .map(|s| Saved {
                urls: std::iter::once(&s.candidate)
                    .chain(&s.others)
                    .filter_map(|c| Some((c.id.clone(), self.candidates.url(&c.id)?)))
                    .collect(),
                suggestion: s.clone(),
            })
            .collect()
    }

    pub async fn thumb(&self, id: &str) -> Option<Vec<u8>> {
        if !valid_candidate_id(id) {
            return None;
        }
        let store = self.candidates.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || store.bytes(&id, true))
            .await
            .ok()
            .flatten()
    }

    pub async fn save(
        &self,
        album_id: &str,
        cand_id: &str,
        replace: bool,
    ) -> Result<SaveResult, CoverError> {
        let album = self
            .library
            .album(album_id)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        let missing = || CoverError::NotFound("that candidate has expired: search again".into());
        if !valid_candidate_id(cand_id) {
            return Err(missing());
        }
        let (owner, cand) = self.candidates.meta(cand_id).ok_or_else(missing)?;
        if owner != album.id {
            return Err(CoverError::Invalid(
                "that candidate belongs to another album".into(),
            ));
        }
        let store = self.candidates.clone();
        let id = cand_id.to_owned();
        let kept = tokio::task::spawn_blocking(move || store.bytes(&id, false))
            .await
            .ok()
            .flatten();
        let jpeg = match kept {
            Some(j) => j,
            None => {
                let url = self.candidates.url(cand_id).ok_or_else(missing)?;
                let fetched = tokio::time::timeout(URL_TIMEOUT, self.sources.fetch_image(&url))
                    .await
                    .map_err(|_| CoverError::Failed("the image took too long to download".into()))?
                    .map_err(|e| {
                        CoverError::Failed(format!("the image could not be fetched again: {e}"))
                    })?;
                let _turn = self
                    .decoding
                    .acquire()
                    .await
                    .map_err(|_| CoverError::Failed("shutting down".into()))?;
                tokio::task::spawn_blocking(move || image::make(&fetched.body, None))
                    .await
                    .map_err(|_| CoverError::Failed("the image could not be processed".into()))?
                    .map_err(|e| CoverError::Failed(format!("the image could not be used: {e}")))?
                    .cover
            }
        };
        let _one_at_a_time = self.writing.lock().await;
        let root = self.root.clone();
        let dir = album.dir.clone();
        let bytes = jpeg.clone();
        let written =
            tokio::task::spawn_blocking(move || write::write_cover(&root, &dir, &bytes, replace))
                .await
                .map_err(|_| CoverError::Failed("the cover could not be written".into()))??;
        if let Some(prev) = &written.previous {
            self.backup(&album.id, prev);
        }
        let undo = true;
        self.undo.lock().unwrap_or_else(|e| e.into_inner()).insert(
            album.id.clone(),
            UndoEntry {
                written: jpeg,
                previous: written.previous,
            },
        );
        self.marks.clear(&album.id);
        self.library.cover_changed(&album.id);
        self.publish(|s| {
            s.bulk.suggestions.retain(|x| x.album.id != album.id);
        });
        tracing::info!(album = %album.id, source = %cand.source, "cover.jpg written");
        self.log(
            Severity::Info,
            "cover.written",
            &format!(
                "Cover written for {} – {} ({}, {} × {})",
                album.artist, album.title, cand.source, cand.width, cand.height
            ),
        )
        .await;
        Ok(SaveResult {
            width: cand.width,
            height: cand.height,
            undo,
        })
    }

    /// A replaced cover is kept outside the library, whatever happens to the undo.
    fn backup(&self, album: &str, previous: &[u8]) {
        let Some(dir) = self.state_dir.as_ref().map(|d| d.join(BACKUP_DIR)) else {
            return;
        };
        let name = format!("{}-{}.jpg", hex16(&[album.as_bytes()]), now_ms());
        let result =
            std::fs::create_dir_all(&dir).and_then(|()| std::fs::write(dir.join(name), previous));
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot keep a copy of the replaced cover");
        }
    }

    /// Puts back what was there before the last write of this album.
    pub async fn undo(&self, album_id: &str) -> Result<(), CoverError> {
        let album = self
            .library
            .album(album_id)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        let entry = self
            .undo
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&album.id)
            .ok_or_else(|| CoverError::NotFound("there is nothing to undo".into()))?;
        let _one_at_a_time = self.writing.lock().await;
        let root = self.root.clone();
        let dir = album.dir.clone();
        tokio::task::spawn_blocking(move || {
            write::undo(&root, &dir, &entry.written, entry.previous.as_deref())
        })
        .await
        .map_err(|_| CoverError::Failed("the cover could not be put back".into()))??;
        self.library.cover_changed(&album.id);
        self.publish(|_| {});
        Ok(())
    }

    pub fn mark(&self, album_id: &str, mark: Mark) -> Result<(), CoverError> {
        let album = self
            .library
            .album(album_id)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        match mark {
            Mark::Wanted => self.marks.set_wanted(&album.id, now_ms()),
            Mark::NoCover => self.marks.set_no_cover(&album.id),
            Mark::Clear => self.marks.clear(&album.id),
        }
        self.publish(|_| {});
        Ok(())
    }

    pub async fn bulk(self: &Arc<Self>, req: BulkRequest) -> Result<(), CoverError> {
        match req {
            BulkRequest::Start {
                low_res,
                states,
                albums,
            } => {
                if albums.len() > MAX_JOB_ALBUMS || !albums.iter().all(|a| valid_album_id(a)) {
                    return Err(CoverError::Invalid("not a list of albums".into()));
                }
                let cancel = self.claim_bulk()?;
                let queue = self.job_albums(low_res, &states, &albums);
                let me = self.clone();
                tokio::spawn(async move { me.run_bulk(queue, false, cancel).await });
                Ok(())
            }
            BulkRequest::Cancel => {
                if let Some(c) = &*self.bulk_cancel.lock().unwrap_or_else(|e| e.into_inner()) {
                    c.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            BulkRequest::Dismiss { albums } => {
                self.publish(|s| s.bulk.suggestions.retain(|x| !albums.contains(&x.album.id)));
                Ok(())
            }
            BulkRequest::Approve { albums } => self.approve(|s| albums.contains(&s.album.id)).await,
            BulkRequest::ApproveById => self.approve(|s| s.candidate.by_id).await,
        }
    }

    /// Writes the chosen suggestions in the background, one after the other; the status
    /// counts them down (`bulk.writing`) and keeps the reasons of those that fail.
    async fn approve(
        self: &Arc<Self>,
        pick: impl Fn(&Suggestion) -> bool,
    ) -> Result<(), CoverError> {
        let chosen: Vec<Suggestion> = self
            .status
            .borrow()
            .bulk
            .suggestions
            .iter()
            .filter(|s| pick(s))
            .cloned()
            .collect();
        if chosen.is_empty() {
            return Ok(());
        }
        if self.approving.swap(true, Ordering::AcqRel) {
            return Err(CoverError::Busy(
                "covers are being written: wait until it is done".into(),
            ));
        }
        let n = u32::try_from(chosen.len()).unwrap_or(u32::MAX);
        self.publish(|st| {
            st.bulk.writing = n;
            st.bulk.failed.clear();
            st.bulk.errors.clear();
        });
        let me = self.clone();
        tokio::spawn(async move {
            let (mut written, mut failed) = (0u32, 0u32);
            for s in chosen {
                // Approving a low-res album's suggestion is the confirmation to replace it.
                let replace = s.album.state == CoverState::LowRes;
                let result = me.save(&s.album.id, &s.candidate.id, replace).await;
                if matches!(result, Err(CoverError::ReadOnly)) {
                    failed += 1;
                    me.publish(|st| {
                        st.bulk.failed =
                            vec![format!("{}: nothing was written", CoverError::ReadOnly)];
                    });
                    break;
                }
                let reason = result.err().map(|e| e.to_string());
                let why = reason
                    .as_ref()
                    .map(|e| format!("{} – {}: {e}", s.album.artist, s.album.title));
                match &why {
                    None => written += 1,
                    Some(w) => {
                        failed += 1;
                        tracing::warn!(album = %s.album.id, why = %w, "approved cover not written");
                    }
                }
                me.publish(|st| {
                    st.bulk.writing = st.bulk.writing.saturating_sub(1);
                    if why.is_none() {
                        st.bulk.written += 1;
                    }
                    if let Some(r) = reason {
                        st.bulk.errors.insert(s.album.id.clone(), r);
                    }
                    if let Some(w) = why {
                        st.bulk.failed.push(w);
                        let extra = st.bulk.failed.len().saturating_sub(MAX_FAILED_SHOWN);
                        st.bulk.failed.drain(..extra);
                    }
                });
            }
            me.approving.store(false, Ordering::Release);
            me.publish(|st| st.bulk.writing = 0);
            let (severity, text) = if failed == 0 {
                (Severity::Info, format!("{written} approved covers written"))
            } else {
                (
                    Severity::Warn,
                    format!("{written} approved covers written, {failed} not (see Music › Covers)"),
                )
            };
            me.log(severity, "cover.approved", &text).await;
        });
        Ok(())
    }

    fn claim_bulk(&self) -> Result<Arc<AtomicBool>, CoverError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut slot = self.bulk_cancel.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(CoverError::Busy("the bulk job is already running".into()));
        }
        *slot = Some(cancel.clone());
        Ok(cancel)
    }

    /// The albums a bulk search covers, in the order given (or the library's).
    fn job_albums(&self, low_res: bool, states: &[CoverState], albums: &[String]) -> Vec<String> {
        let marks = self.marks.get();
        let take = |st: CoverState| {
            if !albums.is_empty() {
                !matches!(st, CoverState::NoCover | CoverState::Ok)
            } else if !states.is_empty() {
                states.contains(&st)
            } else {
                match st {
                    CoverState::Missing | CoverState::Wanted => true,
                    CoverState::LowRes => low_res,
                    CoverState::NoCover | CoverState::Ok => false,
                }
            }
        };
        let list: Vec<AlbumInfo> = if albums.is_empty() {
            self.library.albums_missing_covers()
        } else {
            albums
                .iter()
                .filter_map(|id| self.library.album(id))
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        list.into_iter()
            .filter(|a| take(self.state_of(a, &marks)) && seen.insert(a.id.clone()))
            .map(|a| a.id)
            .collect()
    }

    fn save_job(&self, queue: &VecDeque<String>) {
        let Some(file) = self.state_dir.as_ref().map(|d| d.join(JOB_FILE)) else {
            return;
        };
        let job = {
            let st = self.status.borrow();
            JobFile {
                queue: queue.iter().cloned().collect(),
                total: st.bulk.total,
                done: st.bulk.done,
                found: st.bulk.found,
                not_found: st.bulk.not_found,
                nothing: st.bulk.nothing.clone(),
            }
        };
        let written = serde_json::to_vec(&job)
            .map_err(|e| e.to_string())
            .and_then(|j| crate::secrets::write_private(&file, &j).map_err(|e| e.to_string()));
        if let Err(e) = written {
            tracing::warn!(error = %e, "cannot save {JOB_FILE}");
        }
    }

    /// Searches the albums of `queue` one after the other; `resumed` carries on a job a restart
    /// interrupted, keeping its counts.
    async fn run_bulk(self: Arc<Self>, queue: Vec<String>, resumed: bool, cancel: Arc<AtomicBool>) {
        let mut queue = VecDeque::from(queue);
        let left = u32::try_from(queue.len()).unwrap_or(u32::MAX);
        let mut total = left;
        self.publish(|s| {
            if resumed {
                s.bulk.running = true;
                total = s.bulk.total;
            } else {
                s.bulk = BulkJob {
                    running: true,
                    total,
                    suggestions: std::mem::take(&mut s.bulk.suggestions),
                    writing: s.bulk.writing,
                    ..BulkJob::default()
                };
            }
        });
        self.save_job(&queue);
        let what = if resumed {
            format!("Cover search resumed: {left} of {total} albums left")
        } else {
            format!("Cover search started for {total} albums")
        };
        self.log(Severity::Info, "cover.bulk_started", &what).await;
        while let Some(id) = queue.front().cloned() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Some(a) = self.library.album(&id).filter(|a| a.cover.needs_cover()) else {
                queue.pop_front();
                self.publish(|s| s.bulk.done += 1);
                continue;
            };
            let title = format!("{} – {}", a.artist, a.title);
            self.publish(|s| {
                s.bulk.current = Some(title);
                s.bulk.current_id = Some(id.clone());
            });
            let floor = match a.cover {
                CoverFlag::Present { px } => px,
                CoverFlag::Missing => 0,
            };
            let q = Self::query_of(&a, &SearchRequest::default());
            let (cands, _) = self.find(&a.id, &q, floor, |_, _| {}).await;
            let picked = self.pick(cands, floor);
            let (best, others) = match &picked {
                Some((b, o)) => (Some(b), o.as_slice()),
                None => (None, &[][..]),
            };
            self.forget_others(&a.id, best, others).await;
            let view = self.view(&a, &self.marks.get());
            match picked {
                Some((candidate, others)) => self.publish(|s| {
                    s.bulk.done += 1;
                    s.bulk.found += 1;
                    s.bulk.nothing.retain(|x| *x != view.id);
                    s.bulk.suggestions.retain(|x| x.album.id != view.id);
                    s.bulk.suggestions.push(Suggestion {
                        album: view,
                        candidate,
                        others,
                    });
                }),
                None => {
                    if a.cover == CoverFlag::Missing {
                        self.marks.set_wanted(&a.id, now_ms());
                        // Searched just now: the weekly re-check counts from here.
                        self.marks.checked(&a.id, now_ms());
                    }
                    self.publish(|s| {
                        s.bulk.done += 1;
                        s.bulk.not_found += 1;
                        if !s.bulk.nothing.contains(&a.id) {
                            s.bulk.nothing.push(a.id.clone());
                        }
                    });
                }
            }
            queue.pop_front();
            self.save_job(&queue);
        }
        let cancelled = cancel.load(Ordering::Relaxed);
        queue.clear();
        *self.bulk_cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let mut summary = (0, 0, 0);
        self.publish(|s| {
            s.bulk.running = false;
            s.bulk.current = None;
            s.bulk.current_id = None;
            summary = (s.bulk.done, s.bulk.found, s.bulk.not_found);
        });
        self.save_job(&queue);
        let (done, found, wanted) = summary;
        self.log(
            Severity::Info,
            "cover.bulk_done",
            &format!(
                "Cover search {}: {done} albums searched, {found} suggestions to review, {wanted} not found",
                if cancelled { "stopped" } else { "finished" }
            ),
        )
        .await;
    }

    /// The weekly re-check: Wanted albums not searched for a week are searched again; what is
    /// found becomes a suggestion (nothing is written).
    async fn recheck_wanted(&self) {
        if self
            .bulk_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return;
        }
        let now = now_ms();
        let mut due: Vec<(String, u64)> = self
            .marks
            .get()
            .wanted
            .iter()
            .filter(|(_, w)| now.saturating_sub(w.checked_ms) >= RECHECK_AFTER.as_millis() as u64)
            .map(|(id, w)| (id.clone(), w.checked_ms))
            .collect();
        due.sort_by_key(|(_, checked)| *checked);
        let ready = self.library.ready();
        let mut searched = 0usize;
        let mut found = 0;
        for (id, _) in &due {
            if searched >= RECHECK_BATCH {
                break;
            }
            let Some(a) = self.library.album(id) else {
                // Gone from the library (once it is read): nothing to look for any more.
                if ready {
                    self.marks.clear(id);
                }
                continue;
            };
            if !a.cover.needs_cover() {
                // It got a cover some other way: off the Wanted list. (Left there, it would
                // stay due and take a place in every batch.)
                self.marks.clear(id);
                continue;
            }
            searched += 1;
            let q = Self::query_of(&a, &SearchRequest::default());
            let (cands, _) = self.find(&a.id, &q, 0, |_, _| {}).await;
            self.marks.checked(id, now_ms());
            let picked = self.pick(cands, 0);
            let (best, others) = match &picked {
                Some((b, o)) => (Some(b), o.as_slice()),
                None => (None, &[][..]),
            };
            self.forget_others(&a.id, best, others).await;
            if let Some((candidate, others)) = picked {
                found += 1;
                let view = self.view(&a, &self.marks.get());
                self.publish(|s| {
                    s.bulk.suggestions.retain(|x| x.album.id != view.id);
                    s.bulk.suggestions.push(Suggestion {
                        album: view,
                        candidate,
                        others,
                    });
                });
            }
        }
        if due.is_empty() {
            return;
        }
        self.publish(|_| {});
        if searched > 0 {
            self.log(
                Severity::Info,
                "cover.recheck",
                &format!("Weekly cover re-check: {searched} wanted albums, {found} found"),
            )
            .await;
        }
    }
}

/// A suggestion as `cover-suggestions.json` keeps it: with the source addresses of its
/// pictures, so a choice kept as a thumbnail can be fetched again after a restart. (A file
/// from before the choices reads as suggestions without addresses.)
#[derive(Debug, Clone, Serialize, Deserialize)]
struct Saved {
    #[serde(flatten)]
    suggestion: Suggestion,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    urls: BTreeMap<String, String>,
}

/// A custom source may reuse a dropped name: it is the admin's, so it is kept.
fn without_dropped_sources(
    mut s: Suggestion,
    custom: &[custom::CustomSource],
) -> Option<Suggestion> {
    let dropped = |c: &Candidate| {
        DROPPED_SOURCES.contains(&c.source.as_str())
            && !custom.iter().any(|d| d.name.trim() == c.source)
    };
    s.others.retain(|c| !dropped(c));
    if dropped(&s.candidate) {
        if s.others.is_empty() {
            return None;
        }
        s.candidate = s.others.remove(0);
    }
    Some(s)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct JobFile {
    #[serde(default)]
    queue: Vec<String>,
    #[serde(default)]
    total: u32,
    #[serde(default)]
    done: u32,
    #[serde(default)]
    found: u32,
    #[serde(default)]
    not_found: u32,
    #[serde(default)]
    nothing: Vec<String>,
}

/// A missing or damaged file is no job (logged).
fn load_job(state_dir: Option<&Path>) -> JobFile {
    let Some(file) = state_dir.map(|d| d.join(JOB_FILE)) else {
        return JobFile::default();
    };
    match std::fs::metadata(&file) {
        Err(_) => return JobFile::default(),
        Ok(m) if m.len() > MAX_JOB_FILE => {
            tracing::warn!("{JOB_FILE} is too large: ignored");
            return JobFile::default();
        }
        Ok(_) => {}
    }
    match std::fs::read(&file)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice::<JobFile>(&b).map_err(|e| e.to_string()))
    {
        Ok(mut j) => {
            j.queue.retain(|id| valid_album_id(id));
            j.nothing.retain(|id| valid_album_id(id));
            j
        }
        Err(e) => {
            tracing::warn!(error = %e, "cannot read {JOB_FILE}");
            JobFile::default()
        }
    }
}

fn load_suggestions(state_dir: Option<&Path>) -> Vec<Saved> {
    let Some(file) = state_dir.map(|d| d.join(SUGGESTIONS_FILE)) else {
        return Vec::new();
    };
    let Ok(meta) = std::fs::metadata(&file) else {
        return Vec::new();
    };
    if meta.len() > MAX_SUGGESTIONS_FILE {
        tracing::warn!("cover-suggestions.json is too large: ignored");
        return Vec::new();
    }
    let parsed = std::fs::read(&file)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice::<Vec<Saved>>(&b).map_err(|e| e.to_string()));
    match parsed {
        Ok(v) => v
            .into_iter()
            .filter(|s| {
                valid_album_id(&s.suggestion.album.id)
                    && valid_candidate_id(&s.suggestion.candidate.id)
            })
            .collect(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read cover-suggestions.json");
            Vec::new()
        }
    }
}

async fn save_suggestions(file: &Path, suggestions: &[Saved]) {
    let json = match serde_json::to_vec(suggestions) {
        Ok(j) => j,
        Err(_) => return,
    };
    let file = file.to_path_buf();
    let result = tokio::task::spawn_blocking(move || {
        crate::secrets::write_private(&file, &json).map_err(|e| e.to_string())
    })
    .await;
    if !matches!(result, Ok(Ok(()))) {
        tracing::warn!("cannot save cover-suggestions.json");
    }
}

/// Whether a source's label ("Artist – Album (1997)", "Artist - Album", "Album") names
/// exactly `title`.
fn label_names(label: &str, title: &str) -> bool {
    let mut l = label.trim();
    if let Some(open) = l.rfind(" (")
        && l.ends_with(')')
        && l[open + 2..l.len() - 1].bytes().all(|b| b.is_ascii_digit())
    {
        l = &l[..open];
    }
    let album = l
        .split_once(" – ")
        .or_else(|| l.split_once(" - "))
        .map_or(l, |(_, a)| a);
    let (a, t) = (sources::fold(album), sources::fold(title));
    !t.is_empty() && a == t
}

/// The order sources are preferred in when all else is equal.
fn source_rank(source: &str) -> u8 {
    match source {
        sources::CAA => 0,
        _ => 1,
    }
}

/// Best first: matches by MusicBrainz id, then exact titles, then the biggest, then the
/// preferred source.
fn sort(cands: &mut [Candidate]) {
    cands.sort_by_key(|c| {
        (
            std::cmp::Reverse(c.by_id),
            std::cmp::Reverse(c.exact),
            std::cmp::Reverse(c.source_width.min(c.source_height)),
            source_rank(&c.source),
        )
    });
}

fn count(albums: &[CoverAlbum]) -> CoverCounts {
    let n = |s| u32::try_from(albums.iter().filter(|a| a.state == s).count()).unwrap_or(u32::MAX);
    CoverCounts {
        missing: n(CoverState::Missing),
        low_res: n(CoverState::LowRes),
        wanted: n(CoverState::Wanted),
        no_cover: n(CoverState::NoCover),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_are_checked() {
        assert!(valid_album_id("a1b2c3d4e5f60708"));
        assert!(valid_album_id("mbid:0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"));
        assert!(!valid_album_id(""));
        assert!(!valid_album_id("../etc"));
        assert!(!valid_album_id("a/b"));
        assert!(!valid_album_id(&"a".repeat(129)));
        assert!(valid_candidate_id("0123456789abcdef"));
        assert!(!valid_candidate_id("0123456789ABCDEF"));
        assert!(!valid_candidate_id("../../../../etc/"));
    }

    #[test]
    fn labels_name_the_exact_album_or_not() {
        assert!(label_names("Daft Punk – Discovery (2001)", "Discovery"));
        assert!(label_names("Artist - Album (1999)", "album"));
        assert!(label_names("Homogenic", "Homogenic"));
        assert!(!label_names("Björk – Homogenic (Live) (1997)", "Homogenic"));
        assert!(!label_names(
            "Daft Punk – Discovery Remixed (2012)",
            "Discovery"
        ));
        assert!(!label_names("", "Discovery"));
    }

    /// A library that only answers from a list.
    struct Listed(Vec<AlbumInfo>);

    impl AlbumSource for Listed {
        fn album(&self, id: &str) -> Option<AlbumInfo> {
            self.0.iter().find(|a| a.id == id).cloned()
        }
        fn albums_missing_covers(&self) -> Vec<AlbumInfo> {
            self.0
                .iter()
                .filter(|a| a.cover.needs_cover())
                .cloned()
                .collect()
        }
        fn cover_changed(&self, _: &str) {}
    }

    fn listed(id: &str, cover: CoverFlag) -> AlbumInfo {
        AlbumInfo {
            id: id.into(),
            artist: "Artist".into(),
            title: format!("Album {id}"),
            dir: PathBuf::from(id),
            mb_release_id: None,
            mb_release_group_id: None,
            cover,
        }
    }

    #[tokio::test]
    async fn the_weekly_recheck_drops_albums_that_got_a_cover_and_reaches_the_others() {
        // More Wanted albums that got a cover some other way than one batch holds, one that
        // left the library, and one still missing: all due.
        let mut albums: Vec<AlbumInfo> = (0..RECHECK_BATCH + 10)
            .map(|i| listed(&format!("c{i}"), CoverFlag::Present { px: 600 }))
            .collect();
        albums.push(listed("missing", CoverFlag::Missing));
        let ids: Vec<String> = albums.iter().map(|a| a.id.clone()).collect();
        let covers = Covers::new(CoversConfig {
            music_root: std::env::temp_dir(),
            state_dir: None,
            library: Arc::new(Listed(albums)),
            http: Fetcher::new(None),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: false,
            secrets: None,
            activity: None,
        });
        for id in ids.iter().map(String::as_str).chain(["gone"]) {
            covers.marks.set_wanted(id, 0);
        }
        covers.recheck_wanted().await;
        let marks = covers.marks.get();
        let left: Vec<&String> = marks.wanted.keys().collect();
        assert_eq!(left, ["missing"]);
        assert!(marks.wanted["missing"].checked_ms > 0, "it was searched");
    }

    #[test]
    fn the_overview_gives_the_names_searched_for_when_they_differ() {
        let mut folder = listed("f", CoverFlag::Missing);
        folder.artist = "Unknown artist".into();
        folder.title = "Nicolas Jaar - Space Is Only Noise (2011) [FLAC]".into();
        let covers = Covers::new(CoversConfig {
            music_root: std::env::temp_dir(),
            state_dir: None,
            library: Arc::new(Listed(vec![listed("a", CoverFlag::Missing), folder])),
            http: Fetcher::new(None),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: false,
            secrets: None,
            activity: None,
        });
        let albums = covers.overview().albums;
        let search = |id: &str| albums.iter().find(|a| a.id == id).unwrap().search.clone();
        assert_eq!(search("a"), None);
        assert_eq!(
            search("f"),
            Some(("Nicolas Jaar".to_owned(), "Space Is Only Noise".to_owned()))
        );
    }

    fn cand(id: &str, source: &str) -> Candidate {
        Candidate {
            id: id.into(),
            source: source.into(),
            width: 1200,
            height: 1200,
            source_width: 1200,
            source_height: 1200,
            by_id: false,
            exact: false,
            label: String::new(),
        }
    }

    #[test]
    fn candidates_of_dropped_sources_are_forgotten() {
        let album = |id: &str| CoverAlbum {
            id: id.into(),
            artist: "!!!".into(),
            title: "For A Dream".into(),
            state: CoverState::Missing,
            px: None,
            has_mbid: false,
            search: None,
        };
        let s = |c: Candidate, others: Vec<Candidate>| Suggestion {
            album: album("a"),
            candidate: c,
            others,
        };
        assert_eq!(
            without_dropped_sources(s(cand("1", "iTunes"), vec![]), &[]),
            None
        );
        let kept = without_dropped_sources(
            s(
                cand("1", "Deezer"),
                vec![cand("2", "iTunes"), cand("3", sources::CAA)],
            ),
            &[],
        )
        .expect("one candidate left");
        assert_eq!((kept.candidate.id.as_str(), kept.others.len()), ("3", 0));
        let same = s(cand("1", sources::CAA), vec![cand("2", sources::FANART)]);
        assert_eq!(without_dropped_sources(same.clone(), &[]), Some(same));
        let mine: custom::CustomSource = serde_json::from_value(serde_json::json!({
            "name": "iTunes", "search": "https://images.example.com/?q={album}", "image": "/u"
        }))
        .unwrap();
        let theirs = s(cand("1", "iTunes"), vec![]);
        assert_eq!(
            without_dropped_sources(theirs.clone(), &[mine]),
            Some(theirs)
        );
    }

    #[tokio::test]
    async fn suggestions_for_albums_that_have_a_cover_now_are_stale() {
        let covers = Covers::new(CoversConfig {
            music_root: std::env::temp_dir(),
            state_dir: None,
            library: Arc::new(Listed(vec![
                listed("has", CoverFlag::Present { px: 1200 }),
                listed("small", CoverFlag::Present { px: 200 }),
                listed("missing", CoverFlag::Missing),
            ])),
            http: Fetcher::new(None),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: false,
            secrets: None,
            activity: None,
        });
        let marks = covers.marks.get();
        let suggestions: Vec<Suggestion> = ["has", "small", "missing"]
            .iter()
            .map(|id| Suggestion {
                album: covers.album(id).expect("listed"),
                candidate: cand("0123456789abcdef", sources::CAA),
                others: Vec::new(),
            })
            .chain(std::iter::once(Suggestion {
                album: CoverAlbum {
                    id: "gone".into(),
                    ..covers.view(&listed("gone", CoverFlag::Missing), &marks)
                },
                candidate: cand("0123456789abcdef", sources::CAA),
                others: Vec::new(),
            }))
            .collect();
        covers.publish(|st| st.bulk.suggestions = suggestions);
        let mut stale = covers.stale_suggestions().await;
        stale.sort();
        assert_eq!(stale, ["gone", "has"]);
    }

    #[tokio::test]
    async fn a_bulk_search_takes_the_albums_asked_for_and_resumes_after_a_restart() {
        let dir = std::env::temp_dir().join(format!("tonearm-job-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cfg = || CoversConfig {
            music_root: std::env::temp_dir(),
            state_dir: Some(dir.clone()),
            library: Arc::new(Listed(vec![
                listed("a", CoverFlag::Missing),
                listed("b", CoverFlag::Missing),
                listed("c", CoverFlag::Present { px: 300 }),
                listed("d", CoverFlag::Present { px: 1200 }),
            ])),
            http: Fetcher::new(None),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: false,
            secrets: None,
            activity: None,
        };
        let c = Covers::new(cfg());
        let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert_eq!(
            c.job_albums(false, &[], &ids(&["c", "a", "d", "zz", "a"])),
            ["c", "a"]
        );
        assert_eq!(c.job_albums(false, &[CoverState::LowRes], &[]), ["c"]);
        assert_eq!(c.job_albums(false, &[], &[]), ["a", "b"]);
        assert_eq!(c.job_albums(true, &[], &[]), ["a", "b", "c"]);
        drop(c);

        // Stopped by a restart after "a": "b" and "c" are left.
        std::fs::write(
            dir.join(JOB_FILE),
            r#"{"queue":["b","c"],"total":3,"done":1,"found":0,"not_found":1,"nothing":["a"]}"#,
        )
        .unwrap();
        let again = Covers::start(cfg());
        let mut rx = again.subscribe_status();
        let job = tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let b = rx.borrow_and_update().bulk.clone();
                if !b.running && b.done == 3 {
                    return b;
                }
                rx.changed().await.unwrap();
            }
        })
        .await
        .expect("the job was resumed and finished");
        assert_eq!((job.total, job.not_found), (3, 3));
        assert_eq!(job.nothing, ["a", "b", "c"]);
        assert!(load_job(Some(&dir)).queue.is_empty());
        assert_eq!(load_job(Some(&dir)).nothing, ["a", "b", "c"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn suggestions_and_their_pictures_survive_a_restart() {
        let dir = std::env::temp_dir().join(format!("tonearm-sugg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = || CoversConfig {
            music_root: std::env::temp_dir(),
            state_dir: Some(dir.clone()),
            library: Arc::new(Listed(vec![listed("a", CoverFlag::Missing)])),
            http: Fetcher::new(None),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: false,
            secrets: None,
            activity: None,
        };
        let png = crate::library::art::test_png(600, [10, 20, 30]);
        let c = Covers::new(cfg());
        let kept = |id: &str| {
            let (c, png) = (c.clone(), png.clone());
            let id = id.to_owned();
            async move {
                c.keep("a", id, sources::FANART, false, "", png, None, None)
                    .await
            }
        };
        let best = kept("0123456789abcdef").await.expect("kept");
        let other = kept("fedcba9876543210").await.expect("kept");
        c.forget_others("a", Some(&best), &[]).await;
        assert!(c.candidates.has(&best.id) && !c.candidates.has(&other.id));
        let album = c.album("a").expect("album");
        save_suggestions(
            &dir.join(SUGGESTIONS_FILE),
            &c.to_save(&[Suggestion {
                album,
                candidate: best.clone(),
                others: Vec::new(),
            }]),
        )
        .await;
        drop(c);

        let again = Covers::new(cfg());
        let restored = again.subscribe_status().borrow().bulk.suggestions.clone();
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].candidate.id, best.id);
        assert!(
            again.thumb(&best.id).await.is_some(),
            "its picture is still there"
        );
        assert!(
            !dir.join(CANDIDATE_DIR)
                .join(format!("{}.jpg", other.id))
                .exists()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_same_artwork_from_two_sources_is_one_choice() {
        let c = Covers::new(CoversConfig {
            music_root: std::env::temp_dir(),
            state_dir: None,
            library: Arc::new(Listed(vec![listed("a", CoverFlag::Missing)])),
            http: Fetcher::new(None),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: false,
            secrets: None,
            activity: None,
        });
        let checks = {
            let img = ::image::RgbImage::from_fn(800, 800, |x, y| {
                let v = if (x / 100 + y / 100) % 2 == 0 {
                    230
                } else {
                    20
                };
                ::image::Rgb([v, v, v])
            });
            let mut out = std::io::Cursor::new(Vec::new());
            ::image::DynamicImage::ImageRgb8(img)
                .write_to(&mut out, ::image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let keep = |id: &str, source: &'static str, bytes: Vec<u8>| {
            let (c, id) = (c.clone(), id.to_owned());
            async move {
                let mut cand = c
                    .keep(
                        "a",
                        id,
                        source,
                        false,
                        "",
                        bytes,
                        None,
                        Some("https://example.org/x.jpg"),
                    )
                    .await
                    .expect("kept");
                cand.exact = true;
                cand
            }
        };
        let art = |side: u32| {
            // One artwork at any size: a soft diagonal, darker towards the bottom right.
            let img = ::image::RgbImage::from_fn(side, side, |x, y| {
                let (fx, fy) = (x as f32 / side as f32, y as f32 / side as f32);
                let v = (255.0 * (1.0 - (fx * fx + fy) / 2.0)) as u8;
                ::image::Rgb([v, v / 2, 255 - v])
            });
            let mut out = std::io::Cursor::new(Vec::new());
            ::image::DynamicImage::ImageRgb8(img)
                .write_to(&mut out, ::image::ImageFormat::Png)
                .unwrap();
            out.into_inner()
        };
        let caa = keep("0000000000000001", sources::CAA, art(1200)).await;
        let fanart = keep("0000000000000002", sources::FANART, art(1000)).await;
        let other = keep("0000000000000003", sources::DISCOGS, checks).await;
        let small = keep("0000000000000004", sources::DISCOGS, art(300)).await;
        let (best, others) = c
            .pick(vec![caa.clone(), fanart, other.clone(), small], 0)
            .expect("a suggestion");
        assert_eq!(best.id, caa.id);
        assert_eq!(
            others.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
            [other.id.as_str()],
            "fanart.tv's copy of the same artwork is not a choice; a picture under 500 px is not suitable"
        );
        c.forget_others("a", Some(&best), &others).await;
        assert!(c.thumb(&other.id).await.is_some());
        assert_eq!(
            c.candidates.url(&other.id).as_deref(),
            Some("https://example.org/x.jpg")
        );
        let store = c.candidates.clone();
        let id = other.id.clone();
        assert!(
            tokio::task::spawn_blocking(move || store.bytes(&id, false))
                .await
                .unwrap()
                .is_none()
        );
        assert!(!c.candidates.has("0000000000000002"));
    }

    #[test]
    fn candidates_sort_by_id_match_then_size() {
        let c = |id: &str, by_id, px| Candidate {
            id: id.into(),
            source: String::new(),
            width: px,
            height: px,
            source_width: px,
            source_height: px,
            by_id,
            exact: false,
            label: String::new(),
        };
        let mut v = vec![c("a", false, 600), c("b", true, 500), c("c", false, 1200)];
        sort(&mut v);
        let ids: Vec<&str> = v.iter().map(|c| c.id.as_str()).collect();
        assert_eq!(ids, ["b", "c", "a"]);
    }
}
