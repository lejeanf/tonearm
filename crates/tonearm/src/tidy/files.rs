use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::fileerror::FileError;
use crate::fsutil::{must_be_off, walk};
use crate::library::files::is_audio;
use crate::library::model::{album_dir, parent};

pub const READ_ONLY: &str = "The music is read-only on this server: preview only.";

pub fn unique() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn temp_beside(path: &Path) -> PathBuf {
    path.with_file_name(format!(".tonearm-{}-{}.tmp", std::process::id(), unique()))
}

const COPY: &str = ".tonearm-copy-";

pub fn temp_copy(path: &Path) -> PathBuf {
    path.with_file_name(format!("{COPY}{}-{}.tmp", std::process::id(), unique()))
}

pub fn sweep(root: &Path, before: SystemTime) -> (u32, Vec<PathBuf>) {
    let (mut gone, mut kept) = (0, Vec::new());
    for (entry, kind) in walk(root, usize::MAX).flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if !kind.is_file() || !name.starts_with(".tonearm-") || !name.ends_with(".tmp") {
            continue;
        }
        if !name.starts_with(COPY) {
            kept.push(entry.path());
        } else if entry
            .metadata()
            .and_then(|m| m.modified())
            .is_ok_and(|t| t < before)
            && std::fs::remove_file(entry.path()).is_ok()
        {
            gone += 1;
        }
    }
    (gone, kept)
}

pub fn same_owner(like: &Metadata, path: &Path) {
    let _ = std::fs::set_permissions(path, like.permissions());
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if std::os::unix::fs::chown(path, Some(like.uid()), Some(like.gid())).is_err() {
            let _ = std::os::unix::fs::chown(path, None, Some(like.gid()));
        }
        let _ = std::fs::set_permissions(path, like.permissions());
    }
}

fn of_folder(e: std::io::Error) -> FileError {
    match e.kind() {
        std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied => {
            FileError::ReadOnlyFolder
        }
        _ => e.into(),
    }
}

pub fn writable(root: &Path) -> Result<(), FileError> {
    must_be_off();
    let probe = root.join(format!(".tonearm-write-test-{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            Ok(())
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(FileError::Other("the music folder is not there".to_owned()))
        }
        Err(e) => Err(of_folder(e)),
    }
}

fn located(root: &Path, rel: &str) -> Result<PathBuf, FileError> {
    let path = Path::new(rel);
    if rel.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(FileError::Outside("not a path in the library".to_owned()));
    }
    let root = root.canonicalize().map_err(of_folder)?;
    let full = root.join(path);
    let mut at = full.parent();
    while let Some(dir) = at {
        if let Ok(real) = dir.canonicalize() {
            if !real.starts_with(&root) {
                return Err(FileError::Outside("leaves the music folder".to_owned()));
            }
            break;
        }
        at = dir.parent();
    }
    Ok(full)
}

pub fn inside(root: &Path, rel: &str) -> Result<PathBuf, FileError> {
    located(root, rel).map_err(|e| match e {
        FileError::Outside(why) => FileError::Outside(format!("{rel}: {why}")),
        other => other,
    })
}

pub fn file(root: &Path, rel: &str) -> Result<PathBuf, FileError> {
    let full = located(root, rel).map_err(|e| match e {
        FileError::Outside(why) => FileError::Other(why),
        other => other,
    })?;
    match std::fs::symlink_metadata(&full) {
        Ok(m) if m.is_file() => Ok(full),
        Ok(_) => Err(FileError::Other("not an ordinary file".to_owned())),
        Err(_) => Err(FileError::Missing),
    }
}

#[cfg(unix)]
fn same_file(a: &Metadata, b: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    a.dev() == b.dev() && a.ino() == b.ino()
}

#[cfg(not(unix))]
fn same_file(_: &Metadata, _: &Metadata) -> bool {
    false
}

pub fn drop_second_name(name: &Path, kept: &Path) {
    if let (Ok(one), Ok(other)) = (
        std::fs::symlink_metadata(name),
        std::fs::symlink_metadata(kept),
    ) && same_file(&one, &other)
        && let Err(e) = std::fs::remove_file(name)
    {
        tracing::warn!(path = %name.display(), error = %e, "cannot remove a second name");
    }
}

pub fn taken(root: &Path, from: &str, to: &str) -> bool {
    let Ok(there) = std::fs::symlink_metadata(root.join(to)) else {
        return false;
    };
    !std::fs::symlink_metadata(root.join(from)).is_ok_and(|here| same_file(&here, &there))
}

pub fn prune(root: &Path, dirs: &BTreeSet<String>) {
    must_be_off();
    for dir in dirs.iter().rev() {
        let mut rel = dir.as_str();
        while !rel.is_empty() {
            let Ok(full) = inside(root, rel) else { break };
            if std::fs::remove_dir(full).is_err() {
                break;
            }
            rel = parent(rel);
        }
    }
}

fn audio_under(root: &Path, dir: &str) -> Option<Vec<String>> {
    let mut out = Vec::new();
    for met in walk(&root.join(dir), 4) {
        let (entry, kind) = met?;
        let path = entry.path();
        let rel = path.strip_prefix(root).ok()?.to_str()?;
        if !kind.is_dir() && is_audio(&path) {
            out.push(rel.to_owned());
        }
    }
    Some(out)
}

pub fn companions(root: &Path, moves: &[(String, String)]) -> Vec<(String, String)> {
    must_be_off();
    let targets: BTreeSet<&str> = moves.iter().map(|m| parent(&m.1)).collect();
    let (1, Some(target)) = (targets.len(), targets.first().copied()) else {
        return Vec::new();
    };
    let sources: BTreeSet<&str> = moves.iter().map(|m| m.0.as_str()).collect();
    let dirs: BTreeSet<&str> = moves
        .iter()
        .flat_map(|m| [parent(&m.0), album_dir(parent(&m.0))])
        .filter(|d| !d.is_empty() && *d != target)
        .collect();
    let mut out = BTreeMap::new();
    for dir in dirs {
        if !audio_under(root, dir)
            .is_some_and(|music| music.iter().all(|m| sources.contains(m.as_str())))
        {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(root.join(dir)) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            let rel = format!("{dir}/{name}");
            let to = format!("{target}/{name}");
            if rel == target || target.starts_with(&format!("{rel}/")) {
                continue;
            }
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let travels = if kind.is_dir() {
                audio_under(root, &rel).is_some_and(|inner| inner.is_empty())
            } else {
                kind.is_file() && !is_audio(Path::new(&name)) && !name.starts_with(".tonearm-")
            };
            if travels && !taken(root, &rel, &to) {
                out.entry(to).or_insert(rel);
            }
        }
    }
    out.into_iter().map(|(to, from)| (from, to)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn library(files: &[&str]) -> TempDir {
        let root = TempDir::new("files");
        for f in files {
            let p = root.join(f);
            std::fs::create_dir_all(p.parent().expect("parent")).expect("dirs");
            std::fs::write(p, f).expect("file");
        }
        root
    }

    fn pairs(v: &[(&str, &str)]) -> Vec<(String, String)> {
        v.iter()
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect()
    }

    #[test]
    fn covers_travel_with_the_whole_album_only() {
        let root = library(&[
            "x/Wall/cover.jpg",
            "x/Wall/CD1/1.flac",
            "x/Wall/CD1/cd.jpg",
            "x/Wall/CD2/1.flac",
            "x/Wall/Scans/back.png",
        ]);
        let all = pairs(&[
            ("x/Wall/CD1/1.flac", "x/1979 - Wall/1-01.flac"),
            ("x/Wall/CD2/1.flac", "x/1979 - Wall/2-01.flac"),
        ]);
        let got = companions(&root, &all);
        assert_eq!(
            got,
            pairs(&[
                ("x/Wall/Scans", "x/1979 - Wall/Scans"),
                ("x/Wall/CD1/cd.jpg", "x/1979 - Wall/cd.jpg"),
                ("x/Wall/cover.jpg", "x/1979 - Wall/cover.jpg"),
            ])
        );
        assert_eq!(
            companions(&root, &all[..1]),
            pairs(&[("x/Wall/CD1/cd.jpg", "x/1979 - Wall/cd.jpg")])
        );
    }

    #[test]
    fn only_old_tag_copies_are_swept() {
        let root = library(&[
            "a/.tonearm-copy-1-1.tmp",
            "a/.tonearm-1-2.tmp",
            "a/song.mp3",
        ]);
        let old = SystemTime::now() - std::time::Duration::from_secs(60);
        assert_eq!(sweep(&root, old).0, 0, "newer than the server");
        let later = SystemTime::now() + std::time::Duration::from_secs(60);
        let (gone, kept) = sweep(&root, later);
        assert_eq!(
            (gone, kept),
            (1, vec![root.join("a").join(".tonearm-1-2.tmp")])
        );
        assert!(!root.join("a/.tonearm-copy-1-1.tmp").exists());
        assert!(root.join("a/song.mp3").exists());
    }

    #[test]
    fn a_writable_folder_is_seen_as_such() {
        let root = library(&["a"]);
        assert!(writable(&root).is_ok());
        assert_eq!(
            writable(&root.join("nowhere")),
            Err(FileError::Other("the music folder is not there".to_owned()))
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_without_a_write_bit_is_preview_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let root = library(&["a"]);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o555)).expect("mode");
        let refused = writable(&root);
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).expect("mode");
        use std::os::unix::fs::MetadataExt as _;
        if std::fs::metadata(&root).is_ok_and(|m| m.uid() == 0) {
            println!("skipped: root writes into read-only folders");
            return;
        }
        assert_eq!(refused, Err(FileError::ReadOnlyFolder));
    }

    #[test]
    fn a_path_that_is_not_a_file_of_the_library_says_why() {
        let root = library(&["a/1.flac"]);
        assert_eq!(file(&root, "a/1.flac").ok(), inside(&root, "a/1.flac").ok());
        assert_eq!(file(&root, "a/2.flac"), Err(FileError::Missing));
        assert_eq!(
            file(&root, "a"),
            Err(FileError::Other("not an ordinary file".to_owned()))
        );
        assert_eq!(
            file(&root, "../x"),
            Err(FileError::Other("not a path in the library".to_owned()))
        );
        assert_eq!(
            inside(&root, "../x"),
            Err(FileError::Outside(
                "../x: not a path in the library".to_owned()
            ))
        );
    }
}
