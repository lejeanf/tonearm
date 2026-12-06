//! Secrets: `secrets.json` in the state directory, plus systemd credentials.
//!
//! - `secrets.json` is a flat JSON object `{"name": "value"}`, created with mode 0600 and
//!   replaced atomically (write a private temp file, then rename).
//! - Credentials provisioned by systemd (`LoadCredential=name:/path`) are files in
//!   `$CREDENTIALS_DIRECTORY`; they win over the file and are never written back to it.
//! - A [`Secret`] never reveals its value through `Debug`, `Display` or `Serialize`; the only
//!   way out is [`Secret::expose`], which the few places that really need the text call.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, Serializer};

pub const FILE_NAME: &str = "secrets.json";
const REDACTED: &str = "<redacted>";
/// A credential file larger than this is not a secret of ours.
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

/// A name usable for a secret and a credential file: `[a-z0-9_]`, 1 to 64 characters.
pub fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
}

/// All secrets: those stored in `secrets.json` and those provisioned by systemd.
#[derive(Debug, Default)]
pub struct Secrets {
    path: PathBuf,
    stored: BTreeMap<String, Secret>,
    provisioned: BTreeMap<String, Secret>,
}

impl Secrets {
    /// Load `<state_dir>/secrets.json` (absent = empty) and the credentials directory, if any.
    /// Returns warnings for the log (loose file mode, ignored credential files).
    pub fn load(state_dir: &Path, credentials_dir: Option<&Path>) -> Result<(Self, Vec<String>)> {
        let path = state_dir.join(FILE_NAME);
        let mut warnings = Vec::new();
        let stored = match std::fs::read_to_string(&path) {
            Ok(text) => {
                warn_if_loose(&path, &mut warnings);
                let raw: BTreeMap<String, String> =
                    serde_json::from_str(&text).with_context(|| {
                        format!("{} is not a JSON object of strings", path.display())
                    })?;
                raw.into_iter().map(|(k, v)| (k, Secret(v))).collect()
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => BTreeMap::new(),
            Err(e) => return Err(e).with_context(|| format!("cannot read {}", path.display())),
        };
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
        if !valid_name(name) {
            bail!("invalid secret name {name:?}");
        }
        self.stored.insert(name.to_owned(), value);
        self.save()
    }

    /// Remove `name` from `secrets.json` (a provisioned credential of that name stays).
    pub fn remove(&mut self, name: &str) -> Result<()> {
        if self.stored.remove(name).is_some() {
            self.save()?;
        }
        Ok(())
    }

    /// Whether `name` comes from a systemd credential (it cannot be changed from here).
    pub fn is_provisioned(&self, name: &str) -> bool {
        self.provisioned.contains_key(name)
    }

    fn save(&self) -> Result<()> {
        let plain: BTreeMap<&str, &str> = self
            .stored
            .iter()
            .map(|(k, v)| (k.as_str(), v.expose()))
            .collect();
        let json = serde_json::to_vec_pretty(&plain)?;
        write_private(&self.path, &json)
    }
}

/// Atomically replace `path` with `data`, readable by the owner only.
pub(crate) fn write_private(path: &Path, data: &[u8]) -> Result<()> {
    use std::io::Write as _;
    let tmp = path.with_extension("json.tmp");
    // A stale temp file from a crash would keep its old mode: start clean.
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options
        .open(&tmp)
        .with_context(|| format!("cannot create {}", tmp.display()))?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path).with_context(|| format!("cannot replace {}", path.display()))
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
    fn a_secret_never_shows_its_value() {
        let s = Secret::new("hunter2-very-secret");
        assert_eq!(format!("{s:?}"), "Secret(<redacted>)");
        assert_eq!(format!("{s:#?}"), "Secret(<redacted>)");
        assert_eq!(s.to_string(), "<redacted>");
        assert_eq!(serde_json::to_string(&s).unwrap(), "\"<redacted>\"");
        // Nested in a struct and a map too.
        let m: BTreeMap<&str, Secret> = BTreeMap::from([("k", s.clone())]);
        for text in [format!("{m:?}"), serde_json::to_string(&m).unwrap()] {
            assert!(!text.contains("hunter2"), "{text}");
        }
        // It still reads back from a file, and compares in constant time.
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
        assert!(!dir.join("secrets.json.tmp").exists());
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
        // A missing credentials directory is fine.
        assert!(Secrets::load(&dir, Some(&dir.join("absent"))).is_ok());
        let _ = std::fs::remove_dir_all(dir);
        let _ = std::fs::remove_dir_all(creds);
    }
}
