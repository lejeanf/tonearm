//! Settings changed from the interface: `settings.json` in the state directory.
//!
//! A flat JSON object `{"key": "value"}`, created with mode 0600 and replaced atomically,
//! like `secrets.json` (but it holds no secrets). The defaults come from `config.toml` and the
//! environment; a saved value wins over its default, so a value saved from the interface is
//! the one in force until it is changed again. Every change is validated first and then
//! published to whoever [`Settings::subscribe`]d (the room link reconnects, the interfaces
//! are told).

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use tokio::sync::watch;
use tonearm_proto::setting;

pub const FILE_NAME: &str = "settings.json";

/// The settings in force, key to value.
pub type Values = BTreeMap<String, String>;

/// A room-controller address that is safe to connect to: `http://host[:port]`, and nothing
/// else (no path, query, fragment or credentials). Returned normalised (lower case, no
/// trailing slash). The empty string means "none" and is valid.
pub fn validate_cuemix_url(raw: &str) -> Result<String, String> {
    let v = raw.trim();
    if v.is_empty() {
        return Ok(String::new());
    }
    if v.len() > 255 || v.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("The address can't contain spaces".into());
    }
    let lower = v.to_ascii_lowercase();
    let Some(rest) = lower.strip_prefix("http://") else {
        return Err(if lower.starts_with("https://") {
            "Only http:// addresses are supported".into()
        } else {
            "Enter an address starting with http://".into()
        });
    };
    let rest = rest.strip_suffix('/').unwrap_or(rest);
    if rest.contains(['/', '?', '#']) {
        return Err("Use just the host and port, without a path".into());
    }
    if rest.contains('@') {
        return Err("The address can't contain a user name or password".into());
    }
    let (host, port) = split_host_port(rest)?;
    if host.is_empty() {
        return Err("Enter a host name or an IP address".into());
    }
    let ok_name = host.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    });
    let ok_v6 = host.starts_with('[')
        && host.ends_with(']')
        && host[1..host.len() - 1]
            .parse::<std::net::Ipv6Addr>()
            .is_ok();
    if !ok_name && !ok_v6 {
        return Err("That isn't a valid host name or IP address".into());
    }
    Ok(match port {
        Some(p) => format!("http://{host}:{p}"),
        None => format!("http://{host}"),
    })
}

/// `host[:port]` into its parts (IPv6 literals are bracketed).
fn split_host_port(s: &str) -> Result<(&str, Option<u16>), String> {
    let (host, port) = if let Some(end) = s.find(']') {
        match s[end + 1..].strip_prefix(':') {
            Some(p) => (&s[..=end], Some(p)),
            None if s.len() == end + 1 => (s, None),
            None => return Err("That isn't a valid host name or IP address".into()),
        }
    } else {
        match s.rsplit_once(':') {
            Some((h, p)) => (h, Some(p)),
            None => (s, None),
        }
    };
    let port = match port {
        None => None,
        Some(p) => match p.parse::<u16>() {
            Ok(n) if n > 0 && p.bytes().all(|b| b.is_ascii_digit()) => Some(n),
            _ => return Err("The port must be a number from 1 to 65535".into()),
        },
    };
    Ok((host, port))
}

/// Every key the server knows, so a snapshot always lists them all (empty when unset).
const KNOWN: [&str; 1] = [setting::ROOM_CUEMIX_URL];

fn with_known(mut defaults: Values) -> Values {
    for k in KNOWN {
        defaults.entry(k.to_owned()).or_default();
    }
    defaults
}

/// Checks and normalises one setting. Unknown keys are refused.
pub fn validate(key: &str, value: &str) -> Result<String, String> {
    match key {
        setting::ROOM_CUEMIX_URL => validate_cuemix_url(value),
        _ => Err(format!("Unknown setting {key:?}")),
    }
}

/// The settings store. Cheap to share (`Arc`).
#[derive(Debug)]
pub struct Settings {
    path: PathBuf,
    defaults: Values,
    saved: Mutex<Values>,
    tx: watch::Sender<Values>,
}

impl Settings {
    /// Loads `<state_dir>/settings.json` (absent = none saved) on top of `defaults`. A saved
    /// value that no longer validates is ignored with a warning (a file from another version).
    pub fn load(state_dir: &Path, defaults: Values) -> Result<(Arc<Self>, Vec<String>)> {
        let defaults = with_known(defaults);
        let path = state_dir.join(FILE_NAME);
        let mut warnings = Vec::new();
        let raw: Values = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text)
                .with_context(|| format!("{} is not a JSON object of strings", path.display()))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Values::new(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
        let mut saved = Values::new();
        for (k, v) in raw {
            match validate(&k, &v) {
                Ok(v) => {
                    saved.insert(k, v);
                }
                Err(e) => warnings.push(format!("ignored setting {k} in {}: {e}", path.display())),
            }
        }
        let effective = overlay(&defaults, &saved);
        let (tx, _) = watch::channel(effective);
        Ok((
            Arc::new(Self {
                path,
                defaults,
                saved: Mutex::new(saved),
                tx,
            }),
            warnings,
        ))
    }

    /// A store that is never written (tests and tools).
    pub fn in_memory(defaults: Values) -> Arc<Self> {
        let defaults = with_known(defaults);
        let (tx, _) = watch::channel(defaults.clone());
        Arc::new(Self {
            path: PathBuf::new(),
            defaults,
            saved: Mutex::new(Values::new()),
            tx,
        })
    }

    /// The settings in force.
    pub fn values(&self) -> Values {
        self.tx.borrow().clone()
    }

    pub fn get(&self, key: &str) -> String {
        self.tx.borrow().get(key).cloned().unwrap_or_default()
    }

    /// A receiver that fires on every change.
    pub fn subscribe(&self) -> watch::Receiver<Values> {
        self.tx.subscribe()
    }

    /// Validate, save and publish one setting. The error is meant for the user.
    pub fn set(&self, key: &str, value: &str) -> Result<(), String> {
        let value = validate(key, value)?;
        let mut saved = self.saved.lock().unwrap_or_else(|p| p.into_inner());
        let mut next = saved.clone();
        next.insert(key.to_owned(), value);
        if !self.path.as_os_str().is_empty() {
            let json = serde_json::to_vec_pretty(&next).map_err(|e| e.to_string())?;
            crate::secrets::write_private(&self.path, &json).map_err(|e| {
                tracing::warn!(error = %format!("{e:#}"), "cannot save the settings");
                "Could not save the setting on the server".to_owned()
            })?;
        }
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
    fn addresses_are_validated_and_normalised() {
        for (given, want) in [
            ("", ""),
            ("  ", ""),
            ("http://192.0.2.9:8080", "http://192.0.2.9:8080"),
            ("HTTP://Cuemix.Example.LAN/", "http://cuemix.example.lan"),
            ("http://localhost:1", "http://localhost:1"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            (" http://192.0.2.9 ", "http://192.0.2.9"),
        ] {
            assert_eq!(validate_cuemix_url(given).as_deref(), Ok(want), "{given:?}");
        }
        for bad in [
            "192.0.2.9",
            "https://192.0.2.9",
            "ftp://192.0.2.9",
            "http://",
            "http://:80",
            "http://host/path",
            "http://host/?x=1",
            "http://host#f",
            "http://user:pw@host",
            "http://user@host",
            "http://ho st",
            "http://host:0",
            "http://host:70000",
            "http://host:80a",
            "http://-bad.example",
            "http://bad..example",
            "http://[::1",
            "http://[zz]:80",
            "http://host\u{0}",
            "http://ho\u{202e}st",
        ] {
            assert!(validate_cuemix_url(bad).is_err(), "{bad:?}");
        }
        assert!(validate("nope", "x").is_err());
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
        // An invalid value is refused and changes nothing.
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
        // A new process sees it, even when the default changed meanwhile.
        let (again, _) = Settings::load(&d, Values::new()).unwrap();
        assert_eq!(again.get(setting::ROOM_CUEMIX_URL), "http://192.0.2.9:8080");
        // Saving an empty address switches the room off, whatever the default says.
        s.set(setting::ROOM_CUEMIX_URL, "").unwrap();
        let (cleared, _) = Settings::load(&d, defaults).unwrap();
        assert_eq!(cleared.get(setting::ROOM_CUEMIX_URL), "");
        let _ = std::fs::remove_dir_all(&d);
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
