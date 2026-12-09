//! The updater: signed releases from GitHub, installed by a small root helper.
//! See docs/ARCHITECTURE.md, "Updater".

pub mod apply;
pub mod github;
pub mod service;
pub mod verify;

use std::path::Path;

use serde::{Deserialize, Serialize};
use tonearm_proto::update::Job;

pub use service::{Updater, UpdaterConfig};

pub const REPO: &str = "lejeanf/tonearm";
pub const DEFAULT_API_URL: &str = "https://api.github.com/repos/lejeanf/tonearm/releases";
pub const SUMS: &str = "SHA256SUMS";
/// The request file (in the state directory) the helper's path unit watches.
pub const REQUEST_FILE: &str = "update-request";
pub const STATUS_FILE: &str = "update-status.json";
/// Where the server leaves a verified release for the helper (in the state directory).
pub const STAGED_DIR: &str = "update-staged";
pub const MAX_BINARY_BYTES: usize = 64 * 1024 * 1024;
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
        let bytes = crate::fsutil::read_limited(&state_dir.join(STATUS_FILE), 64 * 1024).ok()?;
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

pub fn now_s() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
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
}
