pub mod analyze;
mod atoms;
mod behind;
pub mod edit;
pub mod files;
mod id3;
pub mod journal;
pub mod link;
mod log;
pub mod naming;
pub mod parse;
mod refused;
mod sound;
pub mod suggest;
pub mod sync;
pub mod tags;
mod work;

use crate::fileerror::FileError;
use crate::fsutil::{WHOLE_FILE, off_within};
use crate::util::{count, lock};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tonearm_proto::tidy::{
    AlbumFix, Change, FixCandidate, Issue, IssueCount, Job, Lookup, NamePlan, Overview, Rename,
    RenameAlbum, SpellingGroup, Sure, TagRow, Tags, TidyAlbum, WorkStatus,
};

use self::analyze::Group;
use self::tags::Field;
use crate::library::model::{DbSong, fnv};
use crate::library::scan;
use crate::mpd::Client;
use crate::net::Fetcher;
use crate::stop::Stop;

const LOOKUPS_FILE: &str = "tidy-lookups.json";
const SAVE_EVERY: u32 = 10;
const RULES: u32 = 2;
const SIDES_READ: usize = 200;
const SIDES_WITHIN: Duration = Duration::from_secs(5);
pub struct Config {
    pub mpd: Option<Client>,
    pub music_root: Option<PathBuf>,
    pub state_dir: Option<PathBuf>,
    pub http: Arc<Fetcher>,
    pub musicbrainz: String,
    pub online: bool,
    pub lidarr: Option<crate::lidarr::Lidarr>,
    pub activity: Option<crate::engine::Handle>,
    pub duplicates: Option<Arc<crate::duplicates::Duplicates>>,
}

struct Scan {
    db_update: u64,
    tracks: u32,
    groups: Vec<Group>,
    spellings: Vec<SpellingGroup>,
}

#[derive(Debug, Clone)]
struct Found {
    tags: u32,
    state: Lookup,
    sure: Option<Sure>,
    swapped: bool,
    packed: Vec<u8>,
    note: Option<String>,
}

#[derive(Serialize, Deserialize)]
struct Stored {
    #[serde(default)]
    rules: u32,
    tags: u32,
    state: Lookup,
    candidates: Vec<FixCandidate>,
    note: Option<String>,
}

impl Found {
    fn new(tags: u32, state: Lookup, candidates: Vec<FixCandidate>, note: Option<String>) -> Self {
        let sure = candidates
            .first()
            .filter(|_| state == Lookup::Confident)
            .and_then(|c| Tidy::summed(tags, c.changes.clone()))
            .map(|s| s.0);
        Self {
            tags,
            state,
            sure,
            swapped: candidates.iter().any(|c| c.source == suggest::BY_SWAP),
            packed: Self::pack(&candidates),
            note,
        }
    }

    fn pack(candidates: &[FixCandidate]) -> Vec<u8> {
        if candidates.is_empty() {
            return Vec::new();
        }
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        match serde_json::to_writer(&mut out, candidates) {
            Ok(()) => out.finish().unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    fn candidates(&self) -> Vec<FixCandidate> {
        if self.packed.is_empty() {
            return Vec::new();
        }
        serde_json::from_reader(flate2::read::GzDecoder::new(self.packed.as_slice()))
            .unwrap_or_default()
    }
}

impl Serialize for Found {
    fn serialize<S: serde::Serializer>(&self, to: S) -> Result<S::Ok, S::Error> {
        Stored {
            rules: RULES,
            tags: self.tags,
            state: self.state,
            candidates: self.candidates(),
            note: self.note.clone(),
        }
        .serialize(to)
    }
}

impl From<Stored> for Found {
    fn from(s: Stored) -> Self {
        Self::new(s.tags, s.state, s.candidates, s.note)
    }
}

pub struct Tidy {
    cfg: Config,
    scan: tokio::sync::Mutex<Option<Arc<Scan>>>,
    last: Mutex<Option<Arc<Scan>>>,
    found: Mutex<HashMap<String, Found>>,
    job: Mutex<Job>,
    cancel: Stop,
    work: Arc<work::TidyJob>,
    late: Arc<crate::fsutil::Late>,
    #[cfg(test)]
    stall: AtomicBool,
    #[cfg(test)]
    hold: Arc<AtomicBool>,
    again: Mutex<work::Again>,
    listed: journal::Listed,
    run_log: Mutex<log::Log>,
    refused: refused::List,
    links: link::Links,
    bell: crate::fixes::Bell,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TidyError {
    NotFound,
    Unavailable(String),
    Busy(&'static str),
    Refused(String),
}

impl std::fmt::Display for TidyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotFound => f.write_str("that album is not in the library"),
            Self::Unavailable(why) => write!(f, "the library cannot be read: {why}"),
            Self::Busy(what) => f.write_str(what),
            Self::Refused(why) => f.write_str(why),
        }
    }
}

pub type AlbumFixes = (Vec<TidyAlbum>, Vec<(String, u32)>);

fn tags_of(g: &Group) -> u32 {
    let mut all = String::new();
    for s in &g.songs {
        for v in [
            &s.uri,
            &s.title,
            &s.artist,
            &s.album_artist,
            &s.album,
            &s.genre,
            &s.mb_track,
            &s.mb_album,
        ] {
            all.push_str(v);
            all.push('\u{1f}');
        }
        all.push_str(&format!("{}.{}.{:?};", s.disc, s.track, s.year));
        if !s.mb_album_artist.is_empty() {
            all.push_str(&s.mb_album_artist);
            all.push('\u{1e}');
        }
    }
    fnv(&all)
}

impl Tidy {
    pub fn new(cfg: Config) -> Arc<Self> {
        let stored: HashMap<String, Stored> = cfg
            .state_dir
            .as_ref()
            .map(|d| crate::fsutil::load_json(&d.join(LOOKUPS_FILE)))
            .unwrap_or_default();
        let found: HashMap<String, Found> = stored
            .into_iter()
            .filter(|(_, f)| f.rules == RULES || f.state == Lookup::Confident)
            .filter(|(_, f)| {
                f.candidates
                    .iter()
                    .all(|c| c.changes.iter().all(edit::fits))
            })
            .map(|(id, f)| (id, f.into()))
            .collect();
        let again = work::Again::load(cfg.state_dir.as_ref());
        Arc::new(Self {
            work: Arc::new(work::TidyJob::resumed(again.status())),
            late: Arc::default(),
            #[cfg(test)]
            stall: AtomicBool::new(false),
            #[cfg(test)]
            hold: Arc::default(),
            again: Mutex::new(again),
            refused: refused::List::load(cfg.state_dir.as_deref()),
            links: link::Links::load(cfg.state_dir.as_deref()),
            cfg,
            scan: tokio::sync::Mutex::new(None),
            last: Mutex::new(None),
            found: Mutex::new(found),
            run_log: Mutex::default(),
            job: Mutex::new(Job::default()),
            cancel: Stop::default(),
            listed: journal::Listed::default(),
            bell: crate::fixes::Bell::default(),
        })
    }

    pub fn work_status(&self) -> tokio::sync::watch::Receiver<WorkStatus> {
        self.work.subscribe()
    }

    pub fn run_log(&self, after: u64) -> tonearm_proto::tidy::RunLog {
        lock(&self.run_log).after(after)
    }

    pub fn older_changes(&self, before: u64) -> Vec<tonearm_proto::tidy::BatchInfo> {
        self.cfg
            .state_dir
            .as_ref()
            .map(|d| journal::Journal::new(d, &self.listed).older(before))
            .unwrap_or_default()
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u32> {
        self.bell.subscribe()
    }

    fn to_fix_view(&self, g: &Group) -> Option<TidyAlbum> {
        if g.issues.is_empty() {
            return None;
        }
        Some(self.album_view(g)).filter(TidyAlbum::to_fix)
    }

    pub async fn to_fix(&self) -> Result<(u32, u32), TidyError> {
        let s = self.scan().await?;
        let albums = s.groups.iter().filter_map(|g| self.to_fix_view(g)).count();
        let files = tokio::task::spawn_blocking(move || naming::plan(&s.groups).renames.len())
            .await
            .map_err(|e| TidyError::Unavailable(e.to_string()))?;
        Ok((count(albums), count(files)))
    }

    pub async fn album_to_fix(
        &self,
        files: std::collections::HashSet<String>,
    ) -> Result<Option<AlbumFixes>, TidyError> {
        let Some(s) = lock(&self.last).clone() else {
            return Ok(None);
        };
        let mine: Vec<&Group> = s
            .groups
            .iter()
            .filter(|g| g.songs.iter().any(|song| files.contains(&song.uri)))
            .collect();
        let tags = mine.iter().filter_map(|g| self.to_fix_view(g)).collect();
        let ids: std::collections::HashSet<String> = mine.iter().map(|g| g.id.clone()).collect();
        let names = tokio::task::spawn_blocking(move || {
            let mut per: std::collections::BTreeMap<String, u32> =
                std::collections::BTreeMap::new();
            for r in naming::plan(&s.groups).renames {
                if ids.contains(&r.album) {
                    *per.entry(r.album).or_default() += 1;
                }
            }
            per.into_iter().collect()
        })
        .await
        .map_err(|e| TidyError::Unavailable(e.to_string()))?;
        Ok(Some((tags, names)))
    }

    async fn scan(&self) -> Result<Arc<Scan>, TidyError> {
        let unavailable = |e: &dyn std::fmt::Display| TidyError::Unavailable(e.to_string());
        let client = self
            .cfg
            .mpd
            .as_ref()
            .ok_or_else(|| TidyError::Unavailable("no player".into()))?;
        let mut kept = self.scan.lock().await;
        let mut conn = client.connect().await.map_err(|e| unavailable(&e))?;
        let stats = scan::parse_stats(&conn.command("stats").await.map_err(|e| unavailable(&e))?);
        if let Some(s) = kept.as_ref()
            && s.db_update == stats.db_update
        {
            return Ok(s.clone());
        }
        let (songs, stats) = scan::read_all(&mut conn)
            .await
            .map_err(|e| unavailable(&e))?;
        let tracks = count(songs.len());
        let (groups, spellings) = tokio::task::spawn_blocking(move || analyze::analyze(songs))
            .await
            .map_err(|e| unavailable(&e))?;
        let s = Arc::new(Scan {
            db_update: stats.db_update,
            tracks,
            groups,
            spellings,
        });
        *kept = Some(s.clone());
        *lock(&self.last) = Some(s.clone());
        Ok(s)
    }

    fn spellings_left(&self, s: &Scan) -> Vec<SpellingGroup> {
        let merges = self.work.line();
        let left = s.spellings.iter().filter(|g| {
            g.names
                .first()
                .is_none_or(|n| !merges.hides(&analyze::spelling_key(&n.name)))
        });
        left.cloned().collect()
    }

    async fn forget_scan(&self) {
        *self.scan.lock().await = None;
        *lock(&self.last) = None;
        self.bell.ring();
    }

    fn lookup_of(&self, g: &Group) -> Option<Found> {
        lock(&self.found)
            .get(&g.id)
            .filter(|f| f.tags == tags_of(g))
            .cloned()
    }

    fn sure_of(g: &Group, f: &Found) -> Option<(Sure, Vec<Change>)> {
        (f.state == Lookup::Confident && f.tags == tags_of(g)).then_some(())?;
        let changes = f.candidates().into_iter().next()?.changes;
        Self::summed(f.tags, changes)
    }

    fn track_artist(g: &Group, found: Option<&Found>) -> Option<FixCandidate> {
        if found.is_some_and(|f| f.swapped && f.tags == tags_of(g)) {
            return None;
        }
        suggest::from_track_artist(g)
    }

    fn sure(g: &Group, found: Option<&Found>) -> Option<Sure> {
        if let Some(c) = suggest::from_titles(g) {
            return Self::summed(tags_of(g), c.changes).map(|s| s.0);
        }
        match suggest::from_garbled(g) {
            Some(c) if c.confident => Self::summed(tags_of(g), c.changes).map(|s| s.0),
            _ => found
                .filter(|f| f.state == Lookup::Confident && f.tags == tags_of(g))
                .and_then(|f| f.sure.clone())
                .or_else(|| {
                    let c = Self::track_artist(g, found)?;
                    Self::summed(tags_of(g), c.changes).map(|s| s.0)
                }),
        }
    }

    fn certain(g: &Group, found: Option<&Found>) -> Option<(Sure, Vec<Change>)> {
        if let Some(c) = suggest::from_titles(g) {
            return Self::summed(tags_of(g), c.changes);
        }
        match suggest::from_garbled(g) {
            Some(c) if c.confident => Self::summed(tags_of(g), c.changes),
            _ => found.and_then(|f| Self::sure_of(g, f)).or_else(|| {
                let c = Self::track_artist(g, found)?;
                Self::summed(tags_of(g), c.changes)
            }),
        }
    }

    fn summed(tags: u32, changes: Vec<Change>) -> Option<(Sure, Vec<Change>)> {
        if changes.is_empty() {
            return None;
        }
        let mut adds = BTreeSet::new();
        let mut replaces = BTreeSet::new();
        let mut all = tags.to_string();
        for c in &changes {
            all.push_str(&format!("|{}|{}|{}", c.file, c.field, c.new));
            if !c.field.starts_with("MusicBrainz") {
                if c.old.is_empty() {
                    adds.insert(c.field.clone());
                } else {
                    replaces.insert(c.field.clone());
                }
            }
        }
        let files: BTreeSet<&str> = changes.iter().map(|c| c.file.as_str()).collect();
        let sure = Sure {
            version: fnv(&all),
            files: count(files.len()),
            adds: adds.difference(&replaces).cloned().collect(),
            replaces: replaces.into_iter().collect(),
        };
        Some((sure, changes))
    }

    fn album_view(&self, g: &Group) -> TidyAlbum {
        let found = self.lookup_of(g);
        let refused = self.refused.of(g);
        TidyAlbum {
            id: g.id.clone(),
            artist: g.filing_artist().to_owned(),
            title: g.album.clone(),
            folder: g.dir.clone(),
            tracks: count(g.songs.len()),
            issues: g.issues.iter().copied().collect(),
            sure: match refused {
                Some(_) => None,
                None => Self::sure(g, found.as_ref()),
            },
            refused,
            lookup: found.map(|f| f.state).unwrap_or_default(),
        }
    }

    pub async fn tags(&self, files: &[String]) -> Result<Tags, TidyError> {
        let s = self.scan().await?;
        let known: HashMap<&str, &DbSong> = s
            .groups
            .iter()
            .flat_map(|g| &g.songs)
            .map(|s| (s.uri.as_str(), s))
            .collect();
        let mut rows: Vec<TagRow> = files
            .iter()
            .filter_map(|f| known.get(f.as_str()))
            .map(|s| edit::row_of(s))
            .collect();
        self.add_sides(&mut rows).await;
        let ready = self.ready().await;
        Ok(Tags {
            writable: ready.is_ok(),
            why: ready.err().map(|e| e.to_string()).unwrap_or_default(),
            rows,
        })
    }

    async fn add_sides(&self, rows: &mut [TagRow]) {
        let Some(root) = self.cfg.music_root.clone() else {
            return;
        };
        let unnumbered: Vec<String> = rows
            .iter()
            .filter(|r| r.track == 0)
            .take(SIDES_READ)
            .map(|r| r.file.clone())
            .collect();
        if unnumbered.is_empty() {
            return;
        }
        let read = off_within(SIDES_WITHIN, move || {
            let side = |uri: String| {
                let path = files::file(&root, &uri).ok()?;
                let values = tags::read(&path, &[Field::Track]).ok()?;
                let text = values.into_iter().next()?.1.into_iter().next()?;
                Some((uri, crate::text::visible(&text).trim().to_owned()))
            };
            let sides = unnumbered.into_iter().filter_map(side);
            Ok::<_, FileError>(sides.collect::<HashMap<String, String>>())
        });
        let mut sides = read.await.unwrap_or_default();
        for row in rows {
            row.track_text = sides.remove(&row.file).unwrap_or_default();
        }
    }

    pub async fn overview(&self) -> Result<Overview, TidyError> {
        let s = self.scan().await?;
        let mut counts: BTreeMap<Issue, u32> = BTreeMap::new();
        for g in &s.groups {
            for i in &g.issues {
                *counts.entry(*i).or_default() += 1;
            }
        }
        let mut albums: Vec<TidyAlbum> = s
            .groups
            .iter()
            .filter(|g| !g.issues.is_empty())
            .map(|g| self.album_view(g))
            .collect();
        albums.sort_by_key(|a| a.issues == [Issue::MbId]);
        Ok(Overview {
            tracks: s.tracks,
            scanned: count(s.groups.len()),
            counts: counts
                .into_iter()
                .map(|(issue, albums)| IssueCount { issue, albums })
                .collect(),
            albums,
            spellings: self.spellings_left(&s),
            job: lock(&self.job).clone(),
            online: self.cfg.online,
        })
    }

    pub async fn album(&self, id: &str) -> Result<AlbumFix, TidyError> {
        let s = self.scan().await?;
        let g = s
            .groups
            .iter()
            .find(|g| g.id == id)
            .ok_or(TidyError::NotFound)?;
        let found = self.lookup_of(g);
        let mut candidates = found.as_ref().map(Found::candidates).unwrap_or_default();
        if !candidates.first().is_some_and(|c| c.confident) {
            candidates.splice(0..0, Self::track_artist(g, found.as_ref()));
        }
        candidates.extend(suggest::from_garbled(g));
        candidates.extend(suggest::from_contact(g));
        if let Some(c) = suggest::from_names(g)
            && candidates.iter().all(|o| o.changes != c.changes)
        {
            candidates.push(c);
        }
        Ok(AlbumFix {
            album: self.album_view(g),
            version: Self::version(g, &candidates),
            files: g.songs.iter().map(|s| s.uri.clone()).collect(),
            candidates,
            note: found.and_then(|f| f.note),
        })
    }

    async fn look_up(&self, g: &Group) {
        let tags = tags_of(g);
        let put = |state, candidates, note| {
            lock(&self.found).insert(g.id.clone(), Found::new(tags, state, candidates, note));
        };
        put(Lookup::Searching, Vec::new(), None);
        match suggest::online(&self.cfg.http, &self.cfg.musicbrainz, g).await {
            Ok(c) => {
                let state = match c.first() {
                    None => Lookup::Nothing,
                    Some(first) if first.confident => Lookup::Confident,
                    Some(_) if c.iter().all(|c| c.changes.is_empty()) => Lookup::Nothing,
                    Some(_) => Lookup::Choose,
                };
                put(state, c, None);
            }
            Err(e) => put(
                Lookup::Not,
                Vec::new(),
                Some(if crate::net::fetch::is_busy(&e) {
                    crate::net::fetch::plain("MusicBrainz", &e)
                } else {
                    format!("MusicBrainz could not be asked: {e}")
                }),
            ),
        }
    }

    async fn save(&self) {
        let Some(dir) = &self.cfg.state_dir else {
            return;
        };
        let mut found = lock(&self.found).clone();
        found.retain(|_, f| !matches!(f.state, Lookup::Searching | Lookup::Not));
        let file = dir.join(LOOKUPS_FILE);
        let saved = crate::fsutil::off(move || {
            crate::fsutil::save_json(&file, &found, 0o640).map_err(FileError::from)
        })
        .await;
        if let Err(e) = saved {
            tracing::warn!(error = %e, "cannot save the tag suggestions");
        }
    }

    pub async fn search(self: &Arc<Self>, id: &str) -> Result<(), TidyError> {
        if !self.cfg.online {
            return Err(TidyError::Busy("online lookups are switched off"));
        }
        let s = self.scan().await?;
        let i = s
            .groups
            .iter()
            .position(|g| g.id == id)
            .ok_or(TidyError::NotFound)?;
        if self
            .lookup_of(&s.groups[i])
            .is_some_and(|f| f.state == Lookup::Searching)
        {
            return Ok(());
        }
        let this = self.clone();
        tokio::spawn(async move {
            this.look_up(&s.groups[i]).await;
            this.save().await;
            this.bell.ring();
        });
        Ok(())
    }

    pub async fn start_all(self: &Arc<Self>) -> Result<(), TidyError> {
        if !self.cfg.online {
            return Err(TidyError::Busy("online lookups are switched off"));
        }
        let s = self.scan().await?;
        let todo: Vec<usize> = (0..s.groups.len())
            .filter(|i| {
                let g = &s.groups[*i];
                g.issues.iter().any(|i| *i != Issue::Spelling)
                    && self.lookup_of(g).is_none_or(|f| f.state == Lookup::Not)
            })
            .collect();
        {
            let mut job = lock(&self.job);
            if job.running {
                return Err(TidyError::Busy("the lookup is already running"));
            }
            self.cancel.reset();
            *job = Job {
                running: true,
                stopping: false,
                done: 0,
                total: count(todo.len()),
                current: String::new(),
            };
        }
        let this = self.clone();
        tokio::spawn(async move {
            for (n, i) in todo.into_iter().enumerate() {
                if this.cancel.asked() {
                    break;
                }
                let g = &s.groups[i];
                lock(&this.job).current = format!("{} · {}", g.filing_artist(), g.album);
                if this.cancel.unless(this.look_up(g)).await.is_none() {
                    lock(&this.found).remove(&g.id);
                    break;
                }
                let done = count(n + 1);
                lock(&this.job).done = done;
                if done.is_multiple_of(SAVE_EVERY) {
                    this.save().await;
                }
            }
            this.save().await;
            {
                let mut job = lock(&this.job);
                job.running = false;
                job.stopping = false;
                job.current.clear();
            }
            this.bell.ring();
        });
        Ok(())
    }

    pub fn cancel_all(&self) {
        {
            let mut job = lock(&self.job);
            self.cancel.ask();
            job.stopping = job.running;
        }
        self.bell.ring();
    }

    pub async fn names(&self) -> Result<NamePlan, TidyError> {
        let s = self.scan().await?;
        let root = self.cfg.music_root.clone();
        off_within(WHOLE_FILE, move || {
            let plan = naming::plan(&s.groups);
            Ok::<_, FileError>(NamePlan {
                renames: count(plan.renames.len()),
                ok: plan.ok,
                blocked: plan.blocked_files(),
                others: root.map_or(0, |r| other_files(&r, &plan)),
                folders: count(plan.folders()),
                albums: renamed_albums(&s.groups, &plan),
                blocked_items: plan.blocked,
            })
        })
        .await
        .map_err(|e| TidyError::Unavailable(e.to_string()))
    }

    pub async fn renames_of(&self, id: &str) -> Result<Vec<Rename>, TidyError> {
        let s = self.scan().await?;
        let id = id.to_owned();
        tokio::task::spawn_blocking(move || {
            let mut files = naming::plan(&s.groups).renames;
            files.retain(|r| r.album == id);
            files
        })
        .await
        .map_err(|e| TidyError::Unavailable(e.to_string()))
    }
}

fn renamed_albums(groups: &[Group], plan: &naming::Plan) -> Vec<RenameAlbum> {
    let known: HashMap<&str, &Group> = groups.iter().map(|g| (g.id.as_str(), g)).collect();
    let parent = |p: &str| p.rsplit_once('/').map_or("", |p| p.0).to_owned();
    let mut albums: BTreeMap<&str, RenameAlbum> = BTreeMap::new();
    for r in &plan.renames {
        let Some(g) = known.get(r.album.as_str()) else {
            continue;
        };
        let album = albums.entry(&r.album).or_insert_with(|| RenameAlbum {
            id: r.album.clone(),
            artist: g.filing_artist().to_owned(),
            title: g.album.clone(),
            from: parent(&r.from),
            folder: parent(&r.to),
            files: 0,
        });
        album.files += 1;
        while !album.from.is_empty() && !r.from.starts_with(&format!("{}/", album.from)) {
            album.from = parent(&album.from);
        }
    }
    let mut albums: Vec<RenameAlbum> = albums.into_values().collect();
    albums.sort_by_cached_key(|a| (a.artist.to_lowercase(), a.title.to_lowercase()));
    albums
}

fn other_files(root: &std::path::Path, plan: &naming::Plan) -> u32 {
    let mut albums: BTreeMap<&str, Vec<(String, String)>> = BTreeMap::new();
    for r in &plan.renames {
        albums
            .entry(&r.album)
            .or_default()
            .push((r.from.clone(), r.to.clone()));
    }
    count(
        albums
            .values()
            .map(|moves| files::companions(root, moves).len())
            .sum(),
    )
}

#[cfg(test)]
mod tests {
    use super::analyze::{analyze, tests::song};
    use super::*;

    #[tokio::test]
    async fn checking_an_album_never_waits_for_a_scan_that_runs() {
        let tidy = Tidy::new(Config {
            mpd: None,
            music_root: None,
            state_dir: None,
            http: crate::net::Fetcher::new(None),
            musicbrainz: String::new(),
            online: false,
            lidarr: None,
            activity: None,
            duplicates: None,
        });
        let files: std::collections::HashSet<String> = ["A/B/01.flac".to_owned()].into();
        assert!(
            tidy.album_to_fix(files.clone()).await.unwrap().is_none(),
            "not scanned yet"
        );
        let mut one = song("A/B/01.flac", "A", "B", 1, "One");
        one.genre.clear();
        let (groups, spellings) = analyze(vec![one]);
        *lock(&tidy.last) = Some(Arc::new(Scan {
            db_update: 1,
            tracks: 1,
            groups,
            spellings,
        }));
        let scanning = tidy.scan.lock().await;
        let answer =
            tokio::time::timeout(std::time::Duration::from_secs(1), tidy.album_to_fix(files))
                .await
                .expect("answers while a scan holds its lock")
                .unwrap()
                .expect("from the last scan");
        drop(scanning);
        assert_eq!(answer.0.len(), 1, "the album without a genre is to fix");
        assert_eq!(answer.0[0].tracks, 1);
    }

    #[test]
    fn a_confident_match_says_what_it_adds_and_replaces() {
        let g = analyze(vec![song("A/B/1.flac", "One", "B", 1, "A")])
            .0
            .remove(0);
        let change = |field: &str, old: &str| Change {
            file: "A/B/1.flac".into(),
            field: field.into(),
            old: old.into(),
            new: "new".into(),
        };
        let with = |state: Lookup, changes: Vec<Change>| {
            Found::new(
                tags_of(&g),
                state,
                vec![FixCandidate {
                    source: String::new(),
                    label: String::new(),
                    release: None,
                    confident: true,
                    changes,
                }],
                None,
            )
        };
        let all = vec![
            change("Genre", ""),
            change("Year", "1998"),
            change("MusicBrainz album id", ""),
        ];
        let found = with(Lookup::Confident, all.clone());
        let (sure, changes) = Tidy::sure_of(&g, &found).expect("sure");
        assert_eq!(
            (sure.adds.clone(), sure.replaces.clone()),
            (vec!["Genre".to_owned()], vec!["Year".to_owned()])
        );
        assert_eq!(changes.len(), 3);
        assert_eq!(
            Tidy::sure(&g, Some(&found)),
            Some(sure.clone()),
            "the list and the fix agree"
        );

        let mut other = all.clone();
        other[0].new = "other".into();
        let again = Tidy::sure_of(&g, &with(Lookup::Confident, other))
            .expect("sure")
            .0;
        assert_ne!(
            again.version, sure.version,
            "another answer is another version"
        );

        let nothing = with(Lookup::Confident, Vec::new());
        assert!(Tidy::sure_of(&g, &nothing).is_none(), "nothing to write");
        assert_eq!(Tidy::sure(&g, Some(&nothing)), None);
        let choose = with(Lookup::Choose, all);
        assert!(Tidy::sure_of(&g, &choose).is_none());
        assert_eq!(Tidy::sure(&g, Some(&choose)), None);
        let mut stale = found.clone();
        stale.tags = stale.tags.wrapping_add(1);
        assert_eq!(Tidy::sure(&g, Some(&stale)), None, "the tags changed since");
    }

    fn looked_up(tracks: usize) -> Found {
        let candidates = (0..3)
            .map(|c| FixCandidate {
                source: "MusicBrainz search".into(),
                label: format!("An Album Title Of Usual Length ({}, CD)", 2000 + c),
                release: None,
                confident: c == 0,
                changes: (1..=tracks)
                    .flat_map(|t| {
                        ["Title", "Artist", "Album", "Album artist", "Year"].map(|field| Change {
                            file: format!("Some Artist/An Album Title/{t:02} - A Song.flac"),
                            field: field.into(),
                            old: "an older value".into(),
                            new: format!("A Value Of Usual Length {c}"),
                        })
                    })
                    .collect(),
            })
            .collect();
        Found::new(7, Lookup::Confident, candidates, Some("a note".into()))
    }

    #[test]
    fn a_stored_lookup_is_held_in_a_small_part_of_its_text() {
        let found = looked_up(12);
        let text = serde_json::to_vec(&found).expect("text").len();
        assert!(
            found.packed.len() * 8 < text,
            "{} bytes held for {text} bytes of text",
            found.packed.len()
        );
        assert!(
            Found::new(1, Lookup::Nothing, Vec::new(), None)
                .packed
                .is_empty()
        );
    }

    #[test]
    fn a_stored_lookup_is_saved_as_it_was_found() {
        let found = looked_up(3);
        let text = serde_json::to_string(&found).expect("text");
        let read: serde_json::Value = serde_json::from_str(&text).expect("json");
        assert_eq!(read["tags"], 7);
        assert_eq!(read["state"], "confident");
        assert_eq!(read["note"], "a note");
        assert_eq!(read["candidates"].as_array().map(Vec::len), Some(3));
        assert_eq!(
            read["candidates"][1]["changes"][0]["new"],
            "A Value Of Usual Length 1"
        );
        let back: Found = serde_json::from_str::<Stored>(&text).expect("back").into();
        assert_eq!(back.candidates(), found.candidates());
        assert_eq!(back.candidates().len(), 3);
        assert_eq!(
            (back.tags, back.state, &back.note),
            (7, found.state, &found.note)
        );
        assert_eq!(back.sure, found.sure);
        assert!(back.sure.is_some());
    }

    #[test]
    fn an_answer_found_under_older_rules_is_asked_for_again() {
        let dir = std::env::temp_dir().join(format!("tonearm-rules-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let old = |state: &str| serde_json::json!({"tags": 1, "state": state, "candidates": [], "note": null});
        let now = Found::new(1, Lookup::Nothing, Vec::new(), None);
        let all = serde_json::json!({"nothing": old("nothing"), "choose": old("choose"),
            "certain": old("confident"), "now": now});
        std::fs::write(dir.join(LOOKUPS_FILE), all.to_string()).unwrap();
        let tidy = Tidy::new(Config {
            mpd: None,
            music_root: None,
            state_dir: Some(dir.clone()),
            http: crate::net::Fetcher::new(None),
            musicbrainz: String::new(),
            online: false,
            lidarr: None,
            activity: None,
            duplicates: None,
        });
        let mut kept: Vec<String> = lock(&tidy.found).keys().cloned().collect();
        kept.sort();
        std::fs::remove_dir_all(dir).unwrap();
        assert_eq!(kept, ["certain", "now"]);
    }

    #[test]
    fn an_album_artist_the_folder_confirms_is_ready_without_a_lookup() {
        let mut s = song("!!!/2004 - Louden/1.flac", "!!!", "Louden", 1, "A");
        s.album_artist.clear();
        let g = analyze(vec![s.clone()]).0.remove(0);
        let sure = Tidy::sure(&g, None).expect("listed as ready");
        assert_eq!(sure.adds, ["Album artist"]);
        let (written, _) = Tidy::certain(&g, None).expect("written");
        assert_eq!(written, sure, "the list and the fix agree");

        let before = tags_of(&g);
        s.mb_album_artist = "another".into();
        let g = analyze(vec![s]).0.remove(0);
        assert_ne!(tags_of(&g), before, "a written artist id is a new state");
    }

    #[test]
    fn an_album_known_as_swapped_never_takes_the_artist_of_its_tracks() {
        let mut s = song(
            "!!!/2008 - Tin Roof/1.flac",
            "!!!",
            "Tin Roof",
            3,
            "Paper Boats",
        );
        s.album_artist.clear();
        let g = analyze(vec![s]).0.remove(0);
        assert!(
            Tidy::sure(&g, None).is_some(),
            "alone, nothing tells it apart"
        );
        let swapped = Found::new(
            tags_of(&g),
            Lookup::Choose,
            vec![FixCandidate {
                source: suggest::BY_SWAP.to_owned(),
                label: String::new(),
                release: None,
                confident: false,
                changes: Vec::new(),
            }],
            None,
        );
        assert_eq!(Tidy::sure(&g, Some(&swapped)), None, "kept from the list");
        assert!(Tidy::certain(&g, Some(&swapped)).is_none(), "and the fix");
    }
}
