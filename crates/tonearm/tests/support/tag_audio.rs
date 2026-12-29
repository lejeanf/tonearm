#![allow(dead_code)]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

use base64::Engine as _;

pub const PNG: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x02, 0x00, 0x00, 0x00, 0x90, 0x77, 0x53,
    0xDE, 0x00, 0x00, 0x00, 0x0C, 0x49, 0x44, 0x41, 0x54, 0x08, 0xD7, 0x63, 0xF8, 0xCF, 0xC0, 0x00,
    0x00, 0x03, 0x01, 0x01, 0x00, 0x18, 0xDD, 0x8D, 0xB0, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E,
    0x44, 0xAE, 0x42, 0x60, 0x82,
];

pub const EVERY: [Kind; 11] = [
    Kind::Mp3V23,
    Kind::Mp3V24,
    Kind::Flac,
    Kind::M4a,
    Kind::M4aSoundFirst,
    Kind::Ogg,
    Kind::Opus,
    Kind::Wav,
    Kind::Aiff,
    Kind::Ape,
    Kind::WavPack,
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Mp3V23,
    Mp3V24,
    Flac,
    M4a,
    M4aSoundFirst,
    Ogg,
    Opus,
    Wav,
    Aiff,
    Ape,
    WavPack,
}

impl Kind {
    pub fn file(self) -> &'static str {
        match self {
            Self::Mp3V23 | Self::Mp3V24 => "a.mp3",
            Self::Flac => "a.flac",
            Self::M4a | Self::M4aSoundFirst => "a.m4a",
            Self::Ogg => "a.ogg",
            Self::Opus => "a.opus",
            Self::Wav => "a.wav",
            Self::Aiff => "a.aiff",
            Self::Ape => "a.ape",
            Self::WavPack => "a.wv",
        }
    }

    pub fn build(self, sound: usize) -> Vec<u8> {
        match self {
            Self::Mp3V23 => mp3(3, sound),
            Self::Mp3V24 => mp3(4, sound),
            Self::Flac => flac(&vorbis_list(), sound),
            Self::M4a => m4a(sound, false, false, true),
            Self::M4aSoundFirst => m4a(sound, true, false, true),
            Self::Ogg => ogg(false, &vorbis_list(), sound),
            Self::Opus => ogg(true, &vorbis_list(), sound),
            Self::Wav => wav(Some(&id3v2(3, &id3_frames(3))), sound),
            Self::Aiff => aiff(Some(&id3v2(3, &id3_frames(3))), sound),
            Self::Ape => ape(b"MAC ", sound),
            Self::WavPack => ape(b"wvpk", sound),
        }
    }

    pub fn bytes(self) -> Vec<u8> {
        self.build(1500)
    }

    pub fn untagged(self) -> Vec<u8> {
        let magic_and_sound = |magic: &[u8]| [magic, &noise(7, 1500)].concat();
        match self {
            Self::Mp3V23 | Self::Mp3V24 => mpeg(1500),
            Self::Flac => flac(&[], 1500),
            Self::M4a => m4a(1500, false, false, false),
            Self::M4aSoundFirst => m4a(1500, true, false, false),
            Self::Ogg => ogg(false, &[], 1500),
            Self::Opus => ogg(true, &[], 1500),
            Self::Wav => wav(None, 1500),
            Self::Aiff => aiff(None, 1500),
            Self::Ape => magic_and_sound(b"MAC "),
            Self::WavPack => magic_and_sound(b"wvpk"),
        }
    }
}

pub fn noise(seed: u64, len: usize) -> Vec<u8> {
    let mut rng = Rng(seed);
    (0..len).map(|_| (rng.next() % 251) as u8).collect()
}

pub struct Rng(pub u64);

impl Rng {
    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
}

pub struct Folder(PathBuf);

impl Folder {
    pub fn new(name: &str) -> Self {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        let at = std::env::temp_dir().join(format!(
            "tonearm-tags-{name}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&at).expect("folder");
        Self(at)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    pub fn put(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let at = self.0.join(name);
        std::fs::write(&at, bytes).expect("fixture");
        at
    }

    pub fn names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(&self.0)
            .expect("list")
            .map(|e| e.expect("entry").file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o755));
        }
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

pub fn synchsafe(n: usize) -> [u8; 4] {
    [21, 14, 7, 0].map(|s| ((n >> s) & 0x7F) as u8)
}

pub fn frame(version: u8, id: &str, body: &[u8]) -> Vec<u8> {
    let mut v = id.as_bytes().to_vec();
    if version == 4 {
        v.extend(synchsafe(body.len()));
    } else {
        v.extend((body.len() as u32).to_be_bytes());
    }
    v.extend([0, 0]);
    v.extend(body);
    v
}

pub fn text(version: u8, value: &str) -> Vec<u8> {
    if version == 4 {
        [&[3], value.as_bytes()].concat()
    } else {
        let mut v = vec![1, 0xFF, 0xFE];
        v.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
        v
    }
}

pub fn latin(value: &str) -> Vec<u8> {
    [&[0], value.as_bytes()].concat()
}

pub fn id3_frames(version: u8) -> Vec<u8> {
    let mut apic = b"\x00image/png\x00\x03front\x00".to_vec();
    apic.extend(PNG);
    let year = if version == 4 { "TDRC" } else { "TYER" };
    [
        frame(version, "TIT2", &text(version, "Old title")),
        frame(version, "TPE1", &text(version, "Old artist")),
        frame(version, "TPE2", &text(version, "Old album artist")),
        frame(version, "TALB", &text(version, "Old album")),
        frame(version, "TRCK", &latin("3/12")),
        frame(version, "TPOS", &latin("1/2")),
        frame(version, year, &latin("1984")),
        frame(version, "TCON", &latin("Old genre")),
        frame(version, "TCOM", &text(version, "A composer")),
        frame(version, "TSSE", &latin("an encoder")),
        frame(version, "APIC", &apic),
        frame(version, "COMM", b"\x00engnote\x00a comment"),
        frame(version, "PRIV", b"example.owner\x00\x01\x02\x03"),
        frame(version, "TXXX", b"\x00MY RATING\x00five"),
        frame(version, "UFID", b"http://example.lan\x00abc"),
    ]
    .concat()
}

pub fn id3v2(version: u8, frames: &[u8]) -> Vec<u8> {
    let mut body = frames.to_vec();
    body.extend([0; 32]);
    let mut v = vec![b'I', b'D', b'3', version, 0, 0];
    v.extend(synchsafe(body.len()));
    v.extend(body);
    v
}

pub fn short_frame(id: &str, body: &[u8]) -> Vec<u8> {
    let mut v = id.as_bytes().to_vec();
    v.extend(&(body.len() as u32).to_be_bytes()[1..]);
    v.extend(body);
    v
}

pub fn mpeg(len: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for n in 0..len.div_ceil(417).max(4) {
        v.extend([0xFF, 0xFB, 0x90, 0x64]);
        v.extend(noise(n as u64 + 1, 413));
    }
    v
}

pub fn mp3(version: u8, sound: usize) -> Vec<u8> {
    let mut v = id3v2(version, &id3_frames(version));
    v.extend(mpeg(sound));
    v
}

pub fn id3v1(title: &str) -> Vec<u8> {
    let mut v = b"TAG".to_vec();
    for (value, width) in [
        (title, 30),
        ("v1 artist", 30),
        ("v1 album", 30),
        ("1970", 4),
    ] {
        let mut field = value.as_bytes().to_vec();
        field.resize(width, 0);
        v.extend(field);
    }
    v.extend([0; 30]);
    v.push(12);
    v
}

pub fn ape_item(key: &str, value: &[u8], binary: bool) -> Vec<u8> {
    let mut v = (value.len() as u32).to_le_bytes().to_vec();
    v.extend(if binary { 2u32 } else { 0 }.to_le_bytes());
    v.extend(key.as_bytes());
    v.push(0);
    v.extend(value);
    v
}

pub fn ape_tag(items: &[Vec<u8>]) -> Vec<u8> {
    let body = items.concat();
    let edge = |flags: u32| {
        let mut v = b"APETAGEX".to_vec();
        v.extend(2000u32.to_le_bytes());
        v.extend((body.len() as u32 + 32).to_le_bytes());
        v.extend((items.len() as u32).to_le_bytes());
        v.extend(flags.to_le_bytes());
        v.extend([0; 8]);
        v
    };
    let mut v = edge(0xA000_0000);
    v.extend(&body);
    v.extend(edge(0x8000_0000));
    v
}

pub fn ape_items() -> Vec<Vec<u8>> {
    let cover = [b"front.png\x00".as_slice(), PNG].concat();
    vec![
        ape_item("Title", b"Old title", false),
        ape_item("Artist", b"Old artist", false),
        ape_item("Album Artist", b"Old album artist", false),
        ape_item("Album", b"Old album", false),
        ape_item("Track", b"3/12", false),
        ape_item("Disc", b"1/2", false),
        ape_item("Year", b"1984", false),
        ape_item("Genre", b"Old genre", false),
        ape_item("MY RATING", b"five", false),
        ape_item("Cover Art (Front)", &cover, true),
    ]
}

pub fn ape(magic: &[u8; 4], sound: usize) -> Vec<u8> {
    let mut v = magic.to_vec();
    v.extend(noise(7, sound.max(64)));
    v.extend(ape_tag(&ape_items()));
    v
}

pub fn vorbis_list() -> Vec<(String, String)> {
    let mut picture = 3u32.to_be_bytes().to_vec();
    picture.extend(9u32.to_be_bytes());
    picture.extend(b"image/png");
    picture.extend(5u32.to_be_bytes());
    picture.extend(b"front");
    for n in [1u32, 1, 24, 0] {
        picture.extend(n.to_be_bytes());
    }
    picture.extend((PNG.len() as u32).to_be_bytes());
    picture.extend(PNG);
    [
        ("TITLE", "Old title"),
        ("ARTIST", "Old artist"),
        ("ALBUMARTIST", "Old album artist"),
        ("ALBUM", "Old album"),
        ("TRACKNUMBER", "3"),
        ("TRACKTOTAL", "12"),
        ("DISCNUMBER", "1"),
        ("DISCTOTAL", "2"),
        ("DATE", "1984"),
        ("GENRE", "Old genre"),
        ("COMPOSER", "A composer"),
        ("PERFORMER", "One player"),
        ("PERFORMER", "Another player"),
        ("MY RATING", "five"),
        ("REPLAYGAIN_TRACK_GAIN", "-6.50 dB"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v.to_owned()))
    .chain([(
        "METADATA_BLOCK_PICTURE".to_owned(),
        base64::engine::general_purpose::STANDARD.encode(picture),
    )])
    .collect()
}

pub fn comment_block(list: &[(String, String)]) -> Vec<u8> {
    let mut v = 4u32.to_le_bytes().to_vec();
    v.extend(b"test");
    v.extend((list.len() as u32).to_le_bytes());
    for (key, value) in list {
        let c = format!("{key}={value}");
        v.extend((c.len() as u32).to_le_bytes());
        v.extend(c.as_bytes());
    }
    v
}

pub fn flac_block(kind: u8, last: bool, body: &[u8]) -> Vec<u8> {
    let mut v = vec![kind | if last { 0x80 } else { 0 }];
    v.extend(&(body.len() as u32).to_be_bytes()[1..]);
    v.extend(body);
    v
}

pub fn cover_block(kind: u32, label: &[u8], words: &str, data: &[u8]) -> Vec<u8> {
    let mut v = kind.to_be_bytes().to_vec();
    for part in [label, words.as_bytes()] {
        v.extend((part.len() as u32).to_be_bytes());
        v.extend(part);
    }
    for n in [300u32, 300, 24, 0, data.len() as u32] {
        v.extend(n.to_be_bytes());
    }
    v.extend(data);
    v
}

pub fn flac_of(blocks: &[(u8, Vec<u8>)], sound: usize) -> Vec<u8> {
    let mut v = b"fLaC".to_vec();
    v.extend(flac_block(0, false, &streaminfo()));
    for (i, (kind, body)) in blocks.iter().enumerate() {
        v.extend(flac_block(*kind, i + 1 == blocks.len(), body));
    }
    v.extend([0xFF, 0xF8, 0xC4, 0x08]);
    v.extend(noise(11, sound.max(64)));
    v
}

pub fn streaminfo() -> Vec<u8> {
    let mut v = vec![0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0];
    v.extend([0x01, 0xF4, 0x00, 0xF0, 0, 0, 0, 0]);
    v.extend([0xAB; 16]);
    v
}

pub fn flac(list: &[(String, String)], sound: usize) -> Vec<u8> {
    let (pictures, comments): (Vec<_>, Vec<_>) = list
        .iter()
        .cloned()
        .partition(|(k, _)| k == "METADATA_BLOCK_PICTURE");
    let mut v = b"fLaC".to_vec();
    v.extend(flac_block(0, false, &streaminfo()));
    v.extend(flac_block(2, false, b"testan application block"));
    v.extend(flac_block(4, false, &comment_block(&comments)));
    for (_, value) in pictures {
        let raw = base64::engine::general_purpose::STANDARD
            .decode(value)
            .expect("picture");
        v.extend(flac_block(6, false, &raw));
    }
    v.extend(flac_block(1, true, &[0; 64]));
    v.extend([0xFF, 0xF8, 0xC4, 0x08]);
    v.extend(noise(11, sound.max(64)));
    v
}

pub fn ogg_crc(page: &[u8]) -> u32 {
    let mut crc = 0u32;
    for &b in page {
        crc ^= u32::from(b) << 24;
        for _ in 0..8 {
            crc = (crc << 1)
                ^ if crc & 0x8000_0000 != 0 {
                    0x04C1_1DB7
                } else {
                    0
                };
        }
    }
    crc
}

fn ogg_page(packets: &[&[u8]], flags: u8, granule: u64, sequence: u32) -> Vec<u8> {
    let mut lacing = Vec::new();
    for p in packets {
        lacing.extend(std::iter::repeat_n(255u8, p.len() / 255));
        lacing.push((p.len() % 255) as u8);
    }
    let mut v = b"OggS\x00".to_vec();
    v.push(flags);
    v.extend(granule.to_le_bytes());
    v.extend(0x1234_5678u32.to_le_bytes());
    v.extend(sequence.to_le_bytes());
    v.extend([0; 4]);
    v.push(u8::try_from(lacing.len()).expect("page too large"));
    v.extend(lacing);
    for p in packets {
        v.extend(*p);
    }
    let crc = ogg_crc(&v);
    v[22..26].copy_from_slice(&crc.to_le_bytes());
    v
}

pub fn ogg(opus: bool, list: &[(String, String)], sound: usize) -> Vec<u8> {
    let (ident, comment, setup) = if opus {
        let mut ident = b"OpusHead\x01\x02\x38\x01".to_vec();
        ident.extend(48_000u32.to_le_bytes());
        ident.extend([0, 0, 0]);
        let mut comment = b"OpusTags".to_vec();
        comment.extend(comment_block(list));
        (ident, comment, None)
    } else {
        let mut ident = b"\x01vorbis".to_vec();
        ident.extend(0u32.to_le_bytes());
        ident.push(2);
        ident.extend(44_100u32.to_le_bytes());
        for n in [0i32, 128_000, 0] {
            ident.extend(n.to_le_bytes());
        }
        ident.extend([0xB8, 1]);
        let mut comment = b"\x03vorbis".to_vec();
        comment.extend(comment_block(list));
        comment.push(1);
        let setup = [b"\x05vorbis".as_slice(), &noise(13, 300)].concat();
        (ident, comment, Some(setup))
    };
    let mut v = ogg_page(&[&ident], 2, 0, 0);
    let mut headers: Vec<&[u8]> = vec![&comment];
    if let Some(setup) = &setup {
        headers.push(setup);
    }
    v.extend(ogg_page(&headers, 0, 0, 1));
    let pages = sound.div_ceil(4000).max(2);
    for n in 0..pages {
        let packet = noise(100 + n as u64, sound.div_ceil(pages));
        let flags = if n + 1 == pages { 4 } else { 0 };
        v.extend(ogg_page(
            &[&packet],
            flags,
            (n as u64 + 1) * 960,
            n as u32 + 2,
        ));
    }
    v
}

pub fn atom(kind: &[u8], body: &[u8]) -> Vec<u8> {
    let mut v = (body.len() as u32 + 8).to_be_bytes().to_vec();
    v.extend(kind);
    v.extend(body);
    v
}

pub fn data(kind: u32, value: &[u8]) -> Vec<u8> {
    let mut v = kind.to_be_bytes().to_vec();
    v.extend([0; 4]);
    v.extend(value);
    atom(b"data", &v)
}

pub fn free_form(name: &str, value: &str) -> Vec<u8> {
    let body = [
        atom(b"mean", b"\0\0\0\0com.apple.iTunes"),
        atom(b"name", &[&[0; 4], name.as_bytes()].concat()),
        data(1, value.as_bytes()),
    ]
    .concat();
    atom(b"----", &body)
}

pub fn ilst() -> Vec<u8> {
    let named = |kind: &[u8], value: &str| atom(kind, &data(1, value.as_bytes()));
    [
        named(b"\xA9nam", "Old title"),
        named(b"\xA9ART", "Old artist"),
        named(b"aART", "Old album artist"),
        named(b"\xA9alb", "Old album"),
        named(b"\xA9day", "1984"),
        named(b"\xA9gen", "Old genre"),
        named(b"\xA9wrt", "A composer"),
        atom(b"trkn", &data(0, &[0, 0, 0, 3, 0, 12, 0, 0])),
        atom(b"disk", &data(0, &[0, 0, 0, 1, 0, 2])),
        atom(b"cpil", &data(21, &[1])),
        atom(b"covr", &data(14, PNG)),
        free_form("MY RATING", "five"),
    ]
    .concat()
}

pub enum Meta {
    Udta(Vec<u8>),
    Moov(Vec<u8>),
    Missing,
}

pub fn m4a(sound: usize, sound_first: bool, wide: bool, tagged: bool) -> Vec<u8> {
    let meta = if tagged {
        Meta::Udta(ilst())
    } else {
        Meta::Missing
    };
    m4a_of(sound, sound_first, wide, meta)
}

pub fn m4a_of(sound: usize, sound_first: bool, wide: bool, place: Meta) -> Vec<u8> {
    let samples = noise(17, sound.max(64));
    let ftyp = atom(b"ftyp", b"M4A \0\0\0\0M4A mp42isom");
    let moov = |offset: u64| {
        let table = if wide {
            let mut t = vec![0, 0, 0, 0, 0, 0, 0, 1];
            t.extend(offset.to_be_bytes());
            atom(b"co64", &t)
        } else {
            let mut t = vec![0, 0, 0, 0, 0, 0, 0, 1];
            t.extend((offset as u32).to_be_bytes());
            atom(b"stco", &t)
        };
        let mut sizes = vec![0; 4];
        sizes.extend((samples.len() as u32).to_be_bytes());
        sizes.extend(1u32.to_be_bytes());
        let stbl = [
            atom(b"stsd", &[0; 8]),
            atom(b"stts", &[0; 8]),
            atom(b"stsc", &[0; 8]),
            atom(b"stsz", &sizes),
            table,
        ]
        .concat();
        let mut hdlr = vec![0; 8];
        hdlr.extend(b"soun");
        hdlr.extend([0; 13]);
        let mdia = [
            atom(b"mdhd", &[0; 24]),
            atom(b"hdlr", &hdlr),
            atom(b"minf", &atom(b"stbl", &stbl)),
        ]
        .concat();
        let trak = [atom(b"tkhd", &[0; 84]), atom(b"mdia", &mdia)].concat();
        let meta = |items: &[u8]| {
            let mut hdlr = vec![0; 8];
            hdlr.extend(b"mdirappl");
            hdlr.extend([0; 9]);
            let body = [vec![0; 4], atom(b"hdlr", &hdlr), atom(b"ilst", items)].concat();
            atom(b"meta", &body)
        };
        let chapters = atom(b"chpl", b"chapters kept here");
        let (beside, udta) = match &place {
            Meta::Udta(items) => (Vec::new(), [meta(items), chapters].concat()),
            Meta::Moov(items) => (meta(items), chapters),
            Meta::Missing => (Vec::new(), chapters),
        };
        let body = [
            atom(b"mvhd", &[0; 100]),
            atom(b"trak", &trak),
            beside,
            atom(b"udta", &udta),
        ]
        .concat();
        atom(b"moov", &body)
    };
    let mdat = atom(b"mdat", &samples);
    if sound_first {
        let offset = ftyp.len() as u64 + 8;
        [ftyp, mdat, moov(offset)].concat()
    } else {
        let offset = (ftyp.len() + moov(0).len() + 8) as u64;
        [ftyp, moov(offset), mdat].concat()
    }
}

fn chunk(id: &[u8; 4], body: &[u8], big: bool) -> Vec<u8> {
    let mut v = id.to_vec();
    let len = body.len() as u32;
    v.extend(if big {
        len.to_be_bytes()
    } else {
        len.to_le_bytes()
    });
    v.extend(body);
    if body.len() % 2 == 1 {
        v.push(0);
    }
    v
}

pub fn wav(id3: Option<&[u8]>, sound: usize) -> Vec<u8> {
    let mut fmt = Vec::new();
    for n in [1u16, 1] {
        fmt.extend(n.to_le_bytes());
    }
    fmt.extend(8000u32.to_le_bytes());
    fmt.extend(16_000u32.to_le_bytes());
    for n in [2u16, 16] {
        fmt.extend(n.to_le_bytes());
    }
    let info = [
        b"INFO".to_vec(),
        chunk(b"INAM", b"Old title\0", false),
        chunk(b"IART", b"Old artist\0", false),
    ]
    .concat();
    let mut body = [
        b"WAVE".to_vec(),
        chunk(b"fmt ", &fmt, false),
        chunk(b"bext", b"broadcast extension, odd.", false),
        chunk(b"data", &noise(19, sound.max(64) & !1), false),
        chunk(b"LIST", &info, false),
    ]
    .concat();
    if let Some(id3) = id3 {
        body.extend(chunk(b"id3 ", id3, false));
    }
    chunk(b"RIFF", &body, false)
}

pub fn aiff(id3: Option<&[u8]>, sound: usize) -> Vec<u8> {
    let mut comm = 1u16.to_be_bytes().to_vec();
    comm.extend((sound as u32 / 2).to_be_bytes());
    comm.extend(16u16.to_be_bytes());
    comm.extend([0x40, 0x0B, 0xFA, 0, 0, 0, 0, 0, 0, 0]);
    let mut ssnd = vec![0; 8];
    ssnd.extend(noise(23, sound.max(64) & !1));
    let mut body = [
        b"AIFF".to_vec(),
        chunk(b"COMM", &comm, true),
        chunk(b"NAME", b"Old name", true),
        chunk(b"APPL", b"testodd.", true),
        chunk(b"SSND", &ssnd, true),
    ]
    .concat();
    if let Some(id3) = id3 {
        body.extend(chunk(b"ID3 ", id3, true));
    }
    chunk(b"FORM", &body, true)
}

pub fn all_pass(failures: &[String]) {
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

pub fn folder_with(name: &str, kind: Kind, bytes: &[u8]) -> (Folder, PathBuf) {
    let folder = Folder::new(name);
    let path = folder.put(kind.file(), bytes);
    (folder, path)
}
