use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tonearm_proto::library::fold;

use super::client::Client;
use super::model::{self, Album, Artist};
use super::store::Entry;
use super::{Inner, Lidarr, LidarrError, discover};
use crate::fileerror::FileError;
use crate::library::model::{album_dir, parent};
use crate::trash::{Bin, OLD_DIR, TRASH_DIR};
use crate::util::{lock, now_ms};

pub const FILE_NAME: &str = "lidarr-monitoring.json";
const LONGEST_WAIT: Duration = Duration::from_secs(5 * 60);
const MAX_STOPS: usize = 10_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Leaving {
    pub artist: String,
    pub title: String,
    pub release: String,
    pub paths: Vec<String>,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Removal {
    pub monitored: bool,
    pub other_copy: bool,
    pub request: bool,
    pub unsure: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Gone {
    id: u64,
    #[serde(flatten)]
    what: Leaving,
    whole_album: bool,
    since_ms: u64,
    #[serde(default)]
    failed: bool,
    #[serde(skip)]
    planned: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum State {
    Stopping,
    Stopped,
    Starting,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Stop {
    album: i64,
    #[serde(default)]
    mbid: String,
    #[serde(default)]
    paths: Vec<String>,
    state: State,
    since_ms: u64,
    #[serde(default)]
    failed: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
struct Data {
    #[serde(default)]
    next: u64,
    #[serde(default)]
    gone: Vec<Gone>,
    #[serde(default)]
    stops: Vec<Stop>,
}

struct Found {
    album: Album,
    files: Option<Vec<String>>,
}

pub(super) struct Monitoring {
    path: Option<PathBuf>,
    data: Mutex<Data>,
    trash: OnceLock<Arc<Bin>>,
    telling: tokio::sync::Mutex<()>,
    pub(super) kick: Notify,
}

fn covered(path: &str, units: &HashSet<&str>) -> bool {
    let mut at = path;
    loop {
        if units.contains(at) {
            return true;
        }
        at = parent(at);
        if at.is_empty() {
            return false;
        }
    }
}

fn live(e: &Entry) -> bool {
    e.removed_ms.is_none()
}

impl Monitoring {
    pub(super) fn open(state_dir: Option<&Path>) -> Self {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let data = path
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
            trash: OnceLock::new(),
            telling: tokio::sync::Mutex::new(()),
            kick: Notify::new(),
        }
    }

    fn edit<T>(&self, change: impl FnOnce(&mut Data) -> T) -> T {
        let mut data = lock(&self.data);
        let before = data.clone();
        let out = change(&mut data);
        if *data != before
            && let Some(path) = &self.path
        {
            let saved = serde_json::to_vec_pretty(&*data)
                .map_err(anyhow::Error::from)
                .and_then(|json| crate::fsutil::write_private(path, &json));
            if let Err(e) = saved {
                tracing::warn!(error = %format!("{e:#}"), "cannot save what Lidarr must be told");
            }
        }
        out
    }

    fn gone(&self) -> Vec<Gone> {
        let data = lock(&self.data);
        data.gone.iter().filter(|g| !g.planned).cloned().collect()
    }

    fn to_send(&self) -> Vec<Stop> {
        let data = lock(&self.data);
        let waits = |s: &&Stop| s.state != State::Stopped;
        data.stops.iter().filter(waits).cloned().collect()
    }

    fn idle(&self) -> bool {
        self.gone().is_empty() && self.to_send().is_empty()
    }

    fn not_told(&self) {
        self.edit(|d| {
            for g in d.gone.iter_mut().filter(|g| !g.planned) {
                g.failed = true;
            }
            for s in d.stops.iter_mut().filter(|s| s.state != State::Stopped) {
                s.failed = true;
            }
        });
    }

    fn in_trash(&self) -> HashSet<String> {
        self.trash.get().map(|b| b.held()).unwrap_or_default()
    }

    fn add(&self, what: Leaving, whole_album: bool, planned: bool) -> u64 {
        self.edit(|d| {
            d.next += 1;
            d.gone.push(Gone {
                id: d.next,
                what,
                whole_album,
                since_ms: now_ms(),
                failed: false,
                planned,
            });
            d.next
        })
    }
}

impl Lidarr {
    pub fn use_trash(&self, bin: Arc<Bin>) {
        let _ = self.inner.monitoring.trash.set(bin);
    }

    pub fn album_leaving(&self, what: Leaving) -> Option<u64> {
        self.inner
            .configured()
            .then(|| self.inner.monitoring.add(what, true, true))
    }

    pub fn album_left(&self, id: u64, moved: bool) {
        self.inner.monitoring.edit(|d| {
            if moved {
                for g in d.gone.iter_mut().filter(|g| g.id == id) {
                    g.planned = false;
                }
            } else {
                d.gone.retain(|g| g.id != id);
            }
        });
    }

    pub fn copies_left(&self, paths: Vec<String>) {
        if paths.is_empty() || !self.inner.configured() {
            return;
        }
        let what = Leaving {
            paths,
            ..Leaving::default()
        };
        self.inner.monitoring.add(what, false, false);
        self.inner.monitoring.kick.notify_one();
    }

    pub fn came_back(&self, units: &[String]) -> bool {
        let units: HashSet<&str> = units.iter().map(String::as_str).collect();
        self.inner.monitoring.edit(|d| {
            d.gone
                .retain(|g| !(g.whole_album && g.what.paths.iter().any(|p| covered(p, &units))));
            let mut again = false;
            for s in &mut d.stops {
                let before = s.paths.len();
                s.paths.retain(|p| !covered(p, &units));
                if before > 0 && s.paths.is_empty() && s.state != State::Starting {
                    s.state = State::Starting;
                    s.failed = false;
                    again = true;
                }
            }
            again
        })
    }

    pub fn monitor_again(&self, album: i64) {
        self.inner.monitoring.edit(|d| {
            d.stops.retain(|s| s.album != album);
            d.stops.push(Stop {
                album,
                mbid: String::new(),
                paths: Vec::new(),
                state: State::Starting,
                since_ms: now_ms(),
                failed: false,
            });
        });
    }

    pub async fn tell(&self, wait: Duration) -> bool {
        let told = tokio::time::timeout(wait, self.inner.tell_all())
            .await
            .unwrap_or(false);
        if !told {
            self.inner.monitoring.not_told();
            self.inner.monitoring.kick.notify_one();
        }
        told
    }

    pub fn has_to_monitor_again(&self) -> bool {
        let waiting = self.inner.monitoring.to_send();
        waiting.iter().any(|s| s.state == State::Starting)
    }

    pub fn not_told_to_stop(&self) -> HashSet<String> {
        if !self.inner.configured() {
            return HashSet::new();
        }
        let data = lock(&self.inner.monitoring.data);
        let gone = data.gone.iter().filter(|g| g.failed && !g.planned);
        let stops = data
            .stops
            .iter()
            .filter(|s| s.failed && s.state == State::Stopping);
        let mut all = HashSet::new();
        for path in gone
            .flat_map(|g| &g.what.paths)
            .chain(stops.flat_map(|s| &s.paths))
        {
            let mut at = path.as_str();
            while !at.is_empty() && all.insert(at.to_owned()) {
                at = parent(at);
            }
        }
        all
    }

    pub async fn removal(&self, what: Leaving) -> Result<Removal, LidarrError> {
        let Ok(client) = self.inner.client() else {
            return Ok(Removal::default());
        };
        self.inner.look_ahead(&client, what).await
    }
}

impl Inner {
    async fn exists(
        &self,
        paths: Vec<String>,
        trash_too: bool,
    ) -> Result<HashSet<String>, LidarrError> {
        let root = self.music_root.clone();
        crate::fsutil::off(move || {
            let there: HashSet<String> = paths
                .into_iter()
                .filter(|p| crate::fsutil::there(&root.join(p)))
                .collect();
            let trash = || [TRASH_DIR, OLD_DIR].iter().any(|d| root.join(d).is_dir());
            if trash_too && there.is_empty() && !trash() {
                return Err(FileError::NoAnswer);
            }
            Ok(there)
        })
        .await
        .map_err(|e| LidarrError::Failed(e.to_string()))
    }

    async fn owners(
        &self,
        client: &Client,
        what: &Leaving,
        root: &str,
    ) -> Result<(Vec<i64>, Vec<i64>), LidarrError> {
        let artists: Vec<Artist> = client.get_max("/artist", discover::BIG_ANSWER).await?;
        let holds = |a: &Artist| {
            model::map_to_library(root, &a.path)
                .filter(|dir| !dir.is_empty())
                .is_some_and(|dir| {
                    let dir = HashSet::from([dir.as_str()]);
                    what.paths.iter().any(|p| covered(p, &dir))
                })
        };
        let wanted = fold(&what.artist);
        let by_folder = artists.iter().filter(|a| holds(a)).map(|a| a.id).collect();
        let by_name = artists
            .iter()
            .filter(|a| !wanted.is_empty() && fold(&a.artist_name) == wanted)
            .map(|a| a.id)
            .collect();
        Ok((by_folder, by_name))
    }

    async fn find(
        &self,
        client: &Client,
        what: &Leaving,
        whole_album: bool,
    ) -> Result<(Vec<Found>, bool), LidarrError> {
        let roots: Vec<model::RootFolder> = client.get("/rootfolder").await?;
        let root = self
            .chosen_root(&roots)
            .ok_or_else(|| LidarrError::Failed("Lidarr has no root folder".into()))?;
        let paths: HashSet<&str> = what.paths.iter().map(String::as_str).collect();
        let mut ids: Vec<i64> = Vec::new();
        if whole_album {
            ids = lock(&self.store)
                .entries
                .iter()
                .filter(|e| {
                    e.library_dir
                        .as_deref()
                        .filter(|dir| !dir.is_empty())
                        .is_some_and(|dir| what.paths.iter().all(|p| album_dir(parent(p)) == dir))
                })
                .filter_map(|e| e.album_id)
                .collect();
        }
        let mut namesake = false;
        if ids.is_empty() {
            let (by_folder, by_name) = self.owners(client, what, &root).await?;
            for artist in &by_folder {
                let files: Vec<model::TrackFile> = client
                    .get_max(
                        &format!("/trackfile?artistId={artist}"),
                        discover::BIG_ANSWER,
                    )
                    .await?;
                ids.extend(
                    files
                        .iter()
                        .filter(|f| {
                            model::map_to_library(&root, &f.path)
                                .is_some_and(|p| paths.contains(p.as_str()))
                        })
                        .map(|f| f.album_id),
                );
            }
            if whole_album && ids.is_empty() {
                let mut owners = by_folder;
                owners.extend(by_name);
                owners.sort_unstable();
                owners.dedup();
                for artist in owners {
                    let albums: Vec<Album> = client
                        .get_max(&format!("/album?artistId={artist}"), discover::BIG_ANSWER)
                        .await?;
                    for a in &albums {
                        namesake |= a.monitored && fold(&a.title) == fold(&what.title);
                        if a.has_release(&what.release) {
                            ids.push(a.id);
                        }
                    }
                }
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let mut found = Vec::new();
        for id in ids {
            let Some(album) = client
                .get_if_there::<Album>(&format!("/album/{id}"))
                .await?
            else {
                continue;
            };
            let files: Vec<model::TrackFile> =
                client.get(&format!("/trackfile?albumId={id}")).await?;
            let files = files
                .iter()
                .map(|f| model::map_to_library(&root, &f.path))
                .collect();
            found.push(Found { album, files });
        }
        Ok((found, namesake))
    }

    async fn stays_elsewhere(
        &self,
        what: &Leaving,
        album: &Album,
        files: &[String],
    ) -> Result<bool, LidarrError> {
        let paths: HashSet<&str> = what.paths.iter().map(String::as_str).collect();
        let mut others: Vec<String> = files.to_vec();
        if let Some(library) = &self.library {
            let index = library.raw_index();
            for a in &index.albums {
                let same_name = fold(&a.title) == fold(&what.title)
                    && fold(&a.artist_name) == fold(&what.artist);
                if same_name || album.has_release(&a.mb_album) {
                    others.extend(a.tracks.iter().map(|t| t.uri.clone()));
                }
            }
        }
        others.retain(|p| !paths.contains(p.as_str()));
        Ok(!self.exists(others, false).await?.is_empty())
    }

    async fn look_ahead(&self, client: &Client, what: Leaving) -> Result<Removal, LidarrError> {
        let (found, namesake) = self.find(client, &what, true).await?;
        let [Found { album, files }] = found.as_slice() else {
            return Ok(Removal {
                unsure: namesake || found.len() > 1,
                ..Removal::default()
            });
        };
        let Some(files) = files else {
            return Ok(Removal {
                unsure: album.monitored,
                ..Removal::default()
            });
        };
        if self.stays_elsewhere(&what, album, files).await? {
            return Ok(Removal {
                other_copy: album.monitored,
                ..Removal::default()
            });
        }
        Ok(Removal {
            monitored: album.monitored,
            request: self.has_open_request(album),
            ..Removal::default()
        })
    }

    fn has_open_request(&self, album: &Album) -> bool {
        let ids = self.requests_for(album, 0, u64::MAX);
        let store = lock(&self.store);
        ids.iter()
            .filter_map(|id| store.get(id))
            .any(|e| !e.rescanned)
    }

    fn requests_for(&self, album: &Album, after_ms: u64, until_ms: u64) -> Vec<String> {
        lock(&self.store)
            .entries
            .iter()
            .filter(|e| live(e) && (after_ms..=until_ms).contains(&e.at_ms))
            .filter(|e| {
                e.album_id == Some(album.id) || e.id.eq_ignore_ascii_case(&album.foreign_album_id)
            })
            .map(|e| e.id.clone())
            .collect()
    }

    async fn decide(&self, client: &Client, g: &Gone) -> Result<Vec<Stop>, LidarrError> {
        let back = self.exists(g.what.paths.clone(), true).await?;
        if g.whole_album && !back.is_empty() {
            return Ok(Vec::new());
        }
        let (found, _) = self.find(client, &g.what, g.whole_album).await?;
        if g.whole_album && found.len() != 1 {
            return Ok(Vec::new());
        }
        let held = self.monitoring.in_trash();
        let mut held: HashSet<&str> = held.iter().map(String::as_str).collect();
        held.extend(g.what.paths.iter().map(String::as_str));
        let mut stops = Vec::new();
        for Found { album, files } in found {
            let Some(mut files) = files else { continue };
            if !self.exists(files.clone(), true).await?.is_empty() {
                continue;
            }
            if g.whole_album {
                if self.stays_elsewhere(&g.what, &album, &files).await? {
                    continue;
                }
                files.retain(|f| covered(f, &held));
                if files.is_empty() {
                    files.clone_from(&g.what.paths);
                }
            } else if files.is_empty() || !files.iter().all(|f| covered(f, &held)) {
                continue;
            }
            if !self
                .requests_for(&album, g.since_ms.saturating_add(1), u64::MAX)
                .is_empty()
            {
                continue;
            }
            for id in self.requests_for(&album, 0, g.since_ms) {
                self.dismiss(&id)?;
            }
            let ours = lock(&self.monitoring.data)
                .stops
                .iter()
                .any(|s| s.album == album.id);
            if album.monitored || ours {
                stops.push(Stop {
                    album: album.id,
                    mbid: album.foreign_album_id.to_ascii_lowercase(),
                    paths: files,
                    state: State::Stopping,
                    since_ms: g.since_ms,
                    failed: false,
                });
            }
        }
        Ok(stops)
    }

    async fn wanted(&self, stop: &Stop) -> Result<bool, LidarrError> {
        let requested = lock(&self.store).entries.iter().any(|e| {
            live(e)
                && e.at_ms > stop.since_ms
                && (e.album_id == Some(stop.album) || e.id.eq_ignore_ascii_case(&stop.mbid))
        });
        Ok(requested || !self.exists(stop.paths.clone(), true).await?.is_empty())
    }

    async fn send(&self, client: &Client, stop: &Stop) -> Result<(), LidarrError> {
        let same = |s: &Stop| s.album == stop.album && s.state == stop.state;
        let stopping = stop.state == State::Stopping;
        let mut on = !stopping || self.wanted(stop).await?;
        let mut sent = self.monitor(client, &[stop.album], on).await;
        if sent.is_ok() && !on && self.wanted(stop).await? {
            on = true;
            sent = self.monitor(client, &[stop.album], on).await;
        }
        if let Err(e) = sent {
            let path = format!("/album/{}", stop.album);
            if client.get_if_there::<Album>(&path).await?.is_some() {
                return Err(e);
            }
            self.monitoring.edit(|d| d.stops.retain(|s| !same(s)));
            return Ok(());
        }
        self.monitoring.edit(|d| {
            if on {
                d.stops.retain(|s| !same(s));
            } else {
                for s in d.stops.iter_mut().filter(|s| same(s)) {
                    s.state = State::Stopped;
                    s.failed = false;
                }
            }
        });
        Ok(())
    }

    async fn tell_all(&self) -> bool {
        let _one = self.monitoring.telling.lock().await;
        if self.monitoring.idle() {
            return true;
        }
        let Ok(client) = self.client() else {
            return false;
        };
        let gives_up = |e: &LidarrError| {
            tracing::debug!(error = %e, "Lidarr: could not change what it monitors");
            e.is_connection()
        };
        for g in self.monitoring.gone() {
            let stops = match self.decide(&client, &g).await {
                Ok(stops) => stops,
                Err(e) if gives_up(&e) => return false,
                Err(_) => continue,
            };
            self.monitoring.edit(|d| {
                d.gone.retain(|x| x.id != g.id);
                d.stops
                    .retain(|s| !stops.iter().any(|new| new.album == s.album));
                d.stops.extend(stops.iter().cloned());
                let over = d.stops.len().saturating_sub(MAX_STOPS);
                d.stops.drain(..over);
            });
        }
        for stop in self.monitoring.to_send() {
            if let Err(e) = self.send(&client, &stop).await
                && gives_up(&e)
            {
                return false;
            }
        }
        self.monitoring.idle()
    }
}

pub(super) async fn run(inner: Arc<Inner>) {
    let first = inner.slow * 2;
    let mut wait = first;
    loop {
        let told = inner.tell_all().await;
        if told {
            wait = first;
        } else {
            inner.monitoring.not_told();
        }
        tokio::select! {
            () = inner.monitoring.kick.notified() => wait = first,
            () = tokio::time::sleep(wait), if !told => wait = (wait * 2).min(LONGEST_WAIT),
        }
    }
}
