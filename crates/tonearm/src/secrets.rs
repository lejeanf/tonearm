//! `secrets.json` in the state directory, plus systemd credentials.
// See docs/ARCHITECTURE.md, "Secrets file and credentials".

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, Serializer};

pub const FILE_NAME: &str = "secrets.json";
const REDACTED: &str = "<redacted>";
const MAX_CREDENTIAL_BYTES: u64 = 4096;

/// A secret value. Deserialises from a plain string, but serialises (and prints) as
/// `<redacted>`, so a stray `{:?}`, `tracing` field or JSON export cannot leak it.
#[derive(Clone, PartialEq, Eq, Deserialize)]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// The value itself. Use only where it is needed (authentication, the secrets file).
    pub fn expose(&self) -> &str {
        &self.0
    }

    /// Constant-time comparison with a value a client sent.
    pub fn matches(&self, given: &str) -> bool {
        let (a, b) = (self.0.as_bytes(), given.as_bytes());
        if a.len() != b.len() {
            return false;
        }
        a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(<redacted>)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(REDACTED)
    }
}

impl Serialize for Secret {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(REDACTED)
    }
}

/// The longest API key the settings accept, in bytes.
pub const MAX_KEY_LEN: usize = 256;

/// An API key typed in the settings, trimmed: printable ASCII without spaces, at most
/// [`MAX_KEY_LEN`] bytes. Empty means "clear it".
pub fn valid_key(key: &str) -> bool {
    key.len() <= MAX_KEY_LEN && key.bytes().all(|b| b.is_ascii_graphic())
}

pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

#[derive(Debug, Default)]
pub struct Secrets {
    path: PathBuf,
    stored: BTreeMap<String, Secret>,
    provisioned: BTreeMap<String, Secret>,
}

impl Secrets {
    /// The returned strings are warnings for the log.
    pub fn load(state_dir: &Path, credentials_dir: Option<&Path>) -> Result<(Self, Vec<String>)> {
        let path = state_dir.join(FILE_NAME);
        let mut warnings = Vec::new();
        if path.exists() {
            warn_if_loose(&path, &mut warnings);
        }
        let stored = read_stored(&path)?;
        let provisioned = match credentials_dir {
            Some(dir) => read_credentials(dir, &mut warnings)?,
            None => BTreeMap::new(),
        };
        Ok((
            Self {
                path,
                stored,
                provisioned,
            },
            warnings,
        ))
    }

    /// The secret `name`; a systemd credential wins over the file.
    pub fn get(&self, name: &str) -> Option<&Secret> {
        self.provisioned.get(name).or_else(|| self.stored.get(name))
    }

    /// Store `value` under `name` in `secrets.json` (provisioned credentials are untouched, and
    /// still win on the next start).
    pub fn set(&mut self, name: &str, value: Secret) -> Result<()> {
        self.apply(vec![(name, Some(value))])
    }

    /// Remove `name` from `secrets.json` (a provisioned credential of that name stays).
    pub fn remove(&mut self, name: &str) -> Result<()> {
        self.apply(vec![(name, None)])
    }

    /// Sets (`Some`) or removes (`None`) several secrets with one write of `secrets.json`. The
    /// file is read again under its lock and only these names change, so what another process
    /// (the setup helper) wrote meanwhile stays. When the lock or the write fails nothing
    /// changes, in memory either.
    pub fn apply(&mut self, changes: Vec<(&str, Option<Secret>)>) -> Result<()> {
        if let Some((name, _)) = changes.iter().find(|(n, _)| !valid_name(n)) {
            bail!("invalid secret name {name:?}");
        }
        let _lock = crate::fsutil::locked(&self.path).map_err(|e| {
            tracing::warn!(file = %self.path.display(), error = %e, "secrets not saved: the file cannot be locked");
            anyhow::anyhow!("cannot lock {}: {e}", self.path.display())
        })?;
        let on_disk = read_stored(&self.path)?;
        let mut next = on_disk.clone();
        for (name, value) in changes {
            match value {
                Some(v) => next.insert(name.to_owned(), v),
                None => next.remove(name),
            };
        }
        if next != on_disk {
            save(&self.path, &next)?;
        }
        self.stored = next;
        Ok(())
    }

    /// Whether `name` comes from a systemd credential (it cannot be changed from here).
    pub fn is_provisioned(&self, name: &str) -> bool {
        self.provisioned.contains_key(name)
    }
}

/// What `secrets.json` holds; a missing file holds nothing.
fn read_stored(path: &Path) -> Result<BTreeMap<String, Secret>> {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let raw: BTreeMap<String, String> = serde_json::from_str(&text)
                .with_context(|| format!("{} is not a JSON object of strings", path.display()))?;
            Ok(raw.into_iter().map(|(k, v)| (k, Secret(v))).collect())
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e).with_context(|| format!("cannot read {}", path.display())),
    }
}

fn save(path: &Path, stored: &BTreeMap<String, Secret>) -> Result<()> {
    let plain: BTreeMap<&str, &str> = stored
        .iter()
        .map(|(k, v)| (k.as_str(), v.expose()))
        .collect();
    let json = serde_json::to_vec_pretty(&plain)?;
    write_private(path, &json)
}

/// Reads a JSON state file. A missing file is the default; a damaged one is renamed to
/// `<name>.damaged` (so the next save does not overwrite it) and the default is used.
pub(crate) fn load_json<T: serde::de::DeserializeOwned + Default>(path: &Path) -> T {
    let Ok(text) = std::fs::read_to_string(path) else {
        return T::default();
    };
    match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            let aside = path.with_extension("json.damaged");
            tracing::warn!(error = %e, file = %path.display(), kept = %aside.display(), "state file is damaged");
            let _ = std::fs::rename(path, aside);
            T::default()
        }
    }
}

/// Atomically replace `path` with `data`, readable by the owner only.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    crate::fsutil::write_atomic(path, data, 0o600)
        .with_context(|| format!("cannot write {}", path.display()))
}

#[cfg(unix)]
fn warn_if_loose(path: &Path, warnings: &mut Vec<String>) {
    use std::os::unix::fs::PermissionsExt as _;
    if let Ok(meta) = std::fs::metadata(path) {
        let mode = meta.permissions().mode() & 0o777;
        if mode & 0o077 != 0 {
            warnings.push(format!(
                "{} is readable by others (mode {mode:o}); run: chmod 600 {}",
                path.display(),
                path.display()
            ));
        }
    }
}

#[cfg(not(unix))]
fn warn_if_loose(_: &Path, _: &mut Vec<String>) {}

fn read_credentials(dir: &Path, warnings: &mut Vec<String>) -> Result<BTreeMap<String, Secret>> {
    let mut out = BTreeMap::new();
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(out),
        Err(e) => return Err(e).with_context(|| format!("cannot read {}", dir.display())),
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let small_file =
            std::fs::metadata(&path).is_ok_and(|m| m.is_file() && m.len() <= MAX_CREDENTIAL_BYTES);
        if !valid_name(&name) || !small_file {
            warnings.push(format!(
                "ignored credential {name:?}: not a small file with a [a-z0-9_] name"
            ));
            continue;
        }
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("cannot read credential {name}"))?;
        // `echo secret > file` leaves a newline that is not part of the value.
        out.insert(name, Secret(text.trim_end_matches(['\n', '\r']).to_owned()));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!(
            "tonearm-secrets-{tag}-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn several_secrets_change_in_one_write_or_not_at_all() {
        let dir = temp_dir("apply");
        let (mut s, _) = Secrets::load(&dir, None).unwrap();
        s.set("old", Secret::new("o")).unwrap();
        s.apply(vec![("a", Some(Secret::new("1"))), ("old", None)])
            .unwrap();
        let (again, _) = Secrets::load(&dir, None).unwrap();
        assert_eq!(again.get("a").map(Secret::expose), Some("1"));
        assert!(again.get("old").is_none());
        assert!(
            s.apply(vec![("b", Some(Secret::new("2"))), ("Bad Name", None)])
                .is_err()
        );
        assert!(s.get("b").is_none());
        std::fs::remove_dir_all(&dir).unwrap();
        std::fs::create_dir_all(dir.join("secrets.json")).unwrap();
        assert!(s.apply(vec![("c", Some(Secret::new("3")))]).is_err());
        assert!(s.get("c").is_none());
        assert_eq!(s.get("a").map(Secret::expose), Some("1"));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_name_another_process_set_survives_the_next_save() {
        let dir = temp_dir("merge");
        let (mut server, _) = Secrets::load(&dir, None).unwrap();
        server.set("lidarr_key", Secret::new("l")).unwrap();
        let (mut helper, _) = Secrets::load(&dir, None).unwrap();
        helper.set("cover_key", Secret::new("c")).unwrap();
        server.set("fanart_key", Secret::new("f")).unwrap();
        let (on_disk, _) = Secrets::load(&dir, None).unwrap();
        for (name, value) in [("lidarr_key", "l"), ("cover_key", "c"), ("fanart_key", "f")] {
            assert_eq!(on_disk.get(name).map(Secret::expose), Some(value), "{name}");
        }
        assert_eq!(
            server.get("cover_key").map(Secret::expose),
            Some("c"),
            "and the server sees it"
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn nothing_is_saved_without_the_lock() {
        let dir = temp_dir("nolock");
        let (mut s, _) = Secrets::load(&dir, None).unwrap();
        std::os::unix::fs::symlink(dir.join("elsewhere"), dir.join("secrets.json.lock")).unwrap();
        assert!(s.set("a", Secret::new("1")).is_err());
        assert!(s.get("a").is_none());
        assert!(!dir.join(FILE_NAME).exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_key_is_printable_and_bounded() {
        assert!(valid_key(""));
        assert!(valid_key(&"k".repeat(MAX_KEY_LEN)));
        assert!(!valid_key(&"k".repeat(MAX_KEY_LEN + 1)));
        assert!(!valid_key("two words"));
        assert!(!valid_key("tab\there"));
    }

    #[test]
    fn a_secret_never_shows_its_value() {
        let s = Secret::new("hunter2-very-secret");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{s:#?}"), "Secret(<redacted>)");
        assert_eq!(s.to_string(), "<redacted>");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"<redacted>\"");
        let m: BTreeMap<&str, Secret> = BTreeMap::from([("k", s.clone())]);
        for text in [format!("{m:?}"), serde_json::to_string(&m).unwrap()] {
            assert!(!text.contains("hunter2"), "{text}");
        }
        let back: Secret = serde_json::from_str("\"hunter2-very-secret\"").unwrap();
        assert_eq!(back.expose(), "hunter2-very-secret");
        assert!(s.matches("hunter2-very-secret"));
        assert!(!s.matches("hunter2-very-secreT"));
        assert!(!s.matches("hunter2"));
    }

    #[test]
    fn the_file_is_created_private_replaced_atomically_and_reloaded() {
        let dir = temp_dir("file");
        let (mut secrets, warnings) = Secrets::load(&dir, None).unwrap();
        assert!(warnings.is_empty());
        assert!(secrets.get("lidarr_key").is_none());
        secrets.set("lidarr_key", Secret::new("abc")).unwrap();
        secrets.set("mpd_password", Secret::new("def")).unwrap();
        let path = dir.join(FILE_NAME);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let (again, warnings) = Secrets::load(&dir, None).unwrap();
        assert!(warnings.is_empty());
        assert_eq!(again.get("lidarr_key").map(Secret::expose), Some("abc"));
        assert_eq!(again.get("mpd_password").map(Secret::expose), Some("def"));
        assert!(
            Secrets::default()
                .set("Bad Name", Secret::new("x"))
                .is_err()
        );
        std::fs::write(&path, "[1]").unwrap();
        assert!(
            Secrets::load(&dir, None).is_err(),
            "a bad file is never replaced silently"
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_world_readable_file_is_reported() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = temp_dir("loose");
        let path = dir.join(FILE_NAME);
        std::fs::write(&path, "{}").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        let (_, warnings) = Secrets::load(&dir, None).unwrap();
        assert_eq!(warnings.len(), 1, "{warnings:?}");
        assert!(warnings[0].contains("chmod 600"));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn systemd_credentials_win_and_are_not_written_back() {
        let dir = temp_dir("creds-state");
        let creds = temp_dir("creds");
        std::fs::write(creds.join("admin_token"), "from-credential\n").unwrap();
        std::fs::write(creds.join("Not-Valid"), "x").unwrap();
        std::fs::create_dir(creds.join("a_dir")).unwrap();
        let (mut secrets, warnings) = Secrets::load(&dir, Some(&creds)).unwrap();
        assert_eq!(warnings.len(), 2, "{warnings:?}");
        assert_eq!(
            secrets.get("admin_token").map(Secret::expose),
            Some("from-credential")
        );
        secrets
            .set("admin_token", Secret::new("from-file"))
            .unwrap();
        assert_eq!(
            secrets.get("admin_token").map(Secret::expose),
            Some("from-credential")
        );
        secrets.set("other", Secret::new("o")).unwrap();
        let text = std::fs::read_to_string(dir.join(FILE_NAME)).unwrap();
        assert!(!text.contains("from-credential"), "{text}");
        assert!(Secrets::load(&dir, Some(&dir.join("absent"))).is_ok());
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(creds);
    }
}
