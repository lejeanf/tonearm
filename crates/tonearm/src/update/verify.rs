use crate::util::hex;
use std::path::Path;

use minisign_verify::{PublicKey, Signature};
use sha2::{Digest, Sha256};
use tonearm_proto::update::Version;

use super::{SUMS, asset_name};

const EMBEDDED_KEY: &str = include_str!("../../../../deploy/minisign.pub");
const NEXT_KEY: &str = include_str!("../../../../deploy/minisign-next.pub");
pub const INSTALLED_KEY: &str = "/etc/tonearm/minisign.pub";
pub const MAX_SIG_BYTES: usize = 4096;

#[derive(Clone)]
pub struct TrustedKey {
    current: Option<PublicKey>,
    next: Option<PublicKey>,
}

impl std::fmt::Debug for TrustedKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("TrustedKey")
    }
}

fn decode_key(text: &str) -> Option<PublicKey> {
    let text = text.trim();
    PublicKey::decode(text)
        .or_else(|_| PublicKey::from_base64(text))
        .ok()
}

impl TrustedKey {
    pub fn parse(text: &str) -> Option<Self> {
        decode_key(text).map(|k| Self {
            current: Some(k),
            next: None,
        })
    }

    pub fn with_next(self, text: &str) -> Self {
        Self {
            next: decode_key(text),
            ..self
        }
    }

    pub fn trusted(installed: &Path) -> Option<Self> {
        let current = decode_key(EMBEDDED_KEY).or_else(|| {
            let text = std::fs::read_to_string(installed).ok()?;
            decode_key(&text)
        });
        let next = decode_key(NEXT_KEY);
        (current.is_some() || next.is_some()).then_some(Self { current, next })
    }

    fn keys_for(&self, version: &str) -> Vec<&PublicKey> {
        let major_zero = Version::parse(version).is_some_and(|v| v.core[0] == 0);
        let current = self.current.as_ref().filter(|_| major_zero);
        self.next.iter().chain(current).collect()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ReleaseFiles {
    pub binary: Vec<u8>,
    pub binary_sig: Vec<u8>,
    pub sums: Vec<u8>,
    pub sums_sig: Vec<u8>,
}

pub fn verify_release(key: &TrustedKey, version: &str, files: &ReleaseFiles) -> Result<(), String> {
    let name = asset_name(version);
    let keys = key.keys_for(version);
    check_signature(&keys, &name, &files.binary, &files.binary_sig)?;
    check_signature(&keys, SUMS, &files.sums, &files.sums_sig)?;
    let expected =
        sum_for(&files.sums, &name).ok_or_else(|| format!("{SUMS} does not list {name}"))?;
    let actual = hex(&Sha256::digest(&files.binary));
    if actual != expected {
        return Err(format!("the SHA-256 of {name} does not match {SUMS}"));
    }
    Ok(())
}

fn check_signature(keys: &[&PublicKey], name: &str, data: &[u8], sig: &[u8]) -> Result<(), String> {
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
    if !keys.iter().any(|k| k.verify(data, &sig, false).is_ok()) {
        return Err(format!(
            "the signature of {name} does not match the Tonearm release key"
        ));
    }
    if sig.trusted_comment() != format!("tonearm {name}") {
        return Err(format!("the signature of {name} was made for another file"));
    }
    Ok(())
}

fn sum_for(sums: &[u8], name: &str) -> Option<String> {
    let text = std::str::from_utf8(sums).ok()?;
    text.lines().find_map(|line| {
        let (hash, file) = line.split_once(char::is_whitespace)?;
        let file = file.trim_start().trim_start_matches('*');
        (file == name && hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()))
            .then(|| hash.to_ascii_lowercase())
    })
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

    pub(crate) fn next_key_text() -> String {
        std::fs::read_to_string(fixtures().join("next.pub")).unwrap()
    }

    pub(crate) fn both_keys() -> TrustedKey {
        test_key().with_next(&next_key_text())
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
        let mut f = files("v0.3.0-rc.1", "0.3.0-rc.1");
        let good = files("v0.2.0", "0.2.0");
        f.sums = good.sums.clone();
        f.sums_sig = good.sums_sig.clone();
        let e = verify_release(&test_key(), "0.2.0", &f).unwrap_err();
        assert!(
            e.contains("another file") || e.contains("release key"),
            "{e}"
        );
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
        if TrustedKey::parse(EMBEDDED_KEY).is_none() {
            assert!(TrustedKey::trusted(&fixtures().join("test.pub")).is_some());
            assert!(
                TrustedKey::trusted(&fixtures().join("absent.pub"))
                    .is_none_or(|k| k.current.is_none())
            );
        }
    }

    #[test]
    fn the_next_key_signs_any_version() {
        for v in ["0.1.14", "1.0.0-rc.1", "1.0.0", "2.0.0"] {
            verify_release(&both_keys(), v, &files(&format!("next-v{v}"), v))
                .unwrap_or_else(|e| panic!("{v}: {e}"));
        }
    }

    #[test]
    fn the_current_key_signs_only_major_zero() {
        let k = both_keys();
        verify_release(&k, "0.2.0", &files("v0.2.0", "0.2.0")).unwrap();
        verify_release(&k, "0.3.0-rc.1", &files("v0.3.0-rc.1", "0.3.0-rc.1")).unwrap();
        for v in ["1.0.0-rc.1", "1.0.0", "1.0.1", "2.0.0"] {
            let e = verify_release(&k, v, &files(&format!("old-v{v}"), v)).unwrap_err();
            assert!(
                e.contains("does not match the Tonearm release key"),
                "{v}: {e}"
            );
        }
    }

    #[test]
    fn without_a_usable_next_key_only_major_zero_installs() {
        for k in [
            test_key(),
            test_key().with_next(""),
            test_key().with_next("untrusted comment: PLACEHOLDER\nPLACEHOLDER-REPLACE"),
            test_key().with_next("RWbroken"),
        ] {
            verify_release(&k, "0.2.0", &files("v0.2.0", "0.2.0")).unwrap();
            for (dir, v) in [
                ("old-v1.0.0", "1.0.0"),
                ("next-v1.0.0", "1.0.0"),
                ("next-v0.1.14", "0.1.14"),
            ] {
                let e = verify_release(&k, v, &files(dir, v)).unwrap_err();
                assert!(e.contains("release key"), "{dir}: {e}");
            }
        }
    }

    #[test]
    fn the_keys_follow_the_major_version() {
        let k = both_keys();
        for (v, n) in [
            ("0.1.13", 2),
            ("0.99.0-rc.1", 2),
            ("1.0.0-rc.1", 1),
            ("1.0.0", 1),
            ("2.0.0", 1),
            ("01.0.0", 1),
            ("0.1", 1),
            ("", 1),
        ] {
            assert_eq!(k.keys_for(v).len(), n, "{v}");
        }
        assert_eq!(test_key().keys_for("0.1.13").len(), 1);
        assert!(test_key().keys_for("1.0.0").is_empty());
    }

    #[test]
    fn both_files_need_a_key_trusted_for_the_version() {
        let e = verify_release(
            &both_keys(),
            "1.0.0",
            &files("next-v1.0.0-old-sums", "1.0.0"),
        )
        .unwrap_err();
        assert!(e.contains(SUMS) && e.contains("release key"), "{e}");
    }

    #[test]
    fn a_signature_naming_another_version_is_refused() {
        let e = verify_release(
            &both_keys(),
            "1.0.0",
            &files("next-v1.0.0-signed-as-0.1.14", "1.0.0"),
        )
        .unwrap_err();
        assert!(e.contains("another file"), "{e}");
    }

    #[test]
    fn the_shipped_next_key_is_a_real_key_apart_from_the_current_one() {
        assert!(decode_key(NEXT_KEY).is_some());
        let line = |t: &str| t.lines().nth(1).unwrap_or_default().trim().to_owned();
        assert_ne!(line(NEXT_KEY), line(EMBEDDED_KEY));
        let k = TrustedKey::trusted(&fixtures().join("absent.pub")).unwrap();
        assert!(k.next.is_some());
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
