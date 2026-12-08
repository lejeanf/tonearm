//! The music library (M2): an index of MPD's database kept in server memory.
//!
//! - **Source of truth:** MPD's database. The index is read from it on a connection of its
//!   own ([`scan`]), so the player's connections are never held up, and grouped into artists,
//!   albums and tracks ([`model`]).
//! - **Fast start:** the index is saved to `<state>/library.json.gz` ([`snapshot`]) and loaded
//!   at start. Once MPD answers, its `db_update` decides whether the snapshot is still
//!   current; when it is not, the index is rebuilt.
//! - **Changes:** MPD's `database` idle event rebuilds the index; its `update` event and
//!   `status` tell whether a scan runs. [`Handle::rescan`] asks MPD to rescan (`update`): MPD
//!   cannot see changes made on a network share by other machines, so this is how new files
//!   get in.
//! - **Browser copy:** artists and albums (no tracks) as gzipped JSON keyed by its hash
//!   ([`BrowserCopy`]); [`Handle::subscribe`] tells every WebSocket client the current hash.
//! - **Covers:** after each build a background pass looks for every album's picture and makes
//!   thumbnails ([`art`]); the missing and low-resolution flags it finds are in the index
//!   ([`Handle::cover`], [`CoverInfo`]) for the cover finder, which calls
//!   [`Handle::recheck_cover`] after it wrote a `cover.jpg`.

pub mod art;
pub mod model;
pub mod photos;
pub mod play;
pub mod scan;
pub mod snapshot;

use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use flate2::Compression;
use flate2::write::GzEncoder;
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tonearm_proto::library::{
    ArtistImage, ArtistPicture, ArtistPictures, CoverCounts, CoverFlag, LibraryStatus, PhotoChoice,
    PictureState,
};

pub use self::art::CoverInfo;
pub use self::model::Index;
pub use self::photos::{PhotoInfo, PhotosConfig};
use crate::mpd::protocol::Subsystem;
use crate::mpd::{Client, IdleEvent, MpdError, spawn_idle};

/// Cover results are applied (and the browser copy remade) at most this often.
const COVER_PUBLISH_EVERY: Duration = Duration::from_secs(3);
/// Reads that met a database change halfway are retried this many times.
const READ_ATTEMPTS: usize = 3;
/// Artist photos found by a running pass are applied (and the browser copy remade) this often,
/// so the index is not fetched again by every device for each single photo.
const PHOTO_PUBLISH_EVERY: Duration = Duration::from_secs(60);

/// What the library needs to start.
pub struct LibraryConfig {
    pub client: Client,
    /// Where the snapshot and the thumbnails live; `None` keeps everything in memory and
    /// skips covers (tests).
    pub state_dir: Option<PathBuf>,
    /// The music folder as the server sees it (for folder images); `None` or a folder that
    /// does not exist leaves covers to MPD.
    pub music_root: Option<PathBuf>,
    /// Artist photos from the internet; `None` leaves artists with their album covers.
    pub photos: Option<PhotosConfig>,
}

/// The browser copy of the index: gzipped JSON and its hash.
#[derive(Debug, Default)]
pub struct BrowserCopy {
    pub hash: String,
    pub gzip: Vec<u8>,
    /// Size of the JSON before compression.
    pub json_len: usize,
}

/// The thumbnail versions an artist's record holds: its photo and its namesakes' choices.
fn photo_versions(info: &PhotoInfo) -> impl Iterator<Item = &str> {
    std::iter::once(info.v.as_str()).chain(info.choices.iter().map(|c| c.v.as_str()))
}

/// The index, the covers and the browser copy, always replaced together.
#[derive(Clone, Default)]
struct Published {
    /// What is served: the library without the hidden tracks.
    index: Arc<Index>,
    /// Everything MPD has (the duplicate finder reads this).
    raw: Arc<Index>,
    covers: Arc<HashMap<u32, CoverInfo>>,
    photos: Arc<HashMap<u32, PhotoInfo>>,
    browser: Arc<BrowserCopy>,
}

struct Shared {
    published: RwLock<Published>,
    status: watch::Sender<LibraryStatus>,
    store: Option<art::Store>,
    /// Photos are configured and switched on: they are in the browser copy and served.
    photos_on: AtomicBool,
    /// Where Lidarr's artist pictures plug in (once Lidarr is started).
    lidarr_images: Option<Arc<std::sync::OnceLock<Arc<dyn photos::ArtistImages>>>>,
}

enum Req {
    Rescan(oneshot::Sender<Result<(), String>>),
    Recheck(u32),
    ArtistImage(u32, ArtistImage, oneshot::Sender<Result<(), String>>),
    Hidden(Arc<HashSet<String>>),
}

/// A cheap handle to the library, shared by the web server and the WebSocket sessions.
#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
    tx: mpsc::Sender<Req>,
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("library::Handle").finish_non_exhaustive()
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

/// Writes `data` next to `path` and renames it into place (mode 0640). Each call has its own
/// temporary file: a cover pass that was restarted can still be writing the same thumbnail.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> std::io::Result<()> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".{}-{n}.tmp", std::process::id()));
    let tmp = PathBuf::from(tmp);
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o640);
    }
    let mut file = opts.open(&tmp)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Serialise the browser copy, hash it and gzip it.
fn make_browser_copy(
    index: &Index,
    covers: &HashMap<u32, CoverInfo>,
    photos: Option<&HashMap<u32, PhotoInfo>>,
) -> BrowserCopy {
    let mut copy = index.browser_copy(
        |id| match covers.get(&id) {
            Some(c) => (c.flag, c.v.clone()),
            None => (CoverFlag::Unchecked, String::new()),
        },
        |id| match photos.and_then(|p| p.get(&id)) {
            Some(p) if !p.album => p.v.clone(),
            _ => String::new(),
        },
    );
    let body = serde_json::to_vec(&(&copy.artists, &copy.albums)).unwrap_or_default();
    let digest = Sha256::digest(&body);
    let hash: String = digest.iter().take(8).map(|b| format!("{b:02x}")).collect();
    copy.hash = hash.clone();
    let json = serde_json::to_vec(&copy).unwrap_or_default();
    let mut gz = GzEncoder::new(Vec::new(), Compression::default());
    let gzip: Vec<u8> = gz
        .write_all(&json)
        .and_then(|()| gz.finish())
        .unwrap_or_default();
    BrowserCopy {
        hash,
        gzip,
        json_len: json.len(),
    }
}

fn cover_counts(index: &Index, covers: &HashMap<u32, CoverInfo>) -> CoverCounts {
    let mut c = CoverCounts::default();
    for al in &index.albums {
        match covers.get(&al.id).map(|i| i.flag) {
            Some(CoverFlag::Missing) => c.missing += 1,
            Some(CoverFlag::LowRes) => c.low_res += 1,
            Some(CoverFlag::Ok) => {}
            Some(CoverFlag::Unchecked) | None => c.unchecked += 1,
        }
    }
    c
}

/// Start the library: load the snapshot, then follow MPD.
pub fn spawn(cfg: LibraryConfig) -> Handle {
    let (status, _) = watch::channel(LibraryStatus::default());
    let store = cfg.state_dir.as_deref().map(art::Store::new);
    let photos_on = cfg
        .photos
        .as_ref()
        .is_some_and(|p| p.enabled() && store.is_some());
    let shared = Arc::new(Shared {
        published: RwLock::new(Published::default()),
        status,
        store,
        photos_on: AtomicBool::new(photos_on),
        lidarr_images: cfg.photos.as_ref().map(|p| p.lidarr.clone()),
    });
    let (tx, rx) = mpsc::channel(16);
    let actor = Actor {
        settings_rx: cfg.photos.as_ref().map(|p| p.settings.subscribe()),
        photos: cfg.photos,
        photo_job: None,
        photo_pending: HashMap::new(),
        photo_priority: None,
        shared: shared.clone(),
        client: cfg.client,
        state_dir: cfg.state_dir,
        music_root: cfg.music_root.filter(|p| p.is_dir()),
        hidden: Arc::default(),
        mpd_updating: false,
        building: None,
        dirty: false,
        covering: None,
        recheck_missing: false,
        error: None,
        db_update_seen: None,
    };
    tokio::spawn(actor.run(rx));
    Handle { shared, tx }
}

impl Handle {
    fn published(&self) -> Published {
        self.shared
            .published
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// The current index (empty until the first build or snapshot).
    pub fn index(&self) -> Arc<Index> {
        self.published().index
    }

    /// The whole library, hidden tracks included.
    pub fn raw_index(&self) -> Arc<Index> {
        self.published().raw
    }

    /// Keeps these paths out of what is served (browsing, search, play). The index is
    /// filtered again at once; nothing is read from MPD.
    pub fn set_hidden(&self, hidden: Arc<HashSet<String>>) {
        let _ = self.tx.try_send(Req::Hidden(hidden));
    }

    /// Every album's cover state found so far (albums not looked at yet are absent).
    pub fn covers(&self) -> Arc<HashMap<u32, CoverInfo>> {
        self.published().covers
    }

    /// One album's cover state.
    pub fn cover(&self, album: u32) -> Option<CoverInfo> {
        self.published().covers.get(&album).cloned()
    }

    pub fn browser_copy(&self) -> Arc<BrowserCopy> {
        self.published().browser
    }

    /// The current status, and every change after it.
    pub fn subscribe(&self) -> watch::Receiver<LibraryStatus> {
        self.shared.status.subscribe()
    }

    pub fn status(&self) -> LibraryStatus {
        self.shared.status.borrow().clone()
    }

    /// A thumbnail: the album's current picture version `v` at one of [`art::SIZES`].
    pub fn thumb(&self, album: u32, size: u32, v: &str) -> Option<Vec<u8>> {
        let store = self.shared.store.as_ref()?;
        let info = self.cover(album)?;
        if info.v != v {
            return None;
        }
        store.read(v, size)
    }

    /// An artist's photo thumbnail: the current photo version `v` at one of [`art::SIZES`].
    /// Nothing while artist photos are switched off.
    pub fn artist_thumb(&self, artist: u32, size: u32, v: &str) -> Option<Vec<u8>> {
        if !self.shared.photos_on.load(Ordering::Relaxed) {
            return None;
        }
        let store = self.shared.store.as_ref()?;
        let p = self.published();
        let info = p.photos.get(&artist)?;
        let current = !info.album && info.v == v;
        if !current && !info.choices.iter().any(|c| c.v == v) {
            return None;
        }
        store.read(v, size)
    }

    /// The artists without a photo: those with namesakes to choose from first, then those
    /// showing an album cover.
    pub fn artist_pictures(&self) -> ArtistPictures {
        let p = self.published();
        let mut out = ArtistPictures {
            on: self.shared.photos_on.load(Ordering::Relaxed),
            ..ArtistPictures::default()
        };
        for a in &p.index.artists {
            if !photos::lookup_worthy(&a.name) {
                continue;
            }
            let Some(info) = p.photos.get(&a.id) else {
                out.pending += 1;
                continue;
            };
            let state = if info.album {
                PictureState::Album
            } else if !info.v.is_empty() {
                out.with_photo += 1;
                continue;
            } else if info.choices.is_empty() {
                PictureState::NotFound
            } else {
                PictureState::Choose
            };
            out.artists.push(ArtistPicture {
                id: a.id,
                name: a.name.clone(),
                state,
                choices: info
                    .choices
                    .iter()
                    .map(|c| PhotoChoice {
                        v: c.v.clone(),
                        source: c.source.clone(),
                        label: c.label.clone(),
                    })
                    .collect(),
            });
        }
        out.artists
            .sort_by_key(|a| (a.state != PictureState::Choose, a.state));
        out
    }

    /// Use an album cover for an artist from now on, or look for a photo again.
    pub async fn artist_image(&self, id: u32, image: ArtistImage) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Req::ArtistImage(id, image, tx))
            .await
            .map_err(|_| "The library is not running".to_owned())?;
        rx.await
            .map_err(|_| "The library is not running".to_owned())?
    }

    /// Ask MPD to rescan the music folder; the index follows when MPD reports a change.
    /// Albums without a cover (or with a small one) are looked at again afterwards.
    pub async fn rescan(&self) -> Result<(), String> {
        let (tx, rx) = oneshot::channel();
        self.tx
            .send(Req::Rescan(tx))
            .await
            .map_err(|_| "The library is not running".to_owned())?;
        rx.await
            .map_err(|_| "The library is not running".to_owned())?
    }

    /// Lidarr's artist pictures, for the photo passes from now on.
    pub fn use_artist_images(&self, images: Arc<dyn photos::ArtistImages>) {
        if let Some(slot) = &self.shared.lidarr_images {
            let _ = slot.set(images);
        }
    }

    /// Look at one album's cover again (after a `cover.jpg` was written for it).
    pub fn recheck_cover(&self, album: u32) {
        let _ = self.tx.try_send(Req::Recheck(album));
    }
}

/// What a cover pass reports.
enum CoverMsg {
    Found(u32, CoverInfo),
    Done,
}

struct Actor {
    shared: Arc<Shared>,
    client: Client,
    state_dir: Option<PathBuf>,
    music_root: Option<PathBuf>,
    /// Paths left out of the served index (flagged duplicates).
    hidden: Arc<HashSet<String>>,
    /// MPD says it is scanning (`updating_db`).
    mpd_updating: bool,
    building: Option<JoinHandle<Result<Index, String>>>,
    /// Another build is wanted after the running one.
    dirty: bool,
    covering: Option<(JoinHandle<()>, mpsc::Receiver<CoverMsg>)>,
    /// After the next scan, look again at albums without a good cover.
    recheck_missing: bool,
    error: Option<String>,
    /// The `db_update` of the last successful read (or of the snapshot).
    db_update_seen: Option<u64>,
    photos: Option<PhotosConfig>,
    settings_rx: Option<watch::Receiver<crate::settings::Values>>,
    photo_job: Option<(JoinHandle<()>, mpsc::Receiver<photos::PhotoMsg>)>,
    /// Found by the running pass, not yet in the browser copy.
    photo_pending: HashMap<u32, PhotoInfo>,
    /// An artist the user asked for: its result is applied at once.
    photo_priority: Option<u32>,
}

async fn next_photo(
    j: &mut Option<(JoinHandle<()>, mpsc::Receiver<photos::PhotoMsg>)>,
) -> photos::PhotoMsg {
    match j {
        Some((_, rx)) => rx.recv().await.unwrap_or(photos::PhotoMsg::Done),
        None => std::future::pending().await,
    }
}

async fn settings_changed(rx: &mut Option<watch::Receiver<crate::settings::Values>>) {
    if let Some(r) = rx
        && r.changed().await.is_ok()
    {
        return;
    }
    std::future::pending::<()>().await;
}

async fn next_build(b: &mut Option<JoinHandle<Result<Index, String>>>) -> Result<Index, String> {
    match b {
        Some(h) => match h.await {
            Ok(r) => r,
            Err(e) => Err(format!("the build stopped: {e}")),
        },
        None => std::future::pending().await,
    }
}

async fn next_cover(c: &mut Option<(JoinHandle<()>, mpsc::Receiver<CoverMsg>)>) -> CoverMsg {
    match c {
        Some((_, rx)) => rx.recv().await.unwrap_or(CoverMsg::Done),
        None => std::future::pending().await,
    }
}

/// Read MPD's songs and build the index (runs on its own task and connection).
async fn build(client: Client) -> Result<Index, String> {
    let started = Instant::now();
    let mut last_err = String::new();
    for _ in 0..READ_ATTEMPTS {
        let mut conn = client.connect().await.map_err(|e| e.to_string())?;
        match scan::read_all(&mut conn).await {
            Ok((songs, stats)) => {
                let n = songs.len();
                let mut index = tokio::task::spawn_blocking(move || {
                    Index::build(songs, stats.db_update, now_ms())
                })
                .await
                .map_err(|e| e.to_string())?;
                index.build_ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
                tracing::info!(
                    songs = n,
                    albums = index.albums.len(),
                    artists = index.artists.len(),
                    ms = index.build_ms,
                    "library index built"
                );
                return Ok(index);
            }
            Err(MpdError::Proto(e)) => last_err = e.to_string(),
            Err(e) => return Err(e.to_string()),
        }
    }
    Err(last_err)
}

impl Actor {
    async fn run(mut self, mut rx: mpsc::Receiver<Req>) {
        if let Some(store) = self.shared.store.clone() {
            let photos = tokio::task::spawn_blocking(move || {
                let mut photos = photos::load(&store);
                let gone = photos::forget_dropped(&mut photos);
                if !gone.is_empty() {
                    let covers = store.load_index();
                    let kept: HashSet<&str> = photos
                        .values()
                        .flat_map(photo_versions)
                        .chain(covers.values().map(|c| c.v.as_str()))
                        .collect();
                    for v in gone
                        .iter()
                        .filter(|v| !v.is_empty() && !kept.contains(v.as_str()))
                    {
                        store.remove(v);
                    }
                    if let Err(e) = photos::save(&store, &photos) {
                        tracing::warn!(error = %e, "artist photos");
                    }
                    tracing::info!(
                        removed = gone.len(),
                        "artist photos from a dropped source removed"
                    );
                }
                photos
            })
            .await
            .unwrap_or_default();
            self.shared
                .published
                .write()
                .unwrap_or_else(|p| p.into_inner())
                .photos = Arc::new(photos);
        }
        if let Some(dir) = self.state_dir.clone() {
            match tokio::task::spawn_blocking(move || snapshot::load(&dir)).await {
                Ok(Ok(index)) => {
                    tracing::info!(albums = index.albums.len(), "library snapshot loaded");
                    self.db_update_seen = Some(index.db_update);
                    let covers = self
                        .shared
                        .store
                        .as_ref()
                        .map(art::Store::load_index)
                        .unwrap_or_default();
                    self.publish(Arc::new(index), Arc::new(covers));
                }
                Ok(Err(why)) => tracing::info!(%why, "no library snapshot"),
                Err(_) => {}
            }
        }
        let mut idle = spawn_idle(self.client.clone());
        let mut cover_tick = tokio::time::interval(COVER_PUBLISH_EVERY);
        let mut photo_tick = tokio::time::interval(PHOTO_PUBLISH_EVERY);
        let mut pending: HashMap<u32, CoverInfo> = HashMap::new();
        loop {
            tokio::select! {
                ev = idle.recv() => match ev {
                    Some(e) => self.on_idle(e).await,
                    None => break,
                },
                req = rx.recv() => match req {
                    Some(r) => self.on_request(r, &mut pending).await,
                    None => break,
                },
                built = next_build(&mut self.building) => {
                    self.building = None;
                    self.on_built(built, &mut pending);
                }
                msg = next_cover(&mut self.covering) => match msg {
                    CoverMsg::Found(id, info) => {
                        pending.insert(id, info);
                    }
                    CoverMsg::Done => {
                        self.covering = None;
                        self.apply_covers(&mut pending, true);
                    }
                },
                _ = cover_tick.tick() => {
                    if !pending.is_empty() {
                        self.apply_covers(&mut pending, false);
                    }
                }
                msg = next_photo(&mut self.photo_job) => match msg {
                    photos::PhotoMsg::Found(id, info) => {
                        self.photo_pending.insert(id, info);
                        if self.photo_priority == Some(id) {
                            self.photo_priority = None;
                            self.apply_photos();
                        }
                    }
                    photos::PhotoMsg::Done => {
                        self.photo_job = None;
                        self.apply_photos();
                    }
                },
                _ = photo_tick.tick() => self.apply_photos(),
                () = settings_changed(&mut self.settings_rx) => self.on_photo_setting(),
            }
        }
    }

    fn published(&self) -> Published {
        self.shared
            .published
            .read()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Replace what is served and tell the clients.
    fn publish(&self, raw: Arc<Index>, covers: Arc<HashMap<u32, CoverInfo>>) {
        self.publish_all(raw, covers, self.published().photos);
    }

    fn publish_all(
        &self,
        raw: Arc<Index>,
        covers: Arc<HashMap<u32, CoverInfo>>,
        photos: Arc<HashMap<u32, PhotoInfo>>,
    ) {
        let index = if self.hidden.is_empty() {
            raw.clone()
        } else {
            Arc::new(raw.without(&self.hidden))
        };
        let on = self.shared.photos_on.load(Ordering::Relaxed);
        let browser = Arc::new(make_browser_copy(&index, &covers, on.then_some(&*photos)));
        *self
            .shared
            .published
            .write()
            .unwrap_or_else(|p| p.into_inner()) = Published {
            index,
            raw,
            covers,
            photos,
            browser,
        };
        self.send_status();
    }

    fn send_status(&self) {
        let p = self.published();
        let has = p.index.built_ms > 0;
        let status = LibraryStatus {
            hash: if has {
                p.browser.hash.clone()
            } else {
                String::new()
            },
            artists: u32::try_from(p.index.artists.len()).unwrap_or(u32::MAX),
            albums: u32::try_from(p.index.albums.len()).unwrap_or(u32::MAX),
            tracks: u32::try_from(p.index.track_count()).unwrap_or(u32::MAX),
            scanning: self.mpd_updating || self.building.is_some(),
            built_ms: p.index.built_ms,
            build_ms: p.index.build_ms,
            covers: cover_counts(&p.index, &p.covers),
            error: self.error.clone(),
        };
        self.shared.status.send_if_modified(|s| {
            if *s == status {
                false
            } else {
                *s = status;
                true
            }
        });
    }

    fn start_build(&mut self) {
        if self.building.is_some() {
            self.dirty = true;
            return;
        }
        self.dirty = false;
        self.building = Some(tokio::spawn(build(self.client.clone())));
        self.send_status();
    }

    fn on_built(&mut self, built: Result<Index, String>, pending: &mut HashMap<u32, CoverInfo>) {
        match built {
            Ok(index) => {
                self.error = None;
                self.db_update_seen = Some(index.db_update);
                // Keep the covers of albums that are still there.
                let old = self.published().covers;
                let covers: HashMap<u32, CoverInfo> = index
                    .albums
                    .iter()
                    .filter_map(|a| old.get(&a.id).map(|c| (a.id, c.clone())))
                    .collect();
                pending.clear();
                let index = Arc::new(index);
                let photos: HashMap<u32, PhotoInfo> = self
                    .published()
                    .photos
                    .iter()
                    .filter(|(id, _)| index.artist(**id).is_some())
                    .map(|(id, p)| (*id, p.clone()))
                    .collect();
                self.photo_pending
                    .retain(|id, _| index.artist(*id).is_some());
                self.publish_all(index.clone(), Arc::new(covers), Arc::new(photos));
                if let Some(dir) = self.state_dir.clone() {
                    tokio::task::spawn_blocking(move || {
                        if let Err(e) = snapshot::save(&dir, &index) {
                            tracing::warn!(error = %e, "cannot save the library snapshot");
                        }
                    });
                }
                self.start_covers();
                self.start_photos(None);
            }
            Err(why) => {
                tracing::warn!(%why, "cannot read the library");
                self.error = Some(format!("Could not read the library: {why}"));
                self.send_status();
            }
        }
        if self.dirty {
            self.start_build();
        } else {
            self.send_status();
        }
    }

    async fn on_idle(&mut self, ev: IdleEvent) {
        match ev {
            IdleEvent::Connected => {
                let mut lease = self.client.lease().await;
                let stats = lease.command("stats").await.map(|r| scan::parse_stats(&r));
                let updating = lease
                    .command("status")
                    .await
                    .map(|r| scan::is_updating(&r))
                    .unwrap_or(false);
                drop(lease);
                self.mpd_updating = updating;
                let current = self.published().index;
                match stats {
                    Ok(s)
                        if current.built_ms > 0
                            && self.db_update_seen == Some(s.db_update)
                            && s.db_update > 0 =>
                    {
                        // The snapshot is current: no need to read MPD again.
                        self.send_status();
                        self.start_covers();
                        self.start_photos(None);
                    }
                    _ => self.start_build(),
                }
            }
            IdleEvent::Changed(subs) => {
                if subs.contains(&Subsystem::Update) {
                    let was = self.mpd_updating;
                    self.mpd_updating = self
                        .client
                        .run("status")
                        .await
                        .map(|r| scan::is_updating(&r))
                        .unwrap_or(false);
                    if was && !self.mpd_updating && self.recheck_missing {
                        // The scan finished: pictures added with it can be found now.
                        self.recheck_missing = false;
                        self.forget_missing();
                        if self.building.is_none() && !subs.contains(&Subsystem::Database) {
                            self.start_covers();
                        }
                    }
                    self.send_status();
                }
                if subs.contains(&Subsystem::Database) {
                    self.start_build();
                }
            }
            IdleEvent::Disconnected(_) | IdleEvent::Unreachable(_) => {
                if let Some((h, _)) = self.covering.take() {
                    h.abort();
                }
                self.mpd_updating = false;
                self.send_status();
            }
        }
    }

    async fn on_request(&mut self, req: Req, pending: &mut HashMap<u32, CoverInfo>) {
        match req {
            Req::Rescan(reply) => {
                let result = self.client.run("update").await;
                let answer = match result {
                    Ok(_) => {
                        self.mpd_updating = true;
                        self.recheck_missing = true;
                        self.send_status();
                        Ok(())
                    }
                    Err(MpdError::Ack(a)) => Err(a.message),
                    Err(_) => Err("The player is not reachable".to_owned()),
                };
                let _ = reply.send(answer);
            }
            Req::Hidden(hidden) => {
                if *self.hidden != *hidden {
                    self.hidden = hidden;
                    let p = self.published();
                    self.publish_all(p.raw, p.covers, p.photos);
                }
            }
            Req::Recheck(album) => {
                pending.remove(&album);
                let p = self.published();
                if p.covers.contains_key(&album) {
                    let mut covers = (*p.covers).clone();
                    covers.remove(&album);
                    self.publish(p.raw, Arc::new(covers));
                }
                self.start_covers();
            }
            Req::ArtistImage(id, image, reply) => {
                let _ = reply.send(self.set_artist_image(id, image));
            }
        }
    }

    /// The artist photo setting changed (or another setting did): follow it.
    fn on_photo_setting(&mut self) {
        let want = self
            .photos
            .as_ref()
            .is_some_and(|p| p.enabled() && self.shared.store.is_some());
        if self.shared.photos_on.swap(want, Ordering::Relaxed) == want {
            return;
        }
        if want {
            self.start_photos(None);
        } else if let Some((h, _)) = self.photo_job.take() {
            h.abort();
        }
        let p = self.published();
        self.publish_all(p.raw, p.covers, p.photos);
    }

    /// Users' choice for one artist: an album cover for good, or a fresh look for a photo.
    fn set_artist_image(&mut self, id: u32, image: ArtistImage) -> Result<(), String> {
        let p = self.published();
        let Some(artist) = p.index.artist(id) else {
            return Err("That artist is not in the library".to_owned());
        };
        if self.shared.store.is_none() {
            return Err("Artist pictures are not available".to_owned());
        }
        let mut photos = (*p.photos).clone();
        match &image {
            ArtistImage::Album => {
                let info = PhotoInfo {
                    album: true,
                    checked_ms: now_ms(),
                    key: photos::key_of(&artist.name, &artist.mb),
                    ..PhotoInfo::default()
                };
                self.photo_pending.remove(&id);
                photos.insert(id, info);
            }
            ArtistImage::Photo => {
                if !self.photos.as_ref().is_some_and(|p| p.enabled()) {
                    return Err("Artist photos are switched off in Settings".to_owned());
                }
                if photos.get(&id).is_some_and(|i| i.album) {
                    photos.remove(&id);
                }
                self.photo_pending.remove(&id);
            }
            ArtistImage::Pick { v } => {
                let info = photos
                    .get_mut(&id)
                    .ok_or_else(|| "There is no photo to choose for that artist".to_owned())?;
                let choice = info
                    .choices
                    .iter()
                    .find(|c| c.v == *v)
                    .cloned()
                    .ok_or_else(|| "That photo is no longer offered: look again".to_owned())?;
                info.v = choice.v;
                info.source = choice.source;
                info.album = false;
                info.checked_ms = now_ms();
                info.choices.clear();
                self.photo_pending.remove(&id);
            }
        }
        let gone = p
            .photos
            .values()
            .flat_map(photo_versions)
            .map(str::to_owned);
        self.sweep_thumbs(gone.collect(), &photos, &p.covers);
        let photos = Arc::new(photos);
        self.publish_all(p.raw, p.covers, photos.clone());
        self.save_photos(photos);
        if image == ArtistImage::Photo {
            self.start_photos(Some(id));
        }
        Ok(())
    }

    fn save_photos(&self, photos: Arc<HashMap<u32, PhotoInfo>>) {
        if let Some(store) = self.shared.store.clone() {
            tokio::task::spawn_blocking(move || {
                if let Err(e) = photos::save(&store, &photos) {
                    tracing::warn!(error = %e, "cannot save the artist photo list");
                }
            });
        }
    }

    /// Make what a pass found part of the browser copy.
    /// Deletes the thumbnails of the versions in `gone` that no artist photo, namesake choice
    /// or album cover uses any more.
    fn sweep_thumbs(
        &self,
        gone: HashSet<String>,
        photos: &HashMap<u32, PhotoInfo>,
        covers: &HashMap<u32, CoverInfo>,
    ) {
        let Some(store) = &self.shared.store else {
            return;
        };
        let kept: HashSet<&str> = photos
            .values()
            .flat_map(photo_versions)
            .chain(covers.values().map(|c| c.v.as_str()))
            .collect();
        for v in gone
            .iter()
            .filter(|v| !v.is_empty() && !kept.contains(v.as_str()))
        {
            store.remove(v);
        }
    }

    fn apply_photos(&mut self) {
        if self.photo_pending.is_empty() {
            return;
        }
        let p = self.published();
        let mut photos = (*p.photos).clone();
        let mut arrived = Vec::new();
        for (id, info) in self.photo_pending.drain() {
            arrived.extend(photo_versions(&info).map(str::to_owned));
            if !photos.get(&id).is_some_and(|i| i.album) {
                photos.insert(id, info);
            }
        }
        let gone = p
            .photos
            .values()
            .flat_map(photo_versions)
            .map(str::to_owned);
        self.sweep_thumbs(gone.chain(arrived).collect(), &photos, &p.covers);
        let photos = Arc::new(photos);
        self.publish_all(p.raw, p.covers, photos.clone());
        self.save_photos(photos);
    }

    /// Look for the photos of artists not decided yet (a background pass, after the covers),
    /// `first` before the others and without waiting.
    fn start_photos(&mut self, first: Option<u32>) {
        if let Some((h, _)) = self.photo_job.take() {
            h.abort();
        }
        self.photo_priority = first;
        let (Some(cfg), Some(store)) = (self.photos.clone(), self.shared.store.clone()) else {
            return;
        };
        let p = self.published();
        if !cfg.enabled() || p.index.built_ms == 0 {
            return;
        }
        let now = now_ms();
        let mut todo: Vec<photos::Todo> = Vec::new();
        for a in &p.index.artists {
            if !photos::lookup_worthy(&a.name) {
                continue;
            }
            let key = photos::key_of(&a.name, &a.mb);
            let info = self
                .photo_pending
                .get(&a.id)
                .or_else(|| p.photos.get(&a.id));
            if first != Some(a.id) && !photos::needs_lookup(info, &key, now, |v| store.has(v)) {
                continue;
            }
            let item = photos::Todo {
                id: a.id,
                query: photos::Query {
                    name: a.name.clone(),
                    mb: a.mb.clone(),
                },
                key,
            };
            if first == Some(a.id) {
                todo.insert(0, item);
            } else {
                todo.push(item);
            }
        }
        if todo.is_empty() {
            return;
        }
        let delay = if first.is_some() {
            Duration::ZERO
        } else {
            cfg.start_delay
        };
        let (tx, rx) = mpsc::channel(64);
        let handle = tokio::spawn(photos::run_pass(cfg, store, todo, delay, tx));
        self.photo_job = Some((handle, rx));
    }

    /// Forget the albums without a good cover, so the next pass looks at them again.
    fn forget_missing(&mut self) {
        let p = self.published();
        let covers: HashMap<u32, CoverInfo> = p
            .covers
            .iter()
            .filter(|(_, c)| c.flag == CoverFlag::Ok)
            .map(|(k, v)| (*k, v.clone()))
            .collect();
        self.publish(p.raw, Arc::new(covers));
    }

    fn apply_covers(&mut self, pending: &mut HashMap<u32, CoverInfo>, done: bool) {
        let p = self.published();
        if !pending.is_empty() {
            let mut covers = (*p.covers).clone();
            covers.extend(pending.drain());
            self.publish(p.raw, Arc::new(covers));
        }
        if done && let Some(store) = self.shared.store.clone() {
            let covers = self.published().covers;
            tokio::task::spawn_blocking(move || {
                if let Err(e) = store.save_index(&covers) {
                    tracing::warn!(error = %e, "cannot save the cover list");
                }
            });
        }
    }

    /// Look at the covers of albums not checked yet (or whose files changed).
    fn start_covers(&mut self) {
        if let Some((h, _)) = self.covering.take() {
            h.abort();
        }
        let Some(store) = self.shared.store.clone() else {
            return;
        };
        let p = self.published();
        let todo: Vec<model::Album> = p
            .index
            .albums
            .iter()
            .filter(|a| {
                p.covers.get(&a.id).is_none_or(|c| {
                    c.key != art::album_key(a) || (!c.v.is_empty() && !store.has(&c.v))
                })
            })
            .cloned()
            .collect();
        if todo.is_empty() {
            return;
        }
        let (tx, rx) = mpsc::channel(64);
        let client = self.client.clone();
        let root = self.music_root.clone();
        let handle = tokio::spawn(async move {
            let started = Instant::now();
            let n = todo.len();
            let mut conn = match client.connect().await {
                Ok(c) => c,
                Err(e) => {
                    tracing::warn!(error = %e, "covers: cannot reach MPD");
                    let _ = tx.send(CoverMsg::Done).await;
                    return;
                }
            };
            for al in todo {
                match art::check_album(&mut conn, &store, root.as_deref(), &al).await {
                    Ok(info) => {
                        if tx.send(CoverMsg::Found(al.id, info)).await.is_err() {
                            return;
                        }
                    }
                    Err(e) => {
                        tracing::warn!(error = %e, "covers: lost MPD");
                        break;
                    }
                }
            }
            tracing::info!(
                albums = n,
                ms = started.elapsed().as_millis() as u64,
                "cover pass done"
            );
            let _ = tx.send(CoverMsg::Done).await;
        });
        self.covering = Some((handle, rx));
    }
}

#[cfg(test)]
mod tests {
    use super::model::DbSong;
    use super::*;

    #[test]
    fn concurrent_writes_of_one_file_all_succeed() {
        let dir = std::env::temp_dir().join(format!("tonearm-atomic-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("thumb.jpg");
        let writers: Vec<_> = (0..8)
            .map(|_| {
                let path = path.clone();
                std::thread::spawn(move || {
                    (0..50).all(|_| write_atomic(&path, &[7u8; 4096]).is_ok())
                })
            })
            .collect();
        assert!(writers.into_iter().all(|w| w.join().unwrap()));
        assert_eq!(std::fs::read(&path).unwrap(), vec![7u8; 4096]);
        assert_eq!(
            std::fs::read_dir(&dir).unwrap().count(),
            1,
            "no temporary file is left"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_browser_copy_hash_follows_content_and_covers() {
        let idx = Index::build(
            vec![DbSong {
                uri: "a/1.flac".into(),
                artist: "A".into(),
                album: "One".into(),
                ..DbSong::default()
            }],
            1,
            5,
        );
        let none = make_browser_copy(&idx, &HashMap::new(), None);
        let again = make_browser_copy(&idx, &HashMap::new(), None);
        assert_eq!(none.hash, again.hash);
        assert_eq!(none.hash.len(), 16);
        let id = idx.albums[0].id;
        let covers = HashMap::from([(
            id,
            CoverInfo {
                flag: CoverFlag::Missing,
                ..CoverInfo::default()
            },
        )]);
        let missing = make_browser_copy(&idx, &covers, None);
        assert_ne!(missing.hash, none.hash);
        assert_eq!(cover_counts(&idx, &covers).missing, 1);
        assert_eq!(cover_counts(&idx, &HashMap::new()).unchecked, 1);
        // The gzip holds the JSON with its hash.
        let mut d = flate2::read::GzDecoder::new(&missing.gzip[..]);
        let mut json = String::new();
        std::io::Read::read_to_string(&mut d, &mut json).unwrap();
        let back: tonearm_proto::library::LibraryIndex = serde_json::from_str(&json).unwrap();
        assert_eq!(back.hash, missing.hash);
        assert_eq!(back.albums[0].cover, CoverFlag::Missing);
    }
}
