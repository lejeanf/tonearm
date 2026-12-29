#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;

use audio::{Kind, Meta, all_pass, atom, data, folder_with, frame, id3v2, latin, short_frame};
use inspect::parts;
use tonearm::tidy::tags::{self, Field, Values};

const BAND: &str = "The Example Band";
const ID: &str = "11111111-2222-4333-8444-555555555555";

fn edits() -> [Values; 3] {
    [
        vec![(Field::Track, vec!["7".to_owned()])],
        vec![(Field::AlbumArtist, vec![BAND.to_owned()])],
        vec![
            (Field::Title, vec!["Paper Moon".to_owned()]),
            (Field::MbArtist, vec![ID.to_owned()]),
        ],
    ]
}

fn times(bytes: &[u8], part: &[u8]) -> usize {
    bytes.windows(part.len()).filter(|w| *w == part).count()
}

fn takes(name: &str, kind: Kind, bytes: &[u8], kept: &[&[u8]], failures: &mut Vec<String>) {
    for edit in edits() {
        let (folder, path) = folder_with("entries", kind, bytes);
        let names = folder.names();
        let field = edit[0].0;
        if let Err(e) = tags::write(&path, &edit) {
            failures.push(format!("{kind:?} {name}, {field:?}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        for part in kept {
            if times(&after, part) != times(bytes, part) {
                let part = String::from_utf8_lossy(&part[..part.len().min(24)]);
                failures.push(format!("{kind:?} {name}, {field:?}: not kept: {part}"));
            }
        }
        let fields: Vec<Field> = edit.iter().map(|e| e.0).collect();
        if tags::read(&path, &fields) != Ok(edit) {
            failures.push(format!("{kind:?} {name}, {field:?}: not read back"));
        }
        if parts(kind, bytes).is_some() && parts(kind, &after).is_none() {
            failures.push(format!("{kind:?} {name}, {field:?}: does not parse"));
        }
        if folder.names() != names {
            failures.push(format!("{kind:?} {name}, {field:?}: left a copy behind"));
        }
    }
}

fn cover(code: u8, picture: &[u8]) -> Vec<u8> {
    [&[code][..], b"image/jpeg\0\x03\0", picture].concat()
}

fn picture() -> Vec<u8> {
    [&b"\xFF\xD8\xFF\xE0 a cover "[..], &audio::noise(5, 3000)].concat()
}

fn known(version: u8) -> Vec<u8> {
    [
        frame(version, "TIT2", &latin("Old title")),
        frame(version, "TPE1", &latin("Old artist")),
        frame(version, "TRCK", &latin("03/12")),
    ]
    .concat()
}

fn mp3(kind: Kind, tag: &[u8]) -> Vec<u8> {
    match kind {
        Kind::Wav => audio::wav(Some(tag), 1500),
        Kind::Aiff => audio::aiff(Some(tag), 1500),
        _ => [tag, &audio::mpeg(1500)].concat(),
    }
}

const ID3: [(Kind, u8); 4] = [
    (Kind::Mp3V23, 3),
    (Kind::Mp3V24, 4),
    (Kind::Wav, 3),
    (Kind::Aiff, 4),
];

#[test]
fn the_same_cover_twice_does_not_stop_a_write() {
    let mut failures = Vec::new();
    let picture = picture();
    for (kind, version) in ID3 {
        let twice = frame(version, "APIC", &cover(0, &picture)).repeat(2);
        let tag = id3v2(version, &[known(version), twice].concat());
        let kept: [&[u8]; 1] = [&picture];
        takes(
            "a cover twice",
            kind,
            &mp3(kind, &tag),
            &kept,
            &mut failures,
        );
    }
    all_pass(&failures);
}

#[test]
fn leftover_bytes_after_an_old_itunes_entry_do_not_stop_a_write() {
    let mut failures = Vec::new();
    for (kind, version) in ID3 {
        for id in ["CM1\0", "CM1 "] {
            let old = frame(version, id, &latin("8+2F4A 1021"));
            let frames = [known(version), old, vec![0; 12], b"leftover".to_vec()].concat();
            let bytes = mp3(kind, &id3v2(version, &frames));
            takes(id, kind, &bytes, &[b"8+2F4A 1021"], &mut failures);
            let (_folder, path) = folder_with("entries", kind, &bytes);
            tags::write(&path, &edits()[0]).expect("written");
            if times(&std::fs::read(&path).expect("read"), b"tonearm.unread") > 0 {
                failures.push(format!("{kind:?} {id:?}: taken for a damaged spot"));
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_cover_no_reader_takes_is_kept_and_does_not_stop_a_write() {
    let picture = picture();
    let cut = b"\0image/jpeg".to_vec();
    let wide = [&b"\x01image/jpeg\0\x03\0"[..], &picture].concat();
    let mut failures = Vec::new();
    for (kind, version) in ID3 {
        for (name, body, part) in [
            ("an unknown text code", cover(9, &picture), &picture[..]),
            ("a short name in wide text", wide.clone(), &picture),
            ("nothing after its kind", cut.clone(), b"image/jpeg"),
        ] {
            let frames = [known(version), frame(version, "APIC", &body)].concat();
            let bytes = mp3(kind, &id3v2(version, &frames));
            takes(name, kind, &bytes, &[part], &mut failures);
        }
    }
    all_pass(&failures);
}

#[test]
fn entries_on_both_sides_of_a_damaged_spot_are_kept() {
    let mut failures = Vec::new();
    for (kind, version) in ID3 {
        let mut overrun = frame(version, "TCOM", &latin("A composer"));
        overrun[6] = 0x7F;
        let odd = frame(version, "TT2!", &latin("keep me"));
        let late = frame(version, "TALB", &latin("Late album"));
        for (name, broken, part) in [
            ("a size past the end", overrun, &b"A composer"[..]),
            ("a name that is none", odd, b"TT2!"),
        ] {
            let tag = id3v2(version, &[known(version), broken, late.clone()].concat());
            let bytes = mp3(kind, &tag);
            takes(name, kind, &bytes, &[part, b"Late album"], &mut failures);
            let (_folder, path) = folder_with("entries", kind, &bytes);
            tags::write(&path, &edits()[0]).expect("written");
            let album = vec![(Field::Album, vec!["Late album".to_owned()])];
            if tags::read(&path, &[Field::Album]) != Ok(album) {
                failures.push(format!("{kind:?} {name}: the album after it is not read"));
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_tag_that_says_it_is_shorter_than_it_is_takes_a_write() {
    let picture = picture();
    let frames = [known(3), frame(3, "APIC", &cover(0, &picture))].concat();
    let mut tag = id3v2(3, &frames);
    tag[6..10].copy_from_slice(&audio::synchsafe(400));
    let mut failures = Vec::new();
    let end = &picture[picture.len() - 200..];
    let bytes = mp3(Kind::Mp3V23, &tag);
    takes("too short", Kind::Mp3V23, &bytes, &[end], &mut failures);
    all_pass(&failures);
}

#[test]
fn an_id3v22_tag_with_two_covers_of_one_kind_takes_a_write() {
    let picture = picture();
    let other = audio::noise(6, 3000);
    let cover = |b: &[u8]| short_frame("PIC", &[&b"\0JPG\x03\0"[..], b].concat());
    let frames = [
        short_frame("TT2", &latin("Old title")),
        short_frame("TRK", &latin("3/12")),
        short_frame("TYE", &latin("1984")),
        cover(&picture),
        cover(&other),
    ]
    .concat();
    let bytes = mp3(Kind::Mp3V23, &id3v2(2, &frames));
    let mut failures = Vec::new();
    let kept: [&[u8]; 3] = [&picture, &other, b"1984"];
    takes("ID3v2.2", Kind::Mp3V23, &bytes, &kept, &mut failures);
    all_pass(&failures);
}

#[test]
fn a_name_whose_text_code_is_none_is_read_after_a_write() {
    let coded = |code: u8| [&[code][..], "Café Lumen".as_bytes()].concat();
    for (code, says) in [(9, "Café Lumen"), (b'~', "~Café Lumen")] {
        let frames = [
            known(4),
            frame(4, "TALB", &coded(code)),
            frame(4, "APIC", &cover(9, b"broken")),
        ]
        .concat();
        let (_folder, path) = folder_with(
            "entries",
            Kind::Mp3V24,
            &mp3(Kind::Mp3V24, &id3v2(4, &frames)),
        );
        assert_eq!(tags::write(&path, &edits()[0]), Ok(()));
        let read = tags::read(&path, &[Field::Album]).expect("read");
        let shown = &read[0].1[0];
        assert!(
            shown == says || code == b'~' && shown.starts_with('~'),
            "{shown}"
        );
    }
}

fn single(id: &[u8], value: u8) -> Vec<u8> {
    atom(id, &data(21, &[value]))
}

fn odd_items() -> Vec<(&'static str, Vec<u8>)> {
    let mean = atom(b"mean", b"\0\0\0\0com.apple.iTunes");
    let label = atom(b"name", b"\0\0\0\0EMPTY");
    vec![
        ("a rating of one byte", single(b"rtng", 4)),
        ("a kind of one byte", single(b"stik", 1)),
        ("an account of one byte", single(b"akID", 0)),
        (
            "a shop of three bytes",
            atom(b"sfID", &data(21, &[1, 2, 3])),
        ),
        ("a disc 0 of 0", atom(b"disk", &data(0, &[0; 6]))),
        ("a genre number of 0", atom(b"gnre", &data(0, &[0, 0]))),
        ("an item without a value", atom(b"\xA9grp", b"")),
        (
            "a free form without a value",
            atom(b"----", &[mean, label].concat()),
        ),
        (
            "a text that is not UTF-8",
            atom(b"\xA9cmt", &data(1, b"caf\xE9")),
        ),
        ("a cover with a file name", {
            let named = atom(b"name", b"\0\0\0\0front.jpg");
            atom(b"covr", &[data(13, &picture()), named].concat())
        }),
        ("an item that is no box", atom(b"zzzz", b"\x01\x02\x03")),
        ("bytes after the last item", b"\0\0\0\0".to_vec()),
    ]
}

#[test]
fn an_m4a_item_no_library_writes_the_same_does_not_stop_a_write() {
    let mut failures = Vec::new();
    for (name, extra) in odd_items() {
        let items = [audio::ilst(), extra.clone()].concat();
        for (kind, first) in [(Kind::M4a, false), (Kind::M4aSoundFirst, true)] {
            for wide in [false, true] {
                let bytes = audio::m4a_of(1500, first, wide, Meta::Udta(items.clone()));
                let empty = ["a disc", "a genre", "a free form", "bytes"];
                let kept: &[&[u8]] = match empty.iter().any(|e| name.starts_with(e)) {
                    true => &[],
                    false => &[&extra],
                };
                takes(name, kind, &bytes, kept, &mut failures);
                let (_folder, path) = folder_with("entries", kind, &bytes);
                tags::write(&path, &edits()[2]).expect("written");
                let after = std::fs::read(&path).expect("read");
                let sound = |b: &[u8]| parts(kind, b).map(|p| p.sound);
                if sound(&after) != sound(&bytes) {
                    failures.push(format!("{kind:?} {name}: the sound is not where it says"));
                }
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn an_m4a_with_bytes_after_its_last_box_takes_a_write() {
    let items = [audio::ilst(), single(b"stik", 1)].concat();
    let mut bytes = audio::m4a_of(1500, false, false, Meta::Udta(items));
    bytes.extend(b"after the end");
    let mut failures = Vec::new();
    let kept: [&[u8]; 1] = [b"after the end"];
    takes("trailing", Kind::M4a, &bytes, &kept, &mut failures);
    all_pass(&failures);
}

#[test]
fn an_m4a_in_fragments_is_not_moved() {
    let items = [audio::ilst(), single(b"stik", 1)].concat();
    let mut bytes = audio::m4a_of(1500, false, false, Meta::Udta(items));
    bytes.extend(atom(b"moof", &[0; 24]));
    let (_folder, path) = folder_with("entries", Kind::M4a, &bytes);
    let long = vec![(Field::Title, vec!["Paper Moon ".repeat(40)])];
    if tags::write(&path, &long).is_err() {
        assert_eq!(std::fs::read(&path).expect("read"), bytes);
    } else {
        panic!("sound addressed by a fragment was moved");
    }
}

#[test]
fn an_id_written_after_an_item_that_is_no_box_is_read() {
    let id = "11111111-2222-4333-8444-555555555555".to_owned();
    let edit = vec![(Field::MbArtist, vec![id])];
    let odd = atom(b"zzzz", b"\x01\x02\x03");
    let items = [audio::ilst(), odd.clone()].concat();
    let bytes = audio::m4a_of(1500, false, false, Meta::Udta(items));
    let (_folder, path) = folder_with("entries", Kind::M4a, &bytes);
    tags::write(&path, &edit).expect("written");
    let after = std::fs::read(&path).expect("read");
    assert_eq!(times(&after, &odd), 1, "the odd item is not kept");
    let read = tags::read(&path, &[Field::MbArtist, Field::Title]);
    let title = (Field::Title, vec!["Old title".to_owned()]);
    assert_eq!(read, Ok(vec![edit[0].clone(), title]));
}

#[test]
fn an_id_written_after_a_podcast_link_is_read() {
    let mut failures = Vec::new();
    for (kind, version) in ID3 {
        let link = b"\0https://feeds.example/songs.xml\0";
        let frames = [known(version), frame(version, "WFED", link)].concat();
        let bytes = mp3(kind, &id3v2(version, &frames));
        takes("a podcast", kind, &bytes, &[link], &mut failures);
    }
    all_pass(&failures);
}

#[test]
fn an_mp3_that_starts_in_the_middle_of_a_frame_takes_a_write() {
    let mut failures = Vec::new();
    for (kind, version) in &ID3[..2] {
        let tag = id3v2(*version, &known(*version));
        for cut in [1, 100, 300] {
            let mut sound = audio::mpeg(8000).split_off(cut);
            sound[40..44].copy_from_slice(&[0xFF, 0xF1, 0x50, 0x80]);
            let bytes = [tag.clone(), sound.clone()].concat();
            let name = format!("{cut} bytes into a frame");
            takes(&name, *kind, &bytes, &[&sound], &mut failures);
        }
    }
    all_pass(&failures);
}

fn one(field: Field, value: &str) -> Values {
    vec![(field, vec![value.to_owned()])]
}

#[test]
fn a_number_under_a_second_name_does_not_outlive_the_edit() {
    let list = |pairs: &[(&str, &str)]| -> Vec<(String, String)> {
        pairs.iter().map(|p| (p.0.into(), p.1.into())).collect()
    };
    let words = list(&[
        ("TITLE", "Old title"),
        ("TRACK", "3"),
        ("TRACKNUMBER", "3"),
        ("TRACKC", "14"),
        ("disc", "2"),
        ("DISCNUMBER", "2"),
    ]);
    let mut failures = Vec::new();
    for kind in [Kind::Flac, Kind::Ogg, Kind::Opus] {
        let bytes = match kind {
            Kind::Flac => audio::flac(&words, 1500),
            _ => audio::ogg(kind == Kind::Opus, &words, 1500),
        };
        for (field, gone, kept) in [
            (Field::Track, &b"TRACK=3"[..], &b"disc=2"[..]),
            (Field::Disc, b"disc=2", b"TRACK=3"),
        ] {
            let (_folder, path) = folder_with("entries", kind, &bytes);
            tags::write(&path, &one(field, "7")).expect("written");
            let after = std::fs::read(&path).expect("read");
            for (part, there) in [(gone, 0), (kept, 1), (b"TRACKC=14", 1)] {
                if times(&after, part) != there {
                    let part = String::from_utf8_lossy(part);
                    failures.push(format!(
                        "{kind:?} {field:?}: {part} is not there {there} times"
                    ));
                }
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_first_version_tag_is_carried_into_the_new_one() {
    let mut old = b"TAG".to_vec();
    for (text, room) in [
        ("Caf\u{e9} song", 30),
        ("Old artist", 30),
        ("Old album", 30),
        ("1967", 4),
        ("a note", 28),
    ] {
        let mut text: Vec<u8> = text.chars().map(|c| c as u8).collect();
        text.resize(room, if room == 30 { b' ' } else { 0 });
        old.extend(text);
    }
    old.extend([0, 9, 17]);
    assert_eq!(old.len(), 128);
    let bytes = [audio::mpeg(1500), old.clone()].concat();
    let (_folder, path) = folder_with("entries", Kind::Mp3V23, &bytes);
    let told = |said: [(Field, &str); 6]| -> Values {
        said.iter().map(|s| (s.0, vec![s.1.to_owned()])).collect()
    };
    let mut held = told([
        (Field::Title, "Caf\u{e9} song"),
        (Field::Artist, "Old artist"),
        (Field::Album, "Old album"),
        (Field::Year, "1967"),
        (Field::Track, "9"),
        (Field::Genre, "Rock"),
    ]);
    let fields: Vec<Field> = held.iter().map(|h| h.0).collect();
    assert_eq!(tags::read(&path, &fields), Ok(held.clone()));
    tags::write(&path, &one(Field::MbArtist, ID)).expect("written");
    tags::write(&path, &one(Field::Album, "New album")).expect("written");
    held[2].1 = vec!["New album".to_owned()];
    let after = std::fs::read(&path).expect("read");
    assert_eq!(&after[..3], b"ID3");
    assert_eq!(tags::read(&path, &fields), Ok(held));
    assert!(after.ends_with(&old), "the old tag is kept");
}

#[test]
fn an_ape_tag_behind_an_mp3_says_what_was_written() {
    let gain = audio::ape_item("REPLAYGAIN_TRACK_GAIN", b"-6.2 dB", false);
    let picture = audio::ape_item("Cover Art (Front)", &picture(), true);
    let shown = [
        gain.clone(),
        audio::ape_item("Artist", b"Old artist", false),
        audio::ape_item("Track", b"3/12", false),
        picture.clone(),
        audio::ape_item("Year", b"1967", false),
    ];
    let hidden = [gain.clone(), picture.clone()];
    for (name, items, seen) in [("shown", &shown[..], true), ("hidden", &hidden[..], false)] {
        let tag = id3v2(3, &known(3));
        let words = items.concat();
        let ape = audio::ape_tag(items);
        let old = audio::id3v1("Old title");
        let bytes = [tag, audio::mpeg(1500), ape, old.clone()].concat();
        let (_folder, path) = folder_with("entries", Kind::Mp3V23, &bytes);
        let edit: Values = [
            (Field::Artist, "A new artist"),
            (Field::Track, "7"),
            (Field::Year, "1999"),
            (Field::MbArtist, ID),
        ]
        .iter()
        .map(|e| (e.0, vec![e.1.to_owned()]))
        .collect();
        tags::write(&path, &edit).expect("written");
        let after = std::fs::read(&path).expect("read");
        assert!(after.ends_with(&old), "{name}: the old tag is kept");
        let fields: Vec<Field> = edit.iter().map(|e| e.0).collect();
        assert_eq!(tags::read(&path, &fields), Ok(edit), "{name}");
        if !seen {
            let added = times(&after, b"MUSICBRAINZ_ALBUMARTISTID");
            assert_eq!(added, 0, "{name}: an entry was added");
            assert_eq!(times(&after, &words), 1, "{name}: left as it is");
            continue;
        }
        let new = [
            gain.clone(),
            audio::ape_item("Artist", b"A new artist", false),
            audio::ape_item("Track", b"7/12", false),
            picture.clone(),
            audio::ape_item("Year", b"1999", false),
            audio::ape_item("MUSICBRAINZ_ALBUMARTISTID", ID.as_bytes(), false),
        ]
        .concat();
        assert_eq!(times(&after, &new), 1, "the second tag says the same");
    }
}

#[test]
fn a_genre_number_of_an_id3v22_tag_is_still_a_genre() {
    let frames = [
        short_frame("TT2", &latin("Old title")),
        short_frame("TCO", &latin("(17)")),
    ];
    let bytes = mp3(Kind::Mp3V23, &id3v2(2, &frames.concat()));
    let (_folder, path) = folder_with("entries", Kind::Mp3V23, &bytes);
    tags::write(&path, &one(Field::Title, "Paper Moon")).expect("written");
    let after = std::fs::read(&path).expect("read");
    assert!(
        after[3] == 3 || times(&after, b"(17)") == 0,
        "a player shows (17)"
    );
    let genre = tags::read(&path, &[Field::Genre]);
    assert_eq!(genre, Ok(one(Field::Genre, "Rock")));
}

#[test]
fn the_last_edited_item_of_an_m4a_can_be_taken_away() {
    let mut failures = Vec::new();
    for (name, extra) in odd_items() {
        let items = [atom(b"\xA9nam", &data(1, b"Old title")), extra].concat();
        for first in [false, true] {
            let bytes = audio::m4a_of(1500, first, false, Meta::Udta(items.clone()));
            let (_folder, path) = folder_with("entries", Kind::M4a, &bytes);
            for edit in [
                vec![(Field::AlbumArtist, vec![])],
                one(Field::AlbumArtist, BAND),
                vec![(Field::AlbumArtist, vec![])],
                vec![(Field::Title, vec![])],
            ] {
                let field = [edit[0].0];
                if let Err(e) = tags::write(&path, &edit) {
                    failures.push(format!("{name}: {edit:?}: {e:?}"));
                } else if tags::read(&path, &field) != Ok(edit.clone()) {
                    failures.push(format!("{name}: {edit:?}: not read back"));
                }
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_number_held_only_under_its_second_name_is_read_and_comes_back() {
    let words = [("TITLE", "Old title"), ("Disc", "2/3"), ("TRACK", "A1")];
    let words: Vec<(String, String)> = words.iter().map(|w| (w.0.into(), w.1.into())).collect();
    for kind in [Kind::Flac, Kind::Ogg, Kind::Opus] {
        let bytes = match kind {
            Kind::Flac => audio::flac(&words, 1500),
            _ => audio::ogg(kind == Kind::Opus, &words, 1500),
        };
        let (_folder, path) = folder_with("entries", kind, &bytes);
        for (field, was) in [(Field::Disc, "2"), (Field::Track, "A1")] {
            assert_eq!(tags::read(&path, &[field]), Ok(one(field, was)), "{kind:?}");
            tags::write(&path, &one(field, "7")).expect("written");
            assert_eq!(tags::read(&path, &[field]), Ok(one(field, "7")), "{kind:?}");
            tags::write(&path, &one(field, was)).expect("put back");
            assert_eq!(tags::read(&path, &[field]), Ok(one(field, was)), "{kind:?}");
        }
        let after = std::fs::read(&path).expect("read");
        assert_eq!(
            times(&after, b"DISCTOTAL=3"),
            1,
            "{kind:?}: the total is kept"
        );
    }
}

#[test]
fn a_short_name_of_an_id3v22_tag_gets_its_long_one() {
    let twice = [b"\0JPG\x03\0", &picture()[..]].concat();
    let words = [
        &b"\0eng\0la la"[..],
        b"\0Lyricist",
        b"https://example.org/a",
    ];
    let frames = [
        short_frame("TT2", &latin("Old title")),
        short_frame("ULT", words[0]),
        short_frame("TXT", words[1]),
        short_frame("WAR", words[2]),
        short_frame("PIC", &twice),
        short_frame("PIC", &twice),
        short_frame("RVA", b"\x03\x10"),
        short_frame("ZZ1", b"unknown"),
    ];
    let bytes = mp3(Kind::Mp3V23, &id3v2(2, &frames.concat()));
    let (_folder, path) = folder_with("entries", Kind::Mp3V23, &bytes);
    tags::write(&path, &one(Field::Title, "Paper Moon")).expect("written");
    let after = std::fs::read(&path).expect("read");
    for (id, body) in ["USLT", "TEXT", "WOAR"].iter().zip(words) {
        assert_eq!(times(&after, &frame(3, id, body)), 1, "{id}");
    }
}

#[test]
fn a_genre_said_twice_and_a_second_year_do_not_stop_an_undo() {
    let year = |y: &str| frame(4, "TDRC", &latin(y));
    let twice = [year("1996"), year("1967")].concat();
    let cases = [
        (
            3,
            frame(3, "TCON", &latin("(71)Lo-Fi")),
            Field::Genre,
            "Lo-Fi",
        ),
        (4, twice, Field::Year, "1996"),
    ];
    for (major, frames, field, was) in cases {
        let bytes = mp3(Kind::Mp3V24, &id3v2(major, &frames));
        let (_folder, path) = folder_with("entries", Kind::Mp3V24, &bytes);
        assert_eq!(tags::read(&path, &[field]), Ok(one(field, was)));
        tags::write(&path, &one(field, "1999")).expect("written");
        tags::write(&path, &one(field, was)).expect("put back");
        assert_eq!(tags::read(&path, &[field]), Ok(one(field, was)));
    }
}
