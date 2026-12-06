//! The updater: signed releases from GitHub, installed by a small root helper.
//!
//! Privilege split (the same as cuemix-web's):
//! - The **server** (unprivileged `tonearm` user, read-only file system) lists the releases of
//!   `lejeanf/tonearm` ([`github`]), checks on a schedule, downloads the release the user picks
//!   (or the newest stable one, with automatic installs on), checks its signatures and
//!   checksum ([`verify`]), writes the four files to `<state>/update-staged/` and asks for the
//!   install by writing `<state>/update-request` ([`service`]).
//! - The **helper** (`tonearm-update.path` sees the request and starts
//!   `tonearm-update.service`, which runs the *installed* binary as root:
//!   `tonearm update-apply`, [`apply`]) treats the request and the staged files as untrusted:
//!   it reads them without following links, checks the signatures again against its own key,
//!   swaps `/usr/local/bin/tonearm` atomically, keeps the previous binary in its root-only
//!   `/var/lib/tonearm-update`, restarts `tonearm.service`, waits for `/api/health` to report
//!   the new version, and puts the previous binary back if it does not. It reports each step
//!   in `<state>/update-status.json`, which the server reads and shows.

pub mod apply;
pub mod github;
pub mod service;
pub mod verify;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use tonearm_proto::update::Job;

pub use service::{Updater, UpdaterConfig};

/// The GitHub repository releases come from.
pub const REPO: &str = "lejeanf/tonearm";
/// The release list of [`REPO`].
pub const DEFAULT_API_URL: &str = "https://api.github.com/repos/lejeanf/tonearm/releases";
/// The checksum list of a release.
pub const SUMS: &str = "SHA256SUMS";
/// The request file (in the state directory) the helper's path unit watches.
pub const REQUEST_FILE: &str = "update-request";
/// The helper's report (in the state directory).
pub const STATUS_FILE: &str = "update-status.json";
/// Where the server leaves a verified release for the helper (in the state directory).
pub const STAGED_DIR: &str = "update-staged";
/// The largest binary accepted.
pub const MAX_BINARY_BYTES: usize = 64 * 1024 * 1024;
/// The largest checksum list accepted.
pub const MAX_SUMS_BYTES: usize = 4096;

/// The release file name of the server binary for `version` (`0.1.0`, no `v`).
pub fn asset_name(version: &str) -> String {
    format!("tonearm-v{version}-x86_64-unknown-linux-musl")
}

/// The staged files of a release, by role: binary, its signature, checksums, their signature.
pub fn staged_names(version: &str) -> [String; 4] {
    let bin = asset_name(version);
    [
        bin.clone(),
        format!("{bin}.minisig"),
        SUMS.to_owned(),
        format!("{SUMS}.minisig"),
    ]
}

/// What the helper writes to [`STATUS_FILE`] after every step.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HelperStatus {
    /// Format of this file; 1 so far. Its presence says the helper is set up.
    pub helper: u32,
    /// The version kept for a rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// The running or last install or rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
    /// Unix time (seconds) of the last write.
    #[serde(default)]
    pub at: u64,
}

impl HelperStatus {
    pub fn read(state_dir: &Path) -> Option<Self> {
        let bytes = read_limited(&state_dir.join(STATUS_FILE), 64 * 1024).ok()?;
        serde_json::from_slice(&bytes).ok()
    }
}

/// The request the server writes for the helper.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Request {
    Install(String),
    Rollback,
}

impl Request {
    pub fn to_line(&self) -> String {
        match self {
            Self::Install(v) => format!("install {v}\n"),
            Self::Rollback => "rollback\n".to_owned(),
        }
    }

    /// Strict: `install <version>` or `rollback`, nothing else (the file is untrusted).
    pub fn parse(text: &[u8]) -> Option<Self> {
        if text.len() > 96 {
            return None;
        }
        let text = std::str::from_utf8(text).ok()?;
        let text = text.strip_suffix('\n').unwrap_or(text);
        if text == "rollback" {
            return Some(Self::Rollback);
        }
        let v = text.strip_prefix("install ")?;
        tonearm_proto::update::Version::parse(v)?;
        (!v.starts_with('v')).then(|| Self::Install(v.to_owned()))
    }
}

/// Unix time now, in seconds.
pub fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Reads a regular file of at most `max` bytes without following a link at its last
/// component and without blocking on a FIFO (the helper reads files the server wrote).
pub fn read_limited(path: &Path, max: usize) -> std::io::Result<Vec<u8>> {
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
/// existing file or link) and a rename. `mode` applies on Unix.
pub fn write_atomic(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    use std::io::Write as _;
    let tmp = tmp_path(path);
    // A leftover from a crash (or a planted link): removing never follows it.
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
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

fn tmp_path(path: &Path) -> PathBuf {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    path.with_file_name(format!(".{name}.tmp-{}", std::process::id()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_parsed_strictly() {
        assert_eq!(
            Request::parse(b"install 0.2.0\n"),
            Some(Request::Install("0.2.0".into()))
        );
        assert_eq!(
            Request::parse(b"install 1.0.0-rc.1"),
            Some(Request::Install("1.0.0-rc.1".into()))
        );
        assert_eq!(Request::parse(b"rollback\n"), Some(Request::Rollback));
        for bad in [
            &b""[..],
            b"install",
            b"install v0.2.0",
            b"install 0.2.0 ; rm -rf /",
            b"install ../../etc/passwd",
            b"install 0.2.0\n\n",
            b"rollback now",
            b"INSTALL 0.2.0",
        ] {
            assert_eq!(Request::parse(bad), None, "{bad:?}");
        }
        assert_eq!(
            Request::parse(Request::Install("0.2.0".into()).to_line().as_bytes()),
            Some(Request::Install("0.2.0".into()))
        );
    }

    #[test]
    fn atomic_writes_replace_and_limited_reads_refuse_big_files() {
        let d = std::env::temp_dir().join(format!("tonearm-upd-io-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let f = d.join("x.json");
        write_atomic(&f, b"one", 0o644).unwrap();
        write_atomic(&f, b"two", 0o644).unwrap();
        assert_eq!(read_limited(&f, 3).unwrap(), b"two");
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
}
