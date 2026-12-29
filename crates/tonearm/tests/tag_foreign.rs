#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;

use audio::{Kind, PNG, all_pass, cover_block, folder_with, latin, short_frame};
use inspect::{flac_blocks, parts};
use tonearm::fileerror::FileError;
use tonearm::tidy::tags::{self, Field, Values};

const ARTIST_ID: &str = "11111111-2222-4333-8444-555555555555";

fn artist() -> Values {
    vec![
        (Field::AlbumArtist, vec!["The Example Band".to_owned()]),
        (Field::MbArtist, vec![ARTIST_ID.to_owned()]),
    ]
}

fn comments() -> Vec<u8> {
    let list = [
        ("TITLE", "Paper Moon"),
        ("ARTIST", "The Example Band"),
        ("ALBUM", "First Light"),
        ("TRACKNUMBER", "03"),
        ("DATE", "2000"),
    ];
    audio::comment_block(&list.map(|(k, v)| (k.to_owned(), v.to_owned())))
}

fn flac_with(others: Vec<(u8, Vec<u8>)>) -> Vec<u8> {
    let blocks = [vec![(4, comments())], others, vec![(1, vec![0; 64])]].concat();
    audio::flac_of(&blocks, 1500)
}

fn untouched(bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
    flac_blocks(bytes)
        .into_iter()
        .filter(|b| !matches!(b.0, 1 | 4))
        .collect()
}

fn takes_an_artist(name: &str, bytes: &[u8], failures: &mut Vec<String>) {
    let (_folder, path) = folder_with("foreign", Kind::Flac, bytes);
    if let Err(e) = tags::write(&path, &artist()) {
        failures.push(format!("{name}: {e:?}"));
        return;
    }
    let after = std::fs::read(&path).expect("read");
    if untouched(&after) != untouched(bytes) {
        failures.push(format!("{name}: a block changed"));
    }
    let (was, is) = (parts(Kind::Flac, bytes), parts(Kind::Flac, &after));
    let (was, is) = (was.expect("fixture"), is.expect("written"));
    if is.sound != was.sound {
        failures.push(format!("{name}: the sound changed"));
    }
    let named = ["ALBUMARTIST", "MUSICBRAINZ_ALBUMARTISTID"];
    if is.without(&named) != was.without(&named) {
        failures.push(format!("{name}: another tag changed"));
    }
    if is.of(named[0]) != ["The Example Band"] || is.of(named[1]) != [ARTIST_ID] {
        failures.push(format!("{name}: the new values are not there"));
    }
}

#[test]
fn a_cover_comes_back_byte_for_byte_whatever_its_label() {
    let labels: [&[u8]; 16] = [
        b"image/jpeg",
        b"image/jpg",
        b"image/JPG",
        b"image/JPEG",
        b"IMAGE/JPEG",
        b"image/jpeg\0",
        b"image/pjpeg",
        b"image/png",
        b"image/PNG",
        b"image/x-png",
        b"image/webp",
        b"image/",
        b"JPG",
        b" image/jpeg",
        b"",
        b"-->",
    ];
    let mut failures = Vec::new();
    for label in labels {
        let bytes = flac_with(vec![(6, cover_block(3, label, "", PNG))]);
        takes_an_artist(
            &String::from_utf8_lossy(label).escape_debug().to_string(),
            &bytes,
            &mut failures,
        );
    }
    all_pass(&failures);
}

#[test]
fn every_block_beside_the_comments_comes_back_byte_for_byte() {
    let odd = || cover_block(3, b"image/jpg", "", PNG);
    let trailing = [odd(), vec![0, 0, 7, 0]].concat();
    let cases = [
        ("bytes after the picture", vec![(6, trailing)]),
        (
            "two covers",
            vec![
                (6, cover_block(4, b"image/PNG", "back", PNG)),
                (6, cover_block(3, b"image/jpg", "front", &PNG[..40])),
            ],
        ),
        ("the same cover twice", vec![(6, odd()), (6, odd())]),
        (
            "no kind the format names",
            vec![(6, cover_block(21, b"image/jpg", "", PNG))],
        ),
        (
            "an application, a cue sheet and seek points around it",
            vec![
                (2, b"testdata".to_vec()),
                (6, odd()),
                (5, vec![0; 397]),
                (3, vec![1; 36]),
            ],
        ),
        (
            "blocks of kinds the format does not know",
            vec![(126, b"abc".to_vec()), (6, odd()), (20, b"def".to_vec())],
        ),
    ];
    let mut failures = Vec::new();
    for (name, blocks) in cases {
        takes_an_artist(name, &flac_with(blocks), &mut failures);
    }
    let before = [(6, odd()), (4, comments())];
    takes_an_artist(
        "a cover before the comments, no padding",
        &audio::flac_of(&before, 1500),
        &mut failures,
    );
    let lead = audio::id3v2(3, &audio::frame(3, "TIT2", &latin("In front")));
    let (_folder, path) = folder_with(
        "foreign",
        Kind::Flac,
        &[lead.clone(), flac_with(vec![(6, odd())])].concat(),
    );
    assert_eq!(tags::write(&path, &artist()), Ok(()), "behind an ID3 tag");
    let after = std::fs::read(&path).expect("read");
    assert_eq!(after[..lead.len()], lead);
    assert_eq!(untouched(&after[lead.len()..])[1], (6, odd()));
    all_pass(&failures);
}

#[test]
fn a_number_in_the_comments_keeps_its_spelling() {
    let mut failures = Vec::new();
    for value in [
        "03", "03/12", "3/12", "003", "A1", "0", "3/", "/12", "3 of 12",
    ] {
        let mut list = audio::vorbis_list();
        list.retain(|(k, _)| !matches!(k.as_str(), "TRACKNUMBER" | "TRACKTOTAL" | "DISCNUMBER"));
        list.push(("TRACKNUMBER".to_owned(), value.to_owned()));
        list.push(("DISCNUMBER".to_owned(), value.to_owned()));
        for (kind, bytes) in [
            (Kind::Flac, audio::flac(&list, 1500)),
            (Kind::Ogg, audio::ogg(false, &list, 1500)),
            (Kind::Opus, audio::ogg(true, &list, 1500)),
        ] {
            let (_folder, path) = folder_with("foreign", kind, &bytes);
            let done = tags::write(&path, &artist());
            let after = parts(kind, &std::fs::read(&path).expect("read")).expect("parses");
            let is = (after.of("TRACKNUMBER"), after.of("DISCNUMBER"));
            if done != Ok(()) || is != (vec![value.to_owned()], vec![value.to_owned()]) {
                failures.push(format!("{kind:?} {value}: {done:?} {is:?}"));
            }
        }
    }
    all_pass(&failures);
}

fn itunes(track: &[u8], disc: &[u8]) -> Vec<u8> {
    let frames = [
        short_frame("TT2", &latin("Paper Moon\0")),
        short_frame("TP1", &latin("The Example Band\0")),
        short_frame("TAL", &latin("First Light\0")),
        short_frame("TRK", track),
        short_frame("TPA", disc),
        short_frame("TYE", &latin("2006\0")),
        short_frame("TCO", &latin("Electronic\0")),
        short_frame("TEN", &latin("iTunes v7.0\0")),
        short_frame("COM", b"\0engiTunNORM\0 000002A3 000002B1"),
        short_frame("PIC", &[b"\0PNG\x03\0", PNG].concat()),
    ]
    .concat();
    [audio::id3v2(2, &frames), audio::mpeg(1500)].concat()
}

#[test]
fn an_id3v22_tag_keeps_every_frame_and_the_spelling_of_its_numbers() {
    let mut failures = Vec::new();
    for value in [
        "1", "01", "1/4", "01/04", "1/04", "01/4", "001", "0", "A1", "1/",
    ] {
        let bytes = itunes(&latin(value), &latin(&format!("{value}\0")));
        let (_folder, path) = folder_with("foreign", Kind::Mp3V24, &bytes);
        if let Err(e) = tags::write(&path, &artist()) {
            failures.push(format!("{value}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        assert_eq!(after[3], 4, "saved as ID3v2.4");
        let after = parts(Kind::Mp3V24, &after).expect("parses");
        let (number, total) = value.split_once('/').unwrap_or((value, ""));
        let mut wanted = vec![
            ("TIT2", "Paper Moon"),
            ("TPE1", "The Example Band"),
            ("TPE2", "The Example Band"),
            ("TALB", "First Light"),
            ("TRCK", number),
            ("TPOS", number),
            ("date", "2006"),
            ("TCON", "Electronic"),
            ("TENC", "iTunes v7.0"),
            ("COMM:eng:iTunNORM", " 000002A3 000002B1"),
            ("TXXX:MusicBrainz Album Artist Id", ARTIST_ID),
        ];
        if !total.is_empty() {
            wanted.extend([("TRCK:total", total), ("TPOS:total", total)]);
        }
        for (name, text) in wanted {
            if after.of(name) != [text] {
                failures.push(format!("{value}: {name} is {:?}", after.of(name)));
            }
        }
        let cover = after.items.iter().find(|i| i.0 == "APIC:3");
        if !cover.is_some_and(|c| c.1.ends_with(PNG)) {
            failures.push(format!("{value}: no cover"));
        }
        if after.sound
            != parts(Kind::Mp3V24, &audio::mpeg(1500))
                .expect("sound")
                .sound
        {
            failures.push(format!("{value}: the sound changed"));
        }
    }
    all_pass(&failures);
}

#[test]
fn a_new_track_number_replaces_the_old_one_and_keeps_its_total() {
    let mut failures = Vec::new();
    let track = vec![(Field::Track, vec!["7".to_owned()])];
    for (value, disc) in [("01/04", "01/02"), ("A1", "01"), ("01", "1")] {
        let old = itunes(&latin(value), &latin(disc));
        let frames = [
            audio::frame(3, "TIT2", &latin("Paper Moon")),
            audio::frame(3, "TRCK", &latin(value)),
            audio::frame(3, "TPOS", &latin(disc)),
        ]
        .concat();
        let later = [audio::id3v2(3, &frames), audio::mpeg(1500)].concat();
        for (name, bytes) in [("v2.2", old), ("v2.3", later)] {
            let (_folder, path) = folder_with("foreign", Kind::Mp3V24, &bytes);
            let done = tags::write(&path, &track);
            if done != Ok(()) {
                failures.push(format!("{name} {value}: {done:?}"));
                continue;
            }
            let after = parts(Kind::Mp3V24, &std::fs::read(&path).expect("read")).expect("parses");
            let total = value.split_once('/').map(|v| v.1.to_owned());
            let is = (after.of("TRCK"), after.of("TRCK:total"));
            let left = disc.split('/').next().map(str::to_owned);
            if is != (vec!["7".to_owned()], Vec::from_iter(total))
                || after.of("TPOS") != Vec::from_iter(left)
            {
                failures.push(format!("{name} {value}: {is:?} {:?}", after.of("TPOS")));
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_damaged_tag_is_called_damaged() {
    let good = [
        audio::frame(3, "TIT2", &latin("Paper Moon")),
        audio::frame(3, "TRCK", &latin("01")),
    ]
    .concat();
    let mut overrun = audio::frame(3, "TPE1", &latin("The Example Band"));
    overrun[6] = 0x7F;
    for (name, rest) in [
        ("a frame past the end", overrun),
        ("stray bytes", b"\x01\x02garbage!!".to_vec()),
    ] {
        let bytes = [
            audio::id3v2(3, &[&good[..], &rest].concat()),
            audio::mpeg(1500),
        ]
        .concat();
        let (_folder, path) = folder_with("foreign", Kind::Mp3V23, &bytes);
        let done = tags::write(&path, &artist());
        assert_eq!(done, Err(FileError::Damaged), "{name}");
        assert_eq!(
            FileError::Damaged.to_string(),
            "its tag is damaged and cannot be read to its end"
        );
        assert_eq!(std::fs::read(&path).expect("read"), bytes, "{name}");
    }
}

fn wide(text: &str) -> Vec<u8> {
    let units = text.encode_utf16().flat_map(u16::to_le_bytes);
    [1, 0xFF, 0xFE].into_iter().chain(units).collect()
}

#[test]
fn a_vinyl_side_as_track_number_gives_way_to_a_new_number() {
    let mut failures = Vec::new();
    for side in ["A1", "A2", "B1", "1 of 12"] {
        let frames = [
            audio::frame(3, "TIT2", &wide("Paper Moon")),
            audio::frame(3, "TRCK", &wide(side)),
            audio::frame(3, "TPOS", &wide(side)),
            audio::frame(3, "TPE1", &wide("The Example Band")),
        ]
        .concat();
        let bytes = [audio::id3v2(3, &frames), audio::mpeg(1500)].concat();
        for (edits, track, disc) in [
            (vec![(Field::Track, vec!["1".to_owned()])], "1", side),
            (vec![(Field::Disc, vec!["1".to_owned()])], side, "1"),
            (artist(), side, side),
        ] {
            let (_folder, path) = folder_with("foreign", Kind::Mp3V23, &bytes);
            let done = tags::write(&path, &edits);
            let after = parts(Kind::Mp3V23, &std::fs::read(&path).expect("read")).expect("parses");
            let is = (after.of("TRCK"), after.of("TPOS"));
            if done != Ok(()) || is != (vec![track.to_owned()], vec![disc.to_owned()]) {
                failures.push(format!("{side} {:?}: {done:?} {is:?}", edits[0].0));
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_number_is_read_as_spelled_written_back_and_removed() {
    let mut failures = Vec::new();
    for (field, id) in [(Field::Track, "TRCK"), (Field::Disc, "TPOS")] {
        for (held, side) in [
            ("A1", "A1"),
            ("1 of 12", "1 of 12"),
            ("B2/12", "B2"),
            ("03", "03"),
            ("03/12", "03"),
            ("00", "00"),
            ("+5", "+5"),
            ("3", "3"),
        ] {
            let frames = [
                audio::frame(3, "TIT2", &wide("Paper Moon")),
                audio::frame(3, id, &wide(held)),
            ]
            .concat();
            let bytes = [audio::id3v2(3, &frames), audio::mpeg(1500)].concat();
            let (_folder, path) = folder_with("foreign", Kind::Mp3V23, &bytes);
            let spelled = vec![(field, vec![side.to_owned()])];
            let read = tags::read(&path, &[field]);
            if read != Ok(spelled.clone()) {
                failures.push(format!("{id} {held}: read as {read:?}"));
            }
            for (what, edit) in [
                ("same", spelled.clone()),
                ("number", vec![(field, vec!["7".to_owned()])]),
                ("back", spelled),
                ("out", vec![(field, Vec::new())]),
            ] {
                let done = tags::write(&path, &edit);
                let after = tags::read(&path, &[field]);
                if done != Ok(()) || after != Ok(edit) {
                    failures.push(format!("{id} {held}, {what}: {done:?} {after:?}"));
                }
            }
            let left = parts(Kind::Mp3V23, &std::fs::read(&path).expect("read")).expect("parses");
            if !left.of(id).is_empty() || left.of("TIT2") != ["Paper Moon"] {
                failures.push(format!("{id} {held}: left {:?}", left.items));
            }
        }
    }
    all_pass(&failures);
}

fn a_strict_reader_takes(bytes: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let size = |b: &[u8], bits: u32| {
        b.iter()
            .fold(0, |n, &x| (n << bits) | usize::from(x) & ((1 << bits) - 1))
    };
    let (major, mut at) = (bytes[3], 10);
    let end = 10 + size(&bytes[6..10], 7);
    let mut frames = Vec::new();
    while at < end && bytes[at] != 0 {
        let id = &bytes[at..at + 4];
        if !id
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
        {
            return Err(format!("refused at the frame {}", id.escape_ascii()));
        }
        let len = size(&bytes[at + 4..at + 8], if major == 4 { 7 } else { 8 });
        let from = at + 10;
        frames.push((
            String::from_utf8_lossy(id).into_owned(),
            bytes[from..from + len].to_vec(),
        ));
        at = from + len;
    }
    Ok(frames)
}

#[test]
fn an_old_three_letter_frame_no_longer_makes_a_player_refuse_the_whole_tag() {
    let mut failures = Vec::new();
    let length = b"41066\0TDEN\0\0\0\x05\0\0\x002007".to_vec();
    let kept = |id: &str, body: &[u8]| ("PRIV", [id.as_bytes(), body].concat());
    let one = b"\x001\0".to_vec();
    let cases = [
        ("TCP\0", one.clone(), None, ("TCMP", one.clone())),
        (
            "TSP\0",
            latin("Band, The"),
            None,
            ("TSOP", latin("Band, The")),
        ),
        ("LEN\0", length.clone(), None, kept("LEN\0", &length)),
        ("RCK\0", b"3\0".to_vec(), None, kept("RCK\0", b"3\0")),
        ("TCP\0", one.clone(), Some("TCMP"), kept("TCP\0", &one)),
        (
            "TCP\0",
            b"\x09\x01".to_vec(),
            None,
            kept("TCP\0", b"\x09\x01"),
        ),
    ];
    for version in [3, 4] {
        for (id, body, beside, (name, held)) in &cases {
            let what = format!("{id:?} in 2.{version}, beside {beside:?}");
            let frames = [
                audio::frame(version, "TIT2", &latin("Paper Moon")),
                audio::frame(version, id, body),
                audio::frame(version, "TPE1", &latin("The Example Band")),
                beside.map_or_else(Vec::new, |b| audio::frame(version, b, &latin("0"))),
                audio::frame(version, "APIC", &[b"\0image/png\0\x03\0", PNG].concat()),
            ]
            .concat();
            let bytes = [audio::id3v2(version, &frames), audio::mpeg(1500)].concat();
            let (_folder, path) = folder_with("foreign", Kind::Mp3V23, &bytes);
            if let Err(e) = tags::write(&path, &artist()) {
                failures.push(format!("{what}: {e:?}"));
                continue;
            }
            let after = match a_strict_reader_takes(&std::fs::read(&path).expect("read")) {
                Ok(frames) => frames,
                Err(e) => {
                    failures.push(format!("{what}: {e}"));
                    continue;
                }
            };
            for (name, wanted) in [
                (*name, held.clone()),
                ("TIT2", latin("Paper Moon")),
                ("TPE1", latin("The Example Band")),
            ] {
                let is: Vec<_> = after.iter().filter(|f| f.0 == name).collect();
                let text = |b: &[u8]| b.strip_suffix(&[0]).unwrap_or(b).to_vec();
                if !matches!(is.as_slice(), [f] if text(&f.1) == text(&wanted)) {
                    failures.push(format!("{what}: {name} is {is:?}"));
                }
            }
            for name in ["TPE2", "APIC"] {
                if !after.iter().any(|f| f.0 == name) {
                    failures.push(format!("{what}: no {name}"));
                }
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn two_tags_in_a_row_before_the_sound_become_one_with_the_frames_of_both() {
    let first = audio::id3v2(
        3,
        &[
            audio::frame(3, "TIT2", &latin("Paper Moon")),
            audio::frame(3, "TCON", &latin("Folk")),
            audio::frame(3, "PRIV", b"one\0\x01"),
        ]
        .concat(),
    );
    let second = audio::id3v2(
        4,
        &[
            audio::frame(4, "TCON", &latin("genre")),
            audio::frame(4, "TBPM", &latin("180")),
            audio::frame(4, "PRIV", b"two\0\xFF\xF1\x50\x80"),
        ]
        .concat(),
    );
    let bytes = [first, second, audio::mpeg(1500)].concat();
    let (_folder, path) = folder_with("foreign", Kind::Mp3V23, &bytes);
    assert_eq!(tags::write(&path, &artist()), Ok(()));
    let after = parts(Kind::Mp3V23, &std::fs::read(&path).expect("read")).expect("parses");
    for (name, text) in [
        ("TIT2", "Paper Moon"),
        ("TCON", "Folk"),
        ("TBPM", "180"),
        ("TPE2", "The Example Band"),
    ] {
        assert_eq!(after.of(name), [text], "{name}");
    }
    let private = after.items.iter().filter(|i| i.0.starts_with("PRIV"));
    assert_eq!(private.count(), 2, "both private frames");
    let sound = parts(Kind::Mp3V23, &audio::mpeg(1500))
        .expect("sound")
        .sound;
    assert_eq!(after.sound, sound, "the sound changed");
}

#[test]
fn a_total_said_twice_is_no_loss_when_the_number_changes() {
    let mut list = audio::vorbis_list();
    list.retain(|(k, _)| !k.starts_with("TRACK"));
    for (k, v) in [
        ("TRACKNUM", "1/4"),
        ("TRACKNUMBER", "1/4"),
        ("TRACKTOTAL", "4"),
    ] {
        list.push((k.to_owned(), v.to_owned()));
    }
    let (_folder, path) = folder_with("foreign", Kind::Flac, &audio::flac(&list, 1500));
    let track = vec![(Field::Track, vec!["2".to_owned()])];
    assert_eq!(tags::write(&path, &track), Ok(()));
    let after = parts(Kind::Flac, &std::fs::read(&path).expect("read")).expect("parses");
    assert_eq!(after.of("TRACKNUMBER"), ["2"]);
    assert_eq!(after.of("TRACKTOTAL"), ["4"]);
}
