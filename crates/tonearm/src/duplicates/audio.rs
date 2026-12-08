//! Whether two copies hold exactly the same audio, tags aside. Files are only read.
//!
//! - FLAC: the MD5 of the decoded audio that the encoder writes into STREAMINFO; when it is
//!   missing (all zeros), a hash of the audio frames after the metadata blocks.
//! - MP3: a hash of the file without its ID3v2 tag at the start and its APEv2 and ID3v1 tags
//!   at the end.
//! - Anything else: a hash of the whole file, so only byte-identical copies match.
//!
//! The key starts with the extension: a FLAC and an MP3 of the same master never match.

use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const CACHE_FILE: &str = "duplicates-audio.json";
/// Keys remembered at most.
pub const MAX_CACHED: usize = 50_000;

/// The file as it was when its key was computed: modification time (ms) and size.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Stamp(pub u64, pub u64);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let m = std::fs::metadata(path).ok()?;
    let ms = m
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    Some(Stamp(ms, m.len()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn hash_range(f: &mut File, start: u64, end: u64) -> std::io::Result<String> {
    f.seek(SeekFrom::Start(start))?;
    let mut h = Sha256::new();
    let mut left = end.saturating_sub(start);
    let mut buf = vec![0u8; 1 << 16];
    while left > 0 {
        let want = usize::try_from(left.min(buf.len() as u64)).unwrap_or(buf.len());
        let n = f.read(&mut buf[..want])?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
        left -= n as u64;
    }
    Ok(hex(&h.finalize()))
}

/// The STREAMINFO MD5, or where the audio frames start when it is zero; `None` when the file
/// is not FLAC.
fn flac(f: &mut File) -> std::io::Result<Option<Result<String, u64>>> {
    let mut magic = [0u8; 4];
    f.read_exact(&mut magic)?;
    if &magic != b"fLaC" {
        return Ok(None);
    }
    let mut pos = 4u64;
    let mut md5 = None;
    loop {
        let mut head = [0u8; 4];
        f.seek(SeekFrom::Start(pos))?;
        f.read_exact(&mut head)?;
        let last = head[0] & 0x80 != 0;
        let kind = head[0] & 0x7f;
        let len = u64::from(head[1]) << 16 | u64::from(head[2]) << 8 | u64::from(head[3]);
        if kind == 0 && len >= 34 {
            let mut info = [0u8; 34];
            f.read_exact(&mut info)?;
            let sum = &info[18..34];
            if sum.iter().any(|&b| b != 0) {
                md5 = Some(hex(sum));
            }
        }
        pos += 4 + len;
        if last {
            break;
        }
    }
    Ok(Some(md5.ok_or(pos)))
}

/// Where the audio of an MP3 starts and ends, its tags left out.
fn mp3_bounds(f: &mut File, size: u64) -> std::io::Result<(u64, u64)> {
    let mut start = 0u64;
    let mut head = [0u8; 10];
    f.seek(SeekFrom::Start(0))?;
    if size >= 10 && f.read_exact(&mut head).is_ok() && &head[..3] == b"ID3" {
        let n = head[6..10]
            .iter()
            .fold(0u64, |a, &b| (a << 7) | u64::from(b & 0x7f));
        let footer = if head[5] & 0x10 != 0 { 10 } else { 0 };
        start = (10 + n + footer).min(size);
    }
    let mut end = size;
    if end >= start + 128 {
        let mut tag = [0u8; 3];
        f.seek(SeekFrom::Start(end - 128))?;
        f.read_exact(&mut tag)?;
        if &tag == b"TAG" {
            end -= 128;
        }
    }
    if end >= start + 32 {
        let mut ape = [0u8; 32];
        f.seek(SeekFrom::Start(end - 32))?;
        f.read_exact(&mut ape)?;
        if &ape[..8] == b"APETAGEX" {
            let n = u64::from(u32::from_le_bytes([ape[12], ape[13], ape[14], ape[15]]));
            let header = if ape[23] & 0x80 != 0 { 32 } else { 0 };
            end = end.saturating_sub(n + header).max(start);
        }
    }
    Ok((start, end))
}

/// What the audio of the file at `path` is, tags aside (see the module documentation).
pub fn key(path: &Path) -> std::io::Result<String> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let mut f = File::open(path)?;
    let size = f.metadata()?.len();
    let sum = match ext.as_str() {
        "flac" => match flac(&mut f)? {
            Some(Ok(md5)) => format!("md5:{md5}"),
            Some(Err(frames)) => hash_range(&mut f, frames, size)?,
            None => hash_range(&mut f, 0, size)?,
        },
        "mp3" => {
            let (start, end) = mp3_bounds(&mut f, size)?;
            hash_range(&mut f, start, end)?
        }
        _ => hash_range(&mut f, 0, size)?,
    };
    Ok(format!("{ext}:{sum}"))
}

/// Keys already computed, by path, kept while the file is unchanged.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Cache(HashMap<String, (Stamp, String)>);

impl Cache {
    pub fn load(dir: Option<&Path>) -> Self {
        dir.and_then(|d| std::fs::read(d.join(CACHE_FILE)).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, dir: &Path) -> std::io::Result<()> {
        let json = serde_json::to_vec(self).map_err(std::io::Error::other)?;
        crate::library::write_atomic(&dir.join(CACHE_FILE), &json)
    }

    pub fn get(&self, path: &str, at: Stamp) -> Option<&str> {
        self.0
            .get(path)
            .filter(|(s, _)| *s == at)
            .map(|(_, k)| k.as_str())
    }

    pub fn put(&mut self, path: String, at: Stamp, key: String) {
        if self.0.len() >= MAX_CACHED && !self.0.contains_key(&path) {
            return;
        }
        self.0.insert(path, (at, key));
    }

    /// Forgets the paths `keep` says no to.
    pub fn retain(&mut self, keep: impl Fn(&str) -> bool) {
        self.0.retain(|p, _| keep(p));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir(name: &str) -> std::path::PathBuf {
        let d =
            std::env::temp_dir().join(format!("tonearm-dupaudio-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    /// A FLAC with STREAMINFO (MD5 `sum`), a comment block `comment`, and audio frames.
    fn flac_file(sum: u8, comment: &[u8], frames: &[u8]) -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x00, 0, 0, 34]);
        let mut info = [0u8; 34];
        info[18..34].fill(sum);
        v.extend(info);
        let n = u8::try_from(comment.len()).unwrap();
        v.extend([0x84, 0, 0, n]);
        v.extend(comment);
        v.extend(frames);
        v
    }

    fn mp3_file(id3: &[u8], audio: &[u8], v1: bool) -> Vec<u8> {
        let mut v = b"ID3\x04\x00\x00".to_vec();
        let n = u8::try_from(id3.len()).unwrap();
        v.extend([0, 0, 0, n]);
        v.extend(id3);
        v.extend(audio);
        if v1 {
            let mut t = b"TAG".to_vec();
            t.resize(128, b'x');
            v.extend(t);
        }
        v
    }

    #[test]
    fn copies_that_differ_only_in_tags_share_a_key_and_other_audio_does_not() {
        let d = dir("tags");
        let w = |name: &str, bytes: Vec<u8>| {
            let p = d.join(name);
            std::fs::write(&p, bytes).unwrap();
            key(&p).unwrap()
        };
        let a = w("a.flac", flac_file(7, b"TITLE=One", b"frames"));
        let b = w("b.flac", flac_file(7, b"TITLE=One (Remastered)", b"frames"));
        let c = w("c.flac", flac_file(8, b"TITLE=One", b"frames"));
        assert_eq!(a, b);
        assert_ne!(a, c);
        // Without the MD5, the frames are compared.
        let z1 = w("z1.flac", flac_file(0, b"A", b"same frames"));
        let z2 = w("z2.flac", flac_file(0, b"Longer tag", b"same frames"));
        let z3 = w("z3.flac", flac_file(0, b"A", b"other frames"));
        assert_eq!(z1, z2);
        assert_ne!(z1, z3);
        let m1 = w("m1.mp3", mp3_file(b"tag one", b"mpeg audio", true));
        let m2 = w(
            "m2.mp3",
            mp3_file(b"a much longer tag", b"mpeg audio", false),
        );
        let m3 = w("m3.mp3", mp3_file(b"tag one", b"other audio", true));
        assert_eq!(m1, m2);
        assert_ne!(m1, m3);
        // Other formats match only byte for byte.
        let o1 = w("o1.ogg", b"OggS same".to_vec());
        let o2 = w("o2.ogg", b"OggS same".to_vec());
        let o3 = w("o3.m4a", b"OggS same".to_vec());
        assert_eq!(o1, o2);
        assert_ne!(o1, o3, "another extension never matches");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_cached_key_is_used_only_while_the_file_is_unchanged() {
        let mut c = Cache::default();
        c.put("a".into(), Stamp(1, 2), "k".into());
        assert_eq!(c.get("a", Stamp(1, 2)), Some("k"));
        assert_eq!(c.get("a", Stamp(1, 3)), None);
        c.retain(|p| p != "a");
        assert_eq!(c.get("a", Stamp(1, 2)), None);
    }
}
