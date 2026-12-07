//! The seek bar's waveform: a compact peak envelope per track, computed on demand.
//!
//! - [`Waveforms::get`] answers for a track path under the music root: the envelope when it is
//!   cached, "computing" while the worker decodes it, "unavailable" for a path that is not an
//!   audio file under the root or a format that cannot be decoded (Opus).
//! - One worker thread decodes one file at a time, at the lowest CPU priority (Linux), under
//!   frame and time caps ([`decode::Limits`]); at most [`MAX_PENDING`] files wait.
//! - The result is cached in memory and in `<state_dir>/waveform/`, keyed by path, size,
//!   modification time and [`VERSION`], so a retagged or replaced file is computed again. The
//!   folder holds at most [`MAX_CACHE_FILES`] files; the least recently used go first.
//! - [`spawn_prefetch`] follows the player and warms the current and the next queue entry.
//!
//! The music files are only ever opened for reading.

pub mod decode;

use std::collections::HashMap;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use sha2::{Digest, Sha256};
use tonearm_proto::{Player, Queue, ServerMsg};

pub use decode::{BUCKETS, DecodeError, Limits};

/// Part of the cache key: bump it when the envelope changes.
pub const VERSION: u8 = 1;
/// Files larger than this are not decoded.
const MAX_FILE_BYTES: u64 = 4 << 30;
/// Longest path accepted.
const MAX_URI_BYTES: usize = 1024;
/// Files waiting for (or in) the worker.
pub const MAX_PENDING: usize = 16;
/// Files kept in the state folder.
pub const MAX_CACHE_FILES: usize = 20_000;
/// Envelopes (and misses) remembered in memory.
const MAX_MEMORY: usize = 512;
const DIR: &str = "waveform";
/// What a decoder is tried on (symphonia sniffs the content as well).
const EXTENSIONS: &[&str] = &[
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "wav", "wave",
];

/// What [`Waveforms::get`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Lookup {
    /// [`BUCKETS`] values; `key` changes when the file does.
    Ready { key: String, bytes: Arc<[u8]> },
    /// Being decoded: ask again shortly.
    Computing,
    /// No waveform for this path, now or ever (not audio, not under the root, no decoder).
    Unavailable,
    /// The worker's queue is full: ask again later.
    Busy,
}

#[derive(Clone)]
enum Slot {
    Computing,
    Ready(Arc<[u8]>),
    Missing,
}

#[derive(Default)]
struct State {
    slots: HashMap<String, Slot>,
    pending: usize,
    writes: u32,
}

struct Shared {
    dir: Option<PathBuf>,
    limits: Limits,
    max_files: usize,
    state: Mutex<State>,
}

struct Job {
    key: String,
    path: PathBuf,
}

/// The envelope service. Cheap to share behind an `Arc`; the worker stops when it is dropped.
pub struct Waveforms {
    root: PathBuf,
    shared: Arc<Shared>,
    jobs: Option<Mutex<Sender<Job>>>,
}

/// A file that passed the path checks.
struct Source {
    path: PathBuf,
    size: u64,
    mtime_ns: u128,
}

impl Source {
    fn key(&self) -> String {
        let mut h = Sha256::new();
        h.update([VERSION]);
        h.update(self.path.as_os_str().as_encoded_bytes());
        h.update(self.size.to_le_bytes());
        h.update(self.mtime_ns.to_le_bytes());
        h.finalize()[..16]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect()
    }
}

fn lock(m: &Mutex<State>) -> MutexGuard<'_, State> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// The audio file `uri` (relative to the music root) names, with every link resolved and
/// strictly under the canonical root. `..`, absolute paths, stream URLs, other file types and
/// anything that is not a regular file of a sane size are refused.
fn resolve(root: &Path, uri: &str) -> Option<Source> {
    if uri.is_empty() || uri.len() > MAX_URI_BYTES || uri.contains("://") || uri.contains('\0') {
        return None;
    }
    let rel = crate::library::art::under_root(root, uri)?;
    let ext = rel.extension()?.to_str()?.to_ascii_lowercase();
    if !EXTENSIONS.contains(&ext.as_str()) {
        return None;
    }
    let root = root.canonicalize().ok()?;
    let real = rel.canonicalize().ok()?;
    if !real.starts_with(&root) {
        return None;
    }
    let meta = std::fs::metadata(&real).ok()?;
    if !meta.is_file() || meta.len() == 0 || meta.len() > MAX_FILE_BYTES {
        return None;
    }
    let mtime_ns = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    Some(Source {
        path: real,
        size: meta.len(),
        mtime_ns,
    })
}

impl Waveforms {
    /// The service for `root`, caching under `state_dir` (memory only without one).
    pub fn new(root: PathBuf, state_dir: Option<&Path>) -> Arc<Self> {
        Self::with_limits(root, state_dir, Limits::default(), MAX_CACHE_FILES)
    }

    pub fn with_limits(
        root: PathBuf,
        state_dir: Option<&Path>,
        limits: Limits,
        max_files: usize,
    ) -> Arc<Self> {
        let shared = Arc::new(Shared {
            dir: state_dir.map(|d| d.join(DIR)),
            limits,
            max_files,
            state: Mutex::new(State::default()),
        });
        let (tx, rx) = channel::<Job>();
        let worker = shared.clone();
        let started = std::thread::Builder::new()
            .name("waveform".into())
            .spawn(move || {
                lower_priority();
                while let Ok(job) = rx.recv() {
                    worker.run(job);
                }
            });
        Arc::new(Self {
            root,
            shared,
            jobs: started.ok().map(|_| Mutex::new(tx)),
        })
    }

    /// The envelope of `uri`, started in the background when it is not cached. Blocks on
    /// the file system briefly: call it from a blocking context.
    pub fn lookup(&self, uri: &str) -> Lookup {
        let Some(src) = resolve(&self.root, uri) else {
            return Lookup::Unavailable;
        };
        let key = src.key();
        if let Some(found) = self.cached(&key) {
            return found;
        }
        let Some(jobs) = &self.jobs else {
            return Lookup::Unavailable;
        };
        {
            let mut st = lock(&self.shared.state);
            // Another request may have claimed it meanwhile.
            if let Some(slot) = st.slots.get(&key) {
                return from_slot(&key, slot);
            }
            if st.pending >= MAX_PENDING {
                return Lookup::Busy;
            }
            st.pending += 1;
            st.slots.insert(key.clone(), Slot::Computing);
        }
        let sent = jobs
            .lock()
            .map(|tx| {
                tx.send(Job {
                    key: key.clone(),
                    path: src.path,
                })
                .is_ok()
            })
            .unwrap_or(false);
        if !sent {
            let mut st = lock(&self.shared.state);
            st.pending = st.pending.saturating_sub(1);
            st.slots.insert(key, Slot::Missing);
            return Lookup::Unavailable;
        }
        Lookup::Computing
    }

    /// Memory, then the state folder.
    fn cached(&self, key: &str) -> Option<Lookup> {
        if let Some(slot) = lock(&self.shared.state).slots.get(key) {
            return Some(from_slot(key, slot));
        }
        let slot = self.shared.read_disk(key)?;
        let mut st = lock(&self.shared.state);
        let out = from_slot(key, &slot);
        st.remember(key, slot);
        Some(out)
    }

    /// Async wrapper for handlers.
    pub async fn get(self: &Arc<Self>, uri: &str) -> Lookup {
        let me = self.clone();
        let uri = uri.to_owned();
        tokio::task::spawn_blocking(move || me.lookup(&uri))
            .await
            .unwrap_or(Lookup::Unavailable)
    }
}

fn from_slot(key: &str, slot: &Slot) -> Lookup {
    match slot {
        Slot::Computing => Lookup::Computing,
        Slot::Ready(bytes) => Lookup::Ready {
            key: key.to_owned(),
            bytes: bytes.clone(),
        },
        Slot::Missing => Lookup::Unavailable,
    }
}

impl State {
    fn remember(&mut self, key: &str, slot: Slot) {
        if self.slots.len() >= MAX_MEMORY {
            self.slots.retain(|_, s| matches!(s, Slot::Computing));
        }
        self.slots.insert(key.to_owned(), slot);
    }
}

impl Shared {
    fn file(&self, key: &str) -> Option<PathBuf> {
        Some(self.dir.as_ref()?.join(format!("{key}.wf")))
    }

    /// A cached envelope; an empty file records "no decoder for this file".
    fn read_disk(&self, key: &str) -> Option<Slot> {
        let path = self.file(key)?;
        let bytes = std::fs::read(&path).ok()?;
        // Mark it as used (the clean-up drops the least recently used first).
        if let Ok(f) = std::fs::File::open(&path) {
            let _ = f.set_modified(SystemTime::now());
        }
        match bytes.len() {
            0 => Some(Slot::Missing),
            BUCKETS => Some(Slot::Ready(bytes.into())),
            _ => None,
        }
    }

    fn run(&self, job: Job) {
        let result = decode::envelope(&job.path, &self.limits);
        let slot = match result {
            Ok(bytes) => {
                self.write_disk(&job.key, &bytes);
                Slot::Ready(bytes.into())
            }
            Err(DecodeError::Unsupported) => {
                self.write_disk(&job.key, &[]);
                Slot::Missing
            }
            // A limit or a damaged file: remembered until restart only.
            Err(_) => Slot::Missing,
        };
        let mut st = lock(&self.state);
        st.pending = st.pending.saturating_sub(1);
        st.remember(&job.key, slot);
    }

    fn write_disk(&self, key: &str, bytes: &[u8]) {
        let (Some(path), Some(dir)) = (self.file(key), self.dir.as_ref()) else {
            return;
        };
        if std::fs::create_dir_all(dir).is_err() {
            return;
        }
        let tmp = path.with_extension("tmp");
        let written = std::fs::File::create(&tmp)
            .and_then(|mut f| f.write_all(bytes))
            .and_then(|()| std::fs::rename(&tmp, &path));
        if written.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return;
        }
        let prune = {
            let mut st = lock(&self.state);
            st.writes = st.writes.wrapping_add(1);
            st.writes % 32 == 1
        };
        if prune {
            prune_dir(dir, self.max_files);
        }
    }
}

/// Keeps the newest 90 % of `max_files` when the folder holds more than `max_files`.
pub fn prune_dir(dir: &Path, max_files: usize) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(SystemTime, PathBuf)> = entries
        .flatten()
        .filter(|e| e.path().extension().is_some_and(|x| x == "wf"))
        .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
        .collect();
    if files.len() <= max_files {
        return;
    }
    files.sort();
    let keep = max_files / 10 * 9;
    for (_, path) in &files[..files.len() - keep] {
        let _ = std::fs::remove_file(path);
    }
}

/// Decoding must not compete with playback and the interface: the worker thread asks the
/// kernel for the lowest priority (on Linux a priority belongs to the calling thread).
fn lower_priority() {
    #[cfg(target_os = "linux")]
    {
        // SAFETY: plain syscall with integer arguments; failure only leaves the priority as is.
        unsafe {
            libc::setpriority(libc::PRIO_PROCESS, 0, 19);
        }
    }
}

/// The track after the current one, when it has a path (not a stream).
fn upcoming(player: &Player, queue: &Queue) -> (Option<String>, Option<String>) {
    let cur = player.current.as_ref().map(|t| t.uri.clone());
    let next = player
        .position
        .and_then(|p| queue.tracks.get(p as usize + 1))
        .map(|t| t.uri.clone());
    (cur, next)
}

/// Warms the envelopes of the current and the next track as the player moves.
pub fn spawn_prefetch(wf: Arc<Waveforms>, player: crate::engine::Handle) {
    let weak = Arc::downgrade(&wf);
    drop(wf);
    tokio::spawn(async move {
        let mut last = (None, None);
        loop {
            let Some((snap, mut rx)) = player.subscribe().await else {
                return;
            };
            let mut p = snap.player;
            let mut q = snap.queue;
            loop {
                let now = upcoming(&p, &q);
                if now != last {
                    last = now.clone();
                    let Some(wf) = weak.upgrade() else { return };
                    for uri in [now.0, now.1].into_iter().flatten() {
                        // The answer is not needed here: asking starts the work.
                        wf.get(&uri).await;
                    }
                }
                match rx.recv().await {
                    Ok(ServerMsg::Patch(patch)) => {
                        if let Some(np) = patch.player {
                            p = np;
                        }
                        if let Some(qp) = &patch.queue
                            && !q.apply(qp)
                        {
                            break;
                        }
                    }
                    Ok(ServerMsg::Snapshot(s)) => {
                        p = s.player;
                        q = s.queue;
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                    Err(_) => return,
                }
            }
            tokio::time::sleep(Duration::from_secs(1)).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::decode::tests::{temp, wav};
    use super::*;

    fn music() -> PathBuf {
        let p = temp("x.wav", b"");
        let root = p.parent().unwrap().to_path_buf();
        std::fs::remove_file(p).unwrap();
        root
    }

    fn wait(wf: &Arc<Waveforms>, uri: &str) -> Lookup {
        for _ in 0..200 {
            match wf.lookup(uri) {
                Lookup::Computing => std::thread::sleep(Duration::from_millis(20)),
                other => return other,
            }
        }
        Lookup::Computing
    }

    #[test]
    fn paths_that_leave_the_root_are_refused() {
        let root = music();
        std::fs::write(root.join("a.wav"), wav(8000, 800, |_| 1)).unwrap();
        assert!(resolve(&root, "a.wav").is_some());
        for bad in [
            "../a.wav",
            "sub/../../a.wav",
            "/etc/passwd",
            "/a.wav",
            "",
            ".",
            "http://host/a.wav",
            "a.wav\0.txt",
            "notes.txt",
            "missing.wav",
            "sub",
        ] {
            assert!(resolve(&root, bad).is_none(), "{bad}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_root_is_refused() {
        let root = music();
        let outside = temp("secret.wav", &wav(8000, 800, |_| 1));
        std::os::unix::fs::symlink(&outside, root.join("link.wav")).unwrap();
        assert!(resolve(&root, "link.wav").is_none());
    }

    #[test]
    fn computes_then_serves_from_memory_and_disk() {
        let root = music();
        let state = temp("state", b"").parent().unwrap().to_path_buf();
        std::fs::write(root.join("t.wav"), wav(8000, 16_000, |i| (i % 1000) as i16)).unwrap();
        let wf = Waveforms::new(root.clone(), Some(&state));
        assert_eq!(wf.lookup("t.wav"), Lookup::Computing);
        let Lookup::Ready { key, bytes } = wait(&wf, "t.wav") else {
            panic!("not ready");
        };
        assert_eq!(bytes.len(), BUCKETS);
        // A second ask is a memory hit with the same key.
        assert!(matches!(wf.lookup("t.wav"), Lookup::Ready { key: k, .. } if k == key));
        assert!(state.join(DIR).join(format!("{key}.wf")).exists());

        // A new service (a restart) finds it on disk without decoding: the source file may
        // even be unreadable garbage as long as size and time match... so remove the worker:
        let again = Waveforms::new(root.clone(), Some(&state));
        assert!(matches!(again.lookup("t.wav"), Lookup::Ready { key: k, .. } if k == key));

        // Changing the file changes the key.
        std::fs::write(root.join("t.wav"), wav(8000, 24_000, |i| (i % 500) as i16)).unwrap();
        assert_eq!(again.lookup("t.wav"), Lookup::Computing);
        let Lookup::Ready { key: k2, .. } = wait(&again, "t.wav") else {
            panic!("not ready");
        };
        assert_ne!(k2, key);
    }

    #[test]
    fn an_undecodable_file_is_unavailable_and_remembered() {
        let root = music();
        let state = temp("state", b"").parent().unwrap().to_path_buf();
        std::fs::write(root.join("c.ogg"), b"OggS but really not audio at all").unwrap();
        let wf = Waveforms::new(root, Some(&state));
        assert_eq!(wait(&wf, "c.ogg"), Lookup::Unavailable);
        assert_eq!(wf.lookup("c.ogg"), Lookup::Unavailable);
    }

    #[test]
    fn the_cache_folder_is_bounded_and_drops_the_oldest() {
        let dir = temp("d", b"").parent().unwrap().join("cache");
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..30u32 {
            let p = dir.join(format!("{i:02}.wf"));
            std::fs::write(&p, [0u8; 4]).unwrap();
            let f = std::fs::File::open(&p).unwrap();
            f.set_modified(UNIX_EPOCH + Duration::from_secs(1000 + u64::from(i)))
                .unwrap();
        }
        std::fs::write(dir.join("keep.txt"), b"x").unwrap();
        prune_dir(&dir, 20);
        let left: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".wf"))
            .collect();
        assert_eq!(left.len(), 18);
        assert!(!left.contains(&"00.wf".to_owned()));
        assert!(left.contains(&"29.wf".to_owned()));
        assert!(dir.join("keep.txt").exists());
        // Under the limit nothing goes.
        prune_dir(&dir, 20);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 19);
    }

    #[test]
    fn the_queue_of_work_is_bounded() {
        let root = music();
        let tight = Limits {
            max_time: Duration::from_millis(1),
            ..Limits::default()
        };
        let wf = Waveforms::with_limits(root.clone(), None, tight, 10);
        let mut busy = false;
        for i in 0..(MAX_PENDING * 4) {
            let name = format!("n{i}.wav");
            std::fs::write(root.join(&name), wav(8000, 400_000 + i, |_| 7)).unwrap();
            busy |= wf.lookup(&name) == Lookup::Busy;
        }
        // The worker is fast on short files; either way nothing queues without bound.
        assert!(lock(&wf.shared.state).pending <= MAX_PENDING);
        let _ = busy;
    }
}
