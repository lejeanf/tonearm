//! A look at a music folder as the current user: can it be read, and how much music is in it.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tonearm_proto::host::FolderReport;

const AUDIO: [&str; 18] = [
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "wv", "ape", "aif", "aiff",
    "dsf", "dff", "mpc", "wma", "tta",
];
/// A count stops here: enough to say the folder holds a library.
const MAX_ENTRIES: u32 = 200_000;
const MAX_TIME: Duration = Duration::from_secs(20);

fn refused(message: String) -> FolderReport {
    FolderReport {
        message,
        ..FolderReport::default()
    }
}

fn cannot_read(e: &std::io::Error, path: &Path, user: &str) -> String {
    match e.kind() {
        ErrorKind::NotFound => format!("Not found: {}", path.display()),
        ErrorKind::PermissionDenied => format!("Can't read: permission denied for user {user}"),
        _ => format!("Can't read: {e}"),
    }
}

fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| AUDIO.contains(&x.to_ascii_lowercase().as_str()))
}

/// `None` when the answer cannot be known.
#[cfg(unix)]
fn writable(path: &Path) -> Option<bool> {
    use std::os::unix::ffi::OsStrExt as _;
    let c = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    // SAFETY: `c` is a NUL-terminated string that lives through the call.
    Some(unsafe { libc::access(c.as_ptr(), libc::W_OK) } == 0)
}

#[cfg(not(unix))]
fn writable(_: &Path) -> Option<bool> {
    None
}

/// Directories are followed through links once each.
#[cfg(unix)]
fn identity(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;
    std::fs::metadata(path).ok().map(|m| (m.dev(), m.ino()))
}

#[cfg(not(unix))]
fn identity(_: &Path) -> Option<(u64, u64)> {
    None
}

/// Blocking: run it off the async threads.
pub fn probe(path: &Path, user: &str) -> FolderReport {
    match std::fs::metadata(path) {
        Ok(m) if !m.is_dir() => return refused("That is a file, not a folder".into()),
        Ok(_) => {}
        Err(e) => return refused(cannot_read(&e, path, user)),
    }
    let top = match std::fs::read_dir(path) {
        Ok(d) => d,
        Err(e) => return refused(cannot_read(&e, path, user)),
    };

    let started = Instant::now();
    let (mut audio, mut entries, mut closed) = (0u32, 0u32, 0u32);
    let mut stopped = false;
    let mut seen = std::collections::HashSet::new();
    seen.extend(identity(path));
    let mut queue: Vec<PathBuf> = Vec::new();
    let mut current = Some(top);
    'walk: while let Some(dir) = current.take() {
        for entry in dir.flatten() {
            entries += 1;
            if entries >= MAX_ENTRIES || started.elapsed() > MAX_TIME {
                stopped = true;
                break 'walk;
            }
            if entry.file_name().to_string_lossy().starts_with('.') {
                continue;
            }
            let p = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let is_dir = kind.is_dir() || (kind.is_symlink() && p.is_dir());
            if is_dir {
                if identity(&p).is_none_or(|id| seen.insert(id)) {
                    queue.push(p);
                }
            } else if is_audio(&p) {
                audio += 1;
            }
        }
        while let Some(next) = queue.pop() {
            match std::fs::read_dir(&next) {
                Ok(d) => {
                    current = Some(d);
                    break;
                }
                Err(_) => closed += 1,
            }
        }
    }

    let files = if audio == 1 { "file" } else { "files" };
    let message = if stopped {
        format!("At least {audio} audio {files} found")
    } else {
        format!("{audio} audio {files} found")
    };
    let mut notes = Vec::new();
    if closed > 0 {
        let folders = if closed == 1 { "folder" } else { "folders" };
        notes.push(format!(
            "{closed} {folders} inside can't be read by user {user}"
        ));
    }
    if writable(path) == Some(false) {
        notes.push(format!(
            "Read only for user {user}: covers and tag changes can't be saved"
        ));
    }
    FolderReport {
        readable: true,
        audio_files: audio,
        message,
        notes,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tonearm-probe-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn audio_files_are_counted_in_subfolders_and_hidden_ones_are_skipped() {
        let d = dir("count");
        for f in [
            "a/b/1.flac",
            "a/2.MP3",
            "a/cover.jpg",
            ".tonearm-removed/3.flac",
        ] {
            let p = d.join(f);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, "").unwrap();
        }
        let r = probe(&d, "tonearm");
        assert!(r.readable);
        assert_eq!(r.audio_files, 2);
        assert_eq!(r.message, "2 audio files found");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_empty_a_missing_and_a_file_are_told_apart() {
        let d = dir("empty");
        let r = probe(&d, "tonearm");
        assert_eq!(
            (r.readable, r.message.as_str()),
            (true, "0 audio files found")
        );
        let gone = probe(&d.join("nope"), "tonearm");
        assert!(!gone.readable);
        assert!(gone.message.starts_with("Not found: "));
        std::fs::write(d.join("f"), "").unwrap();
        assert!(!probe(&d.join("f"), "tonearm").readable);
        let _ = std::fs::remove_dir_all(&d);
    }

    #[cfg(unix)]
    #[test]
    fn a_closed_folder_says_who_cannot_read_it() {
        use std::os::unix::fs::PermissionsExt as _;
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let d = dir("closed");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o000)).unwrap();
        let r = probe(&d, "tonearm");
        assert_eq!(r.message, "Can't read: permission denied for user tonearm");
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(&d);
    }
}
