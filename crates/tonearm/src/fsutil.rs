use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs::{DirEntry, FileType};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use anyhow::{Context as _, Result};
use serde::Serialize;
use serde::de::DeserializeOwned;
use tokio::sync::watch;

use crate::fileerror::FileError;

pub const DEADLINE: Duration = Duration::from_secs(60);
pub const WHOLE_FILE: Duration = Duration::from_secs(600);

thread_local! {
    static OFF: Cell<bool> = const { Cell::new(false) };
}

#[derive(Default)]
pub struct Late(watch::Sender<usize>);

impl Late {
    pub fn count(&self) -> usize {
        *self.0.borrow()
    }

    pub async fn ended(&self) {
        let _ = self.0.subscribe().wait_for(|n| *n == 0).await;
    }
}

pub async fn off<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
) -> Result<T, FileError> {
    off_within(DEADLINE, work).await
}

pub async fn off_within<T, E>(
    limit: Duration,
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<FileError> + Send + 'static,
{
    off_late(limit, &Arc::default(), work).await
}

pub async fn off_late<T, E>(
    limit: Duration,
    late: &Arc<Late>,
    work: impl FnOnce() -> Result<T, E> + Send + 'static,
) -> Result<T, E>
where
    T: Send + 'static,
    E: From<FileError> + Send + 'static,
{
    let mut task = tokio::task::spawn_blocking(move || {
        OFF.with(|o| o.set(true));
        let done = work();
        OFF.with(|o| o.set(false));
        done
    });
    match tokio::time::timeout(limit, &mut task).await {
        Ok(Ok(done)) => done,
        Ok(Err(_)) => Err(FileError::Other("the work was interrupted".to_owned()).into()),
        Err(_) => {
            late.0.send_modify(|n| *n += 1);
            let late = late.clone();
            tokio::spawn(async move {
                let _ = task.await;
                late.0.send_modify(|n| *n -= 1);
            });
            Err(FileError::NoAnswer.into())
        }
    }
}

pub fn must_be_off() {
    debug_assert!(
        OFF.with(Cell::get) || tokio::runtime::Handle::try_current().is_err(),
        "file work on an async thread: wrap it in fsutil::off"
    );
}

pub(crate) fn read_limited(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
    use std::io::Read as _;
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    let file = options.open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(std::io::Error::other("not a regular file"));
    }
    if meta.len() > max as u64 {
        return Err(std::io::Error::other("too big"));
    }
    let mut out = Vec::new();
    file.take(max as u64 + 1).read_to_end(&mut out)?;
    if out.len() > max {
        return Err(std::io::Error::other("too big"));
    }
    Ok(out)
}

pub(crate) fn write_atomic(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write as _;
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let tmp = sibling(path, "", &format!(".{}-{n}.tmp", std::process::id()));
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(mode);
    }
    #[cfg(not(unix))]
    let _ = mode;
    let mut file = options.open(&tmp)?;
    file.write_all(data)
        .and_then(|()| file.sync_all())
        .and_then(|()| {
            drop(file);
            std::fs::rename(&tmp, path)
        })
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    write_atomic(path, data, 0o600).with_context(|| format!("cannot write {}", path.display()))
}

pub(crate) fn save_json<T: Serialize + ?Sized>(
    path: &Path,
    value: &T,
    mode: u32,
) -> std::io::Result<()> {
    let json = serde_json::to_vec(value).map_err(std::io::Error::other)?;
    write_atomic(path, &json, mode)
}

pub(crate) fn load_json<T: DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(text) = std::fs::read(path) else {
        return T::default();
    };
    match serde_json::from_slice(&text) {
        Ok(v) => v,
        Err(e) => {
            let aside = sibling(path, "", ".damaged");
            tracing::warn!(error = %e, file = %path.display(), kept = %aside.display(), "state file is damaged");
            let _ = std::fs::rename(path, aside);
            T::default()
        }
    }
}

pub(crate) fn read_json_map(path: &Path) -> Result<BTreeMap<String, String>> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("{} is not a JSON object of strings", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn sibling(path: &Path, prefix: &str, suffix: &str) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{prefix}{name}{suffix}"))
}

#[derive(Debug)]
pub(crate) struct Locked {
    _file: std::fs::File,
}

const LOCK_WAIT: Duration = Duration::from_secs(5);

pub(crate) fn locked(path: &Path) -> std::io::Result<Locked> {
    let lock = sibling(path, "", ".lock");
    let file = match open_lock(&lock, false) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => match open_lock(&lock, true) {
            Ok(f) => {
                give_owner(path, &lock);
                Ok(f)
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => open_lock(&lock, false),
            Err(e) => Err(e),
        },
        other => other,
    }?;
    wait_for(&file)?;
    Ok(Locked { _file: file })
}

fn open_lock(lock: &Path, create: bool) -> std::io::Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    if create {
        options.write(true).create_new(true);
    } else {
        options.read(true);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600).custom_flags(libc::O_NOFOLLOW);
    }
    options.open(lock)
}

#[cfg(unix)]
fn give_owner(path: &Path, lock: &Path) {
    use std::os::unix::fs::MetadataExt as _;
    let like = std::fs::metadata(path)
        .or_else(|_| std::fs::metadata(path.parent().unwrap_or(Path::new("."))));
    if let Ok(like) = like {
        let _ = std::os::unix::fs::chown(lock, Some(like.uid()), Some(like.gid()));
    }
}

#[cfg(not(unix))]
fn give_owner(_: &Path, _: &Path) {}

#[cfg(unix)]
fn wait_for(file: &std::fs::File) -> std::io::Result<()> {
    use std::os::fd::AsRawFd as _;
    let until = std::time::Instant::now() + LOCK_WAIT;
    loop {
        // SAFETY: flock on a descriptor this function borrows; it touches no memory.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
            return Ok(());
        }
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EWOULDBLOCK) {
            return Err(err);
        }
        if std::time::Instant::now() >= until {
            return Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "another process holds the file",
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[cfg(not(unix))]
fn wait_for(_: &std::fs::File) -> std::io::Result<()> {
    Ok(())
}

pub(crate) fn walk(dir: &Path, depth: usize) -> impl Iterator<Item = Option<(DirEntry, FileType)>> {
    let mut open = Vec::new();
    let mut next = Some((dir.to_path_buf(), depth));
    std::iter::from_fn(move || {
        if let Some((dir, left)) = next.take() {
            match std::fs::read_dir(dir) {
                Ok(entries) => open.push((entries, left)),
                Err(_) => return Some(None),
            }
        }
        loop {
            let (entries, left) = open.last_mut()?;
            let left = *left;
            let Some(entry) = entries.next() else {
                open.pop();
                continue;
            };
            let met = entry.and_then(|e| e.file_type().map(|kind| (e, kind)));
            return Some(met.ok().and_then(|(e, kind)| {
                if kind.is_dir() {
                    next = Some((e.path(), left.checked_sub(1)?));
                }
                Some((e, kind))
            }));
        }
    })
}

pub(crate) fn there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

pub(crate) fn real_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir())
}

pub(crate) fn remove_empty(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            remove_empty(&e.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

pub(crate) fn take_request(path: &Path, max: usize) -> Option<Vec<u8>> {
    let raw = match read_limited(path, max) {
        Ok(r) => Some(r),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(_) => Some(Vec::new()),
    };
    let _ = std::fs::remove_file(path);
    raw
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn atomic_writes_replace_and_limited_reads_refuse_big_files() {
        let d = TempDir::new("fsutil");
        let f = d.join("x.json");
        write_atomic(&f, b"one", 0o644).unwrap();
        write_atomic(&f, b"two", 0o644).unwrap();
        assert_eq!(read_limited(&f, 3).unwrap(), b"two");
        assert_eq!(
            std::fs::read_dir(&d).unwrap().count(),
            1,
            "no temporary file stays"
        );
        assert!(read_limited(&f, 2).is_err());
        assert!(read_limited(&d, 10).is_err());
        #[cfg(unix)]
        {
            let link = d.join("link");
            std::os::unix::fs::symlink(&f, &link).unwrap();
            assert!(read_limited(&link, 10).is_err(), "links are not followed");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_is_exclusive_between_opens_and_works_on_a_read_only_lock_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = TempDir::new("lock");
        let f = d.join("x.json");
        let held = locked(&f).unwrap();
        let lock = d.join("x.json.lock");
        assert_eq!(
            std::fs::metadata(&lock).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let (tx, rx) = std::sync::mpsc::channel();
        let g = f.clone();
        let other = std::thread::spawn(move || {
            let l = locked(&g).unwrap();
            tx.send(()).unwrap();
            drop(l);
        });
        assert!(
            rx.recv_timeout(std::time::Duration::from_millis(200))
                .is_err(),
            "waits while held"
        );
        drop(held);
        rx.recv_timeout(std::time::Duration::from_secs(3)).unwrap();
        other.join().unwrap();
        std::fs::set_permissions(&lock, std::fs::Permissions::from_mode(0o400)).unwrap();
        assert!(locked(&f).is_ok(), "a read-only lock file is enough");
        std::fs::remove_file(&lock).unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), &lock).unwrap();
        assert!(locked(&f).is_err(), "a link is not followed");
        assert!(!d.join("elsewhere").exists());
    }

    #[test]
    fn concurrent_writes_of_one_file_are_never_torn() {
        use std::sync::atomic::AtomicBool;
        let d = TempDir::new("fsutil-concurrent");
        let path = d.join("state.json");
        let contents = [vec![b'a'; 1 << 20], vec![b'b'; 1 << 19]];
        write_atomic(&path, &contents[0], 0o640).unwrap();
        let done = AtomicBool::new(false);
        let (failed, torn) = std::thread::scope(|s| {
            let writers: Vec<_> = contents
                .iter()
                .map(|c| {
                    let path = &path;
                    s.spawn(move || {
                        (0..40)
                            .filter(|_| write_atomic(path, c, 0o640).is_err())
                            .count()
                    })
                })
                .collect();
            let reader = s.spawn(|| {
                let mut torn = 0;
                while !done.load(Ordering::Relaxed) {
                    let seen = std::fs::read(&path).unwrap_or_default();
                    torn += usize::from(!contents.contains(&seen));
                }
                torn
            });
            let failed: usize = writers.into_iter().map(|w| w.join().unwrap()).sum();
            done.store(true, Ordering::Relaxed);
            (failed, reader.join().unwrap())
        });
        assert!(
            failed == 0 && torn == 0,
            "two writers of one file got in each other's way: {failed} writes failed, {torn} torn reads"
        );
        assert_eq!(
            std::fs::read_dir(&d).unwrap().count(),
            1,
            "no temporary file is left"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o640);
        }
    }

    #[test]
    fn saved_json_reads_back_and_a_damaged_file_is_kept_aside() {
        let d = TempDir::new("fsutil-json");
        let f = d.join("x.json");
        assert_eq!(load_json::<Vec<u8>>(&f), Vec::<u8>::new());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 0);
        save_json(&f, &[1u8, 2], 0o600).unwrap();
        assert_eq!(load_json::<Vec<u8>>(&f), [1, 2]);
        std::fs::write(&f, b"\xff").unwrap();
        assert_eq!(load_json::<Vec<u8>>(&f), Vec::<u8>::new());
        assert_eq!(std::fs::read(d.join("x.json.damaged")).unwrap(), b"\xff");
        assert!(!f.exists());
    }

    #[test]
    fn only_a_missing_file_reads_as_an_empty_map() {
        let d = TempDir::new("fsutil-map");
        let f = d.join("x.json");
        assert!(read_json_map(&f).unwrap().is_empty());
        std::fs::write(&f, r#"{"a":"b"}"#).unwrap();
        assert_eq!(read_json_map(&f).unwrap()["a"], "b");
        assert!(read_json_map(&d).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn a_walk_lists_a_link_to_a_folder_without_following_it_and_stops_at_its_depth() {
        let d = TempDir::new("fsutil-walk");
        let top = d.join("top");
        std::fs::create_dir_all(top.join("a/b")).unwrap();
        std::fs::write(top.join("a/b/file"), b"x").unwrap();
        std::fs::create_dir_all(d.join("elsewhere")).unwrap();
        std::fs::write(d.join("elsewhere/secret"), b"x").unwrap();
        std::os::unix::fs::symlink(d.join("elsewhere"), top.join("link")).unwrap();
        let met = |dir: &Path, depth| {
            let mut all: Vec<String> = walk(dir, depth)
                .map(|m| match m {
                    Some((e, _)) => e.path().strip_prefix(&top).unwrap().display().to_string(),
                    None => "unseen".to_owned(),
                })
                .collect();
            all.sort();
            all
        };
        assert_eq!(met(&top, 2), ["a", "a/b", "a/b/file", "link"]);
        assert_eq!(met(&top, 1), ["a", "link", "unseen"]);
        assert_eq!(met(&d.join("nowhere"), 1), ["unseen"]);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let d = TempDir::new("fsutil-fail");
        let target = d.join("x.json");
        std::fs::create_dir_all(target.join("in-the-way")).unwrap();
        assert!(write_atomic(&target, b"one", 0o600).is_err());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::remove_dir_all(&target).unwrap();
        write_atomic(&target, b"two", 0o600).unwrap();
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), b"two");
    }

    #[tokio::test]
    async fn work_that_does_not_answer_is_given_up_and_work_on_an_async_thread_is_caught() {
        let slow: Result<(), FileError> = off_within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        })
        .await;
        assert_eq!(slow, Err(FileError::NoAnswer));
        let root = TempDir::new("fsutil-slow-tags");
        let song = root.join("a.flac");
        let slow = off_within(Duration::from_millis(50), move || {
            std::thread::sleep(Duration::from_millis(400));
            crate::tidy::tags::write(&song, &Vec::new())
        })
        .await;
        assert_eq!(
            slow,
            Err(FileError::NoAnswer),
            "a tag write is given up too"
        );
        let late = Arc::new(Late::default());
        let slow: Result<(), String> = off_late(Duration::from_millis(50), &late, || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        })
        .await;
        assert_eq!(slow, Err(FileError::NoAnswer.to_string()));
        assert_eq!(late.count(), 1, "still under way");
        let ended = tokio::time::timeout(Duration::from_secs(5), late.ended()).await;
        assert_eq!((ended, late.count()), (Ok(()), 0), "ended");
        let quick: Result<(), FileError> = off_late(Duration::from_secs(5), &late, || Ok(())).await;
        assert_eq!((quick, late.count()), (Ok(()), 0));
        let here: Result<(), FileError> = off(|| {
            must_be_off();
            Ok(())
        })
        .await;
        assert_eq!(here, Ok(()));
        let caught = tokio::spawn(async { must_be_off() }).await;
        assert!(caught.is_err(), "file work on an async thread panics");
    }

    #[tokio::test]
    #[should_panic(expected = "file work on an async thread")]
    async fn a_file_call_on_an_async_worker_is_caught() {
        let _ = crate::tidy::tags::write(Path::new("nowhere.flac"), &Vec::new());
    }
}
