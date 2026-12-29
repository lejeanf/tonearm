#![allow(dead_code)]

use base64::Engine as _;
use tonearm::tidy::tags::Field;

use super::audio::{Kind, ogg_crc};

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Parts {
    pub items: Vec<(String, Vec<u8>)>,
    pub sound: Vec<u8>,
}

impl Parts {
    fn add(&mut self, name: impl Into<String>, value: impl Into<Vec<u8>>) {
        self.items.push((name.into(), value.into()));
    }

    pub fn of(&self, name: &str) -> Vec<String> {
        self.items
            .iter()
            .filter(|(n, _)| n == name)
            .map(|(_, v)| String::from_utf8_lossy(v).into_owned())
            .collect()
    }

    pub fn without(&self, names: &[&str]) -> Vec<(String, Vec<u8>)> {
        let mut left: Vec<_> = self
            .items
            .iter()
            .filter(|(n, _)| !names.contains(&n.as_str()))
            .cloned()
            .collect();
        left.sort();
        left
    }
}

pub fn key(kind: Kind, field: Field) -> &'static str {
    use Field as F;
    match kind {
        Kind::Flac | Kind::Ogg | Kind::Opus => match field {
            F::Title => "TITLE",
            F::Artist => "ARTIST",
            F::AlbumArtist => "ALBUMARTIST",
            F::Album => "ALBUM",
            F::Track => "TRACKNUMBER",
            F::Disc => "DISCNUMBER",
            F::Year => "DATE",
            F::Genre => "GENRE",
            F::MbTrack => "MUSICBRAINZ_TRACKID",
            F::MbAlbum => "MUSICBRAINZ_ALBUMID",
            F::MbArtist => "MUSICBRAINZ_ALBUMARTISTID",
        },
        Kind::Mp3V23 | Kind::Mp3V24 | Kind::Wav | Kind::Aiff => match field {
            F::Title => "TIT2",
            F::Artist => "TPE1",
            F::AlbumArtist => "TPE2",
            F::Album => "TALB",
            F::Track => "TRCK",
            F::Disc => "TPOS",
            F::Year => "date",
            F::Genre => "TCON",
            F::MbTrack => "UFID:http://musicbrainz.org",
            F::MbAlbum => "TXXX:MusicBrainz Album Id",
            F::MbArtist => "TXXX:MusicBrainz Album Artist Id",
        },
        Kind::M4a | Kind::M4aSoundFirst => match field {
            F::Title => "©nam",
            F::Artist => "©ART",
            F::AlbumArtist => "aART",
            F::Album => "©alb",
            F::Track => "trkn",
            F::Disc => "disk",
            F::Year => "©day",
            F::Genre => "©gen",
            F::MbTrack => "----:MusicBrainz Track Id",
            F::MbAlbum => "----:MusicBrainz Album Id",
            F::MbArtist => "----:MusicBrainz Album Artist Id",
        },
        Kind::Ape | Kind::WavPack => match field {
            F::Title => "TITLE",
            F::Artist => "ARTIST",
            F::AlbumArtist => "ALBUM ARTIST",
            F::Album => "ALBUM",
            F::Track => "TRACK",
            F::Disc => "DISC",
            F::Year => "YEAR",
            F::Genre => "GENRE",
            F::MbTrack => "MUSICBRAINZ_TRACKID",
            F::MbAlbum => "MUSICBRAINZ_ALBUMID",
            F::MbArtist => "MUSICBRAINZ_ALBUMARTISTID",
        },
    }
}

pub fn parts(kind: Kind, bytes: &[u8]) -> Option<Parts> {
    let mut out = Parts::default();
    match kind {
        Kind::Mp3V23 | Kind::Mp3V24 => mp3(bytes, &mut out)?,
        Kind::Flac => flac(bytes, &mut out)?,
        Kind::M4a | Kind::M4aSoundFirst => mp4(bytes, &mut out)?,
        Kind::Ogg | Kind::Opus => ogg(bytes, &mut out)?,
        Kind::Wav => riff(bytes, false, &mut out)?,
        Kind::Aiff => riff(bytes, true, &mut out)?,
        Kind::Ape | Kind::WavPack => {
            let end = trailing(bytes, &mut out, "")?;
            out.sound = bytes[..end].to_vec();
        }
    }
    Some(out)
}

fn synchsafe(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &x| (n << 7) | usize::from(x & 0x7F))
}

fn be(b: &[u8]) -> usize {
    b.iter().fold(0, |n, &x| (n << 8) | usize::from(x))
}

fn le(b: &[u8]) -> usize {
    b.iter().rev().fold(0, |n, &x| (n << 8) | usize::from(x))
}

fn utf16(b: &[u8], big: bool) -> String {
    let mut big = big;
    let mut b = b;
    if let Some(rest) = b.strip_prefix(&[0xFF, 0xFE]) {
        (b, big) = (rest, false);
    } else if let Some(rest) = b.strip_prefix(&[0xFE, 0xFF]) {
        (b, big) = (rest, true);
    }
    let units: Vec<u16> = b
        .as_chunks::<2>()
        .0
        .iter()
        .map(|&c| {
            if big {
                u16::from_be_bytes(c)
            } else {
                u16::from_le_bytes(c)
            }
        })
        .collect();
    String::from_utf16_lossy(&units)
}

fn strings(encoding: u8, b: &[u8]) -> Vec<String> {
    let marked = b.starts_with(&[0xFF, 0xFE]) || b.starts_with(&[0xFE, 0xFF]);
    let encoding = if encoding > 3 && marked { 1 } else { encoding };
    let mut out: Vec<String> = match encoding {
        1 | 2 => {
            let mut pieces = Vec::new();
            let mut start = 0;
            let mut at = 0;
            while at + 1 < b.len() {
                if b[at] == 0 && b[at + 1] == 0 {
                    pieces.push(&b[start..at]);
                    start = at + 2;
                }
                at += 2;
            }
            pieces.push(&b[start..]);
            pieces
                .into_iter()
                .map(|p| utf16(p, encoding == 2))
                .collect()
        }
        0 => b
            .split(|&c| c == 0)
            .map(|p| p.iter().map(|&c| char::from(c)).collect())
            .collect(),
        _ => b
            .split(|&c| c == 0)
            .map(|p| String::from_utf8_lossy(p).into_owned())
            .collect(),
    };
    while out.last().is_some_and(String::is_empty) {
        out.pop();
    }
    out
}

fn nul(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = b.iter().position(|&c| c == 0)?;
    Some((&b[..at], &b[at + 1..]))
}

fn wide_nul(b: &[u8]) -> Option<(&[u8], &[u8])> {
    let at = b.as_chunks::<2>().0.iter().position(|c| *c == [0, 0])? * 2;
    Some((&b[..at], &b[at + 2..]))
}

fn described(encoding: u8, b: &[u8]) -> Option<(String, &[u8])> {
    let (desc, rest) = if encoding == 1 || encoding == 2 {
        wide_nul(b)?
    } else {
        nul(b)?
    };
    Some((strings(encoding, desc).concat(), rest))
}

fn id3_frame(id: &str, body: &[u8], out: &mut Parts) -> Option<()> {
    let codeless = id.starts_with('T') && matches!(body.first(), Some(0x20..0x7F));
    let coded = [&[0], body].concat();
    let body = if codeless { &coded } else { body };
    let first = *body.first().unwrap_or(&0);
    match id {
        "TXXX" => {
            let (desc, value) = described(first, body.get(1..)?)?;
            for v in strings(first, value) {
                out.add(format!("TXXX:{desc}"), v);
            }
        }
        "COMM" | "USLT" => {
            let code = body.get(1..4)?;
            let language = if code.iter().all(u8::is_ascii_alphabetic) {
                String::from_utf8_lossy(code).into_owned()
            } else {
                "XXX".to_owned()
            };
            let (desc, value) = described(first, body.get(4..)?)?;
            if let Some(v) = strings(first, value).into_iter().next() {
                out.add(format!("{id}:{language}:{desc}"), v);
            }
        }
        "APIC" => {
            let (mime, rest) = nul(body.get(1..)?)?;
            let picture = *rest.first()?;
            let (desc, data) = described(first, rest.get(1..)?)?;
            let value = [mime, b"\0", desc.as_bytes(), b"\0", data].concat();
            out.add(format!("APIC:{picture}"), value);
        }
        "UFID" | "PRIV" => {
            let (owner, data) = nul(body)?;
            out.add(format!("{id}:{}", String::from_utf8_lossy(owner)), data);
        }
        "TRCK" | "TPOS" => {
            for v in strings(first, body.get(1..)?) {
                let (number, total) = v.split_once('/').unwrap_or((&v, ""));
                out.add(id, number);
                if !total.is_empty() {
                    out.add(format!("{id}:total"), total);
                }
            }
        }
        "TYER" | "TDRC" => {
            for v in strings(first, body.get(1..)?) {
                out.add("date", v);
            }
        }
        _ if id.starts_with('T') => {
            for v in strings(first, body.get(1..)?) {
                out.add(id, v);
            }
        }
        _ => out.add(id, body),
    }
    Some(())
}

fn id3(tag: &[u8], out: &mut Parts) -> Option<()> {
    let major = *tag.get(3)?;
    let end = (10 + synchsafe(tag.get(6..10)?)).min(tag.len());
    let mut at = 10;
    while at + 10 <= end && tag[at] != 0 {
        let id = std::str::from_utf8(&tag[at..at + 4]).ok()?;
        let size = &tag[at + 4..at + 8];
        let len = if major == 4 {
            synchsafe(size)
        } else {
            be(size)
        };
        id3_frame(id, tag.get(at + 10..at + 10 + len)?, out)?;
        at += 10 + len;
    }
    Some(())
}

fn trailing(bytes: &[u8], out: &mut Parts, prefix: &str) -> Option<usize> {
    let mut end = bytes.len();
    loop {
        if end >= 128 && &bytes[end - 128..end - 125] == b"TAG" {
            out.add("v1", &bytes[end - 128..end]);
            end -= 128;
            continue;
        }
        if end >= 32 && &bytes[end - 32..end - 24] == b"APETAGEX" {
            let footer = &bytes[end - 32..end];
            let size = le(&footer[12..16]);
            let header = if footer[23] & 0x80 != 0 { 32 } else { 0 };
            let start = end.checked_sub(size + header)?;
            let mut at = start + header;
            for _ in 0..le(&footer[16..20]) {
                let len = le(bytes.get(at..at + 4)?);
                let (name, _) = nul(bytes.get(at + 8..end)?)?;
                let from = at + 9 + name.len();
                let value = bytes.get(from..from + len)?;
                let name = String::from_utf8_lossy(name).to_uppercase();
                if name == "TRACK" || name == "DISC" {
                    let v = String::from_utf8_lossy(value).into_owned();
                    let (number, total) = v.split_once('/').unwrap_or((&v, ""));
                    out.add(format!("{prefix}{name}"), number);
                    if !total.is_empty() {
                        out.add(format!("{prefix}{name}:total"), total);
                    }
                } else if le(bytes.get(at + 4..at + 8)?) == 0 {
                    for v in value.split(|&c| c == 0) {
                        out.add(format!("{prefix}{name}"), v);
                    }
                } else {
                    out.add(format!("{prefix}{name}"), value);
                }
                at = from + len;
            }
            end = start;
            continue;
        }
        return Some(end);
    }
}

fn mp3(bytes: &[u8], out: &mut Parts) -> Option<()> {
    let mut start = 0;
    while bytes.get(start..start + 3) == Some(b"ID3") {
        let len = 10 + synchsafe(bytes.get(start + 6..start + 10)?);
        id3(bytes.get(start..start + len)?, out)?;
        start += len;
        while bytes.get(start) == Some(&0) {
            start += 1;
        }
    }
    let end = trailing(bytes, out, "ape:")?;
    out.sound = bytes.get(start..end)?.to_vec();
    Some(())
}

fn vorbis_comment(entry: &str, out: &mut Parts) -> Option<()> {
    let (name, value) = entry.split_once('=')?;
    let name = name.to_uppercase();
    if name == "METADATA_BLOCK_PICTURE" {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(value)
            .ok()?;
        picture(&raw, out)?;
    } else {
        out.add(name, value);
    }
    Some(())
}

fn picture(block: &[u8], out: &mut Parts) -> Option<()> {
    let kind = be(block.get(0..4)?);
    let mime_len = be(block.get(4..8)?);
    let mime = block.get(8..8 + mime_len)?;
    let mut at = 8 + mime_len;
    let desc_len = be(block.get(at..at + 4)?);
    let desc = block.get(at + 4..at + 4 + desc_len)?;
    at += 4 + desc_len + 16;
    let len = be(block.get(at..at + 4)?);
    let data = block.get(at + 4..at + 4 + len)?;
    out.add(
        format!("PICTURE:{kind}"),
        [mime, b"\0", desc, b"\0", data].concat(),
    );
    Some(())
}

fn comments(block: &[u8], out: &mut Parts) -> Option<()> {
    let vendor = le(block.get(0..4)?);
    let mut at = 4 + vendor;
    let count = le(block.get(at..at + 4)?);
    at += 4;
    for _ in 0..count {
        let len = le(block.get(at..at + 4)?);
        let entry = std::str::from_utf8(block.get(at + 4..at + 4 + len)?).ok()?;
        vorbis_comment(entry, out)?;
        at += 4 + len;
    }
    Some(())
}

fn flac(bytes: &[u8], out: &mut Parts) -> Option<()> {
    let mut start = 0;
    if bytes.starts_with(b"ID3") {
        start = 10 + synchsafe(bytes.get(6..10)?);
        out.add("leading id3", bytes.get(..start)?);
    }
    if bytes.get(start..start + 4)? != b"fLaC" {
        return None;
    }
    let mut at = start + 4;
    loop {
        let head = bytes.get(at..at + 4)?;
        let len = be(&head[1..]);
        let body = bytes.get(at + 4..at + 4 + len)?;
        match head[0] & 0x7F {
            1 => {}
            4 => comments(body, out)?,
            6 => picture(body, out)?,
            kind => out.add(format!("block:{kind}"), body),
        }
        at += 4 + len;
        if head[0] & 0x80 != 0 {
            break;
        }
    }
    let mut end = bytes.len();
    if end >= at + 128 && &bytes[end - 128..end - 125] == b"TAG" {
        out.add("v1", &bytes[end - 128..]);
        end -= 128;
    }
    out.sound = bytes.get(at..end)?.to_vec();
    Some(())
}

fn ogg(bytes: &[u8], out: &mut Parts) -> Option<()> {
    let mut at = 0;
    let mut sequence = 0;
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut packet = Vec::new();
    let mut open = false;
    let mut flags = 0;
    let mut granules = Vec::new();
    while at < bytes.len() {
        let head = bytes.get(at..at + 27)?;
        if &head[..4] != b"OggS" || le(&head[18..22]) != sequence {
            return None;
        }
        if (head[5] & 1 != 0) != open || (head[5] & 2 != 0) != (sequence == 0) {
            return None;
        }
        flags = head[5];
        let lacing = bytes.get(at + 27..at + 27 + usize::from(head[26]))?;
        let len: usize = lacing.iter().map(|&l| usize::from(l)).sum();
        let total = 27 + lacing.len() + len;
        let mut page = bytes.get(at..at + total)?.to_vec();
        let crc = le(&page[22..26]) as u32;
        page[22..26].fill(0);
        if ogg_crc(&page) != crc {
            return None;
        }
        let mut from = 27 + lacing.len();
        for &l in lacing {
            packet.extend_from_slice(&page[from..from + usize::from(l)]);
            from += usize::from(l);
            open = l == 255;
            if !open {
                packets.push(std::mem::take(&mut packet));
            }
        }
        if packets.len() > 3 {
            granules.extend_from_slice(&head[6..14]);
        }
        at += total;
        sequence += 1;
    }
    if open || flags & 4 == 0 || packets.len() < 3 {
        return None;
    }
    let comment = &packets[1];
    let skip = if comment.starts_with(b"OpusTags") {
        8
    } else {
        7
    };
    comments(comment.get(skip..)?, out)?;
    for (n, p) in packets.iter().enumerate() {
        if n != 1 {
            out.sound.extend((p.len() as u32).to_le_bytes());
            out.sound.extend_from_slice(p);
        }
    }
    out.sound.extend(granules);
    Some(())
}

fn atoms(b: &[u8]) -> Option<Vec<(&[u8], &[u8])>> {
    let mut at = 0;
    let mut found = Vec::new();
    while at < b.len() {
        let head = b.get(at..at + 8)?;
        let len = be(&head[..4]);
        if len < 8 {
            return None;
        }
        found.push((&b[at + 4..at + 8], b.get(at + 8..at + len)?));
        at += len;
    }
    Some(found)
}

fn latin1(b: &[u8]) -> String {
    b.iter().map(|&c| char::from(c)).collect()
}

fn ilst(list: &[u8], out: &mut Parts) -> Option<()> {
    for (kind, body) in atoms(list)? {
        let inner = atoms(body)?;
        let mut name = latin1(kind);
        if kind == b"----" {
            let given = inner.iter().find(|a| a.0 == b"name")?.1;
            name = format!("----:{}", String::from_utf8_lossy(given.get(4..)?));
        }
        if !inner.iter().any(|a| a.0 == b"data") {
            out.add(name.clone(), body);
        }
        for (_, data) in inner.iter().filter(|a| a.0 == b"data") {
            let value = data.get(8..)?;
            if kind == b"trkn" || kind == b"disk" {
                let number = be(value.get(2..4)?);
                let total = be(value.get(4..6)?);
                if number > 0 {
                    out.add(name.clone(), number.to_string());
                }
                if total > 0 {
                    out.add(format!("{name}:total"), total.to_string());
                }
            } else {
                out.add(name.clone(), value);
            }
        }
    }
    Some(())
}

struct Table {
    offsets: Vec<usize>,
    sizes: Vec<usize>,
}

fn walk(path: &str, b: &[u8], out: &mut Parts, table: &mut Table) -> Option<()> {
    for (kind, body) in atoms(b)? {
        let name = latin1(kind);
        let here = format!("{path}/{name}");
        match name.as_str() {
            "moov" | "trak" | "mdia" | "minf" | "stbl" | "udta" => {
                walk(&here, body, out, table)?;
            }
            "meta" => walk(&here, body.get(4..)?, out, table)?,
            "ilst" => ilst(body, out)?,
            "stco" | "co64" => {
                let width = if name == "stco" { 4 } else { 8 };
                for n in 0..be(body.get(4..8)?) {
                    table
                        .offsets
                        .push(be(body.get(8 + n * width..8 + (n + 1) * width)?));
                }
            }
            "stsz" => {
                let every = be(body.get(4..8)?);
                let count = be(body.get(8..12)?);
                if count > 1 << 16 {
                    return None;
                }
                for n in 0..count {
                    table.sizes.push(match every {
                        0 => be(body.get(12 + n * 4..16 + n * 4)?),
                        size => size,
                    });
                }
                out.add(here, body);
            }
            "mdat" | "free" => {}
            _ => out.add(here, body),
        }
    }
    Some(())
}

fn mp4(bytes: &[u8], out: &mut Parts) -> Option<()> {
    let mut table = Table {
        offsets: Vec::new(),
        sizes: Vec::new(),
    };
    walk("", bytes, out, &mut table)?;
    if table.offsets.is_empty() || table.offsets.len() != table.sizes.len() {
        return None;
    }
    let audio: Vec<std::ops::Range<usize>> = atoms(bytes)?
        .into_iter()
        .filter(|a| a.0 == b"mdat")
        .map(|(_, body)| {
            let start = body.as_ptr() as usize - bytes.as_ptr() as usize;
            start..start + body.len()
        })
        .collect();
    for (at, len) in table.offsets.into_iter().zip(table.sizes) {
        if !audio.iter().any(|a| a.start <= at && at + len <= a.end) {
            return None;
        }
        out.sound.extend_from_slice(&bytes[at..at + len]);
    }
    Some(())
}

fn padding_cleared(list: &[u8]) -> Vec<u8> {
    let mut out = list.to_vec();
    let mut at = 4;
    while let Some(len) = out.get(at + 4..at + 8).map(le) {
        at += 8 + len;
        if len % 2 == 1 {
            if let Some(pad) = out.get_mut(at) {
                *pad = 0;
            }
            at += 1;
        }
    }
    out
}

fn riff(bytes: &[u8], big: bool, out: &mut Parts) -> Option<()> {
    let size = |b: &[u8]| if big { be(b) } else { le(b) };
    if size(bytes.get(4..8)?) + 8 != bytes.len() {
        return None;
    }
    let mut at = 12;
    while at < bytes.len() {
        let head = bytes.get(at..at + 8)?;
        let len = size(&head[4..]);
        let body = bytes.get(at + 8..at + 8 + len)?;
        match &head[..4] {
            b"data" | b"SSND" => out.sound = body.to_vec(),
            b"id3 " | b"ID3 " => id3(body, out)?,
            b"LIST" => out.add("chunk:LIST", padding_cleared(body)),
            id => out.add(format!("chunk:{}", latin1(id)), body),
        }
        at += 8 + len + (len & 1);
    }
    Some(())
}

pub fn flac_blocks(bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    let mut out = Vec::new();
    let mut at = 4;
    loop {
        let len = usize::from(bytes[at + 1]) << 16
            | usize::from(bytes[at + 2]) << 8
            | usize::from(bytes[at + 3]);
        out.push((bytes[at] & 0x7F, bytes[at + 4..at + 4 + len].to_vec()));
        let last = bytes[at] & 0x80 != 0;
        at += 4 + len;
        if last {
            return out;
        }
    }
}
