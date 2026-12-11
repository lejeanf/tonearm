//! File operations: inside the music root, never overwriting or deleting music.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::Metadata;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::SystemTime;

use crate::library::model::{album_dir, parent};

/// File types that are music: they are renamed by their tags, not carried along.
const AUDIO: [&str; 16] = [
    "flac", "mp3", "m4a", "ogg", "opus", "wav", "wv", "ape", "aac", "aif", "aiff", "dsf", "dff",
    "mpc", "wma", "mp4",
];

pub const READ_ONLY: &str = "The music is read-only on this server: preview only.";

pub fn unique() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

pub fn words(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied => {
            READ_ONLY.to_owned()
        }
        _ => e.to_string(),
    }
}

/// A hidden name next to `path` that MPD does not take for music.
pub fn temp_beside(path: &Path) -> PathBuf {
    path.with_file_name(format!(".tonearm-{}-{}.tmp", std::process::id(), unique()))
}

const COPY: &str = ".tonearm-copy-";

/// The name of the copy a tag write works on. Unlike [`temp_beside`], which holds the only
/// instance of a file while it is renamed, a copy left behind is safe to delete.
pub fn temp_copy(path: &Path) -> PathBuf {
    path.with_file_name(format!("{COPY}{}-{}.tmp", std::process::id(), unique()))
}

/// Deletes the copies an interrupted run left behind: those last written before `before`.
/// Returns how many went, and the other temporary files, which may be someone's music.
pub fn sweep(root: &Path, before: SystemTime) -> (u32, Vec<PathBuf>) {
    let (mut gone, mut kept) = (0, Vec::new());
    let mut dirs = vec![root.to_path_buf()];
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_dir() {
                dirs.push(entry.path());
                continue;
            }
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
    }
    (gone, kept)
}

/// Gives `path` the mode and, where the system allows it, the owner and group of `like`.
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

pub fn writable(root: &Path) -> Result<(), String> {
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
            Err("the music folder is not there".into())
        }
        Err(e) => Err(words(e)),
    }
}

/// `rel` under `root`, refused when it could point anywhere else.
pub fn inside(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let path = Path::new(rel);
    if rel.is_empty() || !path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("{rel}: not a path in the library"));
    }
    let root = root.canonicalize().map_err(words)?;
    let full = root.join(path);
    let mut at = full.parent();
    while let Some(dir) = at {
        if let Ok(real) = dir.canonicalize() {
            if !real.starts_with(&root) {
                return Err(format!("{rel}: leaves the music folder"));
            }
            break;
        }
        at = dir.parent();
    }
    Ok(full)
}

pub fn file(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let full = inside(root, rel)?;
    match std::fs::symlink_metadata(&full) {
        Ok(m) if m.is_file() => Ok(full),
        Ok(_) => Err(format!("{rel}: not an ordinary file")),
        Err(_) => Err(format!("{rel}: the file is not there")),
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

pub fn taken(root: &Path, from: &str, to: &str) -> bool {
    let Ok(there) = std::fs::symlink_metadata(root.join(to)) else {
        return false;
    };
    !std::fs::symlink_metadata(root.join(from)).is_ok_and(|here| same_file(&here, &there))
}

/// Creates the folders of `rel`'s parent, with the mode and group of `like`.
fn make_parents(root: &Path, rel: &str, like: &Metadata) -> Result<(), String> {
    let mut dir = root.to_path_buf();
    for part in parent(rel).split('/').filter(|p| !p.is_empty()) {
        dir.push(part);
        match std::fs::create_dir(&dir) {
            Ok(()) => same_owner(like, &dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(words(e)),
        }
    }
    Ok(())
}

/// Renames one file or folder inside the library. Never onto something else.
pub fn rename(root: &Path, from: &str, to: &str) -> Result<(), String> {
    let source = inside(root, from)?;
    let target = inside(root, to)?;
    let here =
        std::fs::symlink_metadata(&source).map_err(|_| format!("{from}: the file is not there"))?;
    if here.file_type().is_symlink() {
        return Err(format!("{from}: a link, left alone"));
    }
    if taken(root, from, to) {
        return Err(format!("{to}: something already has this name"));
    }
    let like = std::fs::metadata(source.parent().unwrap_or(root)).map_err(words)?;
    make_parents(root, to, &like)?;
    if std::fs::symlink_metadata(&target).is_ok() {
        let temp = temp_beside(&source);
        std::fs::rename(&source, &temp).map_err(words)?;
        return std::fs::rename(&temp, &target).map_err(|e| {
            let _ = std::fs::rename(&temp, &source);
            words(e)
        });
    }
    std::fs::rename(&source, &target).map_err(words)
}

/// Removes the folders `dirs` and their parents when they hold nothing at all.
pub fn prune(root: &Path, dirs: &BTreeSet<String>) {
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

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| AUDIO.contains(&x.to_ascii_lowercase().as_str()))
}

/// Every music file under `dir`, relative to `root`. `None` when that cannot be known.
fn audio_under(root: &Path, dir: &str, depth: u8, out: &mut Vec<String>) -> Option<()> {
    for entry in std::fs::read_dir(root.join(dir)).ok()? {
        let entry = entry.ok()?;
        let name = entry.file_name().into_string().ok()?;
        let rel = format!("{dir}/{name}");
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            if depth == 0 {
                return None;
            }
            audio_under(root, &rel, depth - 1, out)?;
        } else if is_audio(Path::new(&name)) {
            out.push(rel);
        }
    }
    Some(())
}

/// Covers, booklets and folders of scans that go with an album: those in a folder whose music
/// is all being moved to one other folder. `moves` are the renames of one album.
pub fn companions(root: &Path, moves: &[(String, String)]) -> Vec<(String, String)> {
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
        let mut music = Vec::new();
        if audio_under(root, dir, 4, &mut music).is_none()
            || !music.iter().all(|m| sources.contains(m.as_str()))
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
                let mut inner = Vec::new();
                audio_under(root, &rel, 4, &mut inner).is_some() && inner.is_empty()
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

    fn library(files: &[&str]) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("tidy-files-{}-{}", std::process::id(), unique()));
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
    fn renames_never_overwrite_or_leave_the_library() {
        let root = library(&["a/1.flac", "b/1.flac"]);
        assert!(rename(&root, "a/1.flac", "b/1.flac").is_err());
        assert!(rename(&root, "a/1.flac", "../x.flac").is_err());
        assert!(rename(&root, "/etc/passwd", "a/2.flac").is_err());
        rename(&root, "a/1.flac", "c/d/1.flac").expect("moves");
        prune(&root, &BTreeSet::from(["a".to_owned()]));
        assert!(!root.join("a").exists());
        assert_eq!(
            std::fs::read_to_string(root.join("c/d/1.flac")).ok(),
            Some("a/1.flac".into())
        );
        rename(&root, "c/d/1.flac", "c/d/1.FLAC").expect("case only");
        let _ = std::fs::remove_dir_all(root);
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
        // Half the album: only the disc that empties gives up its files.
        assert_eq!(
            companions(&root, &all[..1]),
            pairs(&[("x/Wall/CD1/cd.jpg", "x/1979 - Wall/cd.jpg")])
        );
        let _ = std::fs::remove_dir_all(root);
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
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn a_writable_folder_is_seen_as_such() {
        let root = library(&["a"]);
        assert!(writable(&root).is_ok());
        assert!(writable(&root.join("nowhere")).is_err());
        let _ = std::fs::remove_dir_all(root);
    }
}
