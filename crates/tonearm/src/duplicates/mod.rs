pub mod audio;
pub mod detect;
pub mod norm;
mod orphans;
pub mod rank;
pub mod store;

use crate::util::{count, lock, now_ms};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use sha2::{Digest, Sha256};
use tonearm_proto::duplicates::{
    DupCopy, DupDone, DupGroup, DupItem, DupList, DupOverview, sort_groups,
};

use tonearm_proto::tidy::WorkStatus;
use tonearm_proto::{Severity, Source};

use self::detect::RawGroup;
pub use self::store::Renames;
use self::store::{Entry, List, Store};
use crate::engine::activity::{MAX_ITEMS, NewEntry};
use crate::fileerror::FileError;
use crate::fsutil::{WHOLE_FILE, must_be_off, off, off_within};
use crate::library::{self, model::Index};
use crate::tidy::journal::{Journal, Listed};
use crate::trash::{Bin, Preparing, Song, Steps, Task};

pub const ASIDE_DIR: &str = ".tonearm-removed";
const FROM: &str = "duplicates";
const FROM_REQUESTS: &str = "requests";
pub const MAX_PER_REQUEST: usize = store::MAX_ENTRIES;

pub struct Config {
    pub library: Option<library::Handle>,
    pub music_root: PathBuf,
    pub state_dir: Option<PathBuf>,
    pub mpd: Option<crate::mpd::Client>,
    pub trash: Arc<Bin>,
    pub activity: Option<crate::engine::Handle>,
}

struct Seen {
    copy: DupCopy,
    facts: rank::Facts,
    who: (String, String),
    key: Option<String>,
}

fn pick(facts: &[rank::Facts], among: &[usize]) -> (usize, String) {
    let of: Vec<rank::Facts> = among.iter().map(|&i| facts[i].clone()).collect();
    let (best, why) = rank::choose(&of);
    (among[best], why)
}

fn mark_identical(
    copies: &mut [DupCopy],
    keys: &[Option<String>],
    open: &[usize],
    keep: usize,
    facts: &[rank::Facts],
) {
    let mut sets: Vec<(String, Vec<usize>)> = Vec::new();
    for &i in open {
        let Some(k) = &keys[i] else { continue };
        match sets.iter_mut().find(|(key, _)| key == k) {
            Some((_, members)) => members.push(i),
            None => sets.push((k.clone(), vec![i])),
        }
    }
    let mut n = 0;
    for (_, members) in sets.iter().filter(|(_, m)| m.len() > 1) {
        n += 1;
        let kept = if members.contains(&keep) {
            keep
        } else {
            pick(facts, members).0
        };
        for &i in members {
            copies[i].same = n;
            copies[i].spare = i != kept;
        }
    }
}

#[derive(Clone)]
struct Detected {
    index: Arc<Index>,
    groups: Arc<Vec<RawGroup>>,
}

#[derive(Default)]
struct Check {
    running: bool,
    done: u32,
    total: u32,
}

#[derive(Default)]
struct Earlier {
    settled: bool,
    until_ms: u64,
    report: Option<(orphans::Found, Result<(), String>)>,
}

fn look(path: &std::path::Path) -> Option<orphans::Look> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    #[cfg(unix)]
    let changed = std::os::unix::fs::MetadataExt::ctime(&meta);
    #[cfg(not(unix))]
    let changed = 0;
    meta.is_file().then(|| orphans::Look {
        bytes: meta.len(),
        changed_ms: u64::try_from(changed).unwrap_or(0).saturating_mul(1000),
    })
}

pub struct Duplicates {
    library: Option<library::Handle>,
    root: PathBuf,
    state_dir: Option<PathBuf>,
    mpd: Option<crate::mpd::Client>,
    store: Store,
    detected: Mutex<Option<Detected>>,
    audio: Mutex<audio::Cache>,
    check: Mutex<Check>,
    hidden: Mutex<Option<Arc<HashSet<String>>>>,
    writing: tokio::sync::Mutex<()>,
    earlier: Mutex<Earlier>,
    trash: Arc<Bin>,
    bell: crate::fixes::Bell,
    activity: Option<crate::engine::Handle>,
    lidarr: std::sync::OnceLock<crate::lidarr::Lidarr>,
}

fn id_of(paths: &[String]) -> String {
    let mut h = Sha256::new();
    for p in paths {
        h.update(p.as_bytes());
        h.update([0]);
    }
    h.finalize()[..8]
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn copies(n: usize) -> &'static str {
    if n == 1 { "copy" } else { "copies" }
}

fn plain(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

impl Duplicates {
    pub fn start(cfg: Config) -> Arc<Self> {
        let me = Self::new(cfg);
        let weak = Arc::downgrade(&me);
        let mut rx = me.library.as_ref().map(library::Handle::subscribe);
        tokio::spawn(async move {
            if let Some(me) = weak.upgrade() {
                me.follow_earlier_renames().await;
            }
            loop {
                let Some(me) = weak.upgrade() else { return };
                me.refresh().await;
                drop(me);
                match rx.as_mut() {
                    Some(r) => {
                        if r.changed().await.is_err() {
                            return;
                        }
                    }
                    None => return,
                }
            }
        });
        me
    }

    pub fn new(cfg: Config) -> Arc<Self> {
        let me = Arc::new(Self {
            store: Store::open(cfg.state_dir.as_deref()),
            audio: Mutex::new(audio::Cache::load(cfg.state_dir.as_deref())),
            library: cfg.library,
            root: cfg.music_root,
            state_dir: cfg.state_dir,
            mpd: cfg.mpd,
            activity: cfg.activity,
            lidarr: std::sync::OnceLock::new(),
            detected: Mutex::new(None),
            check: Mutex::new(Check::default()),
            hidden: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            earlier: Mutex::new(Earlier {
                until_ms: crate::util::now_ms(),
                ..Earlier::default()
            }),
            trash: cfg.trash,
            bell: crate::fixes::Bell::default(),
        });
        me.apply_hidden();
        me
    }

    pub(crate) fn settle_earlier(&self) -> Result<(), String> {
        must_be_off();
        let mut earlier = lock(&self.earlier);
        let Some(state) = self.state_dir.as_ref().filter(|_| !earlier.settled) else {
            return Ok(());
        };
        let flagged = self.store.all(List::Flagged);
        let reachable = || std::fs::read_dir(&self.root).is_ok_and(|mut d| d.next().is_some());
        if !flagged.is_empty() && !reachable() {
            return Err("the music folder is empty or cannot be read".to_owned());
        }
        let mut renames = Journal::new(state, &Listed::default()).after(self.store.followed());
        renames.retain(|b| b.id < earlier.until_ms);
        if let Some(last) = renames.last().map(|b| b.id).filter(|_| !flagged.is_empty()) {
            let found = orphans::search(&flagged, &renames, |path| look(&self.root.join(path)));
            let saved = self.store.settle(&found.moved, &found.stale, last);
            earlier.report = Some((found, saved.clone()));
            saved?;
        }
        earlier.settled = true;
        Ok(())
    }

    async fn follow_earlier_renames(self: &Arc<Self>) {
        let me = self.clone();
        let report = off_within(WHOLE_FILE, move || {
            let _ = me.settle_earlier();
            Ok::<_, FileError>(lock(&me.earlier).report.take())
        })
        .await;
        let Ok(Some((found, saved))) = report else {
            return;
        };
        if found.moved.is_empty() && found.unsure.is_empty() {
            return;
        }
        let mut message = format!(
            "Found {} flagged {} again under a new name",
            found.moved.len(),
            copies(found.moved.len())
        );
        if !found.unsure.is_empty() {
            message.push_str(&format!(
                "; {} could not be matched safely: flag them again if they are back in Duplicates",
                found.unsure.len()
            ));
        }
        let failed: Vec<String> = found.unsure.into_iter().chain(saved.err()).collect();
        let total = found.moved.len();
        let names = found
            .moved
            .into_iter()
            .map(|m| m.1)
            .take(MAX_ITEMS)
            .collect();
        self.log("duplicates.flags_followed", &message, names, total, &failed)
            .await;
    }

    pub async fn refresh(self: &Arc<Self>) {
        let Some(lib) = &self.library else { return };
        let raw = lib.raw_index();
        if raw.built_ms == 0 {
            return;
        }
        let stale = lock(&self.detected)
            .as_ref()
            .is_none_or(|d| !Arc::ptr_eq(&d.index, &raw));
        if stale {
            let index = raw.clone();
            let Ok(groups) = tokio::task::spawn_blocking(move || detect::detect(&index)).await
            else {
                return;
            };
            tracing::info!(
                groups = groups.len(),
                "duplicates: looked through the library"
            );
            lock(&self.check).running = true;
            *lock(&self.detected) = Some(Detected {
                index: raw,
                groups: Arc::new(groups),
            });
        }
        self.apply_hidden();
        self.bell.ring();
        self.compare_audio().await;
    }

    pub fn changes(&self) -> tokio::sync::watch::Receiver<u32> {
        self.bell.subscribe()
    }

    pub fn to_review(&self) -> u32 {
        self.to_review_where(|_| true)
    }

    pub fn to_review_among(&self, paths: &HashSet<String>) -> u32 {
        self.to_review_where(|g| g.paths.iter().any(|p| paths.contains(p)))
    }

    fn to_review_where(&self, also: impl Fn(&RawGroup) -> bool) -> u32 {
        let Some(det) = lock(&self.detected).clone() else {
            return 0;
        };
        let flagged = self.store.all(List::Flagged);
        let dismissed = self.store.dismissed();
        let n = det
            .groups
            .iter()
            .filter(|g| g.paths.iter().filter(|p| !flagged.contains_key(*p)).count() >= 2)
            .filter(|g| !dismissed.contains(&id_of(&g.paths)))
            .filter(|g| also(g))
            .count();
        count(n)
    }

    pub fn looked(&self) -> bool {
        lock(&self.detected).is_some()
    }

    fn apply_hidden(&self) {
        let Some(lib) = &self.library else { return };
        let set: HashSet<String> = self.store.all(List::Flagged).into_keys().collect();
        let mut applied = lock(&self.hidden);
        if applied.as_deref() != Some(&set) {
            let set = Arc::new(set);
            if lib.set_hidden(set.clone()) {
                *applied = Some(set);
            }
        }
    }

    async fn compare_audio(self: &Arc<Self>) {
        let Some(det) = lock(&self.detected).clone() else {
            return;
        };
        let me = self.clone();
        let todo = off_within(WHOLE_FILE, move || Ok::<_, FileError>(me.uncompared(&det))).await;
        let Ok(todo) = todo else {
            lock(&self.check).running = false;
            return;
        };
        let compared = !todo.is_empty();
        for (p, at) in todo {
            let full = self.root.join(&p);
            match off_within(WHOLE_FILE, move || {
                Ok::<_, FileError>(audio::key(&full).map_err(|e| e.to_string()))
            })
            .await
            {
                Ok(Ok(k)) => lock(&self.audio).put(p, at, k),
                Ok(Err(e)) => tracing::debug!(path = %p, error = %e, "duplicates: cannot read"),
                Err(e) => {
                    tracing::warn!(path = %p, error = %e, "duplicates: cannot read");
                    break;
                }
            }
            lock(&self.check).done += 1;
        }
        lock(&self.check).running = false;
        if compared {
            let me = self.clone();
            let saved = off(move || {
                let Some(dir) = &me.state_dir else {
                    return Ok(());
                };
                lock(&me.audio)
                    .save(dir)
                    .map_err(|e| FileError::Other(e.to_string()))
            })
            .await;
            if let Err(e) = saved {
                tracing::warn!(error = %e, "duplicates: cannot save what was compared");
            }
        }
        self.bell.ring();
    }

    fn uncompared(&self, det: &Detected) -> Vec<(String, audio::Stamp)> {
        let mut seen = HashSet::new();
        let paths: Vec<&str> = det
            .groups
            .iter()
            .flat_map(|g| g.paths.iter())
            .map(String::as_str)
            .filter(|p| seen.insert(*p))
            .collect();
        let mut cache = lock(&self.audio);
        cache.retain(|p| seen.contains(p));
        let todo: Vec<_> = paths
            .iter()
            .filter_map(|p| {
                let at = audio::stamp(&self.root.join(p))?;
                cache.get(p, at).is_none().then(|| ((*p).to_owned(), at))
            })
            .collect();
        let mut c = lock(&self.check);
        c.total = count(paths.len());
        c.done = count(paths.len() - todo.len());
        c.running = !todo.is_empty();
        todo
    }

    fn facts_of(
        &self,
        p: &str,
        index: &Index,
        flagged: &HashSet<String>,
        audio: &audio::Cache,
    ) -> Option<Seen> {
        let (album, track) = index.track(p)?;
        let (rate, bits) = rank::rate_bits(&track.fmt);
        let lossless = rank::is_lossless(&rank::extension(p), bits);
        let at = audio::stamp(&self.root.join(p));
        let bytes = at.map_or(0, |s| s.1);
        let kbps = if track.ms > 0 {
            u32::try_from(bytes.saturating_mul(8) / u64::from(track.ms)).unwrap_or(u32::MAX)
        } else {
            0
        };
        let numbers: Vec<(u16, u16)> = album.tracks.iter().map(|t| (t.disc, t.no)).collect();
        Some(Seen {
            key: at.and_then(|at| audio.get(p, at)).map(str::to_owned),
            copy: DupCopy {
                path: p.to_owned(),
                album: album.title.clone(),
                album_id: album.id,
                format: library::model::describe_format(p, &track.fmt),
                lossless,
                kbps,
                ms: track.ms,
                bytes,
                flagged: flagged.contains(p),
                same: 0,
                spare: false,
            },
            facts: rank::Facts {
                path: p.to_owned(),
                lossless,
                rate,
                bits,
                kbps,
                album_complete: rank::is_complete(&numbers),
                album_tracks: u16::try_from(album.tracks.len()).unwrap_or(u16::MAX),
                primary: rank::is_primary(p),
            },
            who: (detect::effective_artist(album, track), track.title.clone()),
        })
    }

    fn view(
        &self,
        g: &RawGroup,
        index: &Index,
        flagged: &HashSet<String>,
        audio: &audio::Cache,
    ) -> Option<DupGroup> {
        let mut copies = Vec::with_capacity(g.paths.len());
        let mut facts = Vec::with_capacity(g.paths.len());
        let mut who = Vec::with_capacity(g.paths.len());
        let mut keys = Vec::with_capacity(g.paths.len());
        for p in &g.paths {
            let seen = self.facts_of(p, index, flagged, audio)?;
            keys.push(seen.key);
            copies.push(seen.copy);
            facts.push(seen.facts);
            who.push(seen.who);
        }
        let open: Vec<usize> = (0..copies.len()).filter(|&i| !copies[i].flagged).collect();
        if open.len() < 2 {
            return None;
        }
        let (keep, keep_why) = pick(&facts, &open);
        mark_identical(&mut copies, &keys, &open, keep, &facts);
        let wasted = open
            .iter()
            .filter(|&&i| i != keep)
            .map(|&i| copies[i].bytes)
            .sum();
        let (artist, title) = who[keep].clone();
        Some(DupGroup {
            id: id_of(&g.paths),
            artist,
            title,
            confidence: g.confidence,
            reasons: g.reasons.clone(),
            copies,
            keep,
            keep_why,
            wasted,
        })
    }

    pub fn groups(&self) -> Vec<DupGroup> {
        must_be_off();
        let Some(det) = lock(&self.detected).clone() else {
            return Vec::new();
        };
        let flagged: HashSet<String> = self.store.all(List::Flagged).into_keys().collect();
        let dismissed = self.store.dismissed();
        let audio = lock(&self.audio);
        let mut groups: Vec<DupGroup> = det
            .groups
            .iter()
            .filter_map(|g| self.view(g, &det.index, &flagged, &audio))
            .filter(|g| !dismissed.contains(&g.id))
            .collect();
        sort_groups(&mut groups);
        groups
    }

    pub async fn overview(self: &Arc<Self>) -> DupOverview {
        let me = self.clone();
        let (groups, why, aside_blocked) = off(move || {
            let why = me.trash.writable().err();
            Ok((me.groups(), why, me.trash.no_room()))
        })
        .await
        .unwrap_or_else(|e| (Vec::new(), Some(e.to_string()), String::new()));
        let why = why.unwrap_or_default();
        let spare: Vec<&DupCopy> = groups
            .iter()
            .flat_map(|g| g.copies.iter())
            .filter(|c| c.spare)
            .collect();
        let c = lock(&self.check);
        DupOverview {
            ready: lock(&self.detected).is_some(),
            checking: c.running,
            done: c.done,
            total: c.total,
            writable: why.is_empty(),
            why,
            aside_blocked,
            trash_bytes: self.trash.bytes(),
            spares: count(spare.len()),
            spare_bytes: spare.iter().map(|c| c.bytes).sum(),
            job: self.trash.job(),
            groups,
        }
    }

    fn entry(&self, path: &str, bytes: u64) -> Option<Entry> {
        let det = lock(&self.detected).clone()?;
        let (album, track) = det.index.track(path)?;
        Some(Entry {
            since_ms: now_ms(),
            title: track.title.clone(),
            artist: detect::effective_artist(album, track),
            album: album.title.clone(),
            bytes,
        })
    }

    async fn writable(&self) -> Result<(), String> {
        let trash = self.trash.clone();
        off(move || trash.writable().map_err(FileError::Other))
            .await
            .map_err(String::from)
    }

    async fn check_request(&self, paths: &[String]) -> Result<(), String> {
        if paths.is_empty() || paths.len() > MAX_PER_REQUEST {
            return Err(format!(
                "send between 1 and {MAX_PER_REQUEST} paths at a time"
            ));
        }
        if let Some(bad) = paths.iter().find(|p| !plain(p)) {
            return Err(format!("{bad:?} is not a path in the music folder"));
        }
        self.writable().await
    }

    fn flag_entries(&self, paths: &[String]) -> Vec<(String, Entry)> {
        paths
            .iter()
            .filter_map(|p| {
                let bytes = audio::stamp(&self.root.join(p)).map_or(0, |s| s.1);
                Some((p.clone(), self.entry(p, bytes)?))
            })
            .collect()
    }

    pub async fn flag(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, String> {
        self.check_request(&paths).await?;
        let _w = self.writing.lock().await;
        let me = self.clone();
        let flagged = off(move || {
            let verdicts = flag_verdicts(&me.groups(), &paths, &[]);
            let (mut wanted, mut failed) = (Vec::new(), Vec::new());
            for (path, verdict) in paths.into_iter().zip(verdicts) {
                match verdict {
                    Ok(()) => wanted.push(path),
                    Err(why) => failed.push(format!("{path}: {why}")),
                }
            }
            let entries = me.flag_entries(&wanted);
            let flagged: Vec<String> = entries.iter().map(|e| e.0.clone()).collect();
            let n = me
                .store
                .add(List::Flagged, entries)
                .map_err(FileError::Other)?;
            Ok((n, flagged, failed))
        })
        .await?;
        let (n, flagged, failed): (usize, Vec<String>, Vec<String>) = flagged;
        self.apply_hidden();
        self.bell.ring();
        if n > 0 {
            let message = format!("Flagged {n} {} as duplicates", copies(n));
            self.log("duplicates.flag", &message, flagged, n, &[]).await;
        }
        Ok(DupDone {
            done: count(n),
            failed,
        })
    }

    pub async fn unflag(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, String> {
        self.check_request(&paths).await?;
        let _w = self.writing.lock().await;
        let listed = self.store.all(List::Flagged);
        let me = self.clone();
        let wanted = paths.clone();
        let n = off(move || {
            me.store
                .remove(List::Flagged, &wanted)
                .map_err(FileError::Other)
        })
        .await?;
        self.apply_hidden();
        self.bell.ring();
        if n > 0 {
            let gone = paths
                .into_iter()
                .filter(|p| listed.contains_key(p))
                .collect();
            let message = format!("Unflagged {n} {}", copies(n));
            self.log("duplicates.unflag", &message, gone, n, &[]).await;
        }
        Ok(DupDone {
            done: count(n),
            failed: Vec::new(),
        })
    }

    pub async fn dismiss(self: &Arc<Self>, id: &str) -> Result<(), String> {
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("not a group".to_owned());
        }
        self.writable().await?;
        let _w = self.writing.lock().await;
        let (me, id) = (self.clone(), id.to_owned());
        off(move || me.store.dismiss(&id).map_err(FileError::Other)).await?;
        self.bell.ring();
        Ok(())
    }

    pub(crate) async fn rescan(&self) -> Option<String> {
        let client = self.mpd.as_ref()?;
        crate::tidy::sync::rescan(client)
            .await
            .err()
            .map(|e| format!("MPD did not rescan: {e}"))
    }

    async fn log(
        &self,
        code: &'static str,
        message: &str,
        items: Vec<String>,
        total: usize,
        failed: &[String],
    ) {
        let Some(activity) = &self.activity else {
            return;
        };
        let severity = if failed.is_empty() {
            Severity::Info
        } else {
            Severity::Warn
        };
        let entry = NewEntry::new(severity, Source::Library, code, message)
            .items(items, total)
            .failed(failed);
        activity.log(entry).await;
    }

    async fn save_lists_off(self: &Arc<Self>) {
        let me = self.clone();
        let saved = off(move || {
            me.trash.flush();
            me.store.flush().map_err(FileError::Other)
        })
        .await;
        if let Err(why) = saved {
            self.trash.failed(why.to_string());
        }
    }

    async fn finish(self: &Arc<Self>, code: &'static str, did: &str) {
        self.save_lists_off().await;
        self.apply_hidden();
        self.bell.ring();
        let rescan = if self.trash.wind_down() > 0 {
            self.rescan().await
        } else {
            None
        };
        let end = self.trash.ending(did, rescan);
        if end.total > 0 {
            let message = format!("Duplicates: {}", end.summary);
            self.log(code, &message, end.items, end.moved, &end.failed)
                .await;
        }
        self.trash.end();
        self.bell.ring();
    }

    pub fn job(&self) -> WorkStatus {
        self.trash.job()
    }

    pub async fn set_aside(self: &Arc<Self>, paths: Vec<String>) -> Result<WorkStatus, String> {
        let aside = if paths.is_empty() {
            self.writable().await?;
            let me = self.clone();
            let mut all: Vec<String> =
                off(move || Ok(spares(&me.groups()).into_keys().collect())).await?;
            if all.is_empty() {
                return Err("no exact copy to set aside".to_owned());
            }
            all.sort();
            all
        } else {
            paths
        };
        self.launch(Work::SET_ASIDE, Vec::new(), aside).await
    }

    pub async fn fix(
        self: &Arc<Self>,
        flag: Vec<String>,
        aside: Vec<String>,
    ) -> Result<WorkStatus, String> {
        self.launch(Work::FIX, flag, aside).await
    }

    async fn launch(
        self: &Arc<Self>,
        work: Work,
        flag: Vec<String>,
        aside: Vec<String>,
    ) -> Result<WorkStatus, String> {
        let moves = Moves {
            dups: self.clone(),
            work,
            flag,
            aside,
        };
        self.trash.run_job(Arc::new(moves), None).await
    }

    async fn admit(&self, flag: &[String], aside: &[String]) -> Result<usize, String> {
        let total = flag.len() + aside.len();
        if total == 0 || total > MAX_PER_REQUEST {
            return Err(format!(
                "send between 1 and {MAX_PER_REQUEST} paths at a time"
            ));
        }
        self.writable().await?;
        self.trash.room_for(aside.len())?;
        Ok(total)
    }

    async fn work_through(self: Arc<Self>, work: Work, flag: Vec<String>, aside: Vec<String>) {
        let _w = self.writing.lock().await;
        let _t = self.trash.writing.lock().await;
        if let Err(why) = self.run(&flag, &aside).await {
            self.trash.failed(why.to_string());
        }
        self.finish(work.code, work.did).await;
    }

    async fn run(self: &Arc<Self>, flag: &[String], aside: &[String]) -> Result<(), FileError> {
        let it = self.clone();
        let (wanted, going) = (flag.to_vec(), aside.to_vec());
        let (groups, verdicts, room) = off(move || {
            let groups = it.groups();
            let verdicts = flag_verdicts(&groups, &wanted, &going);
            let accepted: Vec<String> = wanted
                .iter()
                .zip(&verdicts)
                .filter(|(_, v)| v.is_ok())
                .map(|(p, _)| p.clone())
                .collect();
            let room = it.store.add(List::Flagged, it.flag_entries(&accepted));
            Ok((groups, verdicts, room))
        })
        .await?;
        for (p, verdict) in flag.iter().zip(verdicts) {
            let r = verdict
                .and_then(|()| room.clone().map(|_| false))
                .map_err(FileError::Other);
            self.trash.stepped(p, p, r);
        }
        let keepers = spares(&groups);
        let mut moved = Vec::new();
        for p in aside {
            if self.trash.stop_asked(p) {
                break;
            }
            let r = match keepers.get(p) {
                _ if !plain(p) => Err(FileError::Other(
                    "not a path in the music folder".to_owned(),
                )),
                None => Err(FileError::Other(
                    "not an exact copy of one that is kept".to_owned(),
                )),
                Some(keeper) => {
                    let (it, p, keeper) = (self.clone(), p.clone(), keeper.clone());
                    self.trash.off(move || it.move_spare(&p, &keeper)).await
                }
            };
            let gave_up = r == Err(FileError::NoAnswer);
            if r.is_ok() {
                moved.push(p.clone());
            }
            self.trash.stepped(p, p, r.map(|()| true));
            if gave_up {
                break;
            }
        }
        if let Some(lidarr) = self.lidarr.get() {
            lidarr.copies_left(moved);
        }
        Ok(())
    }

    pub fn use_lidarr(&self, lidarr: crate::lidarr::Lidarr) {
        let _ = self.lidarr.set(lidarr);
    }

    fn move_spare(&self, path: &str, keeper: &str) -> Result<(), FileError> {
        if std::fs::symlink_metadata(self.root.join(keeper)).is_err() {
            return Err(FileError::Other(
                "the copy to keep is not there any more".to_owned(),
            ));
        }
        let at = audio::stamp(&self.root.join(path)).ok_or(FileError::Missing)?;
        if lock(&self.audio).get(path, at).is_none() {
            return Err(FileError::Changed);
        }
        self.move_one(path, self.entry(path, at.1), FROM, Some(at))
    }

    pub async fn set_aside_replaced(
        self: &Arc<Self>,
        paths: Vec<String>,
    ) -> Result<DupDone, String> {
        self.check_request(&paths).await?;
        let index = self
            .library
            .as_ref()
            .map(library::Handle::raw_index)
            .ok_or("the library is not running")?;
        if let Some(bad) = paths.iter().find(|p| index.track(p).is_none()) {
            return Err(format!("{bad:?} is not a track of the library"));
        }
        let _w = self.writing.lock().await;
        let _t = self.trash.writing.lock().await;
        self.trash.settled()?;
        self.trash.room_for(paths.len())?;
        let mut done = DupDone::default();
        let mut moved = Vec::new();
        for p in paths {
            let (me, index, path) = (self.clone(), index.clone(), p.clone());
            let r = self
                .trash
                .off(move || {
                    let bytes = audio::stamp(&me.root.join(&path)).map_or(0, |s| s.1);
                    let entry = index.track(&path).map(|(album, track)| Entry {
                        since_ms: now_ms(),
                        title: track.title.clone(),
                        artist: detect::effective_artist(album, track),
                        album: album.title.clone(),
                        bytes,
                    });
                    me.move_one(&path, entry, FROM_REQUESTS, None)
                })
                .await;
            match r {
                Ok(()) => {
                    done.done += 1;
                    moved.push(p);
                }
                Err(why) => {
                    done.failed.push(format!("{p}: {why}"));
                    if why == FileError::NoAnswer {
                        break;
                    }
                }
            }
        }
        self.save_lists_off().await;
        self.apply_hidden();
        self.bell.ring();
        if done.done > 0
            && let Some(why) = self.rescan().await
        {
            done.failed.push(why);
        }
        if done.done > 0 || !done.failed.is_empty() {
            let message = format!(
                "Set aside {} {} replaced by a complete album",
                done.done,
                copies(done.done as usize)
            );
            let total = moved.len();
            self.log("duplicates.set_aside", &message, moved, total, &done.failed)
                .await;
        }
        Ok(done)
    }

    fn move_one(
        &self,
        path: &str,
        entry: Option<Entry>,
        from: &'static str,
        expect: Option<audio::Stamp>,
    ) -> Result<(), FileError> {
        let e = entry.unwrap_or_default();
        self.trash.move_song(
            path,
            path,
            Song {
                title: e.title,
                artist: e.artist,
                album: e.album,
                bytes: e.bytes,
                since_ms: if e.since_ms == 0 {
                    now_ms()
                } else {
                    e.since_ms
                },
                from,
            },
            expect,
        )?;
        self.store.remove_unsaved(List::Flagged, &[path.to_owned()]);
        Ok(())
    }

    pub(crate) fn old_aside(&self) -> std::collections::BTreeMap<String, Entry> {
        self.store.all(List::Aside)
    }

    pub(crate) fn forget_old_aside(&self, paths: &[String]) {
        self.store.remove_unsaved(List::Aside, paths);
    }

    pub(crate) fn save_lists(&self) {
        let _ = self.store.flush();
    }

    pub fn follow(&self, steps: &[Renames]) -> Result<(), String> {
        must_be_off();
        let followed = self
            .settle_earlier()
            .and_then(|()| self.follow_steps(steps));
        if followed.is_err() {
            let mut earlier = lock(&self.earlier);
            earlier.settled = false;
            earlier.until_ms = crate::util::now_ms();
        }
        followed
    }

    fn follow_steps(&self, steps: &[Renames]) -> Result<(), String> {
        let maps: Vec<HashMap<&str, &str>> = steps
            .iter()
            .map(|s| {
                let pairs = s.moves.iter();
                pairs.map(|m| (m.0.as_str(), m.1.as_str())).collect()
            })
            .collect();
        let after = |path: &str| {
            maps.iter()
                .fold(path.to_owned(), |p, map| match map.get(p.as_str()) {
                    Some(to) => (*to).to_owned(),
                    None => p,
                })
        };
        let dismissed = self.store.dismissed();
        let detected = lock(&self.detected).clone();
        let renamed = detected
            .iter()
            .flat_map(|d| d.groups.iter())
            .filter(|g| dismissed.contains(&id_of(&g.paths)))
            .filter_map(|g| {
                let mut now: Vec<String> = g.paths.iter().map(|p| after(p)).collect();
                now.sort();
                (now != g.paths).then(|| id_of(&now))
            })
            .collect();
        self.store.follow(steps, renamed).map(|_| ())
    }

    pub(crate) fn music_root(&self) -> &std::path::Path {
        &self.root
    }

    pub(crate) fn writing(&self) -> &tokio::sync::Mutex<()> {
        &self.writing
    }

    pub fn flagged(&self) -> DupList {
        let mut items: Vec<DupItem> = self
            .store
            .all(List::Flagged)
            .into_iter()
            .map(|(path, e)| DupItem {
                path,
                title: e.title,
                artist: e.artist,
                album: e.album,
                bytes: e.bytes,
                since_ms: e.since_ms,
            })
            .collect();
        items.sort_by(|a, b| {
            let k = |i: &DupItem| (tonearm_proto::library::fold(&i.artist), i.album.clone());
            k(a).cmp(&k(b)).then_with(|| a.path.cmp(&b.path))
        });
        DupList {
            bytes: items.iter().map(|i| i.bytes).sum(),
            items,
        }
    }
}

struct Moves {
    dups: Arc<Duplicates>,
    work: Work,
    flag: Vec<String>,
    aside: Vec<String>,
}

impl Task for Moves {
    fn prepare(self: Arc<Self>, again: Option<Vec<String>>) -> Preparing {
        let (flag, aside) = match again {
            Some(keys) => {
                let flagging: HashSet<&String> = self.flag.iter().collect();
                keys.into_iter().partition(|k| flagging.contains(k))
            }
            None => (self.flag.clone(), self.aside.clone()),
        };
        let (dups, work) = (self.dups.clone(), self.work);
        Box::pin(async move {
            let total = dups.admit(&flag, &aside).await?;
            let steps: Steps = Box::pin(dups.work_through(work, flag, aside));
            Ok((work.what, total, steps))
        })
    }
}

#[derive(Clone, Copy)]
struct Work {
    what: &'static str,
    did: &'static str,
    code: &'static str,
}

impl Work {
    const FIX: Self = Self {
        what: "Fixing",
        did: "fixed",
        code: "duplicates.fix",
    };
    const SET_ASIDE: Self = Self {
        what: "Setting aside",
        did: "set aside",
        code: "duplicates.set_aside",
    };
}

fn spares(groups: &[DupGroup]) -> HashMap<String, String> {
    let mut out = HashMap::new();
    for g in groups {
        for c in g.copies.iter().filter(|c| c.spare) {
            if let Some(keeper) = g
                .copies
                .iter()
                .find(|k| k.same == c.same && !k.spare && !k.flagged)
            {
                out.insert(c.path.clone(), keeper.path.clone());
            }
        }
    }
    out
}

fn flag_verdicts(
    groups: &[DupGroup],
    flag: &[String],
    aside: &[String],
) -> Vec<Result<(), String>> {
    let leaving: HashSet<&str> = flag.iter().chain(aside).map(String::as_str).collect();
    let mut known = HashSet::new();
    let mut emptied = HashSet::new();
    for g in groups {
        let open: Vec<&str> = g
            .copies
            .iter()
            .filter(|c| !c.flagged)
            .map(|c| c.path.as_str())
            .collect();
        if open.iter().all(|p| leaving.contains(p)) {
            emptied.extend(open.iter().copied());
        }
        known.extend(open);
    }
    flag.iter()
        .map(|p| {
            if !plain(p) {
                Err("not a path in the music folder".to_owned())
            } else if !known.contains(p.as_str()) {
                Err("not a copy to review".to_owned())
            } else if emptied.contains(p.as_str()) {
                Err("keep at least one copy of each song: choose the one to keep".to_owned())
            } else {
                Ok(())
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;
    use tonearm_proto::duplicates::Confidence;

    #[test]
    fn only_plain_relative_paths_are_taken() {
        assert!(plain("A/B/01.flac"));
        assert!(plain("A/Back\\Slash/01.flac"), "a backslash is a letter");
        for bad in [
            "",
            "/etc/passwd",
            "A/../B",
            "./a",
            "A//B",
            "A/",
            "..",
            "A/..",
        ] {
            assert!(!plain(bad), "{bad}");
        }
    }

    fn copy(path: &str, same: u32, spare: bool, flagged: bool) -> DupCopy {
        DupCopy {
            path: path.to_owned(),
            album: String::new(),
            album_id: 0,
            format: String::new(),
            lossless: true,
            kbps: 0,
            ms: 0,
            bytes: 1,
            flagged,
            same,
            spare,
        }
    }

    fn group(id: &str, copies: Vec<DupCopy>) -> DupGroup {
        DupGroup {
            id: id.to_owned(),
            artist: String::new(),
            title: String::new(),
            confidence: Confidence::High,
            reasons: Vec::new(),
            copies,
            keep: 0,
            keep_why: String::new(),
            wasted: 0,
        }
    }

    fn paths(p: &[&str]) -> Vec<String> {
        p.iter().map(|p| (*p).to_owned()).collect()
    }

    #[test]
    fn each_copy_to_flag_gets_its_own_verdict_and_a_song_never_loses_every_copy() {
        let groups = [
            group(
                "a",
                vec![copy("a/1", 0, false, false), copy("a/2", 0, false, false)],
            ),
            group(
                "b",
                vec![
                    copy("b/1", 1, false, false),
                    copy("b/2", 1, true, false),
                    copy("b/3", 0, false, true),
                ],
            ),
        ];
        let v = flag_verdicts(&groups, &paths(&["a/2", "nope/1", "../x", "b/3"]), &[]);
        assert_eq!(v[0], Ok(()));
        assert!(v[1].as_ref().is_err_and(|e| e.contains("not a copy")));
        assert!(v[2].as_ref().is_err_and(|e| e.contains("not a path")));
        assert!(v[3].is_err(), "already flagged: not open");
        let v = flag_verdicts(&groups, &paths(&["a/1", "a/2"]), &[]);
        assert!(
            v.iter()
                .all(|r| r.as_ref().is_err_and(|e| e.contains("keep at least one")))
        );
        let v = flag_verdicts(&groups, &paths(&["b/1", "a/2"]), &paths(&["b/2"]));
        assert!(
            v[0].is_err(),
            "with the spare set aside nothing of b would stay"
        );
        assert_eq!(v[1], Ok(()), "another song's refusal does not spread");
    }

    #[test]
    fn a_spare_copy_knows_the_copy_that_is_kept() {
        let groups = [group(
            "b",
            vec![
                copy("b/keep", 1, false, false),
                copy("b/spare", 1, true, false),
                copy("b/other", 0, false, false),
            ],
        )];
        let s = spares(&groups);
        assert_eq!(s.len(), 1);
        assert_eq!(s["b/spare"], "b/keep");
        let lonely = [group("c", vec![copy("c/spare", 2, true, false)])];
        assert!(spares(&lonely).is_empty(), "no kept copy, no spare");
    }

    #[tokio::test]
    async fn a_spare_moves_only_while_its_keeper_is_there_and_it_is_the_file_that_was_compared() {
        let root = TempDir::new("dup-spare");
        std::fs::create_dir_all(root.join("a")).unwrap();
        std::fs::write(root.join("a/spare.flac"), b"audio").unwrap();
        let d = Duplicates::new(Config {
            library: None,
            music_root: root.to_path_buf(),
            state_dir: None,
            mpd: None,
            trash: Bin::open(root.to_path_buf(), None),
            activity: None,
        });
        let it = d.clone();
        let gone = off(move || it.move_spare("a/spare.flac", "a/keep.flac")).await;
        assert_eq!(
            gone,
            Err(FileError::Other(
                "the copy to keep is not there any more".to_owned()
            ))
        );
        std::fs::write(root.join("a/keep.flac"), b"audio").unwrap();
        let it = d.clone();
        let unknown = off(move || it.move_spare("a/spare.flac", "a/keep.flac")).await;
        assert_eq!(
            unknown,
            Err(FileError::Changed),
            "never compared as it is now"
        );
        let it = d.clone();
        let missing = off(move || it.move_spare("a/none.flac", "a/keep.flac")).await;
        assert_eq!(missing, Err(FileError::Missing));
        assert_eq!(std::fs::read(root.join("a/spare.flac")).unwrap(), b"audio");
        assert!(d.trash.list().items.is_empty());
    }

    fn three_copies(tag: &str) -> (TempDir, Arc<Duplicates>, Detected) {
        let root = TempDir::new(tag);
        std::fs::create_dir_all(root.join("state")).unwrap();
        std::fs::create_dir_all(root.join("a")).unwrap();
        let names = ["a/1.flac", "a/2.flac", "a/3.flac"];
        for name in names {
            std::fs::write(root.join(name), name).unwrap();
        }
        let d = Duplicates::new(Config {
            library: None,
            music_root: root.to_path_buf(),
            state_dir: Some(root.join("state")),
            mpd: None,
            trash: Bin::open(root.to_path_buf(), None),
            activity: None,
        });
        let det = Detected {
            index: Arc::default(),
            groups: Arc::new(vec![RawGroup {
                paths: paths(&names),
                confidence: Confidence::High,
                reasons: Vec::new(),
            }]),
        };
        (root, d, det)
    }

    #[test]
    fn a_look_at_what_is_left_to_compare_says_how_far_it_is() {
        let (root, d, det) = three_copies("dup-left");
        let at = audio::stamp(&root.join("a/1.flac")).unwrap();
        lock(&d.audio).put("a/1.flac".to_owned(), at, "known".to_owned());
        let at = audio::stamp(&root.join("a/2.flac")).unwrap();
        lock(&d.audio).put("a/2.flac".to_owned(), at, "known".to_owned());
        assert_eq!(d.uncompared(&det).len(), 1);
        let c = lock(&d.check);
        assert_eq!((c.done, c.total, c.running), (2, 3, true));
    }

    #[tokio::test]
    async fn a_pass_counts_every_copy_once_and_saves_what_it_compared() {
        let (root, d, det) = three_copies("dup-pass");
        *lock(&d.detected) = Some(det);
        d.compare_audio().await;
        let o = d.overview().await;
        assert_eq!((o.done, o.total, o.checking), (3, 3, false));
        assert!(root.join("state").join(audio::CACHE_FILE).exists());
    }

    #[cfg(unix)]
    #[test]
    fn earlier_renames_are_followed_once_and_not_onto_a_copy_put_there_by_hand() {
        use crate::tidy::journal::{Batch, Move};
        let dir = TempDir::new("dup-earlier");
        let (music, state) = (dir.join("music"), dir.join("state"));
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        let now = crate::util::now_ms();
        let open = || {
            Duplicates::new(Config {
                library: None,
                music_root: music.clone(),
                state_dir: Some(state.clone()),
                mpd: None,
                trash: Bin::open(music.clone(), None),
                activity: None,
            })
        };
        let entry = Entry {
            since_ms: 1,
            bytes: 5,
            ..Entry::default()
        };
        let two = vec![("old".to_owned(), entry.clone()), ("p".to_owned(), entry)];
        Store::open(Some(&state)).add(List::Flagged, two).unwrap();
        let journal = Journal::new(&state, &Listed::default());
        for (id, from, to) in [(now - 7_200_000, "p", "b"), (now - 1000, "old", "new")] {
            let moves = vec![Move {
                from: from.into(),
                to: to.into(),
                track: true,
                stickers: Vec::new(),
            }];
            let batch = Batch {
                id,
                moves,
                ..Batch::default()
            };
            journal.save(&batch).unwrap();
        }
        let flags = |d: &Duplicates| d.store.all(List::Flagged).into_keys().collect::<Vec<_>>();
        let unmounted = open();
        assert!(unmounted.settle_earlier().is_err());
        assert_eq!(flags(&unmounted), ["old", "p"], "an empty music folder");
        for file in ["b", "new"] {
            std::fs::write(music.join(file), b"audio").unwrap();
        }
        let d = open();
        d.settle_earlier().unwrap();
        assert_eq!(flags(&d), ["new", "p"], "b was put there by hand");
        let replay = Renames {
            batch: Some(now - 1000),
            moves: vec![("new".into(), "wrong".into())],
        };
        d.follow(&[replay]).unwrap();
        assert_eq!(flags(&d), ["new", "p"], "a batch was followed twice");

        let file = state.join(store::FILE_NAME);
        let held = std::fs::read(&file).unwrap();
        std::fs::remove_file(&file).unwrap();
        std::fs::create_dir_all(file.join("in the way")).unwrap();
        std::fs::write(music.join("other"), b"other").unwrap();
        std::fs::rename(music.join("other"), music.join("new")).unwrap();
        let taken = Batch {
            id: crate::util::now_ms(),
            moves: vec![Move {
                from: "other".into(),
                to: "new".into(),
                track: true,
                stickers: Vec::new(),
            }],
            ..Batch::default()
        };
        journal.save(&taken).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        let step = |id| Renames {
            batch: Some(id),
            moves: vec![("other".into(), "new".into())],
        };
        assert!(d.follow(&[step(taken.id)]).is_err());
        std::fs::remove_dir_all(&file).unwrap();
        std::fs::write(&file, held).unwrap();
        let later = Renames {
            batch: Some(crate::util::now_ms()),
            moves: vec![("s".into(), "t".into())],
        };
        d.follow(&[later]).unwrap();
        assert_eq!(flags(&d), ["p"], "a batch whose save failed was forgotten");
    }

    #[cfg(unix)]
    #[test]
    fn flags_followed_before_a_roll_back_are_still_there_after_the_update() {
        use crate::tidy::journal::{Batch, Move};
        let dir = TempDir::new("dup-rollback");
        let (music, state) = (dir.join("music"), dir.join("state"));
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        std::fs::write(music.join("new"), b"audio").unwrap();
        let open = || {
            Duplicates::new(Config {
                library: None,
                music_root: music.clone(),
                state_dir: Some(state.clone()),
                mpd: None,
                trash: Bin::open(music.clone(), None),
                activity: None,
            })
        };
        let flags = |d: &Duplicates| d.store.all(List::Flagged).into_keys().collect::<Vec<_>>();
        let rename = |id: u64, from: &str, to: &str| {
            let journal = Journal::new(&state, &Listed::default());
            let batch = Batch {
                id,
                moves: vec![Move {
                    from: from.into(),
                    to: to.into(),
                    track: true,
                    stickers: Vec::new(),
                }],
                ..Batch::default()
            };
            journal.save(&batch).unwrap();
        };
        let id = crate::util::now_ms() - 1000;
        let entry = Entry {
            since_ms: 1,
            bytes: 5,
            ..Entry::default()
        };
        let new = open();
        new.store
            .add(List::Flagged, vec![("old".into(), entry)])
            .unwrap();
        new.settle_earlier().unwrap();
        rename(id, "old", "new");
        let step = Renames {
            batch: Some(id),
            moves: vec![("old".into(), "new".into())],
        };
        new.follow(&[step]).unwrap();
        assert_eq!(flags(&new), ["new"]);

        let file = state.join(store::FILE_NAME);
        let mut seen: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        seen.as_object_mut()
            .unwrap()
            .retain(|k, _| ["flagged", "aside", "dismissed"].contains(&k.as_str()));
        std::fs::write(&file, seen.to_string()).unwrap();
        std::fs::rename(music.join("new"), music.join("later")).unwrap();
        rename(id + 1, "new", "later");

        let again = open();
        again.settle_earlier().unwrap();
        assert_eq!(flags(&again), ["later"], "the roll back lost the flag");
    }

    #[test]
    fn group_ids_are_short_hex() {
        let id = id_of(&["a".into(), "b".into()]);
        assert_eq!(id.len(), 16);
        assert_ne!(id, id_of(&["a".into(), "c".into()]));
    }

    fn finder(root: &TempDir, activity: Option<crate::engine::Handle>) -> Arc<Duplicates> {
        let (music, state) = (root.join("music"), root.join("state"));
        std::fs::create_dir_all(&music).unwrap();
        std::fs::create_dir_all(&state).unwrap();
        Duplicates::new(Config {
            library: None,
            music_root: music.clone(),
            state_dir: Some(state),
            mpd: None,
            trash: Bin::open(music, None),
            activity,
        })
    }

    fn holding(d: &Duplicates, songs: &[(&str, &str, u32, &[u8])]) {
        let songs = songs
            .iter()
            .map(|&(uri, recording, duration_ms, bytes)| {
                let file = d.root.join(uri);
                std::fs::create_dir_all(file.parent().unwrap()).unwrap();
                std::fs::write(file, bytes).unwrap();
                library::model::DbSong {
                    uri: uri.to_owned(),
                    title: recording.to_owned(),
                    artist: "X".to_owned(),
                    album: "One".to_owned(),
                    duration_ms,
                    mb_track: recording.to_owned(),
                    ..Default::default()
                }
            })
            .collect();
        let index = Arc::new(Index::build(songs, 1, 1));
        let groups = Arc::new(detect::detect(&index));
        *lock(&d.detected) = Some(Detected { index, groups });
    }

    async fn overview_of(root: &TempDir, songs: &[(&str, u32, usize)]) -> DupOverview {
        let d = finder(root, None);
        let bytes: Vec<Vec<u8>> = songs.iter().map(|s| vec![0; s.2]).collect();
        let songs: Vec<_> = songs
            .iter()
            .zip(&bytes)
            .map(|(&(uri, duration_ms, _), bytes)| (uri, "Song", duration_ms, bytes.as_slice()))
            .collect();
        holding(&d, &songs);
        d.overview().await
    }

    #[tokio::test]
    async fn the_copy_suggested_is_the_better_one_and_the_reason_is_given() {
        let root = TempDir::new("dup-why");
        let o = overview_of(
            &root,
            &[("a/1.flac", 200_000, 10), ("b/1.mp3", 200_000, 10)],
        )
        .await;
        let g = &o.groups[0];
        assert_eq!(g.copies[g.keep].path, "a/1.flac");
        assert_eq!(g.keep_why, "Suggested: lossless, the others are lossy");
    }

    #[tokio::test]
    async fn the_bit_rate_shown_is_size_over_length_and_zero_without_a_length() {
        let root = TempDir::new("dup-kbps");
        let o = overview_of(
            &root,
            &[("a/1.mp3", 200_000, 5_000_000), ("b/1.mp3", 0, 1000)],
        )
        .await;
        assert_eq!(o.groups.len(), 1, "{o:?}");
        let shown: Vec<(&str, u32)> = o.groups[0]
            .copies
            .iter()
            .map(|c| (c.path.as_str(), c.kbps))
            .collect();
        assert_eq!(shown, [("a/1.mp3", 200), ("b/1.mp3", 0)]);
    }

    #[tokio::test]
    async fn a_request_takes_from_one_to_a_hundred_thousand_paths() {
        let root = TempDir::new("dup-limit");
        let d = finder(&root, None);
        let many = |n: usize| (0..n).map(|i| format!("a/{i}")).collect::<Vec<_>>();
        let refused = Err("send between 1 and 100000 paths at a time".to_owned());
        assert_eq!(d.unflag(Vec::new()).await, refused);
        assert_eq!(d.unflag(many(100_001)).await, refused);
        assert_eq!(d.unflag(many(100_000)).await, Ok(DupDone::default()));
        assert_eq!(d.unflag(many(1)).await, Ok(DupDone::default()));
    }

    #[tokio::test]
    async fn only_a_group_id_can_be_dismissed() {
        let root = TempDir::new("dup-not-group");
        let d = finder(&root, None);
        for bad in ["zzzzzzzzzzzzzzzz", "abc", "0123456789abcdef0"] {
            assert_eq!(d.dismiss(bad).await, Err("not a group".to_owned()), "{bad}");
        }
        assert!(d.store.dismissed().is_empty());
        assert_eq!(d.dismiss("0123456789abcdef").await, Ok(()));
        assert!(d.store.dismissed().contains("0123456789abcdef"));
    }

    #[cfg(unix)]
    fn flag_and_rename(d: &Duplicates, batch_id: u64) {
        use crate::tidy::journal::{Batch, Move};
        let entry = Entry {
            since_ms: 1,
            bytes: 5,
            ..Entry::default()
        };
        d.store
            .add(List::Flagged, vec![("old".into(), entry)])
            .unwrap();
        std::fs::write(d.root.join("new"), b"audio").unwrap();
        let batch = Batch {
            id: batch_id,
            moves: vec![Move {
                from: "old".into(),
                to: "new".into(),
                track: true,
                stickers: Vec::new(),
            }],
            ..Batch::default()
        };
        Journal::new(d.state_dir.as_ref().unwrap(), &Listed::default())
            .save(&batch)
            .unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_rename_dated_from_the_start_of_the_finder_on_is_not_an_earlier_one() {
        for (before_start, flagged) in [(1, "new"), (0, "old")] {
            let root = TempDir::new("dup-boundary");
            let d = finder(&root, None);
            let start = lock(&d.earlier).until_ms;
            flag_and_rename(&d, start - before_start);
            d.settle_earlier().unwrap();
            assert_eq!(
                d.flagged().items[0].path,
                flagged,
                "{before_start} ms before the start"
            );
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn flags_found_again_at_the_start_are_said_in_the_activity_log() {
        let root = TempDir::new("dup-said");
        let engine = crate::engine::spawn(crate::engine::EngineConfig {
            client: crate::mpd::Client::new(
                crate::mpd::Endpoint::Unix(root.join("no-mpd.sock")),
                None,
            ),
            state_dir: None,
        });
        let d = finder(&root, Some(engine.clone()));
        let renamed_at = lock(&d.earlier).until_ms - 1000;
        let me = d.clone();
        off(move || {
            flag_and_rename(&me, renamed_at);
            Ok(())
        })
        .await
        .unwrap();
        d.follow_earlier_renames().await;
        let (snapshot, _) = engine.subscribe().await.unwrap();
        let said: Vec<_> = snapshot
            .activity
            .iter()
            .filter(|e| e.code == "duplicates.flags_followed")
            .map(|e| (e.severity, e.message.as_str(), e.items.clone()))
            .collect();
        assert_eq!(
            said,
            [(
                Severity::Info,
                "Found 1 flagged copy again under a new name",
                paths(&["new"])
            )]
        );
        assert_eq!(d.flagged().items[0].path, "new");
    }

    const SAME: &[u8] = b"the same audio";

    async fn with_spares(root: &TempDir) -> Arc<Duplicates> {
        let d = finder(root, None);
        holding(
            &d,
            &[
                ("a/1.mp3", "Song", 200_000, SAME),
                ("b/1.mp3", "Song", 200_000, SAME),
                ("c/1.mp3", "Song", 200_000, SAME),
                ("d/2.mp3", "Other", 100_000, b"one take"),
                ("e/2.mp3", "Other", 100_000, b"another take"),
            ],
        );
        d.compare_audio().await;
        d
    }

    async fn ended(d: &Duplicates) -> WorkStatus {
        let mut job = d.trash.job_status();
        job.wait_for(|s| !s.running).await.unwrap().clone()
    }

    fn numbered(n: usize) -> Vec<String> {
        (0..n).map(|i| format!("gone/{i}")).collect()
    }

    #[tokio::test]
    async fn a_fix_flags_and_moves_what_it_may_and_names_what_it_refused() {
        let root = TempDir::new("dup-fix-job");
        let d = with_spares(&root).await;
        let started = d
            .fix(
                paths(&["d/2.mp3", "a/nope"]),
                paths(&["b/1.mp3", "c/1.mp3", "a/1.mp3", "../x"]),
            )
            .await
            .unwrap();
        assert_eq!(
            (started.running, started.total, started.what.as_str()),
            (true, 6, "Fixing")
        );
        let job = ended(&d).await;
        assert_eq!(
            job.failed,
            [
                "a/nope: not a copy to review",
                "a/1.mp3: not an exact copy of one that is kept",
                "../x: not a path in the music folder",
            ]
        );
        assert_eq!((job.moved, job.errors), (2, 3));
        assert_eq!(job.summary, "3 of 6 fixed, 3 failed");
        let there = |p: &str| d.root.join(p).exists();
        assert!(there("a/1.mp3") && there("d/2.mp3"));
        assert!(!there("b/1.mp3") && !there("c/1.mp3"));
        let flagged: Vec<String> = d.flagged().items.into_iter().map(|i| i.path).collect();
        assert_eq!(flagged, ["d/2.mp3"]);
    }

    #[tokio::test]
    async fn a_job_takes_from_one_to_a_hundred_thousand_paths() {
        let root = TempDir::new("dup-job-limit");
        let d = finder(&root, None);
        let refused = Err("send between 1 and 100000 paths at a time".to_owned());
        assert_eq!(d.fix(Vec::new(), Vec::new()).await, refused);
        assert_eq!(d.fix(numbered(100_000), numbered(1)).await, refused);
        for (flag, aside) in [(1, 0), (99_999, 1)] {
            let started = d.fix(numbered(flag), numbered(aside)).await.unwrap();
            assert_eq!(started.total as usize, flag + aside);
            assert_eq!(ended(&d).await.errors, started.total);
        }
    }

    #[tokio::test]
    async fn a_job_the_trash_has_no_room_for_does_not_start() {
        let root = TempDir::new("dup-job-room");
        let d = with_spares(&root).await;
        let started = d.set_aside(paths(&["b/1.mp3"])).await.unwrap();
        assert_eq!((started.total, started.what.as_str()), (1, "Setting aside"));
        let first = ended(&d).await;
        assert_eq!(first.moved, 1);
        assert_eq!(
            d.set_aside(numbered(100_000)).await,
            Err("the trash is full: empty it first".to_owned())
        );
        assert_eq!(d.job(), first);
    }

    #[test]
    fn a_move_that_gets_no_answer_is_the_last_one_tried() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .max_blocking_threads(1)
            .build()
            .unwrap();
        runtime.block_on(async {
            let root = TempDir::new("dup-stalled");
            let d = with_spares(&root).await;
            let me = d.clone();
            let mut run =
                Box::pin(async move { me.run(&[], &paths(&["b/1.mp3", "c/1.mp3"])).await });
            let (open, gate) = std::sync::mpsc::channel::<()>();
            drop(tokio::task::spawn_blocking(move || gate.recv()));
            let first =
                std::future::poll_fn(|cx| std::task::Poll::Ready(run.as_mut().poll(cx))).await;
            assert!(first.is_pending(), "looking at the groups first");
            let (started, running) = tokio::sync::oneshot::channel();
            let (release, held) = std::sync::mpsc::channel::<()>();
            drop(tokio::task::spawn_blocking(move || {
                let _ = started.send(());
                held.recv()
            }));
            drop(open);
            running.await.unwrap();
            let run = tokio::spawn(run);
            tokio::time::pause();
            while !run.is_finished() {
                tokio::time::advance(std::time::Duration::from_secs(61)).await;
            }
            tokio::time::resume();
            drop(release);
            assert_eq!(run.await.unwrap(), Ok(()));
            tokio::task::spawn_blocking(|| ()).await.unwrap();
            assert_eq!(
                d.job().failed,
                [
                    "b/1.mp3: the music folder did not answer in time; the change may still finish: check the trash"
                ]
            );
            assert!(d.root.join("c/1.mp3").exists());
        });
    }
}
