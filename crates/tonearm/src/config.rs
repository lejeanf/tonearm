//! `config.toml` plus `TONEARM_*` environment overrides.
// See docs/ARCHITECTURE.md, "Configuration loading".

use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::web::cidr::Cidr;

pub const DEFAULT_CONFIG_PATH: &str = "/etc/tonearm/config.toml";

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub web: Web,
    pub storage: Storage,
    pub log: Log,
    pub mpd: Mpd,
    pub library: Library,
    pub room: Room,
    pub update: Update,
    pub radio: Radio,
    pub lidarr: Lidarr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Web {
    pub bind: SocketAddr,
    /// Host name this machine announces (`<name>.local`); accepted as a `Host` and used in the
    /// admin pairing link.
    pub hostname: String,
    /// Extra host names the interface is reached by (behind a proxy, a router's DNS name).
    /// IP addresses, `localhost`, `*.local` and `hostname` are always accepted; any other
    /// `Host` gets 421 (DNS-rebinding guard).
    pub allowed_hosts: Vec<String>,
    /// Extra origins (`scheme://host[:port]`) allowed to open `/ws`; same-origin always is.
    pub allowed_origins: Vec<String>,
    /// Trust `X-Forwarded-For` / `-Host` / `-Proto` (only behind a reverse proxy), and only
    /// when the TCP peer is one of `trusted_proxies`: a direct client could forge them.
    pub trust_forwarded_headers: bool,
    /// Addresses or networks (`192.0.2.1`, `192.0.2.0/24`, `::1`) of the reverse proxies whose
    /// forwarded headers are believed. Empty (default): forwarded headers are ignored, even
    /// when `trust_forwarded_headers` is on.
    pub trusted_proxies: Vec<String>,
    /// Require a paired device for admin actions (a token is generated on first start).
    pub admin_token: bool,
}

impl Default for Web {
    fn default() -> Self {
        Self {
            bind: SocketAddr::from(([0, 0, 0, 0], 8080)),
            hostname: "tonearm".to_owned(),
            allowed_hosts: Vec::new(),
            allowed_origins: Vec::new(),
            trust_forwarded_headers: false,
            trusted_proxies: Vec::new(),
            admin_token: false,
        }
    }
}

impl Web {
    /// `trusted_proxies` parsed; an invalid entry is a startup error.
    pub fn parse_trusted_proxies(&self) -> Result<Vec<Cidr>> {
        self.trusted_proxies
            .iter()
            .map(|p| {
                p.parse::<Cidr>()
                    .map_err(|e| anyhow::anyhow!("[web] trusted_proxies: {e}"))
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Storage {
    /// Settings, secrets and caches.
    pub state_dir: PathBuf,
}

impl Default for Storage {
    fn default() -> Self {
        Self {
            state_dir: PathBuf::from("/var/lib/tonearm"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Log {
    /// A `tracing` filter (`info`, `debug`, `tonearm=debug,warn`); `RUST_LOG` wins.
    pub level: String,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            level: "info".to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Mpd {
    /// Unix socket of the private MPD daemon.
    pub socket: PathBuf,
    /// Unix socket of `tonearm-mixer.socket`, which turns a second sound card's volume.
    pub mixer_socket: PathBuf,
    /// `host:port` of an MPD of your own, reached over TCP instead of the socket. The installer
    /// never makes its own MPD listen on TCP.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tcp: Option<String>,
}

impl Default for Mpd {
    fn default() -> Self {
        Self {
            socket: PathBuf::from("/run/tonearm-mpd/socket"),
            mixer_socket: PathBuf::from("/run/tonearm-mixer.sock"),
            tcp: None,
        }
    }
}

/// The music library. The cover finder writes `cover.jpg` under this root (and nowhere else).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    /// Root of the music files, as the server sees it.
    pub music_root: PathBuf,
    /// Whether the cover finder may ask online sources (MusicBrainz, the Cover Art Archive, ...).
    pub cover_sources: bool,
    /// A MusicBrainz mirror of your own (`http://host[:port]`) for Requests (related artists,
    /// projects, labels); may be on the local network. Empty: musicbrainz.org. Covers keep
    /// asking musicbrainz.org.
    pub musicbrainz_url: String,
}

impl Default for Library {
    fn default() -> Self {
        Self {
            music_root: PathBuf::from("/srv/music"),
            cover_sources: true,
            musicbrainz_url: String::new(),
        }
    }
}

/// The room (Monitors and Headphones), through the user's cuemix-web server.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Room {
    /// Where cuemix-web answers: `http://host[:port]`. Empty: the room is not connected. An
    /// address saved from the interface (Settings, Advanced) wins over this one.
    pub cuemix_url: String,
}

/// The updater (Settings, Updates). How often to check and whether to install by itself are
/// settings saved from the interface; this is only where releases come from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
    /// The GitHub API address of the release list. Another address (a mirror) must serve the
    /// same JSON and files; releases are signature-checked whatever their source.
    pub api_url: String,
}

impl Default for Update {
    fn default() -> Self {
        Self {
            api_url: crate::update::DEFAULT_API_URL.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Radio {
    /// A radio-browser mirror of your own (`http://host[:port]`), used instead of the public
    /// servers. Empty: the public servers. The only address that may be on the local network.
    pub directory_url: String,
}

/// What only the file can say about Requests: a folder Tonearm may write into.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Lidarr {
    /// Where direct file and zip links are downloaded, as Tonearm sees it. Empty: such links
    /// are refused.
    pub import_dir: PathBuf,
    /// The same folder as Lidarr sees it. Empty: the same path.
    pub import_dir_in_lidarr: String,
}

impl Lidarr {
    pub fn import(&self) -> Option<(PathBuf, String)> {
        if !self.import_dir.is_absolute() {
            return None;
        }
        let seen = match self.import_dir_in_lidarr.trim() {
            "" => self.import_dir.to_string_lossy().into_owned(),
            other => other.to_owned(),
        };
        Some((self.import_dir.clone(), seen))
    }
}

#[derive(Debug)]
pub struct Loaded {
    pub config: Config,
    /// The file that was read; `None` when it does not exist (defaults).
    pub source: Option<PathBuf>,
    /// What to log once logging is up.
    pub warnings: Vec<String>,
}

fn collect_unknown(raw: &toml::Value, known: &toml::Value, prefix: &str, out: &mut Vec<String>) {
    if let (toml::Value::Table(r), toml::Value::Table(k)) = (raw, known) {
        for (key, value) in r {
            let path = if prefix.is_empty() {
                key.clone()
            } else {
                format!("{prefix}.{key}")
            };
            match k.get(key) {
                Some(known_value) => collect_unknown(value, known_value, &path, out),
                None => out.push(path),
            }
        }
    }
}

pub fn config_path(cli: Option<&Path>, env: Option<OsString>) -> PathBuf {
    match (cli, env) {
        (Some(p), _) => p.to_path_buf(),
        (None, Some(e)) if !e.is_empty() => PathBuf::from(e),
        _ => PathBuf::from(DEFAULT_CONFIG_PATH),
    }
}

impl Config {
    pub fn parse_with_warnings(text: &str) -> Result<(Self, Vec<String>)> {
        let raw: toml::Value = toml::from_str(text).context("invalid configuration TOML")?;
        let cfg: Config = raw.clone().try_into().context("invalid configuration")?;
        let known = toml::Value::try_from(&cfg).context("cannot re-serialise configuration")?;
        let mut unknown = Vec::new();
        collect_unknown(&raw, &known, "", &mut unknown);
        Ok((cfg, unknown))
    }

    pub fn load(path: &Path, env: impl Fn(&str) -> Option<String>) -> Result<Loaded> {
        let mut warnings = Vec::new();
        let (mut config, source) = match std::fs::read_to_string(path) {
            Ok(text) => {
                let (cfg, unknown) = Self::parse_with_warnings(&text)
                    .with_context(|| format!("in {}", path.display()))?;
                for key in unknown {
                    warnings.push(format!(
                        "unknown configuration key {key} in {} ignored (typo, or written for a newer tonearm?)",
                        path.display()
                    ));
                }
                (cfg, Some(path.to_path_buf()))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                warnings.push(format!(
                    "no configuration file at {}, using defaults",
                    path.display()
                ));
                (Config::default(), None)
            }
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        config.apply_env(env)?;
        config.web.parse_trusted_proxies()?;
        crate::net::http::Target::parse(&config.update.api_url)
            .map_err(|e| anyhow::anyhow!("[update] api_url: {e}"))?;
        config.room.cuemix_url = crate::settings::validate_cuemix_url(&config.room.cuemix_url)
            .map_err(|e| anyhow::anyhow!("[room] cuemix_url: {e}"))?;
        if config.web.trust_forwarded_headers && config.web.trusted_proxies.is_empty() {
            warnings.push(
                "[web] trust_forwarded_headers is on but trusted_proxies is empty: forwarded headers are ignored until you list your proxy's address there"
                    .to_owned(),
            );
        }
        Ok(Loaded {
            config,
            source,
            warnings,
        })
    }

    pub fn apply_env(&mut self, get: impl Fn(&str) -> Option<String>) -> Result<()> {
        if let Some(v) = get("TONEARM_BIND") {
            self.web.bind = v
                .trim()
                .parse()
                .with_context(|| format!("TONEARM_BIND={v}"))?;
        }
        if let Some(v) = get("TONEARM_ALLOWED_HOSTS") {
            self.web.allowed_hosts = v
                .split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(v) = get("TONEARM_TRUSTED_PROXIES") {
            self.web.trusted_proxies = v
                .split(',')
                .map(str::trim)
                .filter(|h| !h.is_empty())
                .map(str::to_owned)
                .collect();
        }
        if let Some(v) = get("TONEARM_CUEMIX_URL") {
            self.room.cuemix_url = v.trim().to_owned();
        }
        if let Some(v) = get("TONEARM_STATE_DIR") {
            self.storage.state_dir = PathBuf::from(v.trim());
        }
        if let Some(v) = get("TONEARM_MUSIC_ROOT") {
            self.library.music_root = PathBuf::from(v.trim());
        }
        if let Some(v) = get("TONEARM_MIXER_SOCKET") {
            self.mpd.mixer_socket = PathBuf::from(v.trim());
        }
        if let Some(v) = get("TONEARM_MPD_SOCKET") {
            self.mpd.socket = PathBuf::from(v.trim());
        }
        if let Some(v) = get("TONEARM_MPD_TCP") {
            let v = v.trim();
            self.mpd.tcp = (!v.is_empty()).then(|| v.to_owned());
        }
        if let Some(v) = get("TONEARM_UPDATE_API_URL") {
            self.update.api_url = v.trim().to_owned();
        }
        if let Some(v) = get("TONEARM_RADIO_DIRECTORY_URL") {
            self.radio.directory_url = v.trim().to_owned();
        }
        if let Some(v) = get("TONEARM_MUSICBRAINZ_URL") {
            self.library.musicbrainz_url = v.trim().to_owned();
        }
        if let Some(v) = get("TONEARM_LOG_LEVEL") {
            self.log.level = v.trim().to_owned();
        }
        if let Some(v) = get("TONEARM_COVER_SOURCES") {
            self.library.cover_sources = match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => true,
                "0" | "false" | "off" | "no" => false,
                _ => bail!("TONEARM_COVER_SOURCES={v}: expected true or false"),
            };
        }
        if let Some(v) = get("TONEARM_ADMIN_TOKEN") {
            self.web.admin_token = match v.trim().to_ascii_lowercase().as_str() {
                "1" | "true" | "on" | "yes" => true,
                "0" | "false" | "off" | "no" | "" => false,
                _ => bail!("TONEARM_ADMIN_TOKEN={v}: expected true or false"),
            };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn temp_file(tag: &str, text: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("tonearm-config-{tag}-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("config.toml");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn the_example_parses_without_unknown_keys_and_matches_the_defaults() {
        let (cfg, unknown) =
            Config::parse_with_warnings(include_str!("../../../config.example.toml")).unwrap();
        assert_eq!(unknown, Vec::<String>::new());
        assert_eq!(cfg, Config::default());
    }

    #[test]
    fn empty_config_is_defaults() {
        assert_eq!(
            Config::parse_with_warnings("").unwrap().0,
            Config::default()
        );
        assert_eq!(Config::default().web.bind.port(), 8080);
        assert_eq!(
            Config::default().storage.state_dir,
            PathBuf::from("/var/lib/tonearm")
        );
    }

    #[test]
    fn the_path_comes_from_the_flag_then_the_environment_then_the_default() {
        let cli = Path::new("/tmp/a.toml");
        let e = || Some(OsString::from("/tmp/b.toml"));
        assert_eq!(config_path(Some(cli), e()), PathBuf::from("/tmp/a.toml"));
        assert_eq!(config_path(None, e()), PathBuf::from("/tmp/b.toml"));
        assert_eq!(
            config_path(None, Some(OsString::new())),
            PathBuf::from(DEFAULT_CONFIG_PATH)
        );
        assert_eq!(config_path(None, None), PathBuf::from(DEFAULT_CONFIG_PATH));
    }

    #[test]
    fn a_missing_file_is_defaults_and_a_warning() {
        let loaded = Config::load(Path::new("/nonexistent/tonearm.toml"), |_| None).unwrap();
        assert_eq!(loaded.config, Config::default());
        assert!(loaded.source.is_none());
        assert_eq!(loaded.warnings.len(), 1);
        assert!(loaded.warnings[0].contains("/nonexistent/tonearm.toml"));
    }

    #[test]
    fn the_environment_beats_the_file_which_beats_the_defaults() {
        let path = temp_file(
            "precedence",
            "[web]\nbind = \"127.0.0.1:9000\"\nallowed_hosts = [\"a.example\"]\n[storage]\nstate_dir = \"/tmp/from-file\"\n[log]\nlevel = \"debug\"\n",
        );
        let from_file = Config::load(&path, |_| None).unwrap();
        assert_eq!(from_file.config.web.bind, "127.0.0.1:9000".parse().unwrap());
        assert_eq!(
            from_file.config.storage.state_dir,
            PathBuf::from("/tmp/from-file")
        );
        assert_eq!(from_file.config.log.level, "debug");
        assert_eq!(from_file.source.as_deref(), Some(path.as_path()));
        assert!(from_file.warnings.is_empty());

        let overridden = Config::load(
            &path,
            env(&[
                ("TONEARM_BIND", "127.0.0.1:9001"),
                ("TONEARM_ALLOWED_HOSTS", "b.example, c.example,,"),
                ("TONEARM_STATE_DIR", "/tmp/from-env"),
                ("TONEARM_LOG_LEVEL", "warn"),
                ("TONEARM_ADMIN_TOKEN", "true"),
            ]),
        )
        .unwrap()
        .config;
        assert_eq!(overridden.web.bind.port(), 9001);
        assert_eq!(overridden.web.allowed_hosts, vec!["b.example", "c.example"]);
        assert_eq!(overridden.storage.state_dir, PathBuf::from("/tmp/from-env"));
        assert_eq!(overridden.log.level, "warn");
        assert!(overridden.web.admin_token);
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn trusted_proxies_are_validated_and_an_empty_list_with_the_flag_warns() {
        let path = temp_file(
            "proxies",
            "[web]\ntrust_forwarded_headers = true\ntrusted_proxies = [\"192.0.2.0/24\", \"::1\"]\n",
        );
        let ok = Config::load(&path, |_| None).unwrap();
        assert!(ok.warnings.is_empty(), "{:?}", ok.warnings);
        assert_eq!(ok.config.web.parse_trusted_proxies().unwrap().len(), 2);
        let from_env =
            Config::load(&path, env(&[("TONEARM_TRUSTED_PROXIES", "198.51.100.1, ")])).unwrap();
        assert_eq!(from_env.config.web.trusted_proxies, vec!["198.51.100.1"]);
        let empty = Config::load(&path, env(&[("TONEARM_TRUSTED_PROXIES", "")])).unwrap();
        assert_eq!(empty.warnings.len(), 1);
        assert!(empty.warnings[0].contains("trusted_proxies is empty"));
        assert!(Config::load(&path, env(&[("TONEARM_TRUSTED_PROXIES", "proxy.example")])).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn the_room_address_comes_from_the_file_or_the_environment_and_is_validated() {
        let path = temp_file(
            "room",
            "[room]
cuemix_url = \"HTTP://192.0.2.9:8080/\"
",
        );
        let from_file = Config::load(&path, |_| None).unwrap();
        assert_eq!(from_file.config.room.cuemix_url, "http://192.0.2.9:8080");
        let from_env =
            Config::load(&path, env(&[("TONEARM_CUEMIX_URL", " http://192.0.2.7 ")])).unwrap();
        assert_eq!(from_env.config.room.cuemix_url, "http://192.0.2.7");
        let cleared = Config::load(&path, env(&[("TONEARM_CUEMIX_URL", "")])).unwrap();
        assert_eq!(cleared.config.room.cuemix_url, "");
        assert!(Config::load(&path, env(&[("TONEARM_CUEMIX_URL", "http://h/path")])).is_err());
        assert!(Config::load(&path, env(&[("TONEARM_CUEMIX_URL", "https://h")])).is_err());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }

    #[test]
    fn bad_values_are_errors_but_unknown_keys_are_warnings() {
        let mut cfg = Config::default();
        assert!(
            cfg.apply_env(env(&[("TONEARM_BIND", "not-an-address")]))
                .is_err()
        );
        assert!(
            cfg.apply_env(env(&[("TONEARM_ADMIN_TOKEN", "maybe")]))
                .is_err()
        );
        assert!(Config::parse_with_warnings("[web]\nbind = 7").is_err());
        assert!(Config::parse_with_warnings("not toml [").is_err());

        let (cfg, mut unknown) = Config::parse_with_warnings(
            "[web]\nbnd = \"0.0.0.0:1\"\ntrust_forwarded_headers = true\n[future]\nx = 1\n",
        )
        .unwrap();
        unknown.sort();
        assert_eq!(unknown, vec!["future", "web.bnd"]);
        assert!(cfg.web.trust_forwarded_headers, "known keys still apply");
        assert_eq!(
            cfg.web.bind.port(),
            8080,
            "a typo falls back to the default"
        );
    }
}
