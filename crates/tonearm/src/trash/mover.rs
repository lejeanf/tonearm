use std::cell::Cell;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use crate::duplicates::audio::{Stamp, stamp};
use crate::tidy::files;

pub const DEADLINE: Duration = Duration::from_secs(60);
const RETRIES: u32 = 2;
const RETRY_PAUSE: Duration = Duration::from_millis(200);
const MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    Missing,
    Taken,
    Changed,
    Link,
    Outside(String),
    ReadOnly,
    Full,
    NoAnswer,
    Unconfirmed,
    Other(String),
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Missing => "the file is not there any more",
            Self::Taken => "something already has this name where it would go",
            Self::Changed => "the file changed since it was compared",
            Self::Link => "a link, left alone",
            Self::Outside(why) | Self::Other(why) => why,
            Self::ReadOnly => "it cannot be written: read-only, or no permission",
            Self::Full => "the disk is full",
            Self::NoAnswer => {
                "the music folder did not answer in time; the change may still finish: check the trash"
            }
            Self::Unconfirmed => "the move could not be confirmed on disk",
        })
    }
}

impl From<std::io::Error> for Refused {
    fn from(e: std::io::Error) -> Self {
        match e.kind() {
            ErrorKind::NotFound => Self::Missing,
            ErrorKind::AlreadyExists | ErrorKind::DirectoryNotEmpty => Self::Taken,
            ErrorKind::ReadOnlyFilesystem | ErrorKind::PermissionDenied => Self::ReadOnly,
            ErrorKind::StorageFull | ErrorKind::QuotaExceeded => Self::Full,
            ErrorKind::TimedOut => Self::NoAnswer,
            _ => Self::Other(e.to_string()),
        }
    }
}

impl From<Refused> for String {
    fn from(r: Refused) -> Self {
        r.to_string()
    }
}

thread_local! {
    static OFF: Cell<bool> = const { Cell::new(false) };
}

pub async fn off<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    off_within(DEADLINE, work).await
}

pub async fn off_within<T: Send + 'static>(
    limit: Duration,
    work: impl FnOnce() -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    off_late(limit, &Arc::default(), work).await
}

pub async fn off_late<T: Send + 'static>(
    limit: Duration,
    late: &Arc<AtomicUsize>,
    work: impl FnOnce() -> Result<T, Refused> + Send + 'static,
) -> Result<T, Refused> {
    let mut task = tokio::task::spawn_blocking(move || {
        OFF.with(|o| o.set(true));
        let done = work();
        OFF.with(|o| o.set(false));
        done
    });
    match tokio::time::timeout(limit, &mut task).await {
        Ok(Ok(done)) => done,
        Ok(Err(_)) => Err(Refused::Other("the work was interrupted".to_owned())),
        Err(_) => {
            late.fetch_add(1, Ordering::SeqCst);
            let late = late.clone();
            tokio::spawn(async move {
                let _ = task.await;
                late.fetch_sub(1, Ordering::SeqCst);
            });
            Err(Refused::NoAnswer)
        }
    }
}

pub fn must_be_off() {
    debug_assert!(
        OFF.with(Cell::get) || tokio::runtime::Handle::try_current().is_err(),
        "file work on an async thread: wrap it in mover::off"
    );
}

fn retried<T>(mut call: impl FnMut() -> std::io::Result<T>) -> std::io::Result<T> {
    let mut left = RETRIES;
    loop {
        match call() {
            Err(e)
                if left > 0
                    && matches!(
                        e.kind(),
                        ErrorKind::StaleNetworkFileHandle | ErrorKind::Interrupted
                    ) =>
            {
                left -= 1;
                std::thread::sleep(RETRY_PAUSE);
            }
            other => return other,
        }
    }
}

fn there(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok()
}

fn make_parents(root: &Path, rel: &str, like: &Metadata) -> Result<(), Refused> {
    let mut dir = root.to_path_buf();
    let Some((parents, _)) = rel.rsplit_once('/') else {
        return Ok(());
    };
    for part in parents.split('/') {
        dir.push(part);
        match std::fs::create_dir(&dir) {
            Ok(()) => files::same_owner(like, &dir),
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(())
}

fn sync_dir(dir: Option<&Path>) {
    if let Some(dir) = dir
        && let Ok(d) = std::fs::File::open(dir)
    {
        let _ = d.sync_all();
    }
}

fn same_bytes(a: &Path, b: &Path) -> std::io::Result<bool> {
    use std::io::Read as _;
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let (mut x, mut y) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let n = a.read(&mut x)?;
        if n == 0 {
            return Ok(b.read(&mut y)? == 0);
        }
        b.read_exact(&mut y[..n])?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
    }
}

fn copy_file(source: &Path, target: &Path, meta: &Metadata) -> Result<(), Refused> {
    let part = files::temp_copy(target);
    let copied = (|| {
        let mut from = std::fs::File::open(source)?;
        let mut to = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        std::io::copy(&mut from, &mut to)?;
        if let Ok(at) = meta.modified() {
            let _ = to.set_modified(at);
        }
        to.sync_all()?;
        drop(to);
        if !same_bytes(source, &part)? {
            return Err(std::io::Error::other("the copy differs from the file"));
        }
        files::same_owner(meta, &part);
        std::fs::hard_link(&part, target)?;
        std::fs::remove_file(&part)
    })();
    if let Err(e) = copied {
        let _ = std::fs::remove_file(&part);
        return Err(e.into());
    }
    sync_dir(target.parent());
    std::fs::remove_file(source)?;
    Ok(())
}

fn copy_across(source: &Path, target: &Path, depth: usize) -> Result<(), Refused> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        return Err(Refused::Link);
    }
    if !meta.is_dir() {
        return copy_file(source, target, &meta);
    }
    if depth >= MAX_DEPTH {
        return Err(Refused::Other("too many folders inside".to_owned()));
    }
    std::fs::create_dir(target)?;
    files::same_owner(&meta, target);
    for entry in std::fs::read_dir(source)? {
        let entry = entry?;
        copy_across(&entry.path(), &target.join(entry.file_name()), depth + 1)?;
    }
    std::fs::remove_dir(source)?;
    Ok(())
}

fn bring_back(copy: &Path, home: &Path, depth: usize) -> Result<(), Refused> {
    let Ok(meta) = std::fs::symlink_metadata(copy) else {
        return Ok(());
    };
    if !meta.is_dir() {
        if !there(home) {
            return copy_file(copy, home, &meta);
        }
        if same_bytes(copy, home)? {
            std::fs::remove_file(copy)?;
        }
        return Ok(());
    }
    if depth >= MAX_DEPTH {
        return Err(Refused::Other("too many folders inside".to_owned()));
    }
    match std::fs::create_dir(home) {
        Ok(()) => files::same_owner(&meta, home),
        Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.into()),
    }
    for entry in std::fs::read_dir(copy)? {
        let entry = entry?;
        bring_back(&entry.path(), &home.join(entry.file_name()), depth + 1)?;
    }
    std::fs::remove_dir(copy)?;
    Ok(())
}

fn carry(source: &Path, target: &Path) -> Result<(), Refused> {
    let failed = match copy_across(source, target, 0) {
        Ok(()) => return Ok(()),
        Err(why) => why,
    };
    if failed != Refused::Taken
        && let Err(e) = bring_back(target, source, 0)
    {
        tracing::warn!(path = %source.display(), error = %e, "cannot move back");
    }
    Err(failed)
}

pub fn move_path(root: &Path, from: &str, to: &str, expect: Option<Stamp>) -> Result<(), Refused> {
    must_be_off();
    let source = files::inside(root, from).map_err(Refused::Outside)?;
    let target = files::inside(root, to).map_err(Refused::Outside)?;
    let meta = std::fs::symlink_metadata(&source)?;
    if meta.file_type().is_symlink() {
        return Err(Refused::Link);
    }
    if expect.is_some_and(|e| stamp(&source) != Some(e)) {
        return Err(Refused::Changed);
    }
    if there(&target) {
        return Err(Refused::Taken);
    }
    let like = std::fs::metadata(source.parent().unwrap_or(root))?;
    make_parents(root, to, &like)?;
    match retried(|| std::fs::rename(&source, &target)) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::CrossesDevices => carry(&source, &target)?,
        Err(e) if e.kind() == ErrorKind::NotFound && there(&target) && !there(&source) => {}
        Err(e) => return Err(e.into()),
    }
    if there(&target) && !there(&source) {
        Ok(())
    } else {
        Err(Refused::Unconfirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("tonearm-mover-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn write(root: &Path, rel: &str, body: &[u8]) {
        let f = root.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }

    #[test]
    fn a_file_moves_with_its_bytes_and_the_folders_it_needs() {
        let root = dir("move");
        write(&root, "A/1.flac", b"audio");
        move_path(&root, "A/1.flac", "T/9/A/1.flac", None).unwrap();
        assert!(!root.join("A/1.flac").exists());
        assert_eq!(std::fs::read(root.join("T/9/A/1.flac")).unwrap(), b"audio");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn each_refusal_leaves_both_places_as_they_were() {
        let root = dir("refuse");
        write(&root, "A/1.flac", b"mine");
        write(&root, "T/1.flac", b"theirs");
        assert_eq!(
            move_path(&root, "A/gone.flac", "T/2.flac", None),
            Err(Refused::Missing)
        );
        assert_eq!(
            move_path(&root, "A/1.flac", "T/1.flac", None),
            Err(Refused::Taken)
        );
        assert_eq!(std::fs::read(root.join("T/1.flac")).unwrap(), b"theirs");
        let was = stamp(&root.join("A/1.flac")).unwrap();
        write(&root, "A/1.flac", b"mine, edited");
        assert_eq!(
            move_path(&root, "A/1.flac", "T/2.flac", Some(was)),
            Err(Refused::Changed)
        );
        assert!(matches!(
            move_path(&root, "../A/1.flac", "T/2.flac", None),
            Err(Refused::Outside(_))
        ));
        assert!(root.join("A/1.flac").exists() && !root.join("T/2.flac").exists());
        let now = stamp(&root.join("A/1.flac"));
        move_path(&root, "A/1.flac", "T/2.flac", now).unwrap();
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_is_a_letter_of_a_name_and_two_dots_still_leave_the_folder() {
        let root = dir("backslash");
        write(&root, "A/Back\\Slash/1.flac", b"one");
        move_path(&root, "A/Back\\Slash/1.flac", "B/New\\Name/1.flac", None).unwrap();
        assert_eq!(
            std::fs::read(root.join("B/New\\Name/1.flac")).unwrap(),
            b"one"
        );
        for out in ["..\\x/../../1.flac", "B/../../1.flac", "/etc/1.flac"] {
            assert!(
                matches!(
                    move_path(&root, "B/New\\Name/1.flac", out, None),
                    Err(Refused::Outside(_))
                ),
                "{out}"
            );
        }
        assert!(root.join("B/New\\Name/1.flac").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_left_alone_and_a_folder_without_permission_is_said_so() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = dir("unix");
        write(&root, "A/1.flac", b"a");
        std::os::unix::fs::symlink(root.join("A/1.flac"), root.join("A/link.flac")).unwrap();
        assert_eq!(
            move_path(&root, "A/link.flac", "T/link.flac", None),
            Err(Refused::Link)
        );
        std::fs::set_permissions(root.join("A"), std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = move_path(&root, "A/1.flac", "T/1.flac", None);
        std::fs::set_permissions(root.join("A"), std::fs::Permissions::from_mode(0o755)).unwrap();
        use std::os::unix::fs::MetadataExt as _;
        if std::fs::metadata(&root).is_ok_and(|m| m.uid() == 0) {
            return;
        }
        assert_eq!(refused, Err(Refused::ReadOnly));
        assert!(root.join("A/1.flac").exists() && !root.join("T/1.flac").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copy_across_disks_keeps_the_bytes_and_removes_the_source_last() {
        let root = dir("across");
        write(&root, "A/Album/1.flac", b"one");
        write(&root, "A/Album/cd2/2.flac", b"two");
        std::fs::create_dir_all(root.join("T")).unwrap();
        copy_across(&root.join("A/Album"), &root.join("T/Album"), 0).unwrap();
        assert!(!root.join("A/Album").exists());
        assert_eq!(std::fs::read(root.join("T/Album/1.flac")).unwrap(), b"one");
        assert_eq!(
            std::fs::read(root.join("T/Album/cd2/2.flac")).unwrap(),
            b"two"
        );
        write(&root, "B/1.flac", b"new");
        write(&root, "T/B.flac", b"old");
        assert_eq!(
            copy_across(&root.join("B/1.flac"), &root.join("T/B.flac"), 0),
            Err(Refused::Taken)
        );
        assert_eq!(std::fs::read(root.join("B/1.flac")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("T/B.flac")).unwrap(), b"old");
        let left: Vec<_> = std::fs::read_dir(root.join("T"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 2, "no temporary copy stays: {left:?}");
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_copy_across_disks_that_fails_halfway_puts_everything_back() {
        let root = dir("halfway");
        write(&root, "A/Album/2.flac", b"two");
        write(&root, "T/Album/1.flac", b"one");
        write(&root, "T/Album/cd2/3.flac", b"three");
        bring_back(&root.join("T/Album"), &root.join("A/Album"), 0).unwrap();
        assert_eq!(std::fs::read(root.join("A/Album/1.flac")).unwrap(), b"one");
        assert_eq!(std::fs::read(root.join("A/Album/2.flac")).unwrap(), b"two");
        assert_eq!(
            std::fs::read(root.join("A/Album/cd2/3.flac")).unwrap(),
            b"three"
        );
        assert!(!root.join("T/Album").exists(), "nothing stays in the copy");
        write(&root, "D/Album/1.flac", b"at home");
        write(&root, "T/D/Album/1.flac", b"another");
        let back = bring_back(&root.join("T/D/Album"), &root.join("D/Album"), 0);
        assert!(
            back.is_err(),
            "a copy that differs is not dropped: {back:?}"
        );
        let (home, copy) = (root.join("D/Album/1.flac"), root.join("T/D/Album/1.flac"));
        assert_eq!(std::fs::read(home).unwrap(), b"at home");
        assert_eq!(std::fs::read(copy).unwrap(), b"another");
        #[cfg(unix)]
        {
            for n in 0..6 {
                write(&root, &format!("B/Album/cd{n}/1.flac"), b"song");
                std::os::unix::fs::symlink("1.flac", root.join(format!("B/Album/cd{n}/link")))
                    .unwrap();
            }
            assert_eq!(
                carry(&root.join("B/Album"), &root.join("T/B")),
                Err(Refused::Link)
            );
            for n in 0..6 {
                assert_eq!(
                    std::fs::read(root.join(format!("B/Album/cd{n}/1.flac"))).unwrap(),
                    b"song",
                    "cd{n} is back where it was"
                );
                assert!(there(&root.join(format!("B/Album/cd{n}/link"))));
            }
            assert!(
                !root.join("T/B").exists(),
                "no half album stays in the copy"
            );
        }
        write(&root, "C/1.flac", b"mine");
        write(&root, "T/C/1.flac", b"theirs");
        assert_eq!(
            carry(&root.join("C"), &root.join("T/C")),
            Err(Refused::Taken)
        );
        assert_eq!(
            std::fs::read(root.join("T/C/1.flac")).unwrap(),
            b"theirs",
            "a folder that was already there is not touched"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn a_stale_handle_is_tried_again_and_other_errors_are_not() {
        let mut calls = 0;
        let r = retried(|| {
            calls += 1;
            if calls < 3 {
                Err(std::io::Error::from(ErrorKind::StaleNetworkFileHandle))
            } else {
                Ok(calls)
            }
        });
        assert_eq!(r.unwrap(), 3);
        let mut calls = 0;
        let r: std::io::Result<()> = retried(|| {
            calls += 1;
            Err(std::io::Error::from(ErrorKind::StaleNetworkFileHandle))
        });
        assert!(r.is_err());
        assert_eq!(calls, 3, "twice more, then it gives up");
        let mut calls = 0;
        let r: std::io::Result<()> = retried(|| {
            calls += 1;
            Err(std::io::Error::from(ErrorKind::StorageFull))
        });
        assert_eq!(Refused::from(r.unwrap_err()), Refused::Full);
        assert_eq!(calls, 1);
    }

    #[tokio::test]
    async fn work_that_does_not_answer_is_given_up_and_work_on_an_async_thread_is_caught() {
        let slow = off_within(Duration::from_millis(50), || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        })
        .await;
        assert_eq!(slow, Err(Refused::NoAnswer));
        let late = Arc::new(AtomicUsize::new(0));
        let slow = off_late(Duration::from_millis(50), &late, || {
            std::thread::sleep(Duration::from_millis(400));
            Ok(())
        })
        .await;
        assert_eq!(slow, Err(Refused::NoAnswer));
        assert_eq!(late.load(Ordering::SeqCst), 1, "still under way");
        tokio::time::sleep(Duration::from_millis(700)).await;
        assert_eq!(late.load(Ordering::SeqCst), 0, "ended");
        let quick = off_late(Duration::from_secs(5), &late, || Ok(())).await;
        assert_eq!((quick, late.load(Ordering::SeqCst)), (Ok(()), 0));
        assert_eq!(
            off(|| {
                must_be_off();
                Ok(())
            })
            .await,
            Ok(())
        );
        let caught = tokio::spawn(async { must_be_off() }).await;
        assert!(caught.is_err(), "file work on an async thread panics");
    }
}
