//! Release verification: the minisign signatures of the binary and of `SHA256SUMS`, made by
//! `scripts/sign-release.sh` with the trusted comment `tonearm <file name>`, and the binary's
//! SHA-256 in `SHA256SUMS`. Both the server (before handing a release over) and the root
//! helper (before installing it) run this; the helper's run is the one that counts.
//!
//! The trusted key is the one compiled in from `deploy/minisign.pub`. While that file is the
//! placeholder (no release key generated yet), the key installed by the installer at
//! [`INSTALLED_KEY`] is used instead; a real compiled-in key always wins over the file.

use std::path::Path;

use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};

use super::{SUMS, asset_name};

/// The public key compiled into this binary (may be the placeholder).
const EMBEDDED_KEY: &str = include_str!("../../../../deploy/minisign.pub");
/// Where the installer puts `deploy/minisign.pub` (root-owned).
pub const INSTALLED_KEY: &str = "/etc/tonearm/minisign.pub";
/// Largest signature file accepted.
pub const MAX_SIG_BYTES: usize = 4096;

/// A key that signatures are checked against.
#[derive(Clone)]
pub struct TrustedKey(PublicKey);

impl std::fmt::Debug for TrustedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrustedKey")
    }
}

impl TrustedKey {
    /// A minisign public key file (`untrusted comment:` line, then the key) or the bare
    /// base64 key.
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        PublicKey::decode(text)
            .or_else(|_| PublicKey::from_base64(text))
            .ok()
            .map(Self)
    }

    /// The key releases are checked against: the compiled-in one, else the installed file
    /// at `installed` (when it holds a key). `None`: no real key on this machine.
    pub fn trusted(installed: &Path) -> Option<Self> {
        Self::parse(EMBEDDED_KEY).or_else(|| {
            let text = std::fs::read_to_string(installed).ok()?;
            Self::parse(&text)
        })
    }
}

/// The four files of a release, as downloaded.
#[derive(Debug, Clone, Default)]
pub struct ReleaseFiles {
    pub binary: Vec<u8>,
    pub binary_sig: Vec<u8>,
    pub sums: Vec<u8>,
    pub sums_sig: Vec<u8>,
}

/// Checks `files` as release `version` against `key`. The error is meant for the user.
pub fn verify_release(key: &TrustedKey, version: &str, files: &ReleaseFiles) -> Result<(), String> {
    let name = asset_name(version);
    check_signature(key, &name, &files.binary, &files.binary_sig)?;
    check_signature(key, SUMS, &files.sums, &files.sums_sig)?;
    let expected =
        sum_for(&files.sums, &name).ok_or_else(|| format!("{SUMS} does not list {name}"))?;
    let actual = hex(&Sha256::digest(&files.binary));
    if actual != expected {
        return Err(format!("the SHA-256 of {name} does not match {SUMS}"));
    }
    Ok(())
}

/// One file's signature: made by `key`, and its trusted comment names this file (so a
/// signature cannot be moved to another file, or another version's file).
fn check_signature(key: &TrustedKey, name: &str, data: &[u8], sig: &[u8]) -> Result<(), String> {
    if sig.is_empty() {
        return Err(format!("the signature of {name} is missing"));
    }
    if sig.len() > MAX_SIG_BYTES {
        return Err(format!("the signature of {name} is not valid"));
    }
    let text =
        std::str::from_utf8(sig).map_err(|_| format!("the signature of {name} is not valid"))?;
    let sig =
        Signature::decode(text).map_err(|_| format!("the signature of {name} is not valid"))?;
    // Legacy (non-prehashed) signatures are refused: minisign has not made them by default
    // for years, and the release script never does.
    key.0
        .verify(data, &sig, false)
        .map_err(|_| format!("the signature of {name} does not match the Tonearm release key"))?;
    if sig.trusted_comment() != format!("tonearm {name}") {
        return Err(format!("the signature of {name} was made for another file"));
    }
    Ok(())
}

/// The hex SHA-256 that `sums` (`sha256sum` output) lists for `name`.
fn sum_for(sums: &[u8], name: &str) -> Option<String> {
    let text = std::str::from_utf8(sums).ok()?;
    text.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;

    pub(crate) fn fixtures() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/update")
    }

    pub(crate) fn test_key() -> TrustedKey {
        TrustedKey::parse(&std::fs::read_to_string(fixtures().join("test.pub")).unwrap()).unwrap()
    }

    pub(crate) fn files(dir: &str, version: &str) -> ReleaseFiles {
        let d = fixtures().join(dir);
        let name = asset_name(version);
        let read = |f: &str| std::fs::read(d.join(f)).unwrap();
        ReleaseFiles {
            binary: read(&name),
            binary_sig: read(&format!("{name}.minisig")),
            sums: read(SUMS),
            sums_sig: read(&format!("{SUMS}.minisig")),
        }
    }

    #[test]
    fn a_good_release_passes() {
        verify_release(&test_key(), "0.2.0", &files("v0.2.0", "0.2.0")).unwrap();
        verify_release(
            &test_key(),
            "0.3.0-rc.1",
            &files("v0.3.0-rc.1", "0.3.0-rc.1"),
        )
        .unwrap();
    }

    #[test]
    fn a_changed_binary_is_refused() {
        let mut f = files("v0.2.0", "0.2.0");
        f.binary.push(b'\n');
        let e = verify_release(&test_key(), "0.2.0", &f).unwrap_err();
        assert!(e.contains("does not match the Tonearm release key"), "{e}");
    }

    #[test]
    fn a_missing_or_garbled_signature_is_refused() {
        let mut f = files("v0.2.0", "0.2.0");
        f.binary_sig.clear();
        assert!(
            verify_release(&test_key(), "0.2.0", &f)
                .unwrap_err()
                .contains("missing")
        );
        let mut f = files("v0.2.0", "0.2.0");
        f.sums_sig = b"untrusted comment: x\nnot base64\n".to_vec();
        assert!(
            verify_release(&test_key(), "0.2.0", &f)
                .unwrap_err()
                .contains("not valid")
        );
    }

    #[test]
    fn another_key_is_refused() {
        let e = verify_release(&test_key(), "0.2.0", &files("other-key", "0.2.0")).unwrap_err();
        assert!(e.contains("release key"), "{e}");
    }

    #[test]
    fn a_signature_for_another_version_is_refused() {
        // The 0.3.0-rc.1 files, presented as 0.2.0: the binary's signature names another file.
        let mut f = files("v0.3.0-rc.1", "0.3.0-rc.1");
        let good = files("v0.2.0", "0.2.0");
        f.sums = good.sums.clone();
        f.sums_sig = good.sums_sig.clone();
        let e = verify_release(&test_key(), "0.2.0", &f).unwrap_err();
        assert!(
            e.contains("another file") || e.contains("release key"),
            "{e}"
        );
        // Right signatures, wrong checksum list: SHA256SUMS of another release.
        let mut f = files("v0.2.0", "0.2.0");
        let other = files("v0.3.0-rc.1", "0.3.0-rc.1");
        f.sums = other.sums;
        f.sums_sig = other.sums_sig;
        let e = verify_release(&test_key(), "0.2.0", &f).unwrap_err();
        assert!(e.contains("does not list"), "{e}");
    }

    #[test]
    fn the_placeholder_key_is_no_key() {
        assert!(TrustedKey::parse("untrusted comment: PLACEHOLDER\nPLACEHOLDER-REPLACE").is_none());
        assert!(TrustedKey::parse("").is_none());
        // With the placeholder compiled in, the installed file decides.
        if TrustedKey::parse(EMBEDDED_KEY).is_none() {
            assert!(TrustedKey::trusted(&fixtures().join("test.pub")).is_some());
            assert!(TrustedKey::trusted(&fixtures().join("absent.pub")).is_none());
        }
    }

    #[test]
    fn sums_lines_are_matched_by_exact_name() {
        let h = "a".repeat(64);
        let sums = format!("{h}  tonearm-v0.2.0-x\n{}  *other\n", "b".repeat(64));
        assert_eq!(sum_for(sums.as_bytes(), "tonearm-v0.2.0-x"), Some(h));
        assert_eq!(sum_for(sums.as_bytes(), "other"), Some("b".repeat(64)));
        assert_eq!(sum_for(sums.as_bytes(), "tonearm-v0.2.0"), None);
        assert_eq!(sum_for(b"zz  name\n", "name"), None);
    }
}
