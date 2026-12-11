//! Reading and replacing the server's own files (docs/ARCHITECTURE.md, "Configuration and
//! state"). Files in the music folder are written by `covers/write.rs` and `tidy/`, which keep
//! the owner's permissions.

use std::path::{Path, PathBuf};

/// Reads a regular file of at most `max` bytes without following a link at its last
/// component and without blocking on a FIFO (the helper reads files the server wrote).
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

/// Replaces `path` with `data` through a new temporary file next to it (never through an
/// existing file or link) and a rename. A leftover temporary file (a crash, or a planted link)
/// is removed first, which never follows it, and the temporary file is removed when the write
/// fails. `mode` applies on Unix. Two writes of one path at once would share the temporary
/// file: callers serialise them.
pub(crate) fn write_atomic(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = tmp_path(path);
    let _ = std::fs::remove_file(&tmp);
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

/// Held while a state file that another process also writes is read, changed and replaced:
/// an exclusive `flock` on `<file>.lock`, released when this is dropped (or the process ends).
/// Never held across an `.await`.
#[derive(Debug)]
pub(crate) struct Locked {
    _file: std::fs::File,
}

/// How long [`locked`] waits for another process to let go.
const LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

fn lock_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!("{name}.lock"))
}

/// Locks `path` against the other processes that write it (the server, the setup helper,
/// `tonearm import-mympd`). The lock file is opened read-only when it exists (a lock does not
/// need more), else created with mode 0600 and the owner of `path` (or of its folder), so the
/// server and a helper run as root can both open it later. Links are not followed. `Err`: the
/// caller must not write.
pub(crate) fn locked(path: &Path) -> std::io::Result<Locked> {
    let lock = lock_path(path);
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

fn tmp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.tmp"))
}

/// Reads the request file a path unit fired for and removes it, so the unit does not fire again
/// whatever happens next. `None`: there was none. An unreadable one is an empty request.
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

    #[test]
    fn atomic_writes_replace_and_limited_reads_refuse_big_files() {
        let d = std::env::temp_dir().join(format!("tonearm-fsutil-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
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
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_lock_is_exclusive_between_opens_and_works_on_a_read_only_lock_file() {
        use std::os::unix::fs::PermissionsExt as _;
        let d = std::env::temp_dir().join(format!("tonearm-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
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
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_failed_write_leaves_no_temporary_file() {
        let d = std::env::temp_dir().join(format!("tonearm-fsutil-fail-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let target = d.join("x.json");
        std::fs::create_dir_all(target.join("in-the-way")).unwrap();
        assert!(write_atomic(&target, b"one", 0o600).is_err());
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        std::fs::write(tmp_path(&target), b"left by a crash").unwrap();
        std::fs::remove_dir_all(&target).unwrap();
        write_atomic(&target, b"two", 0o600).unwrap();
        assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
        assert_eq!(std::fs::read(&target).unwrap(), b"two");
        let _ = std::fs::remove_dir_all(&d);
    }
}
