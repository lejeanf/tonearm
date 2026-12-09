//! Just enough zip reading for an album the user gave a link to: stored and deflated entries,
//! audio and pictures only, every file written straight into one folder, with hard limits.
//! Zip64 and encrypted archives are refused.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

const MAX_ENTRIES: usize = 600;
const MAX_FILE: u64 = 1 << 30;
const MAX_TOTAL: u64 = 4 << 30;

pub const AUDIO: [&str; 10] = [
    "flac", "mp3", "m4a", "ogg", "opus", "wav", "aif", "aiff", "wv", "ape",
];
const EXTRAS: [&str; 6] = ["jpg", "jpeg", "png", "cue", "log", "m3u"];

pub fn extension(name: &str) -> String {
    name.rsplit_once('.')
        .map_or(String::new(), |(_, e)| e.to_ascii_lowercase())
}

/// A name that is safe as one file or folder: no separators, no control characters, nothing
/// hidden, not longer than file systems take.
pub fn safe_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control())
        .map(|c| if "/\\:*?\"<>|".contains(c) { '_' } else { c })
        .collect();
    let name = cleaned.trim().trim_start_matches('.').trim();
    if name.len() <= 180 {
        return name.to_owned();
    }
    let ext = Some(extension(name)).filter(|e| !e.is_empty() && e.len() <= 8);
    let mut cut = String::new();
    for c in name.chars() {
        if cut.len() + c.len_utf8() > 170 {
            break;
        }
        cut.push(c);
    }
    match ext {
        Some(e) => format!("{cut}.{e}"),
        None => cut,
    }
}

fn u16le(b: &[u8], at: usize) -> u16 {
    u16::from_le_bytes([b[at], b[at + 1]])
}

fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn bad(why: &str) -> String {
    format!("the zip file {why}")
}

struct Item {
    name: String,
    method: u16,
    crc: u32,
    packed: u64,
    size: u64,
    offset: u64,
}

fn listing(f: &mut File) -> Result<Vec<Item>, String> {
    let io = |_: io::Error| bad("cannot be read");
    let len = f.seek(SeekFrom::End(0)).map_err(io)?;
    // The end record is within the last 64 KiB (its comment) plus its own 22 bytes.
    let tail_len = len.min(65_557);
    f.seek(SeekFrom::Start(len - tail_len)).map_err(io)?;
    let mut tail = vec![0; tail_len as usize];
    f.read_exact(&mut tail).map_err(io)?;
    let end = (0..tail.len().saturating_sub(21))
        .rev()
        .find(|&i| tail[i..i + 4] == *b"PK\x05\x06")
        .ok_or_else(|| bad("is damaged or incomplete"))?;
    let count = usize::from(u16le(&tail, end + 10));
    let size = u64::from(u32le(&tail, end + 12));
    let start = u64::from(u32le(&tail, end + 16));
    if count == 0xffff || start == 0xffff_ffff {
        return Err(bad("is too big (zip64)"));
    }
    if count > MAX_ENTRIES || size > 4 << 20 || start.saturating_add(size) > len {
        return Err(bad("has too many entries or is damaged"));
    }
    f.seek(SeekFrom::Start(start)).map_err(io)?;
    let mut dir = vec![0; size as usize];
    f.read_exact(&mut dir).map_err(io)?;
    let mut at = 0;
    let mut out = Vec::new();
    for _ in 0..count {
        if dir.len() < at + 46 || dir[at..at + 4] != *b"PK\x01\x02" {
            return Err(bad("is damaged"));
        }
        let flags = u16le(&dir, at + 8);
        let name_len = usize::from(u16le(&dir, at + 28));
        let next = at
            + 46
            + name_len
            + usize::from(u16le(&dir, at + 30))
            + usize::from(u16le(&dir, at + 32));
        if dir.len() < at + 46 + name_len {
            return Err(bad("is damaged"));
        }
        if flags & 1 != 0 {
            return Err(bad("is password protected"));
        }
        out.push(Item {
            name: String::from_utf8_lossy(&dir[at + 46..at + 46 + name_len]).into_owned(),
            method: u16le(&dir, at + 10),
            crc: u32le(&dir, at + 16),
            packed: u64::from(u32le(&dir, at + 20)),
            size: u64::from(u32le(&dir, at + 24)),
            offset: u64::from(u32le(&dir, at + 42)),
        });
        at = next;
    }
    Ok(out)
}

/// The file name an entry is written as, or `None` for what is not kept. Two discs that name
/// their tracks alike are told apart by their folder.
fn target(path: &str, taken: &[String]) -> Option<String> {
    let mut parts = path.rsplit(['/', '\\']);
    let leaf = parts.next()?;
    if leaf.starts_with('.') || path.starts_with("__MACOSX") {
        return None;
    }
    let name = safe_name(leaf);
    let ext = extension(&name);
    if !AUDIO.contains(&ext.as_str()) && !EXTRAS.contains(&ext.as_str()) {
        return None;
    }
    if !taken.contains(&name) {
        return Some(name);
    }
    let folder = safe_name(parts.next().unwrap_or_default());
    let name = safe_name(&format!("{folder} - {name}"));
    (!folder.is_empty() && !taken.contains(&name)).then_some(name)
}

/// Writes the audio and pictures of `zip` into `into` (which exists). Returns how many audio
/// files were written.
pub fn extract(zip: &Path, into: &Path) -> Result<usize, String> {
    let mut f = File::open(zip).map_err(|_| bad("cannot be opened"))?;
    let mut taken: Vec<String> = Vec::new();
    let mut total = 0u64;
    let mut audio = 0;
    for item in listing(&mut f)? {
        let Some(name) = target(&item.name, &taken) else {
            continue;
        };
        total = total.saturating_add(item.size);
        if item.size > MAX_FILE || total > MAX_TOTAL {
            return Err(bad("unpacks to more than Tonearm accepts"));
        }
        let mut head = [0u8; 30];
        f.seek(SeekFrom::Start(item.offset))
            .and_then(|_| f.read_exact(&mut head))
            .map_err(|_| bad("is damaged"))?;
        if head[..4] != *b"PK\x03\x04" {
            return Err(bad("is damaged"));
        }
        let skip = i64::from(u16le(&head, 26)) + i64::from(u16le(&head, 28));
        f.seek(SeekFrom::Current(skip))
            .map_err(|_| bad("is damaged"))?;
        let packed = (&mut f).take(item.packed);
        let reader: Box<dyn Read + '_> = match item.method {
            0 => Box::new(packed),
            8 => Box::new(flate2::read::DeflateDecoder::new(packed)),
            _ => return Err(bad("uses a compression Tonearm cannot read")),
        };
        let path = into.join(&name);
        let mut out = File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("cannot write into the import folder: {e}"))?;
        let mut reader = reader.take(item.size + 1);
        let mut crc = flate2::Crc::new();
        let mut written = 0u64;
        let mut buf = vec![0; 64 * 1024];
        loop {
            let n = reader.read(&mut buf).map_err(|_| bad("is damaged"))?;
            if n == 0 {
                break;
            }
            crc.update(&buf[..n]);
            written += n as u64;
            out.write_all(&buf[..n])
                .map_err(|e| format!("cannot write into the import folder: {e}"))?;
        }
        if written != item.size || crc.sum() != item.crc {
            return Err(bad("is damaged"));
        }
        audio += usize::from(AUDIO.contains(&extension(&name).as_str()));
        taken.push(name);
    }
    if audio == 0 {
        return Err(bad("holds no audio files"));
    }
    Ok(audio)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A zip of stored entries, written by hand.
    pub fn stored(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut dir = Vec::new();
        for (name, data) in entries {
            let mut crc = flate2::Crc::new();
            crc.update(data);
            let offset = out.len() as u32;
            let sizes = |v: &mut Vec<u8>| {
                v.extend(crc.sum().to_le_bytes());
                v.extend((data.len() as u32).to_le_bytes());
                v.extend((data.len() as u32).to_le_bytes());
                v.extend((name.len() as u16).to_le_bytes());
            };
            out.extend(b"PK\x03\x04\x14\0\0\0\0\0\0\0\0\0");
            sizes(&mut out);
            out.extend([0, 0]);
            out.extend(name.as_bytes());
            out.extend(*data);
            dir.extend(b"PK\x01\x02\x14\0\x14\0\0\0\0\0\0\0\0\0");
            sizes(&mut dir);
            dir.extend([0; 12]);
            dir.extend(offset.to_le_bytes());
            dir.extend(name.as_bytes());
        }
        let start = out.len() as u32;
        let size = dir.len() as u32;
        out.extend(dir);
        out.extend(b"PK\x05\x06\0\0\0\0");
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend((entries.len() as u16).to_le_bytes());
        out.extend(size.to_le_bytes());
        out.extend(start.to_le_bytes());
        out.extend([0, 0]);
        out
    }

    #[test]
    fn audio_and_pictures_land_flat_and_nothing_escapes() {
        let dir = std::env::temp_dir().join(format!("ta-unzip-{}", std::process::id()));
        let into = dir.join("out");
        std::fs::create_dir_all(&into).unwrap();
        let zip = dir.join("a.zip");
        std::fs::write(
            &zip,
            stored(&[
                ("CD1/01.flac", b"one"),
                ("CD2/01.flac", b"two"),
                ("../../evil.flac", b"flat"),
                ("cover.jpg", b"pic"),
                ("run.sh", b"no"),
                ("__MACOSX/01.flac", b"no"),
            ]),
        )
        .unwrap();
        assert_eq!(extract(&zip, &into), Ok(3));
        let mut names: Vec<_> = std::fs::read_dir(&into)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        assert_eq!(
            names,
            ["01.flac", "CD2 - 01.flac", "cover.jpg", "evil.flac"]
        );
        assert!(!dir.join("evil.flac").exists());
        std::fs::write(&zip, b"PK\x03\x04 not really").unwrap();
        assert!(extract(&zip, &into).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn names_are_made_safe() {
        assert_eq!(safe_name("../a:b?.flac"), "_a_b_.flac");
        assert_eq!(safe_name(".."), "");
        assert!(safe_name(&format!("{}.flac", "x".repeat(400))).len() <= 180);
    }
}
