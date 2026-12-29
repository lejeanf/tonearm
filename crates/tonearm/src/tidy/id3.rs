use std::collections::BTreeMap;
use std::fs::File;
use std::io::{Cursor, Seek as _, SeekFrom, Write as _};

use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::{AudioFile as _, FileType};
use lofty::id3::v2::Id3v2Tag;
use lofty::mpeg::MpegFile;
use lofty::tag::TagExt as _;

use super::sound::{read_at, zeros_at};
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
    complete: bool,
    clean: bool,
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
fn id_like(id: &[u8]) -> bool {
    id.iter()
        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}
fn padded(id: &[u8]) -> bool {
    matches!(id, [name @ .., 0 | b' '] if name.len() == 3 && id_like(name))
}
fn boundary(body: &[u8], at: usize) -> bool {
    at == body.len()
        || body
            .get(at..)
            .is_some_and(|r| r.first() == Some(&0) || r.get(..4).is_some_and(id_like))
}
fn walk(tag: &[u8]) -> Raw {
    walk_on(tag).0
}
fn walk_on(tag: &[u8]) -> (Raw, Vec<u8>) {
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
    let mut at = 0;
    if flags & 0x40 != 0 && major > 2 && body.len() >= 4 {
        at = if major == 4 {
            synchsafe(&body[..4])
        } else {
            plain(&body[..4]) + 4
        };
    }
    let (frames, at, complete) = frames_from(&body, at, major);
    let rest = &body[at.min(body.len())..];
    let clean = complete && rest.iter().all(|&b| b == 0);
    let unread = if complete { Vec::new() } else { rest.to_vec() };
    let raw = Raw {
        major,
        flags,
        frames,
        complete,
        clean,
    };
    (raw, unread)
}

fn frames_from(body: &[u8], mut at: usize, major: u8) -> (Vec<Frame>, usize, bool) {
    let (id_len, head) = if major == 2 { (3, 6) } else { (4, 10) };
    let mut frames = Vec::new();
    let mut complete = true;
    while at < body.len() && body[at] != 0 {
        let id = body.get(at..at + id_len).unwrap_or_default();
        if at + head > body.len() || !(id_like(id) || padded(id)) {
            complete = false;
            break;
        }
        let size = &body[at + id_len..at + id_len + if major == 2 { 3 } else { 4 }];
        let mut len = if major == 4 {
            synchsafe(size)
        } else {
            plain(size)
        };
        if major == 4 && !boundary(body, at + head + len) && boundary(body, at + head + plain(size))
        {
            len = plain(size);
        }
        if major == 3
            && size.iter().all(|b| *b < 0x80)
            && !boundary(body, at + head + len)
            && boundary(body, at + head + synchsafe(size))
        {
            len = synchsafe(size);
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
    (frames, at, complete)
}

pub const JUNK_WINDOW: usize = 1 << 20;
const LARGEST_HEAD: u64 = 64 << 20;
const CUT_FRAME: usize = 4096;
const LONGEST_FRAME: usize = 1441;

pub struct Head {
    pub bytes: Vec<u8>,
    tags: Vec<(usize, usize)>,
}

impl Head {
    fn raw(&self) -> Vec<Raw> {
        self.tags
            .iter()
            .map(|&(at, len)| walk(&self.bytes[at..at + len]))
            .collect()
    }
}

pub fn head(f: &mut File) -> std::io::Result<Option<Head>> {
    let end = f.metadata()?.len();
    let mut tags = Vec::new();
    let mut at = 0;
    loop {
        let mut h = [0; 10];
        if read_at(f, at, &mut h)? < 10 || &h[..3] != b"ID3" || !(2..=4).contains(&h[3]) {
            break;
        }
        let footer = if h[5] & 0x10 != 0 { 10 } else { 0 };
        let len = 10 + synchsafe(&h[6..10]) as u64 + footer;
        if at + len > end {
            break;
        }
        if at + len > LARGEST_HEAD {
            return Err(std::io::Error::other("the tag is too large"));
        }
        tags.push((at as usize, len as usize));
        at += len;
        let zeros = zeros_at(f, at)?;
        let mut next = [0; 3];
        if read_at(f, at + zeros, &mut next)? == 3 && &next == b"ID3" {
            at += zeros;
        }
    }
    if tags.is_empty() {
        return Ok(None);
    }
    let mut bytes = vec![0; at as usize];
    read_at(f, 0, &mut bytes)?;
    Ok(Some(Head { bytes, tags }))
}

pub fn sound_follows(f: &mut File, head: &Head) -> std::io::Result<bool> {
    let end = head.bytes.len() as u64;
    let at = end + zeros_at(f, end)?;
    let mut start = vec![0; CUT_FRAME + 2 * LONGEST_FRAME];
    let got = read_at(f, at, &mut start)?;
    let start = &start[..got];
    let synced = matches!(start, [0xFF, b, ..] if b & 0xE0 == 0xE0 && b & 0x06 != 0);
    Ok(synced || (1..CUT_FRAME.min(got)).any(|at| three_frames(&start[at..])))
}

fn three_frames(b: &[u8]) -> bool {
    let next = |b: &[u8]| Some(layer3(b)?).filter(|n| *n <= b.len());
    next(b)
        .and_then(|n| Some(n + next(&b[n..])?))
        .is_some_and(|n| layer3(&b[n..]).is_some())
}

fn layer3(b: &[u8]) -> Option<usize> {
    const FIRST: [usize; 14] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
    ];
    const SECOND: [usize; 14] = [8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    let &[0xFF, kind, rate, ..] = b else {
        return None;
    };
    let (rates, samples, halved) = match kind & 0xFE {
        0xFA => (FIRST, 144_000, 1),
        0xF2 => (SECOND, 72_000, 2),
        0xE2 => (SECOND, 72_000, 4),
        _ => return None,
    };
    let kilobits = *rates.get(usize::from(rate >> 4).checked_sub(1)?)?;
    let hertz = [44_100, 48_000, 32_000].get(usize::from(rate >> 2 & 3))? / halved;
    Some(samples * kilobits / hertz + usize::from(rate >> 1 & 1))
}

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
fn split_terminated(mut b: &[u8], n: usize) -> Option<(Vec<&[u8]>, &[u8])> {
    let mut out = Vec::new();
    for _ in 0..n {
        let at = b.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])? * 2;
        out.push(&b[..at]);
        b = &b[at + 2..];
    }
    Some((out, b))
}
struct Text<'a> {
    head: &'a [u8],
    strings: Vec<&'a [u8]>,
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
fn name_languages(raw: &mut Raw) -> bool {
    if raw.major == 2 || !raw.clean {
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
fn add_boms(raw: &mut Raw) -> bool {
    if raw.major == 2 || !raw.clean {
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

fn one_date(raw: &mut Raw) -> bool {
    if !raw.clean {
        return false;
    }
    let mut changed = false;
    for frame in &mut raw.frames {
        if !matches!(kin(&frame.id), b"date" | b"first date") || frame.flags[1] != 0 {
            continue;
        }
        let Some((&encoding, rest)) = frame.body.split_first() else {
            continue;
        };
        let parts: Vec<&[u8]> = if matches!(encoding, 1 | 2) {
            strings(rest)
        } else {
            rest.split(|&c| c == 0).collect()
        };
        let mut said = parts
            .iter()
            .map(|p| (*p, decoded(encoding, p)))
            .filter(|p| !p.1.is_empty());
        let Some((first, value)) = said.next() else {
            continue;
        };
        let mut repeats = 0;
        if !said.all(|p| {
            repeats += 1;
            p.1 == value
        }) || repeats == 0
        {
            continue;
        }
        let mut body = vec![encoding];
        body.extend_from_slice(first);
        frame.body = body;
        changed = true;
    }
    changed
}

fn extended(raw: &Raw) -> bool {
    raw.clean && raw.major > 2 && raw.flags & 0x40 != 0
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
pub fn before_sound(tag: &[u8]) -> Vec<u8> {
    let mut sound = vec![0xFF, 0xFB, 0x90, 0x64];
    sound.resize(417, 0);
    let mut file = tag.to_vec();
    file.extend(sound.repeat(2));
    file
}

fn parse_in(tag: &[u8], mode: ParsingMode) -> Option<Id3v2Tag> {
    let options = ParseOptions::new()
        .read_properties(false)
        .parsing_mode(mode);
    MpegFile::read_from(&mut Cursor::new(before_sound(tag)), options)
        .ok()?
        .id3v2()
        .cloned()
}

fn parse(tag: &[u8]) -> Option<Id3v2Tag> {
    parse_in(tag, ParsingMode::BestAttempt)
}

const ASIDE: u8 = b'X';

fn dated(id: &[u8]) -> bool {
    matches!(
        id,
        b"TYER" | b"TORY" | b"TDRC" | b"TDOR" | b"TDEN" | b"TDRL" | b"TDTG"
    )
}

fn set_aside(raw: &mut Raw, strict: bool) -> bool {
    if raw.major == 2 || !raw.clean {
        return false;
    }
    let mode = if strict {
        ParsingMode::Strict
    } else {
        ParsingMode::BestAttempt
    };
    let mut changed = false;
    for at in 0..raw.frames.len() {
        let frame = &raw.frames[at];
        let year = frame.body.len() == 5
            && frame.body[0] == 0
            && frame.body[1..].iter().all(u8::is_ascii_digit);
        if !dated(&frame.id) || frame.flags[1] != 0 || blank(frame) || year {
            continue;
        }
        let alone = build(&Raw {
            major: raw.major,
            flags: 0,
            frames: vec![frame.clone()],
            complete: true,
            clean: true,
        });
        if parse_in(&alone, mode).is_some_and(|t| !t.is_empty()) {
            continue;
        }
        let mut aside = frame.id.clone();
        aside[0] = ASIDE;
        if raw.frames.iter().any(|f| f.id == aside) {
            continue;
        }
        raw.frames[at].id = aside;
        changed = true;
    }
    changed
}

fn long_name(short: &[u8]) -> Option<&'static [u8; 4]> {
    Some(match short {
        b"TCP\0" => b"TCMP",
        b"TS2\0" => b"TSO2",
        b"TSA\0" => b"TSOA",
        b"TSC\0" => b"TSOC",
        b"TSP\0" => b"TSOP",
        b"TST\0" => b"TSOT",
        _ => return None,
    })
}

fn stops_a_reader(f: &Frame) -> bool {
    let b = f.body.as_slice();
    if f.flags[1] != 0 || b.is_empty() {
        return false;
    }
    let after_name = |from: usize| {
        b.get(from..)
            .and_then(|r| r.iter().position(|c| *c == 0).map(|at| r.len() - at - 1))
            .unwrap_or(0)
    };
    match f.id.as_slice() {
        b"APIC" => after_name(1) == 0,
        b"COMM" | b"USLT" | b"USER" | b"LINK" => b.len() < 4,
        b"SYLT" => b.len() < 6,
        b"COMR" | b"OWNE" => b.len() < 10,
        b"POPM" | b"GRID" | b"ENCR" => after_name(0) == 0,
        _ => false,
    }
}

fn encoded(id: &[u8]) -> bool {
    id.starts_with(b"T")
        || matches!(
            id,
            b"APIC"
                | b"COMM"
                | b"COMR"
                | b"GEOB"
                | b"IPLS"
                | b"OWNE"
                | b"SYLT"
                | b"USER"
                | b"USLT"
                | b"WXXX"
        )
}

fn name_encodings(raw: &mut Raw) -> bool {
    if raw.major == 2 || !raw.clean {
        return false;
    }
    let mut changed = false;
    for frame in &mut raw.frames {
        if frame.flags[1] != 0 || padded(&frame.id) || !encoded(&frame.id) {
            continue;
        }
        let Some((&code, text)) = frame.body.split_first() else {
            continue;
        };
        if code <= 3 {
            continue;
        }
        let named = if has_bom(text) {
            1
        } else {
            u8::from(!text.is_ascii() && std::str::from_utf8(text).is_ok()) * 3
        };
        if frame.id.starts_with(b"T") && (0x20..0x7F).contains(&code) {
            frame.body.insert(0, 0);
        } else {
            frame.body[0] = named;
        }
        changed = true;
    }
    changed
}

fn renamed(raw: &mut Raw) -> bool {
    if raw.major == 2 || !raw.clean {
        return false;
    }
    let mut changed = false;
    for at in 0..raw.frames.len() {
        let frame = &raw.frames[at];
        if !padded(&frame.id) && !stops_a_reader(frame) {
            continue;
        }
        let text = frame.flags[1] == 0 && matches!(frame.body.as_slice(), [0..=3, _, ..]);
        let name = long_name(&frame.id)
            .filter(|name| text && raw.frames.iter().all(|f| f.id != name.as_slice()));
        let frame = &mut raw.frames[at];
        if let Some(name) = name {
            frame.id = name.to_vec();
        } else {
            frame.body = [&frame.id, frame.body.as_slice()].concat();
            frame.id = b"PRIV".to_vec();
            frame.flags = [0, 0];
        }
        changed = true;
    }
    changed
}

fn mended(tag: &[u8], strict: bool) -> Option<Raw> {
    let mut raw = walk(tag);
    let changed = name_encodings(&mut raw)
        | renamed(&mut raw)
        | add_boms(&mut raw)
        | name_languages(&mut raw)
        | one_date(&mut raw)
        | extended(&raw)
        | set_aside(&mut raw, strict);
    changed.then_some(raw)
}

fn aside(head: &Head, strict: bool) -> Vec<(Vec<u8>, Vec<u8>)> {
    let [(at, len)] = head.tags.as_slice() else {
        return Vec::new();
    };
    let tag = &head.bytes[*at..at + len];
    let mut was = walk(tag);
    renamed(&mut was);
    mended(tag, strict)
        .map(|now| {
            now.frames
                .into_iter()
                .zip(was.frames)
                .filter(|(now, was)| now.id != was.id)
                .map(|(now, was)| (now.id, was.id))
                .collect()
        })
        .unwrap_or_default()
}

pub fn repaired(head: &Head, strict: bool) -> Option<Vec<u8>> {
    let mut changed = head.tags.len() > 1;
    let mut fixed = Vec::new();
    for &(at, len) in &head.tags {
        let tag = &head.bytes[at..at + len];
        if let Some(raw) = mended(tag, strict) {
            changed = true;
            fixed.push(build(&raw));
        } else {
            fixed.push(tag.to_vec());
        }
    }
    if !changed {
        return None;
    }
    if let [one] = fixed.as_slice() {
        return Some(one.clone());
    }
    let mut parsed = fixed.iter().rev().map(|t| parse(t));
    let mut merged = parsed.next()??;
    for older in parsed {
        for frame in older? {
            merged.insert(frame);
        }
    }
    let mut options = WriteOptions::default();
    if head.bytes[3] < 4 {
        options.use_id3v23(true);
    }
    let mut one = Vec::new();
    merged.dump_to(&mut one, options).ok()?;
    Some(one)
}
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

fn blank(f: &Frame) -> bool {
    f.body.iter().skip(1).all(|&b| b == 0)
}

fn decoded(encoding: u8, b: &[u8]) -> String {
    let wide = |b: &[u8], big: bool| {
        let units = b.as_chunks::<2>().0.iter().map(|c| {
            if big {
                u16::from_be_bytes(*c)
            } else {
                u16::from_le_bytes(*c)
            }
        });
        String::from_utf16_lossy(&units.collect::<Vec<u16>>())
    };
    let text = match (encoding, b) {
        (0, _) => b.iter().map(|&c| char::from(c)).collect(),
        (1, [0xFE, 0xFF, rest @ ..]) | (2, rest) => wide(rest, true),
        (1, [0xFF, 0xFE, rest @ ..]) | (1, rest) => wide(rest, false),
        _ => String::from_utf8_lossy(b).into_owned(),
    };
    text.trim_end_matches('\0').to_owned()
}

fn user_text(f: &Frame) -> Option<(String, String)> {
    let (&encoding, rest) = f.body.split_first()?;
    if f.flags[1] != 0 {
        return None;
    }
    let (name, value) = if matches!(encoding, 1 | 2) {
        let (names, value) = split_terminated(rest, 1)?;
        (names[0], value)
    } else {
        let at = rest.iter().position(|&c| c == 0)?;
        (&rest[..at], &rest[at + 1..])
    };
    Some((decoded(encoding, name), decoded(encoding, value)))
}

fn other_text(f: &Frame, fields: &[Field]) -> bool {
    let named = |name: &str| {
        fields.iter().any(|field| match field {
            Field::MbTrack => name == "musicbrainz track id",
            Field::MbAlbum => name == "musicbrainz album id",
            Field::MbArtist => name == "musicbrainz album artist id",
            _ => false,
        })
    };
    f.id == b"TXXX"
        && !blank(f)
        && user_text(f).is_none_or(|(name, _)| !named(&name.to_ascii_lowercase()))
}

fn restored(old: &Raw, new: &Raw, fields: &[Field]) -> Option<Vec<Frame>> {
    let same = |a: &Frame, b: &Frame| a.id == b.id && a.body == b.body;
    let changed: Vec<&[u8]> = fields.iter().flat_map(|f| edited(*f)).copied().collect();
    let mut out = new.frames.clone();
    let mut touched = false;
    for was in old.frames.iter().filter(|f| f.id == b"TXXX") {
        if out.iter().any(|f| same(f, was)) {
            continue;
        }
        let Some((name, value)) = user_text(was) else {
            continue;
        };
        let respelled = out.iter_mut().find(|f| {
            f.id == was.id
                && !old.frames.iter().any(|o| same(o, f))
                && user_text(f).is_some_and(|(n, v)| n.eq_ignore_ascii_case(&name) && v == value)
        });
        if let Some(frame) = respelled {
            frame.clone_from(was);
            touched = true;
        }
    }
    if changed.contains(&b"TXXX".as_slice()) {
        let ours = |f: &&Frame| other_text(f, fields);
        let was: Vec<&Frame> = old.frames.iter().filter(ours).collect();
        if was.len() > out.iter().filter(ours).count() {
            let at = out
                .iter()
                .position(|f| f.id == b"TXXX")
                .unwrap_or(out.len());
            out.retain(|f| !ours(&f));
            let at = at.min(out.len());
            out.splice(at..at, was.into_iter().cloned());
            touched = true;
        }
    }
    let ids: std::collections::BTreeSet<&[u8]> = old.frames.iter().map(|f| &f.id[..]).collect();
    for id in ids {
        if changed.contains(&kin(id)) || kin(id) != id {
            continue;
        }
        let ours = |f: &&Frame| f.id == id && !blank(f);
        let was: Vec<&Frame> = old.frames.iter().filter(ours).collect();
        let kept = out.iter().filter(ours).count();
        let lost = was
            .iter()
            .filter(|f| !out.iter().any(|o| same(o, f)))
            .count();
        if lost == 0 || was.len() < kept {
            continue;
        }
        let at = out.iter().position(|f| f.id == id).unwrap_or(out.len());
        out.retain(|f| !ours(&f));
        let at = at.min(out.len());
        out.splice(at..at, was.into_iter().cloned());
        touched = true;
    }
    touched.then_some(out)
}

pub fn held(f: &mut File, kind: FileType) -> std::io::Result<Option<(u64, Head)>> {
    let big = match kind {
        FileType::Mpeg => return Ok(head(f)?.map(|h| (0, h))),
        FileType::Aiff => true,
        FileType::Wav => false,
        _ => return Ok(None),
    };
    let end = f.metadata()?.len();
    let mut at = 12;
    let mut h = [0; 8];
    while at + 8 <= end && read_at(f, at, &mut h)? == 8 {
        let size = [h[4], h[5], h[6], h[7]];
        let len = u64::from(if big {
            u32::from_be_bytes(size)
        } else {
            u32::from_le_bytes(size)
        });
        if h[..4].eq_ignore_ascii_case(b"id3 ") {
            if len > LARGEST_HEAD {
                return Ok(None);
            }
            let mut bytes = vec![0; len.min(end - at - 8) as usize];
            read_at(f, at + 8, &mut bytes)?;
            if bytes.len() < 10 || &bytes[..3] != b"ID3" || !(2..=4).contains(&bytes[3]) {
                return Ok(None);
            }
            bytes.truncate((10 + synchsafe(&bytes[6..10])).min(bytes.len()));
            let tags = vec![(0, bytes.len())];
            return Ok(Some((at + 8, Head { bytes, tags })));
        }
        at += 8 + len + (len & 1);
    }
    Ok(None)
}

fn named(aside: &[u8]) -> Vec<u8> {
    let mut id = aside.to_vec();
    if let Some(first) = id.first_mut() {
        *first = b'T';
    }
    id
}

pub fn replaced(aside: &[u8], fields: &[Field]) -> bool {
    let id = named(aside);
    aside.first() == Some(&ASIDE)
        && dated(&id)
        && fields
            .iter()
            .any(|field| edited(*field).contains(&kin(&id)))
}

fn back_in_place(frames: &mut Vec<Frame>, aside: &[(Vec<u8>, Vec<u8>)], fields: &[Field]) -> bool {
    let was = |f: &Frame| aside.iter().find(|a| a.0 == f.id).map(|a| a.1.clone());
    let before = frames.len();
    frames.retain(|f| was(f).is_none() || !replaced(&f.id, fields));
    let mut changed = frames.len() != before;
    for f in frames.iter_mut() {
        if let Some(id) = was(f) {
            f.id = id;
            changed = true;
        }
    }
    changed
}

pub fn rechunked(
    from: &mut File,
    to: &mut File,
    tag_at: u64,
    tag: &[u8],
    big: bool,
) -> std::io::Result<()> {
    let size = |n: u64| {
        let n = u32::try_from(n).unwrap_or(u32::MAX);
        if big {
            n.to_be_bytes()
        } else {
            n.to_le_bytes()
        }
    };
    let end = from.metadata()?.len();
    let mut old = [0; 4];
    read_at(from, tag_at - 4, &mut old)?;
    let old = u64::from(if big {
        u32::from_be_bytes(old)
    } else {
        u32::from_le_bytes(old)
    });
    let after = (tag_at + old + (old & 1)).min(end);
    from.seek(SeekFrom::Start(0))?;
    crate::fsutil::copy_paced(from, Some(tag_at - 4), to)?;
    to.write_all(&size(tag.len() as u64))?;
    to.write_all(tag)?;
    if tag.len() % 2 == 1 {
        to.write_all(&[0])?;
    }
    from.seek(SeekFrom::Start(after))?;
    crate::fsutil::copy_paced(from, None, to)?;
    let whole = to.stream_position()?;
    to.seek(SeekFrom::Start(4))?;
    to.write_all(&size(whole - 8))
}

pub fn put_back(
    file: &mut File,
    kind: FileType,
    before: Option<&(u64, Head)>,
    source: Option<&Head>,
    strict: bool,
    fields: &[Field],
) -> std::io::Result<()> {
    let (Some((_, before)), Some((at, after))) = (before, held(file, kind)?) else {
        return Ok(());
    };
    let (olds, news) = (before.raw(), after.raw());
    let ([old], [new], [(0, room)]) = (olds.as_slice(), news.as_slice(), after.tags.as_slice())
    else {
        return Ok(());
    };
    if old.major != new.major || old.major < 3 || !old.complete || !new.complete {
        return Ok(());
    }
    let found = restored(old, new, fields);
    let mut frames = found.clone().unwrap_or_else(|| new.frames.clone());
    let aside = source.map(|h| aside(h, strict)).unwrap_or_default();
    if !back_in_place(&mut frames, &aside, fields) && found.is_none() {
        return Ok(());
    }
    let mut tag = build(&Raw {
        major: new.major,
        flags: new.flags,
        frames,
        complete: true,
        clean: true,
    });
    if tag.len() > *room {
        return Ok(());
    }
    tag.resize(*room, 0);
    tag[6..10].copy_from_slice(&to_synchsafe(room - 10));
    file.seek(SeekFrom::Start(at))?;
    file.write_all(&tag)
}

pub fn damaged(head: &Head) -> bool {
    head.raw().iter().any(|t| !t.complete)
}

pub fn lost_frame(before: Option<&Head>, after: Option<&Head>, fields: &[Field]) -> Option<String> {
    let tags = |h: Option<&Head>| h.map(Head::raw).unwrap_or_default();
    let (mut old, new) = (tags(before), tags(after));
    for tag in &mut old {
        renamed(tag);
    }
    let changed: Vec<&[u8]> = fields.iter().flat_map(|f| edited(*f)).copied().collect();
    let have: BTreeMap<&[u8], usize> = new.first().map(count).unwrap_or_default();
    if old.iter().any(|t| t.major == 2) {
        let most = old.iter().map(|t| t.frames.len()).max().unwrap_or(0);
        let fewer = have.values().sum::<usize>() + changed.len() < most;
        return fewer.then(|| "a frame".to_owned());
    }
    for (id, n) in old.iter().flat_map(count) {
        let kept = have.get(id).copied().unwrap_or(0);
        let held = if id == b"TSIZ" || (!repeats(id) && changed.contains(&id)) {
            true
        } else if repeats(id) {
            kept + changed.iter().filter(|c| **c == id).count() >= n
        } else {
            kept > 0
        };
        if !held {
            return Some(String::from_utf8_lossy(id).into_owned());
        }
    }
    let texts = |t: &Raw| t.frames.iter().filter(|f| other_text(f, fields)).count();
    let most = |tags: &[Raw]| tags.iter().map(texts).max().unwrap_or(0);
    if most(&old) > most(&new) {
        return Some("TXXX".to_owned());
    }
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
    (!bytes_kept).then(|| "PRIV".to_owned())
}

const UNREAD: &[u8] = b"tonearm.unread\0";
const ANCHOR: &[u8] = b"TSSE";
const PADDING: usize = 1024;

fn raise(raw: &mut Raw) {
    if raw.major != 2 {
        return;
    }
    for frame in &mut raw.frames {
        let id: Option<&[u8; 4]> = V22.iter().find(|n| n.0 == frame.id.as_slice()).map(|n| n.1);
        if let Some(id) = id {
            frame.id = id.to_vec();
            continue;
        }
        if frame.id == b"PIC" && frame.body.len() > 5 {
            let kind: &[u8] = match &frame.body[1..4] {
                b"JPG" => b"image/jpeg",
                b"PNG" => b"image/png",
                other => other,
            };
            frame.body = [&frame.body[..1], kind, &[0], &frame.body[4..]].concat();
            frame.id = b"APIC".to_vec();
            continue;
        }
        if frame.id == b"PRV" {
            frame.id = b"PRIV".to_vec();
            continue;
        }
        frame.id.push(0);
    }
    raw.major = 3;
    raw.flags = 0;
}

const V22: [(&[u8], &[u8; 4]); 67] = [
    (b"BUF", b"RBUF"),
    (b"CNT", b"PCNT"),
    (b"COM", b"COMM"),
    (b"CRA", b"AENC"),
    (b"EQU", b"EQUA"),
    (b"ETC", b"ETCO"),
    (b"GEO", b"GEOB"),
    (b"GP1", b"GRP1"),
    (b"IPL", b"IPLS"),
    (b"MCI", b"MCDI"),
    (b"MLL", b"MLLT"),
    (b"POP", b"POPM"),
    (b"REV", b"RVRB"),
    (b"RVA", b"RVAD"),
    (b"SLT", b"SYLT"),
    (b"STC", b"SYTC"),
    (b"TAL", b"TALB"),
    (b"TBP", b"TBPM"),
    (b"TCM", b"TCOM"),
    (b"TCO", b"TCON"),
    (b"TCP", b"TCMP"),
    (b"TCR", b"TCOP"),
    (b"TDA", b"TDAT"),
    (b"TDY", b"TDLY"),
    (b"TEN", b"TENC"),
    (b"TFT", b"TFLT"),
    (b"TIM", b"TIME"),
    (b"TKE", b"TKEY"),
    (b"TLA", b"TLAN"),
    (b"TLE", b"TLEN"),
    (b"TMT", b"TMED"),
    (b"TOA", b"TOPE"),
    (b"TOF", b"TOFN"),
    (b"TOL", b"TOLY"),
    (b"TOR", b"TORY"),
    (b"TOT", b"TOAL"),
    (b"TP1", b"TPE1"),
    (b"TP2", b"TPE2"),
    (b"TP3", b"TPE3"),
    (b"TP4", b"TPE4"),
    (b"TPA", b"TPOS"),
    (b"TPB", b"TPUB"),
    (b"TRC", b"TSRC"),
    (b"TRD", b"TRDA"),
    (b"TRK", b"TRCK"),
    (b"TS2", b"TSO2"),
    (b"TSA", b"TSOA"),
    (b"TSC", b"TSOC"),
    (b"TSI", b"TSIZ"),
    (b"TSP", b"TSOP"),
    (b"TSS", b"TSSE"),
    (b"TST", b"TSOT"),
    (b"TT1", b"TIT1"),
    (b"TT2", b"TIT2"),
    (b"TT3", b"TIT3"),
    (b"TXT", b"TEXT"),
    (b"TXX", b"TXXX"),
    (b"TYE", b"TYER"),
    (b"UFI", b"UFID"),
    (b"ULT", b"USLT"),
    (b"WAF", b"WOAF"),
    (b"WAR", b"WOAR"),
    (b"WAS", b"WOAS"),
    (b"WCM", b"WCOM"),
    (b"WCP", b"WCOP"),
    (b"WPB", b"WPUB"),
    (b"WXX", b"WXXX"),
];

fn known(id: &[u8], major: u8) -> bool {
    if major == 2 {
        return id == b"PIC" || V22.iter().any(|n| n.0 == id);
    }
    id_like(id)
        && (id.starts_with(b"T")
            || id.starts_with(b"W")
            || matches!(
                id,
                b"APIC" | b"COMM" | b"GEOB" | b"PCNT" | b"POPM" | b"PRIV" | b"UFID" | b"USLT"
            ))
}

fn frame_at(b: &[u8], at: usize, major: u8) -> bool {
    let id_len = if major == 2 { 3 } else { 4 };
    if !b.get(at..at + id_len).is_some_and(|id| known(id, major)) {
        return false;
    }
    let (frames, end, _) = frames_from(b, at, major);
    frames.first().is_some_and(|f| !f.body.is_empty()) && boundary(b, end)
}

fn salvage(raw: &mut Raw, unread: &[u8]) {
    let (id_len, head) = if raw.major == 2 { (3, 6) } else { (4, 10) };
    let mut rest = unread;
    while rest.iter().any(|b| *b != 0) {
        let next = (1..rest.len()).find(|at| frame_at(rest, *at, raw.major));
        let (piece, after) = rest.split_at(next.unwrap_or(rest.len()));
        let flags = if raw.major == 2 {
            [0, 0]
        } else {
            [
                piece.get(8).copied().unwrap_or(1),
                piece.get(9).copied().unwrap_or(1),
            ]
        };
        if piece.len() > head + 1 && known(&piece[..id_len], raw.major) && flags[1] == 0 {
            raw.frames.push(Frame {
                id: piece[..id_len].to_vec(),
                flags,
                body: piece[head..].to_vec(),
            });
        } else {
            raw.frames.push(Frame {
                id: if raw.major == 2 {
                    b"PRV".to_vec()
                } else {
                    b"PRIV".to_vec()
                },
                flags: [0, 0],
                body: [UNREAD, piece].concat(),
            });
        }
        let (more, at, complete) = frames_from(after, 0, raw.major);
        raw.frames.extend(more);
        rest = if complete { &[] } else { &after[at..] };
    }
}

fn said_before(frames: &[Frame], frame: &Frame) -> bool {
    let name = |f: &Frame| user_text(f).map(|t| t.0.to_ascii_lowercase());
    frames.iter().any(|f| match frame.id.as_slice() {
        b"TXXX" if name(frame).is_some() => f.id == frame.id && name(f) == name(frame),
        id if repeats(id) => f.id == frame.id && f.body == frame.body,
        id => kin(&f.id) == kin(id),
    })
}

fn whole(head: &Head) -> Raw {
    let mut one: Option<Raw> = None;
    for &(at, len) in &head.tags {
        let (mut raw, unread) = walk_on(&head.bytes[at..at + len]);
        salvage(&mut raw, &unread);
        raw.complete = true;
        raw.clean = true;
        raw.frames.retain(|f| !f.body.is_empty());
        raise(&mut raw);
        name_encodings(&mut raw);
        renamed(&mut raw);
        add_boms(&mut raw);
        name_languages(&mut raw);
        match &mut one {
            None => one = Some(raw),
            Some(first) => {
                for frame in raw.frames {
                    if !said_before(&first.frames, &frame) {
                        first.frames.push(frame);
                    }
                }
            }
        }
    }
    one.unwrap_or(Raw {
        major: 3,
        flags: 0,
        frames: Vec::new(),
        complete: true,
        clean: true,
    })
}

fn is_edited(f: &Frame, fields: &[Field]) -> bool {
    fields.iter().any(|x| edited(*x).contains(&kin(&f.id)))
        && match f.id.as_slice() {
            b"TXXX" => !blank(f) && !other_text(f, fields),
            b"UFID" => f.body.starts_with(b"http://musicbrainz.org\0"),
            _ => true,
        }
}

pub struct Split {
    major: u8,
    flags: u8,
    before: Vec<Frame>,
    after: Vec<Frame>,
    pub edited: Vec<u8>,
}

pub fn split(head: &Head, fields: &[Field]) -> Split {
    let Raw {
        major,
        flags,
        frames,
        ..
    } = whole(head);
    let alone = |frames: Vec<Frame>| {
        build(&Raw {
            major,
            flags,
            frames,
            complete: true,
            clean: true,
        })
    };
    let (mut before, mut after, mut ours) = (Vec::new(), Vec::new(), Vec::new());
    for frame in frames {
        if is_edited(&frame, fields) {
            if parse(&alone(vec![frame.clone()])).is_some_and(|t| !t.is_empty()) {
                ours.push(frame);
            }
        } else if ours.is_empty() {
            before.push(frame);
        } else {
            after.push(frame);
        }
    }
    ours.push(Frame {
        id: ANCHOR.to_vec(),
        flags: [0, 0],
        body: b"\0x".to_vec(),
    });
    Split {
        major,
        flags,
        before,
        after,
        edited: alone(ours),
    }
}

fn stuffed(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(body.len());
    for (at, &b) in body.iter().enumerate() {
        out.push(b);
        if b == 0xFF && body.get(at + 1).is_none_or(|n| *n == 0 || *n >= 0xE0) {
            out.push(0);
        }
    }
    out
}

impl Split {
    pub fn joined(self, written: &[u8]) -> Option<Vec<u8>> {
        if written.len() < 10 || !written.starts_with(b"ID3") || written[3] != self.major {
            return None;
        }
        let new = walk(written);
        if !new.clean {
            return None;
        }
        let mut frames = self.before;
        for mut frame in new.frames {
            if frame.id == ANCHOR {
                continue;
            }
            if self.major == 4 && self.flags & 0x80 != 0 {
                frame.body = stuffed(&frame.body);
                frame.flags[1] |= 2;
            }
            frames.push(frame);
        }
        frames.extend(self.after);
        let mut tag = build(&Raw {
            major: self.major,
            flags: self.flags,
            frames,
            complete: true,
            clean: true,
        });
        tag.resize(tag.len() + PADDING, 0);
        let size = tag.len() - 10;
        if size >= 1 << 28 {
            return None;
        }
        tag[6..10].copy_from_slice(&to_synchsafe(size));
        Some(tag)
    }
}

pub fn others_kept(before: &Head, after: &Head, fields: &[Field]) -> bool {
    let [now] = &after.raw()[..] else {
        return false;
    };
    let others = |raw: &Raw| -> Vec<(Vec<u8>, [u8; 2], Vec<u8>)> {
        raw.frames
            .iter()
            .filter(|f| !is_edited(f, fields))
            .map(|f| (f.id.clone(), f.flags, f.body.clone()))
            .collect()
    };
    now.clean && others(&whole(before)) == others(now)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    fn frame(id: &str, flags: [u8; 2], body: &[u8]) -> Frame {
        Frame {
            id: id.as_bytes().to_vec(),
            flags,
            body: body.to_vec(),
        }
    }

    fn raw(major: u8, clean: bool, frames: Vec<Frame>) -> Raw {
        Raw {
            major,
            flags: 0,
            frames,
            complete: true,
            clean,
        }
    }

    fn tag(flags: u8, frames: &[Frame]) -> Vec<u8> {
        let mut body = if flags & 0x40 == 0 {
            Vec::new()
        } else {
            vec![0, 0, 0, 6, 0, 0, 0, 0, 0, 0]
        };
        for f in frames {
            body.extend(&f.id);
            body.extend(u32::try_from(f.body.len()).expect("size").to_be_bytes());
            body.extend(f.flags);
            body.extend(&f.body);
        }
        let size = u8::try_from(body.len())
            .ok()
            .filter(|n| *n < 128)
            .expect("a short tag");
        [&[b'I', b'D', b'3', 3, 0, flags, 0, 0, 0, size][..], &body].concat()
    }

    type Case = (&'static str, &'static str, [u8; 2], &'static [u8], bool);

    #[test]
    fn a_date_frame_is_set_aside_only_when_it_is_plain_text_no_reader_takes() {
        let cases: [Case; 9] = [
            ("two years", "TYER", [0, 0], b"\x002007/2008", true),
            ("four letters", "TYER", [0, 0], b"\x00abcd", true),
            ("three digits", "TYER", [0, 0], b"\x00201", true),
            (
                "four digits in two-byte text",
                "TYER",
                [0, 0],
                b"\x012013",
                true,
            ),
            ("one year", "TYER", [0, 0], b"\x002013", false),
            ("no text", "TYER", [0, 0], b"\x00", false),
            ("no body", "TYER", [0, 0], b"", false),
            ("a packed frame", "TYER", [0, 0x80], b"\x002007/2008", false),
            (
                "a frame that holds no date",
                "TIT2",
                [0, 0],
                b"\x09abcd",
                false,
            ),
        ];
        for (name, id, flags, body, aside) in cases {
            let mut tag = raw(3, true, vec![frame(id, flags, body)]);
            assert_eq!(set_aside(&mut tag, false), aside, "{name}");
            assert_eq!(tag.frames[0].id[0] == ASIDE, aside, "{name}");
        }
    }

    #[test]
    fn a_tag_with_two_things_to_mend_is_mended() {
        let title = frame("TIT2", [0, 0], b"\x00A title");
        let unnamed = frame("COMM", [0, 0], b"\x00\x00\x00\x00\x00a note");
        let twice = frame("TYER", [0, 0], b"\x002013\x002013");
        let odd = frame("TYER", [0, 0], b"\x002007/2008");
        let cases = [
            ("nothing", 0, vec![title], false),
            (
                "a language and a year twice",
                0,
                vec![unnamed, twice.clone()],
                true,
            ),
            (
                "an extended header and a year twice",
                0x40,
                vec![twice],
                true,
            ),
            ("an extended header and an odd year", 0x40, vec![odd], true),
        ];
        for (name, flags, frames, changed) in cases {
            let now = mended(&tag(flags, &frames), false);
            assert_eq!(now.is_some(), changed, "{name}");
        }
    }

    #[test]
    fn a_comment_language_is_named_only_in_a_clean_tag_of_a_later_version() {
        let cases = [
            ("v2.3", 3, true, true),
            ("v2.4", 4, true, true),
            ("leftovers after the frames", 3, false, false),
            ("v2.2", 2, true, false),
        ];
        for (name, major, clean, named) in cases {
            let comment = frame("COMM", [0, 0], b"\x00\x00\x00\x00\x00a note");
            let mut tag = raw(major, clean, vec![comment]);
            assert_eq!(name_languages(&mut tag), named, "{name}");
            assert_eq!(&tag.frames[0].body[1..4] == b"XXX", named, "{name}");
        }
    }

    #[test]
    fn a_v22_tag_has_no_extended_header_to_drop() {
        let frames = b"TT2\x00\x00\x06\x00title";
        let old = [&[b'I', b'D', b'3', 2, 0, 0x40, 0, 0, 0, 12][..], frames].concat();
        assert!(mended(&old, false).is_none(), "v2.2");
        let later = tag(0x40, &[frame("TIT2", [0, 0], b"\x00title")]);
        assert!(mended(&later, false).is_some(), "v2.3");
    }

    fn sized(len: usize, big: bool) -> [u8; 4] {
        let len = u32::try_from(len).expect("size");
        if big {
            len.to_be_bytes()
        } else {
            len.to_le_bytes()
        }
    }

    fn chunk(id: &[u8; 4], body: &[u8], big: bool) -> Vec<u8> {
        let pad = &[0][..body.len() % 2];
        [&id[..], &sized(body.len(), big), body, pad].concat()
    }

    fn container(id3: &[u8], big: bool) -> Vec<u8> {
        let body = [
            b"WAVE".to_vec(),
            chunk(b"fmt ", &[7; 16], big),
            chunk(b"id3 ", id3, big),
            chunk(b"data", &[9; 5], big),
        ]
        .concat();
        [&b"RIFF"[..], &sized(body.len(), big), &body].concat()
    }

    #[test]
    fn a_chunk_that_takes_another_tag_keeps_its_neighbours_and_its_padding() {
        let dir = TempDir::new("id3-rechunk");
        for big in [false, true] {
            for (old, new) in [(11, 13), (11, 12), (12, 13), (12, 14)] {
                let (path, copy) = (dir.join("a"), dir.join("b"));
                std::fs::write(&path, container(&vec![1; old], big)).expect("write");
                let mut from = File::open(&path).expect("open");
                let mut to = File::create(&copy).expect("create");
                let tag = vec![2; new];
                rechunked(&mut from, &mut to, 44, &tag, big).expect("rechunked");
                assert_eq!(
                    std::fs::read(&copy).expect("read"),
                    container(&tag, big),
                    "{old} bytes to {new}, big {big}"
                );
            }
        }
    }
}
