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
