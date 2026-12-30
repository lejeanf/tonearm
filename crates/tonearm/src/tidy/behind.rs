use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};

use super::sound::{self, read_at};
use super::tags::{Field, Values};

const LARGEST: u64 = 32 << 20;
const FRAME: usize = 32;
const PLAYERS_READ: [&str; 21] = [
    "title",
    "artist",
    "artistsort",
    "album",
    "albumsort",
    "albumartist",
    "album artist",
    "albumartistsort",
    "track",
    "disc",
    "date",
    "year",
    "genre",
    "composer",
    "performer",
    "comment",
    "label",
    "musicbrainz_artistid",
    "musicbrainz_albumid",
    "musicbrainz_albumartistid",
    "musicbrainz_trackid",
];

pub fn first_version(f: &mut File) -> std::io::Result<Values> {
    let len = f.metadata()?.len();
    let mut b = [0; 128];
    if len < 128 || read_at(f, len - 128, &mut b)? < 128 || &b[..3] != b"TAG" {
        return Ok(Vec::new());
    }
    let text = |b: &[u8]| {
        let said = b.split(|c| *c == 0).next().unwrap_or_default();
        let said: String = said.iter().map(|c| char::from(*c)).collect();
        said.trim().to_owned()
    };
    let track = match b[125..127] {
        [0, n] if n > 0 => n.to_string(),
        _ => String::new(),
    };
    let year = text(&b[93..97]);
    let dated = year.len() == 4 && year.bytes().all(|c| c.is_ascii_digit());
    let genre = lofty::id3::v1::GENRES.get(usize::from(b[127]));
    Ok([
        (Field::Title, text(&b[3..33])),
        (Field::Artist, text(&b[33..63])),
        (Field::Album, text(&b[63..93])),
        (Field::Year, if dated { year } else { String::new() }),
        (Field::Track, track),
        (Field::Genre, genre.copied().unwrap_or_default().to_owned()),
    ]
    .into_iter()
    .filter(|(_, said)| said.chars().any(|c| c != '0'))
    .map(|(field, said)| (field, vec![said]))
    .collect())
}

struct Item {
    key: String,
    whole: Vec<u8>,
}

impl Item {
    fn text(&self) -> String {
        let value = &self.whole[8 + self.key.len() + 1..];
        String::from_utf8_lossy(value).into_owned()
    }
}

fn number(b: &[u8], at: usize) -> usize {
    b.get(at..at + 4)
        .map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn items(mut b: &[u8], count: usize) -> Option<Vec<Item>> {
    let mut out = Vec::new();
    for _ in 0..count {
        let key = b.get(8..)?.iter().position(|c| *c == 0)?;
        let whole = b.get(..(8 + key + 1).checked_add(number(b, 0))?)?;
        out.push(Item {
            key: std::str::from_utf8(&whole[8..8 + key]).ok()?.to_owned(),
            whole: whole.to_vec(),
        });
        b = &b[whole.len()..];
    }
    b.is_empty().then_some(out)
}

fn names(field: Field) -> &'static [&'static str] {
    match field {
        Field::Title => &["Title"],
        Field::Artist => &["Artist"],
        Field::AlbumArtist => &["Album Artist", "AlbumArtist"],
        Field::Album => &["Album"],
        Field::Track => &["Track"],
        Field::Disc => &["Disc"],
        Field::Year => &["Year", "Date"],
        Field::Genre => &["Genre"],
        Field::MbTrack => &["MUSICBRAINZ_TRACKID"],
        Field::MbAlbum => &["MUSICBRAINZ_ALBUMID"],
        Field::MbArtist => &["MUSICBRAINZ_ALBUMARTISTID"],
    }
}

fn says(item: &Item, names: &[&str]) -> bool {
    names.iter().any(|n| item.key.eq_ignore_ascii_case(n))
}

fn edited(old: Vec<Item>, edits: &Values) -> Vec<Item> {
    let mut out = old;
    for (field, new) in edits {
        let names = names(*field);
        let at = out.iter().position(|i| says(i, names));
        let total = at
            .filter(|_| matches!(field, Field::Track | Field::Disc))
            .and_then(|at| Some(out[at].text().split_once('/')?.1.to_owned()));
        out.retain(|i| !says(i, names));
        if new.is_empty() {
            continue;
        }
        let mut value = new.join("\0");
        if let Some(total) = total {
            value = format!("{value}/{total}");
        }
        let key = names[0].to_owned();
        let whole = [
            &(value.len() as u32).to_le_bytes()[..],
            &[0; 4],
            key.as_bytes(),
            &[0],
            value.as_bytes(),
        ]
        .concat();
        out.insert(at.unwrap_or(out.len()).min(out.len()), Item { key, whole });
    }
    out
}

pub fn follow(file: &mut File, edits: &Values) -> std::io::Result<bool> {
    let Some(at) = sound::ape_behind(file)? else {
        return Ok(false);
    };
    let end = file.metadata()?.len();
    if end - at.start > LARGEST {
        return Ok(false);
    }
    let mut block = vec![0; (at.end - at.start) as usize];
    read_at(file, at.start, &mut block)?;
    let foot = block.len() - FRAME;
    let mut footer = block[foot..].to_vec();
    let headed = number(&footer, 20) & 0x8000_0000 != 0;
    let first = if headed { FRAME } else { 0 };
    let Some(old) = block
        .get(first..foot)
        .and_then(|b| items(b, number(&footer, 16)))
    else {
        return Ok(false);
    };
    if !old.iter().any(|i| says(i, &PLAYERS_READ)) {
        return Ok(false);
    }
    let new = edited(old, edits);
    let body: Vec<u8> = new.iter().flat_map(|i| i.whole.iter().copied()).collect();
    footer[12..16].copy_from_slice(&((body.len() + FRAME) as u32).to_le_bytes());
    footer[16..20].copy_from_slice(&(new.len() as u32).to_le_bytes());
    let mut made = Vec::new();
    if headed {
        let mut header = footer.clone();
        header[23] |= 0x20;
        made.extend(header);
    }
    made.extend(body);
    made.extend(footer);
    file.seek(SeekFrom::Start(at.end))?;
    file.read_to_end(&mut made)?;
    file.seek(SeekFrom::Start(at.start))?;
    file.write_all(&made)?;
    file.set_len(at.start + made.len() as u64)?;
    Ok(true)
}
