use std::fs::File;
use std::hash::{Hash as _, Hasher as _};
use std::io::{Read as _, Result, Seek as _, SeekFrom, Write as _};
use std::ops::Range;

use lofty::file::FileType;

use super::id3;

const CHUNK: usize = 64 * 1024;

pub fn read_at(f: &mut File, at: u64, buf: &mut [u8]) -> Result<usize> {
    f.seek(SeekFrom::Start(at))?;
    let mut got = 0;
    while got < buf.len() {
        match f.read(&mut buf[got..])? {
            0 => break,
            n => got += n,
        }
    }
    Ok(got)
}

fn exactly<const N: usize>(f: &mut File, at: u64) -> Result<Option<[u8; N]>> {
    let mut buf = [0; N];
    Ok((read_at(f, at, &mut buf)? == N).then_some(buf))
}

pub fn zeros_at(f: &mut File, mut at: u64) -> Result<u64> {
    let start = at;
    let mut buf = vec![0; CHUNK];
    loop {
        let got = read_at(f, at, &mut buf)?;
        let zeros = buf[..got].iter().take_while(|&&b| b == 0).count();
        at += zeros as u64;
        if zeros < got || got == 0 {
            return Ok(at - start);
        }
    }
}

pub fn equal(a: &mut File, at: Range<u64>, b: &mut File, bt: Range<u64>) -> Result<bool> {
    if at.end - at.start != bt.end - bt.start {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut done = 0;
    let all = at.end - at.start;
    while done < all {
        let want = usize::try_from(all - done).map_or(CHUNK, |n| n.min(CHUNK));
        let got = read_at(a, at.start + done, &mut x[..want])?;
        if got != want
            || read_at(b, bt.start + done, &mut y[..want])? != want
            || x[..want] != y[..want]
        {
            return Ok(false);
        }
        done += want as u64;
    }
    Ok(true)
}

fn hashed(f: &mut File, range: Range<u64>) -> Result<u64> {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let mut buf = vec![0; CHUNK];
    let mut at = range.start;
    while at < range.end {
        let want = usize::try_from(range.end - at).map_or(CHUNK, |n| n.min(CHUNK));
        if read_at(f, at, &mut buf[..want])? != want {
            return Err(std::io::ErrorKind::UnexpectedEof.into());
        }
        buf[..want].hash(&mut h);
        at += want as u64;
    }
    Ok(h.finish())
}

fn lyrics3_before(f: &mut File, end: u64) -> Result<Option<Range<u64>>> {
    let Some(foot_at) = end.checked_sub(15) else {
        return Ok(None);
    };
    let Some(foot) = exactly::<15>(f, foot_at)? else {
        return Ok(None);
    };
    let size = std::str::from_utf8(&foot[..6])
        .ok()
        .and_then(|s| s.parse::<u64>().ok());
    let Some(start) = size.and_then(|s| foot_at.checked_sub(s)) else {
        return Ok(None);
    };
    let whole = &foot[6..] == b"LYRICS200"
        && exactly::<11>(f, start)?.is_some_and(|h| &h == b"LYRICSBEGIN");
    Ok(whole.then_some(start..end))
}

fn id3v1_at(f: &mut File) -> Result<Option<u64>> {
    let Some(at) = f.metadata()?.len().checked_sub(128) else {
        return Ok(None);
    };
    Ok(exactly::<3>(f, at)?
        .is_some_and(|t| &t == b"TAG")
        .then_some(at))
}

fn lyrics3(f: &mut File) -> Result<Option<Range<u64>>> {
    let end = match id3v1_at(f)? {
        Some(at) => at,
        None => f.metadata()?.len(),
    };
    lyrics3_before(f, end)
}

pub fn same_lyrics3(a: &mut File, b: &mut File) -> Result<bool> {
    match (lyrics3(a)?, lyrics3(b)?) {
        (None, None) => Ok(true),
        (Some(x), Some(y)) => equal(a, x, b, y),
        _ => Ok(false),
    }
}

pub fn cut_lyrics3(f: &mut File) -> Result<Option<Vec<u8>>> {
    let Some(block) = lyrics3(f)? else {
        return Ok(None);
    };
    let len = f.metadata()?.len();
    let mut bytes = vec![0; (len - block.start) as usize];
    if read_at(f, block.start, &mut bytes)? != bytes.len() {
        return Err(std::io::ErrorKind::UnexpectedEof.into());
    }
    let rest = bytes.split_off((block.end - block.start) as usize);
    f.seek(SeekFrom::Start(block.start))?;
    f.write_all(&rest)?;
    f.set_len(block.start + rest.len() as u64)?;
    Ok(Some(bytes))
}

pub fn paste_lyrics3(f: &mut File, block: &[u8]) -> Result<()> {
    let mut rest = Vec::new();
    let at = match id3v1_at(f)? {
        Some(at) => {
            rest.resize(128, 0);
            read_at(f, at, &mut rest)?;
            at
        }
        None => f.metadata()?.len(),
    };
    f.seek(SeekFrom::Start(at))?;
    f.write_all(block)?;
    f.write_all(&rest)
}

pub fn same_start(a: &mut File, b: &mut File, len: u64) -> Result<bool> {
    equal(a, 0..len, b, 0..len)
}

pub fn flac_after(f: &mut File, tag: u64) -> Result<Option<u64>> {
    let at = match tag {
        0 => 0,
        tag => tag + zeros_at(f, tag)?,
    };
    Ok(exactly::<4>(f, at)?
        .is_some_and(|m| &m == b"fLaC")
        .then_some(at))
}

fn tagless(f: &mut File) -> Result<Range<u64>> {
    Ok(around(f)?.0)
}

pub fn ape_behind(f: &mut File) -> Result<Option<Range<u64>>> {
    Ok(around(f)?.1)
}

fn around(f: &mut File) -> Result<(Range<u64>, Option<Range<u64>>)> {
    let start = id3::head(f)?.map_or(0, |h| h.bytes.len() as u64);
    let mut end = f.metadata()?.len();
    let mut ape = None;
    loop {
        if end >= start + 128 && exactly::<3>(f, end - 128)?.is_some_and(|t| &t == b"TAG") {
            end -= 128;
            continue;
        }
        if let Some(block) = lyrics3_before(f, end)?
            && block.start >= start
        {
            end = block.start;
            continue;
        }
        if end >= start + 32
            && let Some(footer) = exactly::<32>(f, end - 32)?
            && footer.starts_with(b"APETAGEX")
        {
            let le = |at: usize| {
                u32::from_le_bytes([footer[at], footer[at + 1], footer[at + 2], footer[at + 3]])
            };
            let header = if le(20) & 0x8000_0000 != 0 { 32 } else { 0 };
            let len = u64::from(le(12)) + header;
            if (32..=end - start).contains(&len) {
                ape = Some(end - len..end);
                end -= len;
                continue;
            }
        }
        break;
    }
    let start = (start + zeros_at(f, start)?).min(end);
    Ok((start..end, ape))
}

struct Flac {
    kept: Vec<(u8, u64)>,
    pictures: Vec<u64>,
    audio: Range<u64>,
}

impl Flac {
    fn holds(&self, earlier: &Flac) -> bool {
        let mut left = self.pictures.clone();
        self.kept == earlier.kept
            && earlier.pictures.iter().all(|p| {
                left.iter()
                    .position(|l| l == p)
                    .map(|at| left.swap_remove(at))
                    .is_some()
            })
    }
}

fn flac(f: &mut File) -> Result<Option<Flac>> {
    let tag = id3::head(f)?.map_or(0, |h| h.bytes.len() as u64);
    let Some(mut at) = flac_after(f, tag)? else {
        return Ok(None);
    };
    at += 4;
    let (mut kept, mut pictures) = (Vec::new(), Vec::new());
    loop {
        let Some(h) = exactly::<4>(f, at)? else {
            return Ok(None);
        };
        let kind = h[0] & 0x7F;
        let len = u64::from(u32::from_be_bytes([0, h[1], h[2], h[3]]));
        match kind {
            1 | 4 => {}
            6 => pictures.push(hashed(f, at + 4..at + 4 + len)?),
            _ => kept.push((kind, hashed(f, at + 4..at + 4 + len)?)),
        }
        at += 4 + len;
        if h[0] & 0x80 != 0 {
            break;
        }
    }
    kept.sort_unstable();
    Ok(Some(Flac {
        kept,
        pictures,
        audio: at..f.metadata()?.len(),
    }))
}

const COVER: u8 = 6;

fn heads(f: &mut File, tag: u64) -> Result<Option<Vec<(u64, u8)>>> {
    let mut at = tag + 4;
    let mut out = Vec::new();
    loop {
        let Some(h) = exactly::<4>(f, at)? else {
            return Ok(None);
        };
        out.push((at, h[0]));
        if h[0] & 0x80 != 0 {
            return Ok(Some(out));
        }
        at += 4 + u64::from(u32::from_be_bytes([0, h[1], h[2], h[3]]));
    }
}

fn renamed(f: &mut File, all: Vec<(u64, u8)>, from: u8, to: u8) -> Result<()> {
    for (at, head) in all {
        if head & 0x7F == from {
            f.seek(SeekFrom::Start(at))?;
            f.write_all(&[head & 0x80 | to])?;
        }
    }
    Ok(())
}

pub fn hide_covers(f: &mut File, lead: u64) -> Result<Option<u8>> {
    let Some(all) = heads(f, lead)? else {
        return Ok(None);
    };
    let used = |kind: u8| all.iter().any(|h| h.1 & 0x7F == kind);
    let free = (COVER + 1..0x7F).rev().find(|kind| !used(*kind));
    if let Some(hidden) = free.filter(|_| used(COVER)) {
        renamed(f, all, COVER, hidden)?;
        return Ok(Some(hidden));
    }
    Ok(None)
}

pub fn show_covers(f: &mut File, lead: u64, hidden: u8) -> Result<()> {
    match heads(f, lead)? {
        Some(all) => renamed(f, all, hidden, COVER),
        None => Err(std::io::ErrorKind::InvalidData.into()),
    }
}

pub fn changed_block(a: &mut File, b: &mut File) -> Result<Option<&'static str>> {
    let (Some(was), Some(now)) = (flac(a)?, flac(b)?) else {
        return Ok(None);
    };
    Ok(if was.kept != now.kept {
        Some("a part of it that is neither a tag nor sound")
    } else if !now.holds(&was) {
        Some("its cover")
    } else {
        None
    })
}

type Atom = ([u8; 4], Range<u64>);

fn atoms(f: &mut File, within: Range<u64>) -> Result<Option<Vec<Atom>>> {
    let (mut at, end) = (within.start, within.end);
    let mut out = Vec::new();
    while at < end {
        let Some(h) = exactly::<8>(f, at)? else {
            return Ok(None);
        };
        let (mut head, mut len) = (8, u64::from(u32::from_be_bytes([h[0], h[1], h[2], h[3]])));
        if len == 1 {
            let Some(wide) = exactly::<8>(f, at + 8)? else {
                return Ok(None);
            };
            (head, len) = (16, u64::from_be_bytes(wide));
        } else if len == 0 {
            len = end - at;
        }
        if len < head || at + len > end {
            return Ok(None);
        }
        out.push(([h[4], h[5], h[6], h[7]], at + head..at + len));
        at += len;
    }
    Ok(Some(out))
}

fn mp4(f: &mut File) -> Result<Option<Vec<Range<u64>>>> {
    let end = f.metadata()?.len();
    let sound: Option<Vec<Range<u64>>> = atoms(f, 0..end)?.map(|all| {
        all.into_iter()
            .filter(|a| &a.0 == b"mdat")
            .map(|a| a.1)
            .collect()
    });
    Ok(sound.filter(|s| !s.is_empty()))
}

fn mp4_items(f: &mut File) -> Result<Option<Vec<Vec<u8>>>> {
    let end = f.metadata()?.len();
    let mut within = 0..end;
    for (name, skip) in [(b"moov", 0), (b"udta", 0), (b"meta", 4), (b"ilst", 0)] {
        let Some(inside) = atoms(f, within.clone())? else {
            return Ok(None);
        };
        let beside = name == b"udta" && inside.iter().any(|a| &a.0 == b"meta");
        match inside.into_iter().find(|a| &a.0 == name) {
            Some(_) if beside => return Ok(None),
            Some(found) => within = found.1.start + skip..found.1.end,
            None if name == b"udta" => {}
            None => return Ok(Some(Vec::new())),
        }
    }
    let Some(items) = atoms(f, within)? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for (id, body) in items {
        let empty = body.end - body.start == 16;
        if &id == b"free" || (empty && &id != b"----") {
            continue;
        }
        let mut item = if &id == b"gnre" {
            b"\xA9gen".to_vec()
        } else {
            id.to_vec()
        };
        let whole_number = exactly::<12>(f, body.start)?
            .is_some_and(|d| &d[4..8] == b"data" && d[8..] == [0, 0, 0, 21]);
        let payload = body.start + 16..body.end;
        if whole_number && &id == b"tmpo" && payload.end - payload.start <= 8 {
            let digits = bytes_of(f, payload)?.unwrap_or_default();
            let value = digits.iter().fold(0u64, |n, &d| (n << 8) | u64::from(d));
            item.extend(value.to_be_bytes());
        } else if whole_number {
            item.extend(hashed(f, body.clone())?.to_be_bytes());
        }
        if &id == b"----" {
            let Some(parts) = atoms(f, body)? else {
                return Ok(None);
            };
            if let Some(name) = parts.into_iter().find(|p| &p.0 == b"name") {
                let mut text = vec![0; (name.1.end - name.1.start).min(256) as usize];
                let got = read_at(f, name.1.start, &mut text)?;
                item.extend(&text[..got]);
            }
        }
        out.push(item);
    }
    Ok(Some(out))
}

pub fn keeps_atoms(a: &mut File, b: &mut File, edited: &[&[u8]]) -> Result<bool> {
    let (Some(was), Some(now)) = (mp4_items(a)?, mp4_items(b)?) else {
        return Ok(false);
    };
    Ok(was
        .iter()
        .filter(|item| !edited.iter().any(|e| item.starts_with(e)))
        .all(|item| now.contains(item)))
}

fn bytes_of(f: &mut File, range: Range<u64>) -> Result<Option<Vec<u8>>> {
    let mut out = vec![0; (range.end - range.start) as usize];
    Ok((read_at(f, range.start, &mut out)? == out.len()).then_some(out))
}

pub fn mp4_tags_beside(f: &mut File) -> Result<Option<Vec<u8>>> {
    let atom = |name: &[u8; 4], body: &[u8]| {
        let mut out = u32::try_from(body.len() + 8)
            .unwrap_or(u32::MAX)
            .to_be_bytes()
            .to_vec();
        out.extend(name);
        out.extend(body);
        out
    };
    let named = |all: &[Atom], name: &[u8; 4]| all.iter().find(|a| &a.0 == name).cloned();
    let end = f.metadata()?.len();
    let Some(top) = atoms(f, 0..end)? else {
        return Ok(None);
    };
    let (Some(kind), Some(moov)) = (named(&top, b"ftyp"), named(&top, b"moov")) else {
        return Ok(None);
    };
    let Some(inside) = atoms(f, moov.1)? else {
        return Ok(None);
    };
    let Some(meta) = named(&inside, b"meta") else {
        return Ok(None);
    };
    if let Some(udta) = named(&inside, b"udta")
        && atoms(f, udta.1)?.is_none_or(|u| named(&u, b"meta").is_some())
    {
        return Ok(None);
    }
    let (Some(kind), Some(meta)) = (bytes_of(f, kind.1)?, bytes_of(f, meta.1)?) else {
        return Ok(None);
    };
    let moov = atom(b"moov", &atom(b"udta", &atom(b"meta", &meta)));
    Ok(Some([atom(b"ftyp", &kind), moov].concat()))
}

type ApeItem = (Vec<u8>, u32, u64);

fn ape_items(f: &mut File) -> Result<Option<Vec<ApeItem>>> {
    let end = match id3v1_at(f)? {
        Some(at) => at,
        None => f.metadata()?.len(),
    };
    let le = |b: &[u8]| u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let Some(footer) = end
        .checked_sub(32)
        .map(|at| exactly::<32>(f, at))
        .transpose()?
        .flatten()
        .filter(|foot| foot.starts_with(b"APETAGEX"))
    else {
        return Ok(Some(Vec::new()));
    };
    let (size, count) = (u64::from(le(&footer[12..])), le(&footer[16..]));
    let Some(start) = (end - 32).checked_sub(size.saturating_sub(32)) else {
        return Ok(None);
    };
    let Some(body) = bytes_of(f, start..end - 32)? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    let mut at = 0;
    for _ in 0..count {
        let Some(head) = body.get(at..at + 8) else {
            return Ok(None);
        };
        let (len, flags) = (le(head) as usize, le(&head[4..]));
        let Some(key_len) = body[at + 8..].iter().position(|&b| b == 0) else {
            return Ok(None);
        };
        let value_at = at + 8 + key_len + 1;
        let Some(value) = body.get(value_at..value_at + len) else {
            return Ok(None);
        };
        let mut h = std::collections::hash_map::DefaultHasher::new();
        value.hash(&mut h);
        let key = body[at + 8..at + 8 + key_len].to_ascii_uppercase();
        out.push((key, flags, h.finish()));
        at = value_at + len;
    }
    Ok(Some(out))
}

pub fn keeps_ape(a: &mut File, b: &mut File, edited: &[&str]) -> Result<bool> {
    let (Some(was), Some(mut now)) = (ape_items(a)?, ape_items(b)?) else {
        return Ok(false);
    };
    Ok(was
        .iter()
        .filter(|item| {
            !edited
                .iter()
                .any(|e| e.as_bytes().eq_ignore_ascii_case(&item.0))
        })
        .all(|item| {
            now.iter()
                .position(|n| n == item)
                .map(|at| now.swap_remove(at))
                .is_some()
        }))
}

fn chunk(f: &mut File, form: &[u8; 4], id: &[u8; 4], big: bool) -> Result<Option<Range<u64>>> {
    let end = f.metadata()?.len();
    if exactly::<4>(f, 0)?.is_none_or(|m| &m != form) {
        return Ok(None);
    }
    let mut at = 12;
    while let Some(h) = exactly::<8>(f, at)? {
        let size = [h[4], h[5], h[6], h[7]];
        let len = u64::from(if big {
            u32::from_be_bytes(size)
        } else {
            u32::from_le_bytes(size)
        });
        if &h[..4] == id {
            return Ok(Some(at + 8..(at + 8 + len).min(end)));
        }
        at += 8 + len + (len & 1);
    }
    Ok(None)
}

fn ogg(f: &mut File) -> Result<Option<(u64, u64)>> {
    let end = f.metadata()?.len();
    let mut h = std::collections::hash_map::DefaultHasher::new();
    let (mut at, mut packet, mut open) = (0, 0u64, false);
    let mut body = vec![0; 255 * 255];
    while at < end {
        let Some(head) = exactly::<27>(f, at)? else {
            return Ok(None);
        };
        if !head.starts_with(b"OggS") {
            return Ok(None);
        }
        let mut lacing = [0; 255];
        let segments = usize::from(head[26]);
        if read_at(f, at + 27, &mut lacing[..segments])? != segments {
            return Ok(None);
        }
        let len: usize = lacing[..segments].iter().map(|&l| usize::from(l)).sum();
        if read_at(f, at + 27 + segments as u64, &mut body[..len])? != len {
            return Ok(None);
        }
        let mut from = 0;
        for &l in &lacing[..segments] {
            let to = from + usize::from(l);
            if packet != 1 {
                body[from..to].hash(&mut h);
            }
            open = l == 255;
            if !open {
                packet.hash(&mut h);
                packet += 1;
            }
            from = to;
        }
        at += (27 + segments + len) as u64;
    }
    Ok((packet >= 2 && !open).then(|| (packet, h.finish())))
}

pub fn same(kind: FileType, a: &mut File, b: &mut File) -> Result<bool> {
    let riff = |a: &mut File, b: &mut File, form, id, big| -> Result<bool> {
        match (chunk(a, form, id, big)?, chunk(b, form, id, big)?) {
            (Some(x), Some(y)) => equal(a, x, b, y),
            _ => Ok(false),
        }
    };
    match kind {
        FileType::Mpeg | FileType::Ape | FileType::WavPack => {
            let (x, y) = (tagless(a)?, tagless(b)?);
            equal(a, x, b, y)
        }
        FileType::Flac => match (flac(a)?, flac(b)?) {
            (Some(x), Some(y)) => Ok(y.holds(&x) && equal(a, x.audio, b, y.audio)?),
            _ => Ok(false),
        },
        FileType::Mp4 => match (mp4(a)?, mp4(b)?) {
            (Some(x), Some(y)) if x.len() == y.len() => {
                for (x, y) in x.into_iter().zip(y) {
                    if !equal(a, x, b, y)? {
                        return Ok(false);
                    }
                }
                Ok(true)
            }
            _ => Ok(false),
        },
        FileType::Wav => riff(a, b, b"RIFF", b"data", false),
        FileType::Aiff => riff(a, b, b"FORM", b"SSND", true),
        FileType::Vorbis | FileType::Opus => {
            Ok(matches!((ogg(a)?, ogg(b)?), (Some(x), Some(y)) if x == y))
        }
        _ => Ok(false),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn held(dir: &TempDir, name: &str, bytes: &[u8]) -> File {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write");
        File::open(path).expect("open")
    }

    fn mpeg() -> Vec<u8> {
        let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
        frame.resize(417, 0);
        frame.repeat(2)
    }

    #[test]
    fn half_a_lyrics3_block_is_sound() {
        let dir = TempDir::new("sound-lyrics3");
        let footed = |words: &[u8], foot: &[u8]| {
            let size = format!("{:06}", words.len());
            [&mpeg()[..], words, size.as_bytes(), foot].concat()
        };
        for (name, begin, foot) in [
            ("no beginning", &b"lyricsbegin"[..], &b"LYRICS200"[..]),
            ("another end", &b"LYRICSBEGIN"[..], &b"LYRICSEND"[..]),
        ] {
            let one = footed(&[begin, b"IND00002001"].concat(), foot);
            let other = footed(&[begin, b"IND00002000"].concat(), foot);
            let mut a = held(&dir, "a.mp3", &one);
            let mut b = held(&dir, "b.mp3", &other);
            assert_eq!(lyrics3(&mut a).expect("read"), None, "{name}");
            assert!(
                !same(FileType::Mpeg, &mut a, &mut b).expect("same"),
                "{name}"
            );
        }
        let whole = footed(b"LYRICSBEGININD00002001", b"LYRICS200");
        let mut a = held(&dir, "a.mp3", &whole);
        assert!(lyrics3(&mut a).expect("read").is_some(), "a whole block");
    }

    fn flac(picture: &[u8], padding: &[u8]) -> Vec<u8> {
        flac_of(&[0; 34], &[5; 20], picture, padding)
    }

    fn flac_of(info: &[u8], application: &[u8], picture: &[u8], padding: &[u8]) -> Vec<u8> {
        let block = |kind: u8, body: &[u8]| {
            let len = u32::try_from(body.len()).expect("size").to_be_bytes();
            [&[kind, len[1], len[2], len[3]][..], body].concat()
        };
        [
            b"fLaC".to_vec(),
            block(0, info),
            block(2, application),
            block(6, picture),
            block(0x81, padding),
            vec![0xFF, 0xF8, 0xC4, 0x08],
            vec![7; 64],
        ]
        .concat()
    }

    #[test]
    fn a_flac_block_that_is_kept_is_held_to_all_its_bytes() {
        let dir = TempDir::new("sound-flac-kept");
        let whole =
            |info: &[u8], application: &[u8]| flac_of(info, application, &[1; 16], &[0; 96]);
        let changed = |len: usize, at: usize| {
            let mut body = vec![5; len];
            body[at] = 6;
            body
        };
        let mut a = held(&dir, "a.flac", &whole(&[5; 34], &[5; 20]));
        for (name, bytes) in [
            (
                "the first byte of the first block",
                whole(&changed(34, 0), &[5; 20]),
            ),
            (
                "the last byte of the first block",
                whole(&changed(34, 33), &[5; 20]),
            ),
            (
                "the first byte of a later block",
                whole(&[5; 34], &changed(20, 0)),
            ),
            (
                "the last byte of a later block",
                whole(&[5; 34], &changed(20, 19)),
            ),
        ] {
            let mut b = held(&dir, "b.flac", &bytes);
            assert!(
                !same(FileType::Flac, &mut a, &mut b).expect("same"),
                "{name}"
            );
        }
    }

    #[test]
    fn a_flac_picture_is_held_to_its_own_bytes() {
        let dir = TempDir::new("sound-flac");
        let cases = [
            ("the same", flac(&[1; 16], &[0; 96]), true),
            ("other padding", flac(&[1; 16], &[9; 96]), true),
            ("another picture", flac(&[2; 16], &[0; 96]), false),
        ];
        let mut a = held(&dir, "a.flac", &flac(&[1; 16], &[0; 96]));
        for (name, bytes, kept) in cases {
            let mut b = held(&dir, "b.flac", &bytes);
            assert_eq!(
                same(FileType::Flac, &mut a, &mut b).expect("same"),
                kept,
                "{name}"
            );
        }
    }

    fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
        let len = u32::try_from(body.len() + 8).expect("size").to_be_bytes();
        [&len[..], name, body].concat()
    }

    fn m4a_with_tempo(digits: &[u8]) -> Vec<u8> {
        let data = atom(b"data", &[&[0, 0, 0, 21, 0, 0, 0, 0][..], digits].concat());
        let list = atom(b"ilst", &atom(b"tmpo", &data));
        let meta = atom(b"meta", &[&[0; 4][..], &list].concat());
        atom(b"moov", &atom(b"udta", &meta))
    }

    #[test]
    fn a_tempo_is_held_to_its_number() {
        let dir = TempDir::new("sound-tempo");
        let cases: [(&str, &[u8], bool); 3] = [
            ("the same number in more bytes", &[0, 0, 1, 120], true),
            ("another high byte", &[2, 120], false),
            ("another low byte", &[1, 121], false),
        ];
        let mut a = held(&dir, "a.m4a", &m4a_with_tempo(&[1, 120]));
        for (name, digits, kept) in cases {
            let mut b = held(&dir, "b.m4a", &m4a_with_tempo(digits));
            assert_eq!(
                keeps_atoms(&mut a, &mut b, &[]).expect("items"),
                kept,
                "{name}"
            );
        }
        let long = |first: u8| m4a_with_tempo(&[first, 0, 0, 0, 0, 0, 0, 0, 120]);
        let mut a = held(&dir, "c.m4a", &long(1));
        let mut b = held(&dir, "d.m4a", &long(2));
        assert!(
            !keeps_atoms(&mut a, &mut b, &[]).expect("items"),
            "a number too long to read"
        );
    }
}
