//! The duplicate finder; see docs/ARCHITECTURE.md, "Duplicates".

pub mod audio;
pub mod detect;
pub mod norm;
pub mod rank;
pub mod store;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tonearm_proto::duplicates::{
    DupCopy, DupDone, DupGroup, DupItem, DupList, DupOverview, sort_groups,
};

use self::detect::RawGroup;
use self::store::{Entry, List, Store};
use crate::library::{self, model::Index};
use crate::tidy::files;

/// The folder, at the top of the music folder, that copies are set aside in.
pub const ASIDE_DIR: &str = ".tonearm-removed";
pub const MAX_PER_REQUEST: usize = 200;

pub struct Config {
    /// `None`: nothing to look through.
    pub library: Option<library::Handle>,
    pub music_root: PathBuf,
    pub state_dir: Option<PathBuf>,
    /// Asked to rescan after files moved; `None` in tests without MPD.
    pub mpd: Option<crate::mpd::Client>,
}

/// A refusal, in words, for the HTTP layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DupError(pub String);

impl std::fmt::Display for DupError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for DupError {}

fn refuse(why: impl Into<String>) -> DupError {
    DupError(why.into())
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
    /// One write at a time.
    writing: tokio::sync::Mutex<()>,
    /// Rung when the songs to review may have changed.
    bell: crate::fixes::Bell,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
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

fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A path as MPD knows it: relative, without `..` or empty parts.
fn plain(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.contains('\\')
        && path
            .split('/')
            .all(|p| !p.is_empty() && p != "." && p != "..")
}

/// Removes the empty folders from `dir` up to, not including, `stop`.
fn prune(mut dir: &Path, stop: &Path) {
    while dir != stop && dir.starts_with(stop) {
        if std::fs::remove_dir(dir).is_err() {
            return;
        }
        let Some(up) = dir.parent() else { return };
        dir = up;
    }
}

impl Duplicates {
    /// Builds the finder and starts following the library.
    pub fn start(cfg: Config) -> Arc<Self> {
        let me = Self::new(cfg);
        let weak = Arc::downgrade(&me);
        let mut rx = me.library.as_ref().map(library::Handle::subscribe);
        tokio::spawn(async move {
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

    /// Builds the finder without background work (tests call [`Self::refresh`]).
    pub fn new(cfg: Config) -> Arc<Self> {
        let me = Arc::new(Self {
            store: Store::open(cfg.state_dir.as_deref()),
            audio: Mutex::new(audio::Cache::load(cfg.state_dir.as_deref())),
            library: cfg.library,
            root: cfg.music_root,
            state_dir: cfg.state_dir,
            mpd: cfg.mpd,
            detected: Mutex::new(None),
            check: Mutex::new(Check::default()),
            hidden: Mutex::new(None),
            writing: tokio::sync::Mutex::new(()),
            bell: crate::fixes::Bell::default(),
        });
        me.apply_hidden();
        me
    }

    /// Looks through the library again when it changed, then compares the audio of the
    /// copies not compared yet.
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

    /// How many songs [`Self::groups`] lists, without reading a file.
    pub fn to_review(&self) -> u32 {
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
            .count();
        count(n)
    }

    fn apply_hidden(&self) {
        let Some(lib) = &self.library else { return };
        let set: HashSet<String> = self.store.all(List::Flagged).into_keys().collect();
        let mut applied = lock(&self.hidden);
        if applied.as_deref() != Some(&set) {
            let set = Arc::new(set);
            lib.set_hidden(set.clone());
            *applied = Some(set);
        }
    }

    /// Reads, one file at a time, the copies whose audio key is not known yet.
    async fn compare_audio(self: &Arc<Self>) {
        let Some(det) = lock(&self.detected).clone() else {
            return;
        };
        let me = self.clone();
        let _ = tokio::task::spawn_blocking(move || {
            let paths: Vec<String> = {
                let mut seen = HashSet::new();
                det.groups
                    .iter()
                    .flat_map(|g| g.paths.iter())
                    .filter(|p| seen.insert(p.as_str()))
                    .cloned()
                    .collect()
            };
            let mut todo = Vec::new();
            {
                let mut cache = lock(&me.audio);
                let all: HashSet<&str> = paths.iter().map(String::as_str).collect();
                cache.retain(|p| all.contains(p));
                for p in &paths {
                    if let Some(at) = audio::stamp(&me.root.join(p))
                        && cache.get(p, at).is_none()
                    {
                        todo.push((p.clone(), at));
                    }
                }
            }
            {
                let mut c = lock(&me.check);
                c.total = count(paths.len());
                c.done = count(paths.len() - todo.len());
                c.running = !todo.is_empty();
            }
            for (p, at) in &todo {
                match audio::key(&me.root.join(p)) {
                    Ok(k) => lock(&me.audio).put(p.clone(), *at, k),
                    Err(e) => tracing::debug!(path = %p, error = %e, "duplicates: cannot read"),
                }
                lock(&me.check).done += 1;
            }
            lock(&me.check).running = false;
            if !todo.is_empty()
                && let Some(dir) = &me.state_dir
                && let Err(e) = lock(&me.audio).save(dir)
            {
                tracing::warn!(error = %e, "duplicates: cannot save the audio keys");
            }
        })
        .await;
    }

    fn writable(&self) -> Result<(), String> {
        files::writable(&self.root)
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
            let complete = rank::is_complete(&numbers);
            let tracks = u16::try_from(album.tracks.len()).unwrap_or(u16::MAX);
            keys.push(at.and_then(|at| audio.get(p, at)).map(str::to_owned));
            copies.push(DupCopy {
                path: p.clone(),
                album: album.title.clone(),
                format: library::model::describe_format(p, &track.fmt),
                lossless,
                kbps,
                ms: track.ms,
                bytes,
                flagged: flagged.contains(p),
                same: 0,
                spare: false,
            });
            facts.push(rank::Facts {
                path: p.clone(),
                lossless,
                rate,
                bits,
                kbps,
                album_complete: complete,
                album_tracks: tracks,
                primary: rank::is_primary(p),
            });
            who.push((detect::effective_artist(album, track), track.title.clone()));
        }
        let open: Vec<usize> = (0..copies.len()).filter(|&i| !copies[i].flagged).collect();
        if open.len() < 2 {
            return None;
        }
        let pick = |among: &[usize]| {
            let f: Vec<rank::Facts> = among.iter().map(|&i| facts[i].clone()).collect();
            let (best, why) = rank::choose(&f);
            (among[best], why)
        };
        let (keep, keep_why) = pick(&open);
        // Open copies by audio key; a key two or more share is a set of exact copies.
        let mut sets: Vec<(String, Vec<usize>)> = Vec::new();
        for &i in &open {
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
                pick(members).0
            };
            for &i in members {
                copies[i].same = n;
                copies[i].spare = i != kept;
            }
        }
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

    /// The groups to review, best first (reads the size of every member).
    pub fn groups(&self) -> Vec<DupGroup> {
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
        let groups = tokio::task::spawn_blocking(move || me.groups())
            .await
            .unwrap_or_default();
        let spare: Vec<&DupCopy> = groups
            .iter()
            .flat_map(|g| g.copies.iter())
            .filter(|c| c.spare)
            .collect();
        let why = self.writable().err().unwrap_or_default();
        let c = lock(&self.check);
        DupOverview {
            ready: lock(&self.detected).is_some(),
            checking: c.running,
            done: c.done,
            total: c.total,
            writable: why.is_empty(),
            why,
            spares: count(spare.len()),
            spare_bytes: spare.iter().map(|c| c.bytes).sum(),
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

    fn check_request(&self, paths: &[String]) -> Result<(), DupError> {
        if paths.is_empty() || paths.len() > MAX_PER_REQUEST {
            return Err(refuse(format!(
                "send between 1 and {MAX_PER_REQUEST} paths at a time"
            )));
        }
        if let Some(bad) = paths.iter().find(|p| !plain(p)) {
            return Err(refuse(format!("{bad:?} is not a path in the music folder")));
        }
        self.writable().map_err(refuse)
    }

    /// Flags copies: the library hides them. Each group keeps at least one copy.
    pub async fn flag(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let _w = self.writing.lock().await;
        let me = self.clone();
        let done = tokio::task::spawn_blocking(move || {
            let wanted: HashSet<&str> = paths.iter().map(String::as_str).collect();
            let groups = me.groups();
            let mut known = HashSet::new();
            for g in &groups {
                let open: Vec<&DupCopy> = g.copies.iter().filter(|c| !c.flagged).collect();
                known.extend(open.iter().map(|c| c.path.as_str()));
                if open.iter().all(|c| wanted.contains(c.path.as_str())) {
                    return Err(refuse(
                        "keep at least one copy of each song: choose the one to keep",
                    ));
                }
            }
            if let Some(bad) = paths.iter().find(|p| !known.contains(p.as_str())) {
                return Err(refuse(format!("{bad:?} is not a copy to review")));
            }
            let entries = paths
                .iter()
                .filter_map(|p| {
                    let bytes = audio::stamp(&me.root.join(p)).map_or(0, |s| s.1);
                    Some((p.clone(), me.entry(p, bytes)?))
                })
                .collect();
            me.store
                .add(List::Flagged, entries)
                .map(|n| DupDone {
                    done: count(n),
                    failed: Vec::new(),
                })
                .map_err(refuse)
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))??;
        self.apply_hidden();
        self.bell.ring();
        Ok(done)
    }

    pub async fn unflag(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let _w = self.writing.lock().await;
        let n = self.store.remove(List::Flagged, &paths);
        self.apply_hidden();
        self.bell.ring();
        Ok(DupDone {
            done: count(n),
            failed: Vec::new(),
        })
    }

    /// "Not duplicates": the group is no longer listed (until its copies change).
    pub async fn dismiss(&self, id: &str) -> Result<(), DupError> {
        if id.len() != 16 || !id.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(refuse("not a group"));
        }
        self.writable().map_err(refuse)?;
        let _w = self.writing.lock().await;
        self.store.dismiss(id).map_err(refuse)?;
        self.bell.ring();
        Ok(())
    }

    async fn rescan(&self) -> Option<String> {
        let client = self.mpd.as_ref()?;
        crate::tidy::sync::rescan(client)
            .await
            .err()
            .map(|e| format!("MPD did not rescan: {e}"))
    }

    /// Moves exact copies into [`ASIDE_DIR`]; every path must be a spare copy now. No path:
    /// every spare copy.
    pub async fn set_aside(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, DupError> {
        if paths.is_empty() {
            self.writable().map_err(refuse)?;
        } else {
            self.check_request(&paths)?;
        }
        let _w = self.writing.lock().await;
        let me = self.clone();
        let mut done = tokio::task::spawn_blocking(move || {
            let spare: HashSet<String> = me
                .groups()
                .into_iter()
                .flat_map(|g| g.copies.into_iter())
                .filter(|c| c.spare)
                .map(|c| c.path)
                .collect();
            let paths: Vec<String> = if paths.is_empty() {
                let mut all: Vec<String> = spare.iter().cloned().collect();
                all.sort();
                all
            } else {
                paths
            };
            if let Some(bad) = paths.iter().find(|p| !spare.contains(*p)) {
                return Err(refuse(format!(
                    "{bad:?} is not an exact copy of one that is kept"
                )));
            }
            me.move_aside(&paths, |p, bytes| me.entry(p, bytes))
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))??;
        self.apply_hidden();
        self.bell.ring();
        if done.done > 0
            && let Some(why) = self.rescan().await
        {
            done.failed.push(why);
        }
        Ok(done)
    }

    /// Sets aside the earlier copies of tracks that a requested album has now brought in
    /// complete (Requests, "Find the rest of an album"). Unlike [`Self::set_aside`] the copies
    /// need not hold the same audio: the caller has matched them to the new album's tracks.
    /// Each path must be a track of the library.
    pub async fn set_aside_replaced(
        self: &Arc<Self>,
        paths: Vec<String>,
    ) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let index = self
            .library
            .as_ref()
            .map(library::Handle::raw_index)
            .ok_or_else(|| refuse("the library is not running"))?;
        if let Some(bad) = paths.iter().find(|p| index.track(p).is_none()) {
            return Err(refuse(format!("{bad:?} is not a track of the library")));
        }
        let _w = self.writing.lock().await;
        let me = self.clone();
        let mut done = tokio::task::spawn_blocking(move || {
            me.move_aside(&paths, |p, bytes| {
                index.track(p).map(|(album, track)| Entry {
                    since_ms: now_ms(),
                    title: track.title.clone(),
                    artist: detect::effective_artist(album, track),
                    album: album.title.clone(),
                    bytes,
                })
            })
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))??;
        self.apply_hidden();
        self.bell.ring();
        if done.done > 0
            && let Some(why) = self.rescan().await
        {
            done.failed.push(why);
        }
        Ok(done)
    }

    /// Moves `paths` into [`ASIDE_DIR`] and lists them as set aside. Never overwrites.
    fn move_aside(
        &self,
        paths: &[String],
        entry_of: impl Fn(&str, u64) -> Option<Entry>,
    ) -> Result<DupDone, DupError> {
        let aside = self.root.join(ASIDE_DIR);
        let mut done = DupDone::default();
        let mut moved = Vec::new();
        for p in paths {
            let from = self.root.join(p);
            let to = aside.join(p);
            let bytes = audio::stamp(&from).map_or(0, |s| s.1);
            let entry = entry_of(p, bytes);
            let r = if to.exists() {
                Err("a copy of the same name is already set aside".to_owned())
            } else {
                to.parent()
                    .map_or(Ok(()), std::fs::create_dir_all)
                    .and_then(|()| std::fs::rename(&from, &to))
                    .map_err(files::words)
            };
            match (r, entry) {
                (Ok(()), Some(e)) => {
                    moved.push((p.clone(), e));
                    done.done += 1;
                }
                (Ok(()), None) => done.done += 1,
                (Err(why), _) => done.failed.push(format!("{p}: {why}")),
            }
        }
        self.store.remove(
            List::Flagged,
            &moved.iter().map(|(p, _)| p.clone()).collect::<Vec<_>>(),
        );
        self.store.add(List::Aside, moved).map_err(refuse)?;
        Ok(done)
    }

    pub async fn put_back(self: &Arc<Self>, paths: Vec<String>) -> Result<DupDone, DupError> {
        self.check_request(&paths)?;
        let _w = self.writing.lock().await;
        let me = self.clone();
        let mut done = tokio::task::spawn_blocking(move || {
            let listed = me.store.all(List::Aside);
            let aside = me.root.join(ASIDE_DIR);
            let mut done = DupDone::default();
            let mut back = Vec::new();
            for p in paths.iter().filter(|p| listed.contains_key(*p)) {
                let from = aside.join(p);
                let to = me.root.join(p);
                let r = if to.exists() {
                    Err("a file is there again: move it away first".to_owned())
                } else {
                    to.parent()
                        .map_or(Ok(()), std::fs::create_dir_all)
                        .and_then(|()| std::fs::rename(&from, &to))
                        .map_err(files::words)
                };
                match r {
                    Ok(()) => {
                        if let Some(dir) = from.parent() {
                            prune(dir, &aside);
                        }
                        back.push(p.clone());
                        done.done += 1;
                    }
                    Err(why) => done.failed.push(format!("{p}: {why}")),
                }
            }
            me.store.remove(List::Aside, &back);
            done
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))?;
        if done.done > 0
            && let Some(why) = self.rescan().await
        {
            done.failed.push(why);
        }
        Ok(done)
    }

    /// Deletes the copies set aside, for good. Only files listed as set aside, inside
    /// [`ASIDE_DIR`], are deleted.
    pub async fn empty(self: &Arc<Self>) -> Result<DupDone, DupError> {
        self.writable().map_err(refuse)?;
        let _w = self.writing.lock().await;
        let me = self.clone();
        tokio::task::spawn_blocking(move || {
            let aside = me.root.join(ASIDE_DIR);
            let mut done = DupDone::default();
            let mut gone = Vec::new();
            for p in me.store.all(List::Aside).into_keys().filter(|p| plain(p)) {
                let file = aside.join(&p);
                match std::fs::remove_file(&file) {
                    Ok(()) => done.done += 1,
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                    Err(e) => {
                        done.failed.push(format!("{p}: {}", files::words(e)));
                        continue;
                    }
                }
                if let Some(dir) = file.parent() {
                    prune(dir, &aside);
                }
                gone.push(p);
            }
            me.store.remove(List::Aside, &gone);
            let _ = std::fs::remove_dir(&aside);
            done
        })
        .await
        .map_err(|_| refuse("the request was interrupted"))
    }

    pub fn list(&self, which: List) -> DupList {
        let mut items: Vec<DupItem> = self
            .store
            .all(which)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_plain_relative_paths_are_taken() {
        assert!(plain("A/B/01.flac"));
        for bad in ["", "/etc/passwd", "A/../B", "./a", "A//B", "A\\B", "A/"] {
            assert!(!plain(bad), "{bad}");
        }
    }

    #[test]
    fn group_ids_are_short_hex() {
        let id = id_of(&["a".into(), "b".into()]);
        assert_eq!(id.len(), 16);
        assert_ne!(id, id_of(&["a".into(), "c".into()]));
    }
}
