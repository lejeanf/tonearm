//! The raw ID3v2 tags at the start of an MP3: repairs before lofty reads them, and the
//! checks that a rewritten file lost nothing. See "Tags and names" in `docs/ARCHITECTURE.md`.

use std::collections::BTreeMap;
use std::io::Cursor;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::AudioFile as _;
use lofty::id3::v2::Id3v2Tag;
use lofty::mpeg::MpegFile;
use lofty::tag::TagExt as _;

use super::tags::Field;

#[derive(Debug, Clone)]
struct Frame {
    id: Vec<u8>,
    flags: [u8; 2],
    body: Vec<u8>,
}

#[derive(Debug)]
struct Raw {
    major: u8,
    flags: u8,
    frames: Vec<Frame>,
    /// Whether the frames run cleanly into padding or the end of the tag.
    complete: bool,
}

fn synchsafe(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &x| (n << 7) | usize::from(x & 0x7F))
}

fn plain(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &x| (n << 8) | usize::from(x))
}

fn to_synchsafe(n: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|shift| ((n >> shift) & 0x7F) as u8)
}

/// How many bytes the tag at the start of `b` takes, if one is there.
fn tag_len(b: &[u8]) -> Option<usize> {
    if b.len() < 10 || &b[..3] != b"ID3" || !(2..=4).contains(&b[3]) {
        return None;
    }
    let footer = if b[5] & 0x10 != 0 { 10 } else { 0 };
    let len = 10 + synchsafe(&b[6..10]) + footer;
    (len <= b.len()).then_some(len)
}

fn id_like(id: &[u8]) -> bool {
    id.iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Whether a frame, padding or the end of the tag starts at `at`.
fn boundary(body: &[u8], at: usize) -> bool {
    at == body.len()
        || body
            .get(at..)
            .is_some_and(|r| r.first() == Some(&0) || r.get(..4).is_some_and(id_like))
}

/// The frames of one tag. A 2.4 size that leads nowhere is read as plain, as some writers
/// put it.
fn walk(tag: &[u8]) -> Raw {
    let (major, flags) = (tag[3], tag[5]);
    let end = (10 + synchsafe(&tag[6..10])).min(tag.len());
    let mut body = tag[10..end].to_vec();
    if flags & 0x80 != 0 && major < 4 {
        let mut last = 0;
        body.retain(|&b| {
            let stuffed = last == 0xFF && b == 0;
            last = b;
            !stuffed
        });
    }
    let (id_len, head) = if major == 2 { (3, 6) } else { (4, 10) };
    let mut at = 0;
    if flags & 0x40 != 0 && major > 2 && body.len() >= 4 {
        at = if major == 4 {
            synchsafe(&body[..4])
        } else {
            plain(&body[..4]) + 4
        };
    }
    let mut frames = Vec::new();
    let mut complete = true;
    while at < body.len() && body[at] != 0 {
        if at + head > body.len() || !id_like(&body[at..at + id_len]) {
            complete = false;
            break;
        }
        let size = &body[at + id_len..at + id_len + if major == 2 { 3 } else { 4 }];
        let mut len = if major == 4 {
            synchsafe(size)
        } else {
            plain(size)
        };
        if major == 4
            && !boundary(&body, at + head + len)
            && boundary(&body, at + head + plain(size))
        {
            len = plain(size);
        }
        if at + head + len > body.len() {
            complete = false;
            break;
        }
        let flags = if major == 2 {
            [0, 0]
        } else {
            [body[at + 8], body[at + 9]]
        };
        frames.push(Frame {
            id: body[at..at + id_len].to_vec(),
            flags,
            body: body[at + head..at + head + len].to_vec(),
        });
        at += head + len;
    }
    Raw {
        major,
        flags,
        frames,
        complete,
    }
}

/// The tags stacked at the start of the file, and where the rest of it begins.
fn leading(bytes: &[u8]) -> (Vec<(usize, usize)>, usize) {
    let mut tags = Vec::new();
    let mut at = 0;
    while let Some(len) = tag_len(&bytes[at..]) {
        tags.push((at, len));
        at += len;
        let zeros = bytes[at..].iter().take_while(|&&b| b == 0).count();
        if bytes[at + zeros..].starts_with(b"ID3") {
            at += zeros;
        }
    }
    (tags, at)
}

/// How far into the file the sound may start when there are tags to skip.
pub fn junk_window(bytes: &[u8]) -> usize {
    const ENOUGH: usize = 1 << 20;
    if bytes.starts_with(b"ID3") {
        ENOUGH
    } else {
        ParseOptions::DEFAULT_MAX_JUNK_BYTES
    }
}

/// Splits UTF-16 text at its terminators.
fn strings(b: &[u8]) -> Vec<&[u8]> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut at = 0;
    while at + 1 < b.len() {
        if b[at] == 0 && b[at + 1] == 0 {
            out.push(&b[start..at]);
            start = at + 2;
        }
        at += 2;
    }
    out.push(&b[start..]);
    out
}

/// The first `n` terminated UTF-16 strings and what follows them.
fn split_terminated(mut b: &[u8], n: usize) -> Option<(Vec<&[u8]>, &[u8])> {
    let mut out = Vec::new();
    for _ in 0..n {
        let at = b.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])? * 2;
        out.push(&b[..at]);
        b = &b[at + 2..];
    }
    Some((out, b))
}

/// The UTF-16 strings of a frame, with what comes before and after them.
struct Text<'a> {
    head: &'a [u8],
    strings: Vec<&'a [u8]>,
    /// Whether the last string has its own terminator.
    terminated: bool,
    tail: &'a [u8],
}

fn utf16_text(frame: &Frame) -> Option<Text<'_>> {
    let b = &frame.body;
    if b.first() != Some(&1) || frame.flags[1] != 0 {
        return None;
    }
    let latin_end = |from: usize| {
        b.get(from..)?
            .iter()
            .position(|&c| c == 0)
            .map(|n| from + n)
    };
    match frame.id.as_slice() {
        b"COMM" | b"USLT" => {
            let (desc, text) = split_terminated(b.get(4..)?, 1)?;
            let mut all = desc;
            all.extend(strings(text));
            Some(text_of(&b[..4], all, false, &[]))
        }
        b"APIC" => {
            let text = latin_end(1)? + 2;
            let (desc, data) = split_terminated(b.get(text..)?, 1)?;
            Some(text_of(&b[..text], desc, true, data))
        }
        b"GEOB" => {
            let text = latin_end(1)? + 1;
            let (names, data) = split_terminated(b.get(text..)?, 2)?;
            Some(text_of(&b[..text], names, true, data))
        }
        b"WXXX" => {
            let (desc, url) = split_terminated(b.get(1..)?, 1)?;
            Some(text_of(&b[..1], desc, true, url))
        }
        id if id.starts_with(b"T") => Some(text_of(&b[..1], strings(&b[1..]), false, &[])),
        _ => None,
    }
}

fn text_of<'a>(
    head: &'a [u8],
    strings: Vec<&'a [u8]>,
    terminated: bool,
    tail: &'a [u8],
) -> Text<'a> {
    Text {
        head,
        strings,
        terminated,
        tail,
    }
}

fn has_bom(s: &[u8]) -> bool {
    s.starts_with(&[0xFF, 0xFE]) || s.starts_with(&[0xFE, 0xFF])
}

/// The byte order mark that fits text without one, judged by where its zero bytes fall.
fn order<'a>(strings: impl Iterator<Item = &'a [u8]>) -> Option<[u8; 2]> {
    let (mut little, mut big) = (0u32, 0u32);
    for c in strings
        .filter(|s| !has_bom(s))
        .flat_map(|s| s.as_chunks::<2>().0)
    {
        match (c[0], c[1]) {
            (0, 0) => {}
            (0, _) => big += 1,
            (_, 0) => little += 1,
            _ => {}
        }
    }
    match little.cmp(&big) {
        std::cmp::Ordering::Greater => Some([0xFF, 0xFE]),
        std::cmp::Ordering::Less => Some([0xFE, 0xFF]),
        std::cmp::Ordering::Equal => None,
    }
}

/// lofty reads any three bytes as a comment's language but writes only letters.
fn name_languages(raw: &mut Raw) -> bool {
    if raw.major == 2 || !raw.complete {
        return false;
    }
    let mut changed = false;
    for frame in &mut raw.frames {
        if (frame.id == b"COMM" || frame.id == b"USLT")
            && frame.flags[1] == 0
            && let Some(language) = frame.body.get_mut(1..4)
            && !language.iter().all(u8::is_ascii_alphabetic)
        {
            language.copy_from_slice(b"XXX");
            changed = true;
        }
    }
    changed
}

/// Gives every UTF-16 string its byte order mark. `false` when no frame needed one.
fn add_boms(raw: &mut Raw) -> bool {
    if raw.major == 2 || !raw.complete {
        return false;
    }
    let whole = order(
        raw.frames
            .iter()
            .filter_map(utf16_text)
            .flat_map(|t| t.strings),
    );
    let mut changed = false;
    for frame in &mut raw.frames {
        let Some(Text {
            head,
            strings: parts,
            terminated,
            tail,
        }) = utf16_text(frame)
        else {
            continue;
        };
        if parts.iter().all(|s| s.is_empty() || has_bom(s)) {
            continue;
        }
        let Some(mark) = order(parts.iter().copied()).or(whole) else {
            continue;
        };
        let mut body = head.to_vec();
        let last = parts.len() - 1;
        for (i, s) in parts.iter().enumerate() {
            let closing = !terminated && i == last && i > 0 && s.is_empty();
            if !has_bom(s) && !closing {
                body.extend(mark);
            }
            body.extend_from_slice(s);
            if terminated || i < last {
                body.extend([0, 0]);
            }
        }
        body.extend_from_slice(tail);
        frame.body = body;
        changed = true;
    }
    changed
}

fn build(raw: &Raw) -> Vec<u8> {
    let mut frames = Vec::new();
    for f in &raw.frames {
        frames.extend_from_slice(&f.id);
        let len = f.body.len();
        if raw.major == 4 {
            frames.extend(to_synchsafe(len));
        } else {
            frames.extend(u32::try_from(len).unwrap_or(u32::MAX).to_be_bytes());
        }
        frames.extend(f.flags);
        frames.extend_from_slice(&f.body);
    }
    let unsynced = if raw.major == 4 { raw.flags & 0x80 } else { 0 };
    let mut out = vec![b'I', b'D', b'3', raw.major, 0, unsynced];
    out.extend(to_synchsafe(frames.len()));
    out.extend(frames);
    out
}

/// One tag, read by lofty on its own.
fn parse(tag: &[u8]) -> Option<Id3v2Tag> {
    let mut sound = vec![0xFF, 0xFB, 0x90, 0x64];
    sound.resize(417, 0);
    let mut file = tag.to_vec();
    file.extend(sound.repeat(2));
    let options = ParseOptions::new().read_properties(false);
    MpegFile::read_from(&mut Cursor::new(file), options)
        .ok()?
        .id3v2()
        .cloned()
}

/// The file with byte order marks and comment languages mended and its stacked tags made one,
/// or `None` when it needs none of that. Where two tags disagree the first one wins, as it does for MPD.
pub fn repaired(bytes: &[u8]) -> Option<Vec<u8>> {
    let (tags, rest) = leading(bytes);
    let mut changed = tags.len() > 1;
    let mut fixed = Vec::new();
    for &(at, len) in &tags {
        let tag = &bytes[at..at + len];
        let mut raw = walk(tag);
        if add_boms(&mut raw) | name_languages(&mut raw) {
            changed = true;
            fixed.push(build(&raw));
        } else {
            fixed.push(tag.to_vec());
        }
    }
    if !changed {
        return None;
    }
    let mut out = if let [one] = fixed.as_slice() {
        one.clone()
    } else {
        let mut parsed = fixed.iter().rev().map(|t| parse(t));
        let mut merged = parsed.next()??;
        for older in parsed {
            for frame in older? {
                merged.insert(frame);
            }
        }
        let mut options = WriteOptions::default();
        if bytes[3] < 4 {
            options.use_id3v23(true);
        }
        let mut one = Vec::new();
        merged.dump_to(&mut one, options).ok()?;
        one
    };
    out.extend_from_slice(&bytes[rest..]);
    Some(out)
}

/// The file without the tags before and after the sound.
fn sound(bytes: &[u8]) -> &[u8] {
    let (_, start) = leading(bytes);
    let mut b = &bytes[start..];
    loop {
        if b.len() >= 128 && b[b.len() - 128..].starts_with(b"TAG") {
            b = &b[..b.len() - 128];
            continue;
        }
        if b.len() >= 32 && b[b.len() - 32..].starts_with(b"APETAGEX") {
            let footer = &b[b.len() - 32..];
            let le = |at: usize| {
                u32::from_le_bytes([footer[at], footer[at + 1], footer[at + 2], footer[at + 3]])
            };
            let header = if le(20) & 0x8000_0000 != 0 { 32 } else { 0 };
            let len = le(12) as usize + header;
            if (32..=b.len()).contains(&len) {
                b = &b[..b.len() - len];
                continue;
            }
        }
        break;
    }
    let zeros = b.iter().take_while(|&&x| x == 0).count();
    &b[zeros..]
}

pub fn same_sound(before: &[u8], after: &[u8]) -> bool {
    sound(before) == sound(after)
}

/// Frames that hold the same thing under different names in ID3v2.3 and 2.4.
fn kin(id: &[u8]) -> &[u8] {
    match id {
        b"TYER" | b"TDAT" | b"TIME" | b"TDRC" => b"date",
        b"TORY" | b"TDOR" => b"first date",
        b"IPLS" | b"TIPL" | b"TMCL" => b"people",
        other => other,
    }
}

fn edited(field: Field) -> &'static [&'static [u8]] {
    match field {
        Field::Title => &[b"TIT2"],
        Field::Artist => &[b"TPE1"],
        Field::AlbumArtist => &[b"TPE2"],
        Field::Album => &[b"TALB"],
        Field::Track => &[b"TRCK"],
        Field::Disc => &[b"TPOS"],
        Field::Year => &[b"date"],
        Field::Genre => &[b"TCON"],
        Field::MbTrack => &[b"UFID", b"TXXX"],
        Field::MbAlbum | Field::MbArtist => &[b"TXXX"],
    }
}

fn repeats(id: &[u8]) -> bool {
    matches!(
        id,
        b"APIC" | b"COMM" | b"GEOB" | b"POPM" | b"PRIV" | b"TXXX" | b"UFID" | b"USLT" | b"WXXX"
    )
}

/// How often each frame is there, those holding only an encoding byte and zeros aside.
fn count(raw: &Raw) -> BTreeMap<&[u8], usize> {
    let mut out = BTreeMap::new();
    for f in &raw.frames {
        if f.body.iter().skip(1).all(|&b| b == 0) {
            continue;
        }
        *out.entry(kin(&f.id)).or_insert(0) += 1;
    }
    out
}

/// Whether every tag frame of `before` is still in `after`, the edited ones aside. ID3v2.2
/// names its frames with three letters, so only their number can be compared.
pub fn keeps_frames(before: &[u8], after: &[u8], fields: &[Field]) -> bool {
    let tags = |b: &[u8]| -> Vec<Raw> {
        let (tags, _) = leading(b);
        tags.iter()
            .map(|&(at, len)| walk(&b[at..at + len]))
            .collect()
    };
    let (old, new) = (tags(before), tags(after));
    let changed: Vec<&[u8]> = fields.iter().flat_map(|f| edited(*f)).copied().collect();
    let have: BTreeMap<&[u8], usize> = new.first().map(count).unwrap_or_default();
    if old.iter().any(|t| t.major == 2) {
        let most = old.iter().map(|t| t.frames.len()).max().unwrap_or(0);
        return have.values().sum::<usize>() + changed.len() >= most;
    }
    let counted = old.iter().all(|t| {
        count(t).into_iter().all(|(id, n)| {
            let kept = have.get(id).copied().unwrap_or(0);
            if id == b"TSIZ" || (!repeats(id) && changed.contains(&id)) {
                true
            } else if repeats(id) {
                kept + usize::from(changed.contains(&id)) >= n
            } else {
                kept > 0
            }
        })
    });
    let private = |t: &Raw| {
        t.frames
            .iter()
            .filter(|f| f.id == b"PRIV" || f.id == b"GEOB")
            .map(|f| (f.id.clone(), f.body.clone()))
            .collect::<Vec<_>>()
    };
    let now: Vec<_> = new.iter().flat_map(private).collect();
    let bytes_kept = old
        .first()
        .is_none_or(|t| private(t).iter().all(|p| p.0 == b"GEOB" || now.contains(p)));
    counted && bytes_kept
}
