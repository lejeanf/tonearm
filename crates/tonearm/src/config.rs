use std::ffi::OsString;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

use crate::net::cidr::Cidr;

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
    pub podcasts: Podcasts,
    pub lidarr: Lidarr,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Web {
    pub bind: SocketAddr,
    pub hostname: String,
    pub allowed_hosts: Vec<String>,
    pub allowed_origins: Vec<String>,
    pub trust_forwarded_headers: bool,
    pub trusted_proxies: Vec<String>,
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
    pub socket: PathBuf,
    pub mixer_socket: PathBuf,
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

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Library {
    pub music_root: PathBuf,
    pub cover_sources: bool,
    pub musicbrainz_url: String,
    pub list_dir: PathBuf,
}

impl Library {
    pub fn list_folder(&self) -> Option<PathBuf> {
        self.list_dir.is_absolute().then(|| self.list_dir.clone())
    }
}

impl Default for Library {
    fn default() -> Self {
        Self {
            music_root: PathBuf::from("/srv/music"),
            cover_sources: true,
            musicbrainz_url: String::new(),
            list_dir: PathBuf::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Room {
    pub cuemix_url: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Update {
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
    pub directory_url: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Podcasts {
    pub directory_url: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Lidarr {
    pub import_dir: PathBuf,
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
    pub source: Option<PathBuf>,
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
        config.room.cuemix_url =
            tonearm_proto::validate::cuemix_url_syntax(&config.room.cuemix_url)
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
        list(&mut self.web.allowed_hosts, get("TONEARM_ALLOWED_HOSTS"));
        list(
            &mut self.web.trusted_proxies,
            get("TONEARM_TRUSTED_PROXIES"),
        );
        text(&mut self.room.cuemix_url, get("TONEARM_CUEMIX_URL"));
        path(&mut self.storage.state_dir, get("TONEARM_STATE_DIR"));
        path(&mut self.library.music_root, get("TONEARM_MUSIC_ROOT"));
        path(&mut self.library.list_dir, get("TONEARM_LIST_DIR"));
        path(&mut self.mpd.mixer_socket, get("TONEARM_MIXER_SOCKET"));
        path(&mut self.mpd.socket, get("TONEARM_MPD_SOCKET"));
        if let Some(v) = get("TONEARM_MPD_TCP") {
            let v = v.trim();
            self.mpd.tcp = (!v.is_empty()).then(|| v.to_owned());
        }
        text(&mut self.update.api_url, get("TONEARM_UPDATE_API_URL"));
        text(
            &mut self.radio.directory_url,
            get("TONEARM_RADIO_DIRECTORY_URL"),
        );
        text(
            &mut self.podcasts.directory_url,
            get("TONEARM_PODCASTS_DIRECTORY_URL"),
        );
        text(
            &mut self.library.musicbrainz_url,
            get("TONEARM_MUSICBRAINZ_URL"),
        );
        text(&mut self.log.level, get("TONEARM_LOG_LEVEL"));
        if let Some(v) = get("TONEARM_COVER_SOURCES") {
            self.library.cover_sources = env_bool("TONEARM_COVER_SOURCES", &v)?;
        }
        if let Some(v) = get("TONEARM_ADMIN_TOKEN") {
            self.web.admin_token = !v.trim().is_empty() && env_bool("TONEARM_ADMIN_TOKEN", &v)?;
        }
        Ok(())
    }
}

fn text(field: &mut String, value: Option<String>) {
    if let Some(v) = value {
        v.trim().clone_into(field);
    }
}

fn path(field: &mut PathBuf, value: Option<String>) {
    if let Some(v) = value {
        *field = PathBuf::from(v.trim());
    }
}

fn list(field: &mut Vec<String>, value: Option<String>) {
    if let Some(v) = value {
        *field = v
            .split(',')
            .map(str::trim)
            .filter(|item| !item.is_empty())
            .map(str::to_owned)
            .collect();
    }
}

fn env_bool(name: &str, value: &str) -> Result<bool> {
    match value.trim().to_ascii_lowercase().as_str() {
        "1" | "true" | "on" | "yes" => Ok(true),
        "0" | "false" | "off" | "no" => Ok(false),
        _ => bail!("{name}={value}: expected true or false"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn env<'a>(pairs: &'a [(&'a str, &'a str)]) -> impl Fn(&str) -> Option<String> + 'a {
        move |k| {
            pairs
                .iter()
                .find(|(n, _)| *n == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn temp_file(tag: &str, text: &str) -> (TempDir, PathBuf) {
        let dir = TempDir::new(&format!("config-{tag}"));
        let path = dir.join("config.toml");
        std::fs::write(&path, text).unwrap();
        (dir, path)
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
    fn the_list_folder_is_an_absolute_path_or_none() {
        let mut library = Library::default();
        assert_eq!(library.list_folder(), None);
        library.list_dir = "backup".into();
        assert_eq!(library.list_folder(), None);
        library.list_dir = "/mnt/backup/tonearm".into();
        assert_eq!(library.list_folder(), Some("/mnt/backup/tonearm".into()));
        let text = "[library]\nlist_dir = \"/mnt/backup/tonearm\"\n";
        let read: Config = toml::from_str(text).unwrap();
        assert_eq!(
            read.library.list_folder(),
            Some("/mnt/backup/tonearm".into())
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
        let (_dir, path) = temp_file(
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
    }

    #[test]
    fn trusted_proxies_are_validated_and_an_empty_list_with_the_flag_warns() {
        let (_dir, path) = temp_file(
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
    }

    #[test]
    fn the_room_address_comes_from_the_file_or_the_environment_and_is_validated() {
        let (_dir, path) = temp_file(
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
    }

    #[test]
    fn a_file_that_is_there_but_cannot_be_read_is_an_error_not_the_defaults() {
        let dir = TempDir::new("config-unreadable");
        let error = Config::load(&dir, |_| None).err().map(|e| e.to_string());
        assert!(
            error.as_ref().is_some_and(|e| e.starts_with("cannot read")),
            "{error:?}"
        );
    }

    #[test]
    fn every_variable_sets_its_field_and_no_other() {
        type Change = fn(&mut Config);
        let cases: [(&str, &str, Change); 17] = [
            ("TONEARM_BIND", " 127.0.0.1:9001 ", |c| {
                c.web.bind = SocketAddr::from(([127, 0, 0, 1], 9001));
            }),
            ("TONEARM_ALLOWED_HOSTS", " a.example, b.example,,", |c| {
                c.web.allowed_hosts = vec!["a.example".into(), "b.example".into()];
            }),
            ("TONEARM_TRUSTED_PROXIES", " 192.0.2.1 ,, ::1", |c| {
                c.web.trusted_proxies = vec!["192.0.2.1".into(), "::1".into()];
            }),
            ("TONEARM_CUEMIX_URL", " http://192.0.2.7 ", |c| {
                c.room.cuemix_url = "http://192.0.2.7".into();
            }),
            ("TONEARM_STATE_DIR", " /tmp/state ", |c| {
                c.storage.state_dir = "/tmp/state".into();
            }),
            ("TONEARM_MUSIC_ROOT", " /tmp/music ", |c| {
                c.library.music_root = "/tmp/music".into();
            }),
            ("TONEARM_LIST_DIR", " /tmp/lists ", |c| {
                c.library.list_dir = "/tmp/lists".into();
            }),
            ("TONEARM_MIXER_SOCKET", " /tmp/mixer.sock ", |c| {
                c.mpd.mixer_socket = "/tmp/mixer.sock".into();
            }),
            ("TONEARM_MPD_SOCKET", " /tmp/mpd.sock ", |c| {
                c.mpd.socket = "/tmp/mpd.sock".into();
            }),
            ("TONEARM_MPD_TCP", " 192.0.2.5:6600 ", |c| {
                c.mpd.tcp = Some("192.0.2.5:6600".into());
            }),
            ("TONEARM_UPDATE_API_URL", " http://192.0.2.8/api ", |c| {
                c.update.api_url = "http://192.0.2.8/api".into();
            }),
            ("TONEARM_RADIO_DIRECTORY_URL", " http://192.0.2.9 ", |c| {
                c.radio.directory_url = "http://192.0.2.9".into();
            }),
            (
                "TONEARM_PODCASTS_DIRECTORY_URL",
                " http://192.0.2.11 ",
                |c| {
                    c.podcasts.directory_url = "http://192.0.2.11".into();
                },
            ),
            ("TONEARM_MUSICBRAINZ_URL", " http://192.0.2.10 ", |c| {
                c.library.musicbrainz_url = "http://192.0.2.10".into();
            }),
            ("TONEARM_LOG_LEVEL", " trace ", |c| {
                c.log.level = "trace".into();
            }),
            ("TONEARM_COVER_SOURCES", " off ", |c| {
                c.library.cover_sources = false;
            }),
            ("TONEARM_ADMIN_TOKEN", " yes ", |c| {
                c.web.admin_token = true;
            }),
        ];
        for (name, value, change) in cases {
            let mut got = Config::default();
            got.apply_env(env(&[(name, value)])).unwrap();
            let mut want = Config::default();
            change(&mut want);
            assert_ne!(want, Config::default(), "{name} changes nothing");
            assert_eq!(got, want, "{name}");
        }

        let mut cfg = Config::default();
        cfg.mpd.tcp = Some("192.0.2.5:6600".into());
        cfg.web.admin_token = true;
        cfg.apply_env(env(&[
            ("TONEARM_MPD_TCP", " "),
            ("TONEARM_ADMIN_TOKEN", " "),
        ]))
        .unwrap();
        assert_eq!(cfg, Config::default());
        for name in ["TONEARM_COVER_SOURCES", "TONEARM_BIND"] {
            assert!(Config::default().apply_env(env(&[(name, "")])).is_err());
        }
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
