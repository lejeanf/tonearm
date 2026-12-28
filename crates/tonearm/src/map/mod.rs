mod door;
pub mod listen;
pub mod sound;
mod ties;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime};

use serde::{Deserialize, Serialize};
use tonearm_proto::library::fold;
use tonearm_proto::lidarr::valid_mbid;
use tonearm_proto::map::{MapStatus, Sound};
use tonearm_proto::{PlayState, setting};

use self::sound::Sounds;
use self::ties::Names;
pub use self::ties::{Tie, Ties};
use crate::engine;
use crate::fileerror::FileError;
use crate::library;
use crate::library::model::Index;
use crate::lidarr::Lidarr;
use crate::lidarr::mb::Link;
use crate::lidarr::related::judge;
use crate::net::status_in;
use crate::ratings::Ratings;
use crate::settings::Settings;
use crate::util::{count, lock, now_ms};

pub const FILE_NAME: &str = "artist-links.json";
const VERSION: u32 = 1;
const PAUSE: Duration = Duration::from_secs(5);
const REST: Duration = Duration::from_secs(6 * 3600);
const LONGEST_WAIT: Duration = Duration::from_secs(3600);
const DAY_MS: u64 = 24 * 3600 * 1000;
const AGAIN_MS: u64 = 90 * DAY_MS;
const RETRY_MS: u64 = DAY_MS;
const SAVE_EVERY: usize = 20;
const LINKS_KEPT: usize = 80;
const SIMILAR_KEPT: usize = 40;
const ASKED_FIRST: usize = 100;
const LOOK_EVERY: Duration = Duration::from_secs(15);
const SILENT_FOR: Duration = Duration::from_secs(60);
const UNANSWERED: Duration = Duration::from_secs(120);

pub struct Config {
    pub settings: Arc<Settings>,
    pub library: Option<library::Handle>,
    pub ratings: Arc<Ratings>,
    pub lidarr: Lidarr,
    pub state_dir: Option<PathBuf>,
    pub pause: Option<Duration>,
    pub player: Option<engine::Handle>,
    pub blissify: Option<PathBuf>,
    pub look_every: Option<Duration>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize)]
struct Entry {
    due_ms: u64,
    #[serde(default)]
    links: Vec<Link>,
    #[serde(default)]
    similar: Vec<(String, f64)>,
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Store {
    version: u32,
    artists: HashMap<String, Entry>,
}

struct Inner {
    cfg: Config,
    path: Option<PathBuf>,
    store: Mutex<Store>,
    changed: AtomicU64,
    first: Mutex<Vec<String>>,
    sounds: Mutex<Heard>,
}

#[derive(Default)]
struct Heard {
    at: Option<SystemTime>,
    sounds: Arc<Sounds>,
    state: Sound,
    error: Option<String>,
}

fn aged(path: &Path) -> Option<Duration> {
    let at = std::fs::metadata(path).ok()?.modified().ok()?;
    Some(at.elapsed().unwrap_or_default())
}

#[derive(Clone)]
pub struct Map {
    inner: Arc<Inner>,
}

fn named(index: &Index) -> impl Iterator<Item = (&str, &str, usize)> {
    let artists = index.artists.iter().filter(|a| valid_mbid(&a.mb));
    artists.map(|a| (a.mb.as_str(), a.name.as_str(), a.albums.len()))
}

impl Map {
    pub fn start(cfg: Config) -> Self {
        let path = cfg.state_dir.as_ref().map(|d| d.join(FILE_NAME));
        let store: Store = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        let store = if store.version == VERSION {
            store
        } else {
            Store::default()
        };
        let me = Self {
            inner: Arc::new(Inner {
                path,
                store: Mutex::new(store),
                changed: AtomicU64::new(1),
                first: Mutex::new(Vec::new()),
                sounds: Mutex::default(),
                cfg,
            }),
        };
        if let Some(library) = me.inner.cfg.library.clone() {
            tokio::spawn(me.clone().crawl(library.clone()));
            if let Some(dir) = me.inner.cfg.state_dir.clone() {
                tokio::spawn(me.clone().listen(library, dir));
            }
        }
        me
    }

    pub fn changed(&self) -> u64 {
        self.inner.changed.load(Ordering::Acquire)
    }

    fn is_on(&self) -> bool {
        self.inner.cfg.settings.get(setting::PLAYBACK_ARTIST_LINKS) == "on"
    }

    pub fn status(&self) -> MapStatus {
        let Some(library) = &self.inner.cfg.library else {
            return MapStatus::default();
        };
        let index = library.index();
        let ids: HashSet<&str> = named(&index).map(|(id, _, _)| id).collect();
        let read = {
            let store = lock(&self.inner.store);
            let read = |id: &&&str| store.artists.contains_key(**id);
            ids.iter().filter(read).count()
        };
        let (sounds, sound, error) = {
            let heard = lock(&self.inner.sounds);
            (heard.sounds.clone(), heard.state, heard.error.clone())
        };
        let mut songs = index.albums.iter().flat_map(|al| &al.tracks);
        MapStatus {
            sound,
            error,
            songs: count(index.track_count()),
            songs_heard: if sounds.is_empty() {
                0
            } else {
                count(
                    songs
                        .by_ref()
                        .filter(|t| sounds.get(&t.uri).is_some())
                        .count(),
                )
            },
            artists: count(ids.len()),
            artists_read: count(read),
            artists_unnamed: count(index.artists.len() - named(&index).count()),
        }
    }

    pub fn ties(&self, index: &Index) -> Ties {
        let names = Names::of(index);
        let mut ties = Ties::default();
        let lidarr = &self.inner.cfg.lidarr;
        let mut links = lidarr.links_held();
        ties.similar_by_name(&names, &lidarr.similar_held());
        let store = lock(&self.inner.store);
        for (id, one) in &store.artists {
            links.push((id.clone(), one.links.clone()));
            ties.similar(&names, id, one.similar.iter());
        }
        drop(store);
        ties.link(&names, &links);
        ties
    }

    pub fn sounds(&self) -> Arc<Sounds> {
        if self.wants_sound() {
            lock(&self.inner.sounds).sounds.clone()
        } else {
            Arc::default()
        }
    }

    fn wants_sound(&self) -> bool {
        self.inner.cfg.settings.get(setting::PLAYBACK_SOUND) == "on"
    }

    fn look(&self, dir: &Path, library: u64, silent: bool) {
        let file = dir.join(sound::FILE_NAME);
        let at = std::fs::metadata(&file).and_then(|m| m.modified()).ok();
        if at != lock(&self.inner.sounds).at {
            let sounds = Arc::new(Sounds::read(dir));
            let mut heard = lock(&self.inner.sounds);
            (heard.at, heard.sounds) = (at, sounds);
            self.inner.changed.fetch_add(1, Ordering::AcqRel);
        }
        let last: listen::Status = crate::fsutil::load_json(&dir.join(listen::STATUS));
        let (request, running) = (dir.join(listen::REQUEST), dir.join(listen::RUNNING));
        if aged(&running).is_some_and(|age| age >= listen::DEAD_AFTER) {
            let _ = std::fs::remove_file(&running);
        }
        if last.error.is_some() && !self.wants_sound() {
            let _ = std::fs::remove_file(dir.join(listen::STATUS));
        }
        let program = &self.inner.cfg.blissify;
        let there = program.as_ref().is_some_and(|p| p.is_file());
        let failed = last.error.filter(|_| last.at_ms + RETRY_MS > now_ms());
        let state = if !there {
            Sound::Missing
        } else if !self.wants_sound() {
            Sound::Off
        } else if failed.is_some() {
            Sound::Failed
        } else if last.done_for == Some(library) {
            Sound::Done
        } else if running.exists() && silent {
            Sound::Listening
        } else if aged(&request).is_some_and(|age| age >= UNANSWERED) {
            Sound::NoHelper
        } else {
            Sound::Waiting
        };
        let wanted = matches!(state, Sound::Waiting | Sound::NoHelper) && silent && library > 0;
        if wanted {
            if !request.exists()
                && let Err(e) = std::fs::write(&request, library.to_string())
            {
                tracing::warn!(error = %e, "cannot ask for the sounds");
            }
        } else if state != Sound::Listening {
            let _ = std::fs::remove_file(&request);
            let _ = std::fs::remove_file(&running);
        }
        let mut heard = lock(&self.inner.sounds);
        (heard.state, heard.error) = (state, failed.filter(|_| state == Sound::Failed));
    }

    async fn is_playing(&self) -> bool {
        let Some(player) = &self.inner.cfg.player else {
            return false;
        };
        let now = player.subscribe().await;
        now.is_none_or(|(snap, _)| snap.player.state == PlayState::Play)
    }

    async fn listen(self, library: library::Handle, dir: PathBuf) {
        let every = self.inner.cfg.look_every.unwrap_or(LOOK_EVERY);
        let still = if every < LOOK_EVERY {
            every
        } else {
            SILENT_FOR
        };
        let mut settings = self.inner.cfg.settings.subscribe();
        let mut since = Instant::now();
        loop {
            if self.is_playing().await {
                since = Instant::now();
            }
            let index = library.index();
            let of = if index.built_ms > 0 {
                index.db_update
            } else {
                0
            };
            let (me, dir) = (self.clone(), dir.clone());
            let silent = since.elapsed() >= still;
            let looked = crate::fsutil::off(move || {
                me.look(&dir, of, silent);
                Ok(())
            });
            if let Err(e) = looked.await {
                tracing::warn!(error = %e, "cannot look for the sounds");
            }
            tokio::select! {
                r = settings.changed() => {
                    if r.is_err() {
                        return;
                    }
                    self.inner.changed.fetch_add(1, Ordering::AcqRel);
                }
                () = tokio::time::sleep(every) => {}
            }
        }
    }

    pub fn ask_first(&self, artists: impl Iterator<Item = String>) {
        let mut first = lock(&self.inner.first);
        for a in artists {
            first.retain(|f| *f != a);
            first.push(a);
        }
        let over = first.len().saturating_sub(ASKED_FIRST);
        first.drain(..over);
    }

    fn next(&self, index: &Index, now: u64) -> Option<String> {
        let taste = self.inner.cfg.ratings.taste();
        let first = lock(&self.inner.first).clone();
        let store = lock(&self.inner.store);
        let due = |id: &str| store.artists.get(id).is_none_or(|e| e.due_ms <= now);
        named(index)
            .filter(|(id, _, _)| due(id))
            .max_by_key(|(id, name, albums)| {
                let asked = first.iter().position(|f| *f == fold(name));
                let new = !store.artists.contains_key(*id);
                (new, asked, taste.likes_of(name), *albums)
            })
            .map(|(id, _, _)| id.to_owned())
    }

    async fn read(&self, id: &str) -> bool {
        let lidarr = &self.inner.cfg.lidarr;
        let mut one = lock(&self.inner.store)
            .artists
            .get(id)
            .cloned()
            .unwrap_or_default();
        let mut failed = false;
        match lidarr.links_read(id).await {
            Ok(links) => {
                let telling = |l: &Link| judge(&l.kind, l.forward).is_some();
                one.links = links.into_iter().filter(telling).collect();
                one.links.truncate(LINKS_KEPT);
            }
            Err(e) if status_in(&e) == Some(404) => one.links.clear(),
            Err(why) => {
                tracing::info!(%why, "MusicBrainz: links not read");
                failed = true;
            }
        }
        match lidarr.similar_read(id).await {
            Ok(mut similar) => {
                similar.sort_by(|a, b| b.1.total_cmp(&a.1));
                similar.truncate(SIMILAR_KEPT);
                one.similar = similar;
            }
            Err(e) if status_in(&e) == Some(404) => one.similar.clear(),
            Err(why) => {
                tracing::info!(%why, "ListenBrainz: similar artists not read");
                failed = true;
            }
        }
        one.due_ms = now_ms() + if failed { RETRY_MS } else { AGAIN_MS };
        lock(&self.inner.store).artists.insert(id.to_owned(), one);
        !failed
    }

    async fn save(&self) {
        self.inner.changed.fetch_add(1, Ordering::AcqRel);
        if self.inner.path.is_none() {
            return;
        }
        let me = self.clone();
        let done = crate::fsutil::off(move || {
            let Some(path) = &me.inner.path else {
                return Ok(());
            };
            let data = {
                let mut store = lock(&me.inner.store);
                store.version = VERSION;
                serde_json::to_vec(&*store).map_err(|e| FileError::Other(e.to_string()))?
            };
            Ok(crate::fsutil::write_atomic(path, &data, 0o600)?)
        });
        if let Err(e) = done.await {
            tracing::warn!(error = %e, "cannot save {FILE_NAME}");
        }
    }

    async fn crawl(self, library: library::Handle) {
        let mut settings = self.inner.cfg.settings.subscribe();
        let mut scanned = library.subscribe();
        let pause = self.inner.cfg.pause.unwrap_or(PAUSE);
        let (mut unsaved, mut failures) = (0, 0u32);
        loop {
            let next = if self.is_on() {
                self.next(&library.index(), now_ms())
            } else {
                None
            };
            let Some(id) = next else {
                if std::mem::take(&mut unsaved) > 0 {
                    self.save().await;
                }
                tokio::select! {
                    r = settings.changed() => if r.is_err() { return },
                    r = scanned.changed() => if r.is_err() { return },
                    () = tokio::time::sleep(REST) => {}
                }
                continue;
            };
            failures = if self.read(&id).await {
                0
            } else {
                failures + 1
            };
            unsaved += 1;
            if unsaved >= SAVE_EVERY {
                self.save().await;
                unsaved = 0;
            }
            let wait = pause
                .saturating_mul(1 << failures.min(10))
                .min(LONGEST_WAIT);
            tokio::time::sleep(wait).await;
        }
    }
}
