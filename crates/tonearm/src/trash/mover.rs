#[cfg(test)]
use std::cell::Cell;
use std::fs::Metadata;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::duplicates::audio::{Stamp, stamp};
use crate::fileerror::FileError;
use crate::fsutil::{must_be_off, there};
use crate::tidy::files;

const RETRIES: u32 = 2;
const RETRY_PAUSE: Duration = Duration::from_millis(200);
const MAX_DEPTH: usize = 32;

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

struct Made(Vec<PathBuf>);

impl Made {
    fn keep(mut self) {
        self.0.clear();
    }
}

impl Drop for Made {
    fn drop(&mut self) {
        for dir in self.0.iter().rev() {
            let _ = std::fs::remove_dir(dir);
        }
    }
}

fn make_parents(root: &Path, rel: &str, like: &Metadata) -> Result<Made, FileError> {
    let mut made = Made(Vec::new());
    let mut dir = root.to_path_buf();
    let Some((parents, _)) = rel.rsplit_once('/') else {
        return Ok(made);
    };
    for part in parents.split('/') {
        dir.push(part);
        match std::fs::create_dir(&dir) {
            Ok(()) => {
                files::same_owner(like, &dir);
                made.0.push(dir.clone());
            }
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(made)
}

fn sync_dir(dir: Option<&Path>) {
    if let Some(dir) = dir
        && let Ok(d) = std::fs::File::open(dir)
    {
        let _ = d.sync_all();
    }
}

fn same_bytes(a: &Path, b: &Path) -> std::io::Result<bool> {
    let (mut a, mut b) = (std::fs::File::open(a)?, std::fs::File::open(b)?);
    let same = same_read(&mut a, &mut b);
    crate::fsutil::forget(&a);
    crate::fsutil::forget(&b);
    same
}

fn same_read(a: &mut std::fs::File, b: &mut std::fs::File) -> std::io::Result<bool> {
    use std::io::Read as _;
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

fn copy_file(source: &Path, target: &Path, meta: &Metadata) -> Result<(), FileError> {
    let part = files::temp_copy(target);
    let copied = (|| {
        let mut from = std::fs::File::open(source)?;
        let mut to = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&part)?;
        crate::fsutil::copy_paced(&mut from, None, &mut to)?;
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

fn copy_across(source: &Path, target: &Path, depth: usize) -> Result<(), FileError> {
    let meta = std::fs::symlink_metadata(source)?;
    if meta.file_type().is_symlink() {
        return Err(FileError::Link);
    }
    if !meta.is_dir() {
        crate::space::room_for(target.parent().unwrap_or(target), meta.len())?;
        return copy_file(source, target, &meta);
    }
    if depth >= MAX_DEPTH {
        return Err(FileError::Other("too many folders inside".to_owned()));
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

fn bring_back(copy: &Path, home: &Path, depth: usize) -> Result<(), FileError> {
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
        return Err(FileError::Other("too many folders inside".to_owned()));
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

fn carry(source: &Path, target: &Path) -> Result<(), FileError> {
    let failed = match copy_across(source, target, 0) {
        Ok(()) => return Ok(()),
        Err(why) => why,
    };
    if failed != FileError::Taken
        && let Err(e) = bring_back(target, source, 0)
    {
        tracing::warn!(path = %source.display(), error = %e, "cannot move back");
    }
    Err(failed)
}

#[cfg(test)]
thread_local! {
    static ONE_FILE: Cell<bool> = const { Cell::new(false) };
}

fn one_file(root: &Path, from: &str, to: &str) -> bool {
    #[cfg(test)]
    if ONE_FILE.get() {
        return true;
    }
    there(&root.join(to)) && !files::taken(root, from, to)
}

fn recase(source: &Path, target: &Path) -> Result<(), FileError> {
    let aside = files::temp_beside(source);
    retried(|| std::fs::rename(source, &aside))?;
    retried(|| std::fs::rename(&aside, target)).map_err(|e| {
        let _ = std::fs::rename(&aside, source);
        FileError::from(e)
    })?;
    files::drop_second_name(&aside, target);
    Ok(())
}

pub fn move_path(
    root: &Path,
    from: &str,
    to: &str,
    expect: Option<Stamp>,
) -> Result<(), FileError> {
    must_be_off();
    let source = files::inside(root, from)?;
    let target = files::inside(root, to)?;
    let meta = std::fs::symlink_metadata(&source)?;
    if meta.file_type().is_symlink() {
        return Err(FileError::Link);
    }
    if expect.is_some_and(|e| stamp(&source) != Some(e)) {
        return Err(FileError::Changed);
    }
    let recased = one_file(root, from, to);
    if !recased && there(&target) {
        return Err(FileError::Taken);
    }
    let like = std::fs::metadata(source.parent().unwrap_or(root))?;
    let made = make_parents(root, to, &like)?;
    if recased {
        return recase(&source, &target);
    }
    move_into(&source, &target)?;
    made.keep();
    Ok(())
}

fn move_into(source: &Path, target: &Path) -> Result<(), FileError> {
    match retried(|| std::fs::rename(source, target)) {
        Ok(()) => {}
        Err(e) if e.kind() == ErrorKind::CrossesDevices => carry(source, target)?,
        Err(e) if e.kind() == ErrorKind::NotFound && there(target) && !there(source) => {}
        Err(e) => return Err(e.into()),
    }
    if there(target) && !there(source) {
        Ok(())
    } else {
        Err(FileError::Unconfirmed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn write(root: &Path, rel: &str, body: &[u8]) {
        let f = root.join(rel);
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, body).unwrap();
    }

    #[test]
    fn a_file_copied_across_disks_is_paced_and_not_left_in_memory() {
        let root = TempDir::new("mover-paced");
        let body: Vec<u8> = (0..24 << 20).map(|i: u32| (i % 247) as u8).collect();
        write(&root, "A/big.flac", &body);
        std::fs::create_dir_all(root.join("T")).unwrap();
        let before = crate::fsutil::flushes();
        copy_across(&root.join("A/big.flac"), &root.join("T/big.flac"), 0).unwrap();
        assert_eq!(crate::fsutil::flushes() - before, 3, "flushes on the way");
        let held = crate::testing::resident(&root.join("T/big.flac"));
        println!("after the copy {held:?} of 24 MiB are in memory");
        assert!(
            held.is_none_or(|h| h <= 2 << 20),
            "left in memory: {held:?}"
        );
        assert!(std::fs::read(root.join("T/big.flac")).unwrap() == body);
    }

    #[test]
    fn a_file_moves_with_its_bytes_and_the_folders_it_needs() {
        let root = TempDir::new("mover-move");
        write(&root, "A/1.flac", b"audio");
        move_path(&root, "A/1.flac", "T/9/A/1.flac", None).unwrap();
        assert!(!root.join("A/1.flac").exists());
        assert_eq!(std::fs::read(root.join("T/9/A/1.flac")).unwrap(), b"audio");
    }

    #[test]
    fn renames_never_overwrite_or_leave_the_library() {
        let root = TempDir::new("mover-rename");
        write(&root, "a/1.flac", b"a");
        write(&root, "b/1.flac", b"b");
        assert_eq!(
            move_path(&root, "a/1.flac", "b/1.flac", None),
            Err(FileError::Taken)
        );
        for (from, to) in [("a/1.flac", "../x.flac"), ("/etc/passwd", "a/2.flac")] {
            assert!(
                matches!(move_path(&root, from, to, None), Err(FileError::Outside(_))),
                "{from} to {to}"
            );
        }
        move_path(&root, "a/1.flac", "c/d/1.flac", None).expect("moves");
        files::prune(&root, &std::collections::BTreeSet::from(["a".to_owned()]));
        assert!(!root.join("a").exists());
        assert_eq!(std::fs::read(root.join("c/d/1.flac")).unwrap(), b"a");
        move_path(&root, "c/d/1.flac", "c/d/1.FLAC", None).expect("case only");
        assert_eq!(std::fs::read(root.join("c/d/1.FLAC")).unwrap(), b"a");
    }

    #[test]
    fn a_change_of_case_goes_by_another_name_and_comes_back_when_it_fails() {
        let root = TempDir::new("mover-recase");
        write(&root, "a/1.flac", b"a");
        write(&root, "a/folder/inside", b"x");
        let names = || {
            let mut names: Vec<String> = std::fs::read_dir(root.join("a"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        ONE_FILE.set(true);
        let moved = move_path(&root, "a/1.flac", "a/1.FLAC", None);
        let failed = move_path(&root, "a/1.FLAC", "a/folder", None);
        ONE_FILE.set(false);
        assert_eq!(moved, Ok(()));
        assert!(failed.is_err(), "{failed:?}");
        assert_eq!(names(), ["1.FLAC", "folder"], "no other name stays");
        assert_eq!(std::fs::read(root.join("a/1.FLAC")).unwrap(), b"a");
    }

    #[cfg(unix)]
    #[test]
    fn a_second_name_of_the_same_file_is_taken_as_a_recasing_and_not_as_taken() {
        let root = TempDir::new("mover-one-file");
        write(&root, "a/1.flac", b"a");
        std::fs::hard_link(root.join("a/1.flac"), root.join("a/1.FLAC")).unwrap();
        let names = || {
            let mut names: Vec<String> = std::fs::read_dir(root.join("a"))
                .unwrap()
                .flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            names
        };
        assert_eq!(move_path(&root, "a/1.flac", "a/1.FLAC", None), Ok(()));
        assert_eq!(names(), ["1.FLAC"], "no temporary name stays");
        assert_eq!(std::fs::read(root.join("a/1.FLAC")).unwrap(), b"a");
        assert_eq!(move_path(&root, "a/1.FLAC", "a/1.flac", None), Ok(()));
        assert_eq!(names(), ["1.flac"]);
        assert_eq!(std::fs::read(root.join("a/1.flac")).unwrap(), b"a");
    }

    #[cfg(unix)]
    #[test]
    fn a_name_is_removed_only_while_the_kept_one_is_the_same_file() {
        let root = TempDir::new("mover-second-name");
        let (name, kept) = (root.join("aside.tmp"), root.join("kept.flac"));
        std::fs::write(&name, b"a").unwrap();
        files::drop_second_name(&name, &kept);
        assert!(name.exists(), "the other name is not there");
        std::fs::write(&kept, b"a").unwrap();
        files::drop_second_name(&name, &kept);
        assert!(name.exists(), "another file with the same bytes");
        std::fs::remove_file(&kept).unwrap();
        std::fs::hard_link(&name, &kept).unwrap();
        files::drop_second_name(&name, &kept);
        assert!(!name.exists());
        assert_eq!(std::fs::read(&kept).unwrap(), b"a");
    }

    #[test]
    fn each_refusal_leaves_both_places_as_they_were() {
        let root = TempDir::new("mover-refuse");
        write(&root, "A/1.flac", b"mine");
        write(&root, "T/1.flac", b"theirs");
        assert_eq!(
            move_path(&root, "A/gone.flac", "T/2.flac", None),
            Err(FileError::Missing)
        );
        assert_eq!(
            move_path(&root, "A/1.flac", "T/1.flac", None),
            Err(FileError::Taken)
        );
        assert_eq!(std::fs::read(root.join("T/1.flac")).unwrap(), b"theirs");
        let was = stamp(&root.join("A/1.flac")).unwrap();
        write(&root, "A/1.flac", b"mine, edited");
        assert_eq!(
            move_path(&root, "A/1.flac", "T/2.flac", Some(was)),
            Err(FileError::Changed)
        );
        assert!(matches!(
            move_path(&root, "../A/1.flac", "T/2.flac", None),
            Err(FileError::Outside(_))
        ));
        assert!(root.join("A/1.flac").exists() && !root.join("T/2.flac").exists());
        drop(make_parents(&root, "New/Deep/1.flac", &std::fs::metadata(&root).unwrap()).unwrap());
        assert!(!root.join("New").exists(), "no empty folder stays");
        assert!(root.join("T").exists(), "a folder that was there does");
        let now = stamp(&root.join("A/1.flac"));
        move_path(&root, "A/1.flac", "T/2.flac", now).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_backslash_is_a_letter_of_a_name_and_two_dots_still_leave_the_folder() {
        let root = TempDir::new("mover-backslash");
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
                    Err(FileError::Outside(_))
                ),
                "{out}"
            );
        }
        assert!(root.join("B/New\\Name/1.flac").exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_left_alone_and_a_folder_without_permission_is_said_so() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = TempDir::new("mover-unix");
        write(&root, "A/1.flac", b"a");
        std::os::unix::fs::symlink(root.join("A/1.flac"), root.join("A/link.flac")).unwrap();
        assert_eq!(
            move_path(&root, "A/link.flac", "T/link.flac", None),
            Err(FileError::Link)
        );
        std::fs::set_permissions(root.join("A"), std::fs::Permissions::from_mode(0o555)).unwrap();
        let refused = move_path(&root, "A/1.flac", "T/1.flac", None);
        std::fs::set_permissions(root.join("A"), std::fs::Permissions::from_mode(0o755)).unwrap();
        use std::os::unix::fs::MetadataExt as _;
        if std::fs::metadata(&root).is_ok_and(|m| m.uid() == 0) {
            return;
        }
        assert_eq!(refused, Err(FileError::ReadOnly));
        assert!(root.join("A/1.flac").exists() && !root.join("T/1.flac").exists());
    }

    #[test]
    fn a_copy_across_disks_keeps_the_bytes_and_removes_the_source_last() {
        let root = TempDir::new("mover-across");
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
            Err(FileError::Taken)
        );
        assert_eq!(std::fs::read(root.join("B/1.flac")).unwrap(), b"new");
        assert_eq!(std::fs::read(root.join("T/B.flac")).unwrap(), b"old");
        let left: Vec<_> = std::fs::read_dir(root.join("T"))
            .unwrap()
            .flatten()
            .map(|e| e.file_name())
            .collect();
        assert_eq!(left.len(), 2, "no temporary copy stays: {left:?}");
    }

    #[test]
    fn a_copy_across_disks_that_fails_halfway_puts_everything_back() {
        let root = TempDir::new("mover-halfway");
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
                Err(FileError::Link)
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
            Err(FileError::Taken)
        );
        assert_eq!(
            std::fs::read(root.join("T/C/1.flac")).unwrap(),
            b"theirs",
            "a folder that was already there is not touched"
        );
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
        assert_eq!(FileError::from(r.unwrap_err()), FileError::Full);
        assert_eq!(calls, 1);
    }
}
