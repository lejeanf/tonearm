//! Settings changed from the interface (`settings.json`); a saved value wins over its default.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tokio::sync::watch;
use tonearm_proto::setting;

pub const FILE_NAME: &str = "settings.json";

pub type Values = BTreeMap<String, String>;

/// Every key the server knows and its built-in default, so a snapshot always lists them all.
const KNOWN: [(&str, &str); 17] = [
    (setting::LIDARR_URL, ""),
    (setting::SLSKD_URL, ""),
    (setting::SLSKD_DOWNLOADS, ""),
    (setting::LIDARR_ROOT_FOLDER, ""),
    (setting::LIDARR_QUALITY_PROFILE, ""),
    (setting::LIDARR_METADATA_PROFILE, ""),
    (setting::DISCOVER_SIMILAR, "on"),
    (setting::DISCOVER_RELATED, "on"),
    (setting::ROOM_CUEMIX_URL, ""),
    (setting::ROOM_HEADPHONES, "on"),
    (setting::UPDATE_CHECK, "on"),
    (setting::UPDATE_INTERVAL_H, "24"),
    (setting::UPDATE_AUTO_INSTALL, "off"),
    (setting::ARTIST_PHOTOS, "on"),
    (setting::PLAYBACK_CROSSFADE, "2"),
    (setting::PLAYBACK_REPLAYGAIN, "off"),
    (setting::PLAYBACK_GAPLESS, "on"),
];

fn with_known(mut defaults: Values) -> Values {
    for (k, v) in KNOWN {
        defaults.entry(k.to_owned()).or_insert_with(|| v.to_owned());
    }
    defaults
}

fn on_off(value: &str) -> Result<String, String> {
    match value {
        "on" | "off" => Ok(value.to_owned()),
        _ => Err("Expected on or off".to_owned()),
    }
}

pub fn validate(key: &str, value: &str, allow_local: bool) -> Result<String, String> {
    match key {
        setting::ROOM_CUEMIX_URL if allow_local => {
            tonearm_proto::validate::cuemix_url_syntax(value).map_err(str::to_owned)
        }
        setting::ROOM_CUEMIX_URL => {
            tonearm_proto::validate::cuemix_url(value).map_err(str::to_owned)
        }
        setting::UPDATE_CHECK
        | setting::UPDATE_AUTO_INSTALL
        | setting::DISCOVER_SIMILAR
        | setting::ARTIST_PHOTOS
        | setting::PLAYBACK_GAPLESS
        | setting::ROOM_HEADPHONES
        | setting::DISCOVER_RELATED => on_off(value),
        setting::PLAYBACK_CROSSFADE if setting::CROSSFADES.contains(&value) => Ok(value.to_owned()),
        setting::PLAYBACK_CROSSFADE => Err("Expected 0, 2, 4 or 8 seconds".to_owned()),
        setting::PLAYBACK_REPLAYGAIN if setting::REPLAYGAINS.contains(&value) => {
            Ok(value.to_owned())
        }
        setting::PLAYBACK_REPLAYGAIN => Err("Expected off, track or album".to_owned()),
        setting::UPDATE_INTERVAL_H if setting::UPDATE_INTERVALS.contains(&value) => {
            Ok(value.to_owned())
        }
        setting::UPDATE_INTERVAL_H => Err("Expected 6, 12, 24 or 168 hours".to_owned()),
        setting::LIDARR_URL => tonearm_proto::validate::lidarr_url(value).map_err(str::to_owned),
        setting::SLSKD_URL => tonearm_proto::validate::lidarr_url(value).map_err(str::to_owned),
        setting::LIDARR_ROOT_FOLDER | setting::SLSKD_DOWNLOADS => {
            let v = value.trim();
            if v.len() > 512 || v.chars().any(char::is_control) {
                Err("The folder is not valid".to_owned())
            } else {
                let p = v.trim_end_matches(['/', '\\']);
                Ok(if p.is_empty() && !v.is_empty() {
                    "/"
                } else {
                    p
                }
                .to_owned())
            }
        }
        setting::LIDARR_QUALITY_PROFILE | setting::LIDARR_METADATA_PROFILE => {
            let v = value.trim();
            if v.len() <= 9 && v.bytes().all(|b| b.is_ascii_digit()) {
                Ok(v.to_owned())
            } else {
                Err("Expected a profile number".to_owned())
            }
        }
        _ => Err(format!("Unknown setting {key:?}")),
    }
}

#[derive(Debug)]
pub struct Settings {
    path: PathBuf,
    defaults: Values,
    saved: Mutex<Values>,
    /// Addresses on this machine are fine (tests only; see [`Settings::in_memory`]).
    allow_local: bool,
    tx: watch::Sender<Values>,
}

impl Settings {
    /// The settings as the server has them: what was saved over `config.toml`'s room address.
    pub fn load_with_room(state_dir: &Path, cuemix_url: &str) -> Result<(Arc<Self>, Vec<String>)> {
        let defaults = Values::from([(setting::ROOM_CUEMIX_URL.to_owned(), cuemix_url.to_owned())]);
        Self::load(state_dir, defaults)
    }

    /// Loads `<state_dir>/settings.json` (absent = none saved) on top of `defaults`. A saved
    /// value that no longer validates is ignored with a warning (a file from another version).
    pub fn load(state_dir: &Path, defaults: Values) -> Result<(Arc<Self>, Vec<String>)> {
        let defaults = with_known(defaults);
        let path = state_dir.join(FILE_NAME);
        let mut warnings = Vec::new();
        let saved = valid(read_raw(&path)?, &path, &mut warnings);
        let effective = overlay(&defaults, &saved);
        let (tx, _) = watch::channel(effective);
        Ok((
            Arc::new(Self {
                path,
                defaults,
                saved: Mutex::new(saved),
                allow_local: false,
                tx,
            }),
            warnings,
        ))
    }

    /// A store that is never written and takes any well-formed address (tests and tools).
    pub fn in_memory(defaults: Values) -> Arc<Self> {
        let defaults = with_known(defaults);
        let (tx, _) = watch::channel(defaults.clone());
        Arc::new(Self {
            path: PathBuf::new(),
            defaults,
            saved: Mutex::new(Values::new()),
            allow_local: true,
            tx,
        })
    }

    pub fn values(&self) -> Values {
        self.tx.borrow().clone()
    }

    pub fn get(&self, key: &str) -> String {
        self.tx.borrow().get(key).cloned().unwrap_or_default()
    }

    /// Whether the room may connect to `url` although it names this machine, a link-local or
    /// a multicast address: only the operator default may (a saved one never can).
    pub fn local_allowed(&self, url: &str) -> bool {
        self.allow_local
            || self
                .defaults
                .get(setting::ROOM_CUEMIX_URL)
                .is_some_and(|d| d == url)
    }

    pub fn subscribe(&self) -> watch::Receiver<Values> {
        self.tx.subscribe()
    }

    /// Validate, save and publish one setting. The file is read again under its lock and only
    /// this key changes, so what another process (`tonearm setup set`) saved meanwhile stays.
    /// The error is meant for the user.
    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let value = validate(key, value, self.allow_local)?;
        let mut saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
        let next = if self.path.as_os_str().is_empty() {
            let mut next = saved.clone();
            next.insert(key.to_owned(), value);
            next
        } else {
            let failed = |e: String| {
                tracing::warn!(error = %e, "cannot save the settings");
                "Could not save the setting on the server".to_owned()
            };
            let _lock = crate::fsutil::locked(&self.path).map_err(|e| failed(e.to_string()))?;
            let mut on_disk = read_raw(&self.path).map_err(|e| failed(format!("{e:#}")))?;
            on_disk.insert(key.to_owned(), value);
            let json = serde_json::to_vec_pretty(&on_disk).map_err(|e| e.to_string())?;
            crate::secrets::write_private(&self.path, &json)
                .map_err(|e| failed(format!("{e:#}")))?;
            valid(on_disk, &self.path, &mut Vec::new())
        };
        *saved = next;
        let effective = overlay(&self.defaults, &saved);
        self.tx.send_if_modified(|cur| {
            if *cur == effective {
                false
            } else {
                *cur = effective;
                true
            }
        });
        Ok(())
    }
}

/// What `settings.json` holds; a missing file holds nothing.
fn read_raw(path: &Path) -> Result<Values> {
    match std::fs::read_to_string(path) {
        Ok(text) => serde_json::from_str(&text)
            .with_context(|| format!("{} is not a JSON object of strings", path.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Values::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

/// The values that still validate; the others are left out with a warning.
fn valid(raw: Values, path: &Path, warnings: &mut Vec<String>) -> Values {
    let mut saved = Values::new();
    for (k, v) in raw {
        match validate(&k, &v, false) {
            Ok(v) => {
                saved.insert(k, v);
            }
            Err(e) => warnings.push(format!("ignored setting {k} in {}: {e}", path.display())),
        }
    }
    saved
}

fn overlay(defaults: &Values, saved: &Values) -> Values {
    let mut out = defaults.clone();
    out.extend(saved.iter().map(|(k, v)| (k.clone(), v.clone())));
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tonearm-settings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_setting_another_process_saved_survives_the_next_save() {
        let d = dir("merge");
        let (server, _) = Settings::load(&d, Values::new()).unwrap();
        server.set(setting::DISCOVER_SIMILAR, "off").unwrap();
        let (helper, _) = Settings::load(&d, Values::new()).unwrap();
        helper.set(setting::DISCOVER_RELATED, "off").unwrap();
        server.set(setting::DISCOVER_SIMILAR, "on").unwrap();
        let (again, _) = Settings::load(&d, Values::new()).unwrap();
        assert_eq!(
            again.get(setting::DISCOVER_RELATED),
            "off",
            "the helper's change stays"
        );
        assert_eq!(again.get(setting::DISCOVER_SIMILAR), "on");
        assert_eq!(
            server.get(setting::DISCOVER_RELATED),
            "off",
            "and the server sees it"
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn both_suggestion_sources_are_on_by_default_and_can_be_switched_off() {
        let s = Settings::in_memory(Values::new());
        assert_eq!(s.get(setting::DISCOVER_SIMILAR), "on");
        assert_eq!(s.get(setting::DISCOVER_RELATED), "on");
        s.set(setting::DISCOVER_RELATED, "off").unwrap();
        assert_eq!(s.get(setting::DISCOVER_RELATED), "off");
        assert!(s.set(setting::DISCOVER_RELATED, "maybe").is_err());
    }

    #[test]
    fn a_saved_setting_is_persisted_privately_and_wins_over_the_default() {
        let d = dir("persist");
        let defaults = Values::from([(
            setting::ROOM_CUEMIX_URL.to_owned(),
            "http://192.0.2.1".to_owned(),
        )]);
        let (s, w) = Settings::load(&d, defaults.clone()).unwrap();
        assert!(w.is_empty());
        assert_eq!(s.get(setting::ROOM_CUEMIX_URL), "http://192.0.2.1");
        let rx = s.subscribe();
        s.set(setting::ROOM_CUEMIX_URL, "http://192.0.2.9:8080/")
            .unwrap();
        assert!(rx.has_changed().unwrap());
        assert_eq!(s.get(setting::ROOM_CUEMIX_URL), "http://192.0.2.9:8080");
        assert!(s.set(setting::ROOM_CUEMIX_URL, "nonsense").is_err());
        assert_eq!(s.get(setting::ROOM_CUEMIX_URL), "http://192.0.2.9:8080");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(d.join(FILE_NAME))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let (again, _) = Settings::load(&d, Values::new()).unwrap();
        assert_eq!(again.get(setting::ROOM_CUEMIX_URL), "http://192.0.2.9:8080");
        s.set(setting::ROOM_CUEMIX_URL, "").unwrap();
        let (cleared, _) = Settings::load(&d, defaults).unwrap();
        assert_eq!(cleared.get(setting::ROOM_CUEMIX_URL), "");
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_saved_address_may_not_name_this_machine_but_the_operator_default_may() {
        let d = dir("local");
        let own = "http://127.0.0.1:8080";
        let (s, _) = Settings::load(
            &d,
            Values::from([(setting::ROOM_CUEMIX_URL.to_owned(), own.to_owned())]),
        )
        .unwrap();
        assert_eq!(s.get(setting::ROOM_CUEMIX_URL), own);
        assert!(s.local_allowed(own));
        assert!(!s.local_allowed("http://127.0.0.2"));
        for bad in [
            "http://localhost",
            "http://[::1]",
            "http://169.254.169.254",
            "http://224.0.0.1",
        ] {
            assert!(s.set(setting::ROOM_CUEMIX_URL, bad).is_err(), "{bad}");
        }
        assert!(s.set(setting::ROOM_CUEMIX_URL, "http://192.0.2.9").is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn update_settings_have_defaults_and_only_take_their_values() {
        let s = Settings::in_memory(Values::new());
        assert_eq!(s.get(setting::UPDATE_CHECK), "on");
        assert_eq!(s.get(setting::UPDATE_INTERVAL_H), "24");
        assert_eq!(s.get(setting::UPDATE_AUTO_INSTALL), "off");
        s.set(setting::UPDATE_INTERVAL_H, "168").unwrap();
        s.set(setting::UPDATE_AUTO_INSTALL, "on").unwrap();
        assert_eq!(s.get(setting::UPDATE_INTERVAL_H), "168");
        for (k, bad) in [
            (setting::UPDATE_INTERVAL_H, "1"),
            (setting::UPDATE_INTERVAL_H, ""),
            (setting::UPDATE_CHECK, "yes"),
            (setting::UPDATE_AUTO_INSTALL, "ON"),
        ] {
            assert!(s.set(k, bad).is_err(), "{k}={bad}");
        }
    }

    #[test]
    fn artist_photos_are_on_by_default_and_take_on_or_off() {
        let s = Settings::in_memory(Values::new());
        assert_eq!(s.get(setting::ARTIST_PHOTOS), "on");
        s.set(setting::ARTIST_PHOTOS, "off").unwrap();
        assert_eq!(s.get(setting::ARTIST_PHOTOS), "off");
        assert!(s.set(setting::ARTIST_PHOTOS, "no").is_err());
    }

    #[test]
    fn a_bad_file_value_is_ignored_and_a_bad_file_is_an_error() {
        let d = dir("bad");
        std::fs::write(
            d.join(FILE_NAME),
            r#"{"room.cuemix_url":"https://x","other":"y"}"#,
        )
        .unwrap();
        let (s, w) = Settings::load(&d, Values::new()).unwrap();
        assert_eq!(w.len(), 2, "{w:?}");
        assert_eq!(s.get(setting::ROOM_CUEMIX_URL), "");
        std::fs::write(d.join(FILE_NAME), "not json").unwrap();
        assert!(Settings::load(&d, Values::new()).is_err());
        let _ = std::fs::remove_dir_all(&d);
    }
}
