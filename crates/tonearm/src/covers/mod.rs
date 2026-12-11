//! The cover finder: find, review and save album covers (docs/ARCHITECTURE.md, "Cover
//! finder"). Candidates are kept already re-encoded, so saving one writes bytes Tonearm made.

pub mod album;
mod bulk;
mod candidates;
pub mod custom;
pub mod image;
mod saved;
mod search;
pub mod sources;
pub mod store;
pub mod write;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tokio::sync::{Semaphore, broadcast, watch};
use tonearm_proto::covers::{
    BulkJob, CoverAlbum, CoverCounts, CoverOverview, CoverSearch, CoverState, CoverStatus,
    KeysRequest, KeysStatus, LOW_RES_PX, Mark, SaveResult, Suggestion,
};
use tonearm_proto::{Severity, Source};

pub use album::{
    AlbumInfo, AlbumSource, CoverFlag, FolderScan, Library, LibrarySource, ScanSource,
};
use bulk::load_job;
use candidates::Candidates;
use saved::{load_suggestions, save_suggestions, without_dropped_sources};
use sources::{Keys, SourceUrls, Sources};

use crate::engine::activity::NewEntry;
use crate::net::Fetcher;
use crate::secrets::{Secret, Secrets};

/// Searches running at once (each is paced per host anyway).
const MAX_RUNNING_SEARCHES: usize = 4;
/// A pasted address gets this long, so the answer fits in the request time limit.
pub(super) const URL_TIMEOUT: Duration = Duration::from_secs(12);
/// How often the counts are compared with the library once it is read (new albums, rescans).
const COUNTS_EVERY: Duration = Duration::from_secs(60);
/// How often the re-check looks for due albums, and how many it takes each time.
const RECHECK_EVERY: Duration = Duration::from_secs(6 * 3600);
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
/// The running bulk search: what is left and what it found, so a restart resumes it.
pub const JOB_FILE: &str = "cover-search-job.json";
pub const BACKUP_DIR: &str = "cover-backups";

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

/// Whether the album's name is contact or promo text, which no source would know.
fn junk_name(a: &AlbumInfo) -> bool {
    crate::library::names::without_contact(&a.title).is_some()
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
            contact: junk_name(a),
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
mod tests;
