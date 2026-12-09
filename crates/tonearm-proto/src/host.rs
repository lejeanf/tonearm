//! The machine settings changed from the interface (`/api/host`): the music folder and the
//! audio output, which a root helper applies. See docs/ARCHITECTURE.md, "Host helper".

use serde::{Deserialize, Serialize};

/// What a look at a folder found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FolderReport {
    /// Tonearm (and MPD) can read the folder, so it may be saved.
    pub readable: bool,
    pub audio_files: u32,
    /// The result in one line, such as "0 audio files found".
    pub message: String,
    /// Things worth knowing that do not stop a save.
    pub notes: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputKind {
    /// A sound card of the server.
    #[default]
    Alsa,
    /// An MP3 stream over HTTP.
    Httpd,
    /// Plays silently.
    Null,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Output {
    pub kind: OutputKind,
    /// The ALSA device, for `alsa`.
    #[serde(default)]
    pub device: String,
    /// The stream's port, for `httpd`.
    #[serde(default)]
    pub port: u16,
    /// A second sound card that plays too, with its own volume (empty: none). `alsa` only.
    #[serde(default)]
    pub headphones: String,
}

/// A playback device of the server, as ALSA names it (`hw:0,0`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    pub name: String,
    /// The card has a volume control Tonearm can turn.
    #[serde(default)]
    pub volume: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobState {
    Running,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum JobKind {
    Test,
    Folder,
    Output,
    Refresh,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub id: u64,
    pub kind: JobKind,
    pub state: JobState,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<FolderReport>,
}

/// `GET /api/host`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct HostInfo {
    /// The root helper is installed: the folder and the output can be saved.
    pub helper: bool,
    pub folder: String,
    /// MPD was set up by Tonearm's installer, so its folder and output follow Tonearm's.
    pub bundled_mpd: bool,
    pub output: Option<Output>,
    pub devices: Vec<Device>,
    /// The last thing asked for.
    pub job: Option<Job>,
}

/// The body of `POST /api/host/test` and `POST /api/host/folder`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FolderRequest {
    pub path: String,
}

/// The answer to a `POST /api/host/…`: the job to watch in [`HostInfo::job`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accepted {
    pub id: u64,
}

/// Folders that belong to the system: never a music folder.
const SYSTEM: [&str; 11] = [
    "bin", "boot", "dev", "etc", "lib", "proc", "root", "run", "sbin", "sys", "usr",
];

/// A music folder as the server and the helper accept it: absolute, not a system or home
/// folder, and free of the characters that mean something in `mpd.conf` or a systemd unit.
pub fn folder_path(raw: &str) -> Result<String, &'static str> {
    let v = raw.trim();
    if v.is_empty() {
        return Err("Enter a folder");
    }
    if !v.starts_with('/') {
        return Err("Enter a full path, starting with /");
    }
    if v.len() > 1024 {
        return Err("That path is too long");
    }
    if v.chars()
        .any(|c| c.is_control() || matches!(c, '"' | '\\' | ':' | '%' | '$'))
    {
        return Err("The path can't contain \" \\ : % or $");
    }
    let parts: Vec<&str> = v.split('/').filter(|p| !p.is_empty()).collect();
    if parts.iter().any(|p| p.starts_with('.')) {
        return Err("Hidden folders (starting with a dot) can't hold the library");
    }
    let Some(first) = parts.first() else {
        return Err("Choose a folder, not the whole disk");
    };
    if SYSTEM.contains(first)
        || *first == "lib64"
        || (*first == "var" && parts.get(1) != Some(&"media"))
    {
        return Err("That is a system folder: choose a folder that only holds music");
    }
    if *first == "home" && parts.len() < 3 {
        return Err("Choose a folder inside a home folder, such as /home/user/Music");
    }
    Ok(format!("/{}", parts.join("/")))
}

/// An ALSA device name such as `hw:0,0` or `plughw:CARD=DAC,DEV=0`.
pub fn alsa_device(raw: &str) -> Result<String, &'static str> {
    let v = raw.trim();
    let plain = |c: char| c.is_ascii_alphanumeric() || "_:,.=-".contains(c);
    if v.is_empty() || v.len() > 64 || !v.chars().all(plain) {
        return Err("Enter a device such as hw:0,0");
    }
    Ok(v.to_owned())
}

impl Output {
    /// Validated, with the fields that do not belong to the kind cleared.
    pub fn checked(&self) -> Result<Self, &'static str> {
        let mut out = Self {
            kind: self.kind,
            ..Self::default()
        };
        match self.kind {
            OutputKind::Alsa => {
                out.device = alsa_device(&self.device)?;
                if !self.headphones.trim().is_empty() {
                    out.headphones = alsa_device(&self.headphones)?;
                    if out.headphones == out.device {
                        return Err("The headphones card must be another card");
                    }
                }
            }
            OutputKind::Httpd if self.port >= 1024 => out.port = self.port,
            OutputKind::Httpd => return Err("Choose a port from 1024 to 65535"),
            OutputKind::Null => {}
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn music_folders_are_absolute_plain_and_outside_the_system() {
        assert_eq!(folder_path(" /mnt/music/ ").unwrap(), "/mnt/music");
        assert_eq!(folder_path("//srv//My Music").unwrap(), "/srv/My Music");
        assert_eq!(folder_path("/home/user/Music").unwrap(), "/home/user/Music");
        assert!(folder_path("/var/media/music").is_ok());
        assert!(folder_path("/media/disk/R&B (2)").is_ok());
        for bad in [
            "",
            "music",
            "/",
            "/etc",
            "/etc/music",
            "/usr/share",
            "/var/lib/tonearm",
            "/root/Music",
            "/home",
            "/home/user",
            "/home/user/.ssh",
            "/mnt/../etc",
            "/mnt/a\"b",
            "/mnt/a:b",
            "/mnt/a%b",
            "/mnt/a\nb",
            "/mnt/a\\b",
        ] {
            assert!(folder_path(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn an_output_keeps_only_what_its_kind_uses() {
        let alsa = Output {
            kind: OutputKind::Alsa,
            device: " hw:1,0 ".into(),
            port: 9,
            headphones: String::new(),
        };
        assert_eq!(alsa.checked().unwrap().device, "hw:1,0");
        assert_eq!(alsa.checked().unwrap().port, 0);
        for bad in ["", "hw:0 0", "a\"b"] {
            assert!(alsa_device(bad).is_err(), "{bad}");
        }
        let low = Output {
            kind: OutputKind::Httpd,
            device: String::new(),
            port: 80,
            headphones: String::new(),
        };
        assert!(low.checked().is_err());
    }
}
