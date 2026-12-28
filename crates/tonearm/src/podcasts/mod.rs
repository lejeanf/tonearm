pub mod directory;
pub mod episodes;
pub mod feed;
pub mod files;
pub mod play;
pub mod store;
pub mod stream;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tonearm_proto::podcast_browse::{BrowseView, Filters, Grouping, browse};
use tonearm_proto::podcasts::{
    DiscoverCategories, DiscoverKind, Discovery, Episode, EpisodeState, KeysRequest, KeysStatus,
    Library, LibraryEpisode, MAX_LIBRARY_EPISODES, MAX_SEARCH_LEN, PodcastList, PodcastSearch,
    Show, ShowEpisodes, is_discover_language, is_podcast_file, is_podcast_uri, stream_ref,
};

use crate::mpd::protocol::quote;
use crate::net::Fetcher;
use crate::net::fetch::Request;
use crate::secrets::{Secret, Secrets, valid_key};
use crate::util::{lock, now_ms};

pub const KEY_NAME: &str = "podcast_index_key";
pub const SECRET_NAME: &str = "podcast_index_secret";
pub const MAX_EPISODE_BYTES: u64 = 1024 * 1024 * 1024;
const FEED_TIMEOUT: Duration = Duration::from_secs(20);
const REFRESH_AFTER: Duration = Duration::from_secs(600);
const REFRESH_MIN_GAP: Duration = Duration::from_secs(20);
const WATCH_EVERY: Duration = Duration::from_secs(5);
const SAVE_POSITION_EVERY_MS: u32 = 10_000;
const INDEX_POLLS: usize = 120;
const DISCOVER_KEEP: Duration = Duration::from_secs(600);
const DISCOVER_ENTRIES: usize = 64;
const KNOWN_SHOWS: usize = 1000;
const CATEGORIES_KEEP: Duration = Duration::from_secs(86_400);

#[derive(Debug)]
pub enum PodcastError {
    NoKey,
    Invalid(String),
    Directory(String),
    NotFound,
    Player(String),
    Store(store::StoreError),
}

impl std::fmt::Display for PodcastError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoKey => write!(
                f,
                "Add your Podcast Index key and secret in Settings to search for podcasts."
            ),
            Self::Invalid(why) => write!(f, "{why}"),
            Self::Directory(_) => write!(
                f,
                "The podcast directory did not answer. Check the key and secret in Settings, or try again in a moment."
            ),
            Self::NotFound => write!(f, "That podcast or episode is not here."),
            Self::Player(why) => write!(f, "{why}"),
            Self::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PodcastError {}

#[derive(Default, Clone)]
struct MemoryKeys {
    key: Option<String>,
    secret: Option<String>,
}

type EpisodeKey = (u64, String);
type DiscoverKey = (DiscoverKind, String, String);

pub struct Podcasts {
    directory: directory::Directory,
    fetcher: Arc<Fetcher>,
    subs: store::Subscriptions,
    episodes: episodes::Episodes,
    secrets: Option<Arc<Mutex<Secrets>>>,
    memory: Mutex<MemoryKeys>,
    music_root: PathBuf,
    player: Option<crate::engine::Handle>,
    upgrade_http: bool,
    downloading: Mutex<HashMap<EpisodeKey, u8>>,
    failed: Mutex<HashMap<EpisodeKey, String>>,
    refreshed: Mutex<HashMap<u64, Instant>>,
    discovered: Mutex<HashMap<DiscoverKey, (Instant, Vec<Show>)>>,
    categories: Mutex<Option<(Instant, Vec<String>)>>,
    known: Mutex<HashMap<u64, Show>>,
    stream: Mutex<Option<stream::Point>>,
    one_at_a_time: Arc<tokio::sync::Semaphore>,
}

impl Podcasts {
    pub fn new(
        fetcher: Arc<Fetcher>,
        state_dir: Option<&Path>,
        secrets: Option<Arc<Mutex<Secrets>>>,
        base: Option<&str>,
        music_root: PathBuf,
        player: Option<crate::engine::Handle>,
    ) -> Self {
        Self {
            directory: match base {
                Some(b) => directory::Directory::with_base(fetcher.clone(), b),
                None => directory::Directory::new(fetcher.clone()),
            },
            fetcher,
            subs: store::Subscriptions::open(state_dir),
            episodes: episodes::Episodes::open(state_dir),
            secrets,
            memory: Mutex::new(MemoryKeys::default()),
            music_root,
            player,
            upgrade_http: base.is_none(),
            downloading: Mutex::new(HashMap::new()),
            failed: Mutex::new(HashMap::new()),
            refreshed: Mutex::new(HashMap::new()),
            discovered: Mutex::new(HashMap::new()),
            categories: Mutex::new(None),
            known: Mutex::new(HashMap::new()),
            stream: Mutex::new(None),
            one_at_a_time: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }

    fn credentials(&self) -> Option<(String, String)> {
        match &self.secrets {
            Some(s) => {
                let s = lock(s);
                let get = |n: &str| {
                    s.get(n)
                        .map(|v| v.expose().to_owned())
                        .filter(|v| !v.is_empty())
                };
                Some((get(KEY_NAME)?, get(SECRET_NAME)?))
            }
            None => {
                let m = lock(&self.memory).clone();
                Some((
                    m.key.filter(|v| !v.is_empty())?,
                    m.secret.filter(|v| !v.is_empty())?,
                ))
            }
        }
    }

    pub fn keys_status(&self) -> KeysStatus {
        match &self.secrets {
            Some(s) => {
                let s = lock(s);
                let has = |n: &str| s.get(n).is_some_and(|v| !v.expose().is_empty());
                KeysStatus {
                    key: has(KEY_NAME),
                    secret: has(SECRET_NAME),
                }
            }
            None => {
                let m = lock(&self.memory);
                KeysStatus {
                    key: m.key.is_some(),
                    secret: m.secret.is_some(),
                }
            }
        }
    }

    pub fn set_keys(&self, req: KeysRequest) -> Result<KeysStatus, PodcastError> {
        let fields: Vec<(&str, String)> = [(KEY_NAME, req.key), (SECRET_NAME, req.secret)]
            .into_iter()
            .filter_map(|(n, v)| Some((n, v?.trim().to_owned())))
            .collect();
        if !fields.iter().all(|(_, v)| valid_key(v)) {
            return Err(PodcastError::Invalid(
                "a key may only contain letters, digits and punctuation".into(),
            ));
        }
        match &self.secrets {
            Some(s) => {
                let mut s = lock(s);
                if let Some((name, _)) = fields.iter().find(|(n, _)| s.is_provisioned(n)) {
                    return Err(PodcastError::Invalid(format!(
                        "{name} is set as a systemd credential: change it there"
                    )));
                }
                s.apply(
                    fields
                        .into_iter()
                        .map(|(n, v)| (n, (!v.is_empty()).then(|| Secret::new(v))))
                        .collect(),
                )
                .map_err(|_| PodcastError::Invalid("the keys could not be saved".into()))?;
            }
            None => {
                let mut m = lock(&self.memory);
                for (name, value) in fields {
                    let v = (!value.is_empty()).then_some(value);
                    if name == KEY_NAME {
                        m.key = v;
                    } else {
                        m.secret = v;
                    }
                }
            }
        }
        Ok(self.keys_status())
    }

    pub fn list(&self) -> PodcastList {
        PodcastList {
            key_set: self.credentials().is_some(),
            shows: self.subs.list(),
        }
    }

    fn remember(&self, shows: &[Show]) {
        let mut known = lock(&self.known);
        if known.len() + shows.len() > KNOWN_SHOWS {
            known.clear();
        }
        known.extend(shows.iter().map(|s| (s.feed_id, s.clone())));
    }

    async fn look_up(&self, feed_id: u64) -> Result<Show, PodcastError> {
        let (key, secret) = self.credentials().ok_or(PodcastError::NoKey)?;
        self.directory
            .feed(feed_id, &key, &secret)
            .await
            .map_err(|why| {
                tracing::debug!(%why, "podcast lookup failed");
                PodcastError::Directory(why)
            })?
            .ok_or(PodcastError::NotFound)
    }

    async fn show_of(&self, feed_id: u64) -> Result<Show, PodcastError> {
        if let Some(show) = self.subs.get(feed_id) {
            return Ok(show);
        }
        if let Some(show) = lock(&self.known).get(&feed_id) {
            return Ok(show.clone());
        }
        let show = self.look_up(feed_id).await.map_err(|e| match e {
            PodcastError::NoKey => PodcastError::NotFound,
            e => e,
        })?;
        self.remember(std::slice::from_ref(&show));
        Ok(show)
    }

    pub async fn search(
        &self,
        q: &str,
        category: &str,
        language: &str,
    ) -> Result<PodcastSearch, PodcastError> {
        if !language.is_empty() && !is_discover_language(language) {
            return Err(PodcastError::Invalid("that language is not offered".into()));
        }
        let q: String = q
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_SEARCH_LEN)
            .collect();
        let q = q.trim();
        let subscriptions = {
            let needle = q.to_lowercase();
            self.subs
                .list()
                .into_iter()
                .filter(|s| {
                    needle.is_empty()
                        || s.title.to_lowercase().contains(&needle)
                        || s.author.to_lowercase().contains(&needle)
                })
                .collect()
        };
        let Some((key, secret)) = self.credentials() else {
            return Ok(PodcastSearch {
                key_set: false,
                subscriptions,
                web: Vec::new(),
            });
        };
        let mut web = if q.is_empty() {
            Vec::new()
        } else {
            self.directory
                .search(q, category, language, &key, &secret)
                .await
                .map_err(|why| {
                    tracing::debug!(%why, "podcast search failed");
                    PodcastError::Directory(why)
                })?
        };
        self.remember(&web);
        for show in &mut web {
            show.subscribed = self.subs.has(show.feed_id);
        }
        Ok(PodcastSearch {
            key_set: true,
            subscriptions,
            web,
        })
    }

    pub async fn discover(
        &self,
        kind: DiscoverKind,
        category: &str,
        language: &str,
    ) -> Result<Discovery, PodcastError> {
        if !language.is_empty() && !is_discover_language(language) {
            return Err(PodcastError::Invalid("that language is not offered".into()));
        }
        let Some((key, secret)) = self.credentials() else {
            return Ok(Discovery::default());
        };
        let at = (kind, category.to_owned(), language.to_owned());
        let cached = lock(&self.discovered)
            .get(&at)
            .filter(|(when, _)| when.elapsed() < DISCOVER_KEEP)
            .map(|(_, shows)| shows.clone());
        let mut shows = match cached {
            Some(shows) => shows,
            None => {
                let found = self
                    .directory
                    .discover(kind, category, language, &key, &secret)
                    .await
                    .map_err(|why| {
                        tracing::debug!(%why, "podcast discovery failed");
                        PodcastError::Directory(why)
                    })?;
                let mut keep = lock(&self.discovered);
                if keep.len() >= DISCOVER_ENTRIES {
                    keep.clear();
                }
                keep.insert(at, (Instant::now(), found.clone()));
                found
            }
        };
        self.remember(&shows);
        for show in &mut shows {
            show.subscribed = self.subs.has(show.feed_id);
        }
        Ok(Discovery {
            key_set: true,
            shows,
        })
    }

    pub async fn discover_categories(&self) -> Result<DiscoverCategories, PodcastError> {
        let Some((key, secret)) = self.credentials() else {
            return Ok(DiscoverCategories::default());
        };
        let cached = lock(&self.categories)
            .as_ref()
            .filter(|(when, _)| when.elapsed() < CATEGORIES_KEEP)
            .map(|(_, names)| names.clone());
        let names = match cached {
            Some(names) => names,
            None => {
                let names = self
                    .directory
                    .categories(&key, &secret)
                    .await
                    .map_err(|why| {
                        tracing::debug!(%why, "podcast categories failed");
                        PodcastError::Directory(why)
                    })?;
                if !names.is_empty() {
                    *lock(&self.categories) = Some((Instant::now(), names.clone()));
                }
                names
            }
        };
        Ok(DiscoverCategories {
            key_set: true,
            names,
        })
    }

    pub async fn subscribe(&self, feed_id: u64) -> Result<Show, PodcastError> {
        let show = self.look_up(feed_id).await?;
        self.subs.add(show.clone()).map_err(PodcastError::Store)?;
        self.episodes
            .keep_all(feed_id)
            .map_err(|e| PodcastError::Store(store::StoreError::Io(e)))?;
        Ok(Show {
            subscribed: true,
            ..show
        })
    }

    pub fn unsubscribe(&self, feed_id: u64) -> Result<bool, PodcastError> {
        if let Some(show) = self.subs.get(feed_id) {
            self.remember(&[Show {
                subscribed: false,
                ..show
            }]);
        }
        self.subs.remove(feed_id).map_err(PodcastError::Store)
    }

    pub async fn show_episodes(
        &self,
        feed_id: u64,
        refresh: bool,
    ) -> Result<ShowEpisodes, PodcastError> {
        let show = self.show_of(feed_id).await?;
        let age = lock(&self.refreshed).get(&feed_id).map(Instant::elapsed);
        let due = match age {
            None => true,
            Some(a) if refresh => a >= REFRESH_MIN_GAP,
            Some(a) => a >= REFRESH_AFTER,
        };
        let mut note = String::new();
        if due {
            lock(&self.refreshed).insert(feed_id, Instant::now());
            match self.read_feed(&show).await {
                Ok(items) => {
                    let stored = if self.subs.has(feed_id) {
                        self.episodes.merge(feed_id, &items).map(|_| None)
                    } else {
                        self.episodes.merge_visited(feed_id, &items)
                    };
                    let let_go =
                        stored.map_err(|e| PodcastError::Store(store::StoreError::Io(e)))?;
                    if let Some(gone) = let_go {
                        lock(&self.refreshed).remove(&gone);
                    }
                }
                Err(why) => {
                    tracing::debug!(%why, "podcast feed failed");
                    lock(&self.refreshed).remove(&feed_id);
                    note = "The feed could not be read right now; showing what is saved.".into();
                }
            }
        }
        Ok(ShowEpisodes {
            episodes: self.view(feed_id),
            show,
            note,
        })
    }

    async fn read_feed(&self, show: &Show) -> Result<Vec<feed::Item>, String> {
        let fetched = self
            .fetcher
            .get(&Request {
                url: &show.feed_url,
                accept: "application/rss+xml, application/xml, text/xml",
                max_bytes: feed::MAX_FEED_BYTES,
                redirects: 3,
                images: None,
                timeout: FEED_TIMEOUT,
                pace: None,
                headers: &[],
                truncate: false,
                trusted: false,
            })
            .await?;
        feed::parse(&fetched.body, self.upgrade_http)
    }

    pub fn browse(&self, filters: &Filters, grouping: Grouping) -> BrowseView {
        browse(filters, grouping, &self.library().episodes, now_ms())
    }

    pub fn library(&self) -> Library {
        let mut episodes: Vec<LibraryEpisode> = Vec::new();
        for show in self.subs.list() {
            for episode in self.view(show.feed_id) {
                episodes.push(LibraryEpisode {
                    feed_id: show.feed_id,
                    show: show.title.clone(),
                    author: show.author.clone(),
                    language: show.language.clone(),
                    categories: show.categories.clone(),
                    explicit: show.explicit,
                    episode,
                });
            }
        }
        episodes.sort_by(|a, b| {
            b.episode
                .published_ms
                .cmp(&a.episode.published_ms)
                .then(a.feed_id.cmp(&b.feed_id))
                .then(a.episode.id.cmp(&b.episode.id))
        });
        episodes.truncate(MAX_LIBRARY_EPISODES);
        Library { episodes }
    }

    fn view(&self, feed_id: u64) -> Vec<Episode> {
        let busy = lock(&self.downloading).clone();
        let failed = lock(&self.failed).clone();
        self.episodes
            .list(feed_id)
            .into_iter()
            .map(|s| {
                let key = (feed_id, s.id.clone());
                let percent = busy.get(&key).copied();
                let note = failed.get(&key).cloned().unwrap_or_default();
                let state = if s.file.is_some() {
                    EpisodeState::Downloaded
                } else if percent.is_some() {
                    EpisodeState::Downloading
                } else if !note.is_empty() {
                    EpisodeState::Failed
                } else {
                    EpisodeState::Remote
                };
                Episode {
                    id: s.id,
                    title: s.title,
                    published_ms: s.published_ms,
                    duration_s: s.duration_s,
                    bytes: s.bytes,
                    state,
                    percent: percent.unwrap_or(0),
                    position_ms: s.position_ms,
                    played: s.played,
                    listened_ms: s.listened_ms,
                    note: if state == EpisodeState::Failed {
                        note
                    } else {
                        String::new()
                    },
                }
            })
            .collect()
    }

    pub fn start_download(self: &Arc<Self>, feed_id: u64, id: &str) -> Result<(), PodcastError> {
        if !episodes::valid_id(id) {
            return Err(PodcastError::Invalid("that is not an episode".into()));
        }
        let show = self.subs.get(feed_id).ok_or(PodcastError::NotFound)?;
        let stored = self
            .episodes
            .get(feed_id, id)
            .ok_or(PodcastError::NotFound)?;
        if stored.file.is_some() {
            return Ok(());
        }
        let key = (feed_id, stored.id.clone());
        {
            let mut busy = lock(&self.downloading);
            if busy.contains_key(&key) {
                return Ok(());
            }
            busy.insert(key.clone(), 0);
        }
        lock(&self.failed).remove(&key);
        let this = self.clone();
        tokio::spawn(async move {
            let outcome = this.download(&show, &stored).await;
            match outcome {
                Ok(rel) => {
                    let saved = this
                        .episodes
                        .update(feed_id, &stored.id, |e| e.file = Some(rel));
                    if let Err(why) = saved {
                        lock(&this.failed).insert(key.clone(), why);
                    }
                }
                Err(why) => {
                    tracing::debug!(%why, "episode download failed");
                    lock(&this.failed).insert(key.clone(), why);
                }
            }
            lock(&this.downloading).remove(&key);
        });
        Ok(())
    }

    async fn download(&self, show: &Show, e: &episodes::Stored) -> Result<String, String> {
        let _turn = self
            .one_at_a_time
            .acquire()
            .await
            .map_err(|_| "downloads stopped".to_owned())?;
        let rel = files::episode_file(&show.title, show.feed_id, &e.title, &e.id, &e.url);
        let dest = self.music_root.join(&rel);
        let dir = dest
            .parent()
            .ok_or_else(|| "the episode has no folder".to_owned())?
            .to_owned();
        tokio::fs::create_dir_all(&dir)
            .await
            .map_err(|e| format!("cannot create the podcast folder: {e}"))?;
        let top = self.music_root.join(tonearm_proto::podcasts::PODCASTS_DIR);
        set_mode(&top, 0o750);
        set_mode(&dir, 0o750);
        let part = dir.join(format!(".tonearm-{}-{}.part", std::process::id(), e.id));
        let key = (show.feed_id, e.id.clone());
        let result = async {
            let mut file = create_private(&part)
                .await
                .map_err(|e| format!("cannot write the episode: {e}"))?;
            let mut shown = 0u8;
            self.fetcher
                .download(&e.url, &mut file, MAX_EPISODE_BYTES, |done, total| {
                    let pct = percent(done, total);
                    if pct != shown {
                        shown = pct;
                        lock(&self.downloading).insert(key.clone(), pct);
                    }
                })
                .await?;
            file.sync_all()
                .await
                .map_err(|e| format!("cannot write the episode: {e}"))?;
            drop(file);
            let mut head = [0u8; 16];
            let got = {
                use tokio::io::AsyncReadExt;
                let mut f = tokio::fs::File::open(&part)
                    .await
                    .map_err(|e| format!("cannot read the episode: {e}"))?;
                f.read(&mut head)
                    .await
                    .map_err(|e| format!("cannot read the episode: {e}"))?
            };
            let head = &head[..got];
            if !files::looks_like_audio(head) {
                return Err("the file is not audio".to_owned());
            }
            set_mode(&part, 0o640);
            tokio::fs::rename(&part, &dest)
                .await
                .map_err(|e| format!("cannot save the episode: {e}"))?;
            Ok(())
        }
        .await;
        if let Err(why) = result {
            let _ = tokio::fs::remove_file(&part).await;
            return Err(why);
        }
        self.index(&rel).await;
        Ok(rel)
    }

    async fn index(&self, rel: &str) {
        let Some(player) = &self.player else { return };
        if !player.mpd_connected() {
            return;
        }
        let dir = rel.rsplit_once('/').map_or(rel, |(d, _)| d);
        let Ok(q) = quote(dir) else { return };
        if player.client().run(&format!("update {q}")).await.is_err() {
            return;
        }
        for _ in 0..INDEX_POLLS {
            tokio::time::sleep(Duration::from_millis(500)).await;
            match player.client().run("status").await {
                Ok(r) if crate::library::scan::is_updating(&r) => {}
                _ => return,
            }
        }
    }

    pub async fn remove_download(
        self: &Arc<Self>,
        feed_id: u64,
        id: &str,
    ) -> Result<(), PodcastError> {
        let this = self.clone();
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || this.remove_download_now(feed_id, &id))
            .await
            .map_err(|_| PodcastError::Invalid("the removal was interrupted".into()))?
    }

    fn remove_download_now(&self, feed_id: u64, id: &str) -> Result<(), PodcastError> {
        let stored = self
            .episodes
            .get(feed_id, id)
            .ok_or(PodcastError::NotFound)?;
        let Some(rel) = stored.file.clone() else {
            return Ok(());
        };
        if !is_podcast_file(&rel) || rel.split('/').any(|p| p == ".." || p.is_empty()) {
            return Err(PodcastError::Invalid("that file is not a podcast".into()));
        }
        match std::fs::remove_file(self.music_root.join(&rel)) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(PodcastError::Player(format!(
                    "cannot remove the episode: {e}"
                )));
            }
        }
        self.episodes
            .update(feed_id, id, |e| e.file = None)
            .map_err(|e| PodcastError::Store(store::StoreError::Io(e)))?;
        if let Some(player) = self.player.clone() {
            let this_dir = rel
                .rsplit_once('/')
                .map_or(rel.clone(), |(d, _)| d.to_owned());
            tokio::spawn(async move {
                if let Ok(q) = quote(&this_dir) {
                    let _ = player.client().run(&format!("update {q}")).await;
                }
            });
        }
        Ok(())
    }

    pub async fn play(&self, feed_id: u64, id: &str, from_start: bool) -> Result<(), PodcastError> {
        let player = self
            .player
            .as_ref()
            .ok_or_else(|| PodcastError::Player("The player is not available.".into()))?;
        let stored = self
            .episodes
            .get(feed_id, id)
            .ok_or(PodcastError::NotFound)?;
        let local = stored
            .file
            .clone()
            .filter(|f| self.music_root.join(f).is_file());
        if stored.file.is_some() && local.is_none() {
            let _ = self.episodes.update(feed_id, id, |e| e.file = None);
        }
        let _ = self
            .episodes
            .update(feed_id, id, |e| e.listened_ms = now_ms());
        let mut newer: Vec<episodes::Stored> = self
            .episodes
            .list(feed_id)
            .into_iter()
            .filter(|e| e.published_ms > stored.published_ms && !e.played)
            .collect();
        newer.sort_by_key(|e| e.published_ms);
        if let Some(file) = local {
            let next: Vec<String> = newer.into_iter().filter_map(|e| e.file).collect();
            let lines =
                play::plan_play(&file, stored.position_ms, stored.played, from_start, &next)
                    .map_err(PodcastError::Invalid)?;
            return player
                .run_list(&lines)
                .await
                .map_err(|e| PodcastError::Player(crate::engine::user_message(&e)));
        }
        let show = self.show_of(feed_id).await?;
        let mut queue = vec![stored.clone()];
        queue.extend(newer.into_iter().take(stream::MAX_NEXT_STREAMS));
        let mut steps: Vec<play::Step> = Vec::new();
        for e in &queue {
            steps.push(
                match e
                    .file
                    .as_ref()
                    .filter(|f| self.music_root.join(f).is_file())
                {
                    Some(file) => play::Step::File(file.clone()),
                    None => play::Step::Stream {
                        url: self.stream_url(feed_id, &e.id).ok_or_else(|| {
                            PodcastError::Player("Streaming is not available here.".into())
                        })?,
                        title: e.title.clone(),
                        show: show.title.clone(),
                    },
                },
            );
        }
        let seek = play::resume_at(stored.position_ms, stored.played, from_start);
        play::run_steps(player.client(), &steps, seek)
            .await
            .map_err(|e| PodcastError::Player(crate::engine::user_message(&e)))
    }

    pub fn watch(self: &Arc<Self>) {
        let Some(player) = self.player.clone() else {
            return;
        };
        let this = self.clone();
        tokio::spawn(async move {
            let mut tracker = play::Tracker::default();
            loop {
                tokio::time::sleep(WATCH_EVERY).await;
                if !player.mpd_connected() {
                    continue;
                }
                let heard = listening(&player).await.map(|h| {
                    let stored = this.episode_of(&h.file).map(|(_, e)| e.duration_s);
                    play::with_known_length(h, stored)
                });
                for p in tracker.observe(heard) {
                    this.record(&p);
                }
            }
        });
    }

    fn episode_of(&self, file: &str) -> Option<(u64, episodes::Stored)> {
        match stream_ref(file) {
            Some((feed_id, id)) => self.episodes.get(feed_id, &id).map(|e| (feed_id, e)),
            None => self.episodes.find_file(file),
        }
    }

    fn record(&self, p: &play::Progress) {
        let Some((feed_id, stored)) = self.episode_of(&p.file) else {
            return;
        };
        let moved = p.position_ms.abs_diff(stored.position_ms) >= SAVE_POSITION_EVERY_MS;
        if !p.played && !moved && stored.played == p.played {
            return;
        }
        let _ = self.episodes.update(feed_id, &stored.id, |e| {
            e.position_ms = p.position_ms;
            e.played = p.played;
            e.listened_ms = now_ms();
        });
    }
}

fn percent(done: u64, total: Option<u64>) -> u8 {
    total
        .and_then(|t| done.saturating_mul(100).checked_div(t))
        .map_or(0, |p| u8::try_from(p.min(99)).unwrap_or(99))
}

async fn listening(player: &crate::engine::Handle) -> Option<play::Heard> {
    let client = player.client();
    let status = client.run("status").await.ok()?;
    if !matches!(status.get("state"), Some("play" | "pause")) {
        return None;
    }
    let song = client.run("currentsong").await.ok()?;
    let file = song.get("file").filter(|f| is_podcast_uri(f))?.to_owned();
    let ms = |key: &str| {
        status
            .get(key)
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map_or(0, |s| (s * 1000.0).min(f64::from(u32::MAX)) as u32)
    };
    Some(play::Heard {
        file,
        position_ms: ms("elapsed"),
        duration_ms: ms("duration"),
    })
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode));
}

#[cfg(not(unix))]
fn set_mode(_: &Path, _: u32) {}

#[cfg(unix)]
async fn create_private(path: &Path) -> std::io::Result<tokio::fs::File> {
    let mut o = tokio::fs::OpenOptions::new();
    o.write(true).create(true).truncate(true).mode(0o640);
    o.open(path).await
}

#[cfg(not(unix))]
async fn create_private(path: &Path) -> std::io::Result<tokio::fs::File> {
    tokio::fs::File::create(path).await
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::testing::TempDir;

    fn seeded(dir: &Path) -> Podcasts {
        let show = |id: u64, title: &str| {
            json!({"feed_id": id, "title": title, "feed_url": "https://f.example.com/x",
                   "author": "Net", "language": "en", "categories": ["Music"], "explicit": true})
        };
        std::fs::write(
            dir.join("podcasts.json"),
            json!({"version": 1, "shows": [show(1, "Alpha"), show(2, "Beta")]}).to_string(),
        )
        .unwrap();
        let ep = |id: &str, at: u64| {
            json!({"id": id, "title": id, "published_ms": at, "duration_s": 60,
                   "url": "https://f.example.com/a.mp3", "file": format!("Podcasts/a/{id}.mp3")})
        };
        std::fs::write(
            dir.join("podcast-episodes.json"),
            json!({"version": 1, "feeds": {
                "1": [ep("0000000000000001", 100), ep("0000000000000002", 300)],
                "2": [ep("0000000000000003", 200)]
            }})
            .to_string(),
        )
        .unwrap();
        Podcasts::new(
            Fetcher::new(None),
            Some(dir),
            None,
            Some("http://api.example.com"),
            dir.join("music"),
            None,
        )
    }

    #[test]
    fn the_library_lists_every_subscribed_episode_newest_first_with_its_show() {
        let dir = TempDir::new("podcast-library");
        let library = seeded(&dir).library();
        let order: Vec<(&str, &str)> = library
            .episodes
            .iter()
            .map(|e| (e.show.as_str(), e.episode.id.as_str()))
            .collect();
        assert_eq!(
            order,
            [
                ("Alpha", "0000000000000002"),
                ("Beta", "0000000000000003"),
                ("Alpha", "0000000000000001")
            ]
        );
        let first = &library.episodes[0];
        assert_eq!(first.feed_id, 1);
        assert_eq!(first.author, "Net");
        assert_eq!(first.categories, ["Music"]);
        assert!(first.explicit);
        assert_eq!(first.episode.state, EpisodeState::Downloaded);
    }

    fn arc(dir: &TempDir) -> Arc<Podcasts> {
        std::fs::create_dir_all(dir.join("music/Podcasts/a")).unwrap();
        Arc::new(seeded(dir))
    }

    #[tokio::test]
    async fn removing_a_download_whose_file_is_already_gone_still_clears_it() {
        let dir = TempDir::new("podcast-gone");
        let podcasts = arc(&dir);
        let kept = dir.join("music/Podcasts/a/0000000000000002.mp3");
        std::fs::write(&kept, b"x").unwrap();
        podcasts
            .remove_download(1, "0000000000000001")
            .await
            .unwrap();
        assert!(kept.exists(), "only the named file is removed");
        let state = |id: &str| {
            podcasts
                .library()
                .episodes
                .into_iter()
                .find(|e| e.episode.id == id)
                .unwrap()
                .episode
                .state
        };
        assert_eq!(state("0000000000000001"), EpisodeState::Remote);
        podcasts
            .remove_download(1, "0000000000000002")
            .await
            .unwrap();
        assert!(!kept.exists());
        assert_eq!(state("0000000000000002"), EpisodeState::Remote);
    }

    #[tokio::test]
    async fn a_file_that_cannot_be_removed_keeps_its_download_state() {
        let dir = TempDir::new("podcast-stuck");
        let podcasts = arc(&dir);
        let stuck = dir.join("music/Podcasts/a/0000000000000001.mp3");
        std::fs::create_dir_all(stuck.join("inside")).unwrap();
        let err = podcasts.remove_download(1, "0000000000000001").await;
        assert!(matches!(err, Err(PodcastError::Player(_))));
        let still = podcasts
            .library()
            .episodes
            .into_iter()
            .find(|e| e.episode.id == "0000000000000001")
            .unwrap();
        assert_eq!(still.episode.state, EpisodeState::Downloaded);
    }

    #[tokio::test]
    async fn a_stored_path_that_climbs_out_of_the_podcasts_folder_is_never_deleted() {
        let dir = TempDir::new("podcast-climb");
        let podcasts = arc(&dir);
        let outside = dir.join("music/outside.mp3");
        std::fs::write(&outside, b"x").unwrap();
        for bad in ["Podcasts/../outside.mp3", "Podcasts//a.mp3", "outside.mp3"] {
            podcasts
                .episodes
                .update(1, "0000000000000001", |e| e.file = Some(bad.to_owned()))
                .unwrap();
            let err = podcasts.remove_download(1, "0000000000000001").await;
            assert!(matches!(err, Err(PodcastError::Invalid(_))), "{bad}");
            assert!(outside.exists(), "{bad}");
        }
    }

    #[test]
    fn progress_is_a_whole_percent_that_never_reaches_a_hundred_before_the_end() {
        assert_eq!(percent(50, Some(200)), 25);
        assert_eq!(percent(1, Some(200)), 0);
        assert_eq!(percent(199, Some(200)), 99);
        assert_eq!(percent(200, Some(200)), 99);
        assert_eq!(percent(500, Some(0)), 0);
        assert_eq!(percent(500, None), 0);
    }

    #[test]
    fn hearing_an_episode_stamps_when_it_was_last_listened_to() {
        let dir = TempDir::new("podcast-listened");
        let podcasts = seeded(&dir);
        podcasts.record(&play::Progress {
            file: "Podcasts/a/0000000000000001.mp3".into(),
            position_ms: 30_000,
            played: false,
        });
        let library = podcasts.library();
        let heard = |id: &str| {
            library
                .episodes
                .iter()
                .find(|e| e.episode.id == id)
                .unwrap()
                .episode
                .clone()
        };
        assert_eq!(heard("0000000000000001").position_ms, 30_000);
        assert!(heard("0000000000000001").listened_ms > 0);
        assert_eq!(heard("0000000000000002").listened_ms, 0);
    }
}
