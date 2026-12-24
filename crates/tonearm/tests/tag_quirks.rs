#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;

use audio::{Folder, Kind, Meta, all_pass, atom, data, folder_with};
use inspect::{key, parts};
use tonearm::fileerror::FileError;
use tonearm::tidy::tags::{self, Field, Values};

fn title(value: &str) -> Values {
    vec![(Field::Title, vec![value.to_owned()])]
}

fn takes_a_title(name: &str, kind: Kind, bytes: &[u8], failures: &mut Vec<String>) {
    let (folder, path) = folder_with("quirk", kind, bytes);
    let before = parts(kind, bytes).unwrap_or_else(|| panic!("{name}: fixture"));
    match tags::write(&path, &title("A new title")) {
        Ok(()) => {
            let after = parts(kind, &std::fs::read(&path).expect("read"))
                .unwrap_or_else(|| panic!("{name}: written"));
            let named = [key(kind, Field::Title), "/moov/udta/meta/hdlr"];
            let (was, is) = (before.without(&named), after.without(&named));
            let lost: Vec<&String> = was
                .iter()
                .filter(|i| !i.1.is_empty() && !is.contains(i))
                .map(|i| &i.0)
                .collect();
            if !lost.is_empty() {
                failures.push(format!("{kind:?} {name}: lost {lost:?}"));
            }
            if after.sound != before.sound {
                failures.push(format!("{kind:?} {name}: the sound changed"));
            }
            if after.of(key(kind, Field::Title)) != ["A new title"] {
                failures.push(format!("{kind:?} {name}: no new title"));
            }
        }
        Err(e) => failures.push(format!("{kind:?} {name}: {e:?}")),
    }
    assert_eq!(folder.names(), [kind.file()], "{name}");
}

fn with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut list = audio::vorbis_list();
    list.retain(|(k, _)| !extra.iter().any(|(e, _)| e.eq_ignore_ascii_case(k)));
    list.extend(
        extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    list
}

fn every_vorbis_format_takes(name: &str, extra: &[(&str, &str)], failures: &mut Vec<String>) {
    let list = with(extra);
    takes_a_title(name, Kind::Flac, &audio::flac(&list, 1500), failures);
    takes_a_title(name, Kind::Ogg, &audio::ogg(false, &list, 1500), failures);
    takes_a_title(name, Kind::Opus, &audio::ogg(true, &list, 1500), failures);
}

#[test]
fn ordinary_untidy_vorbis_comments_do_not_stop_a_write() {
    let cases: [(&str, &[(&str, &str)]); 6] = [
        ("two years", &[("DATE", "2007/2008")]),
        ("a vinyl side", &[("TRACKNUMBER", "A1")]),
        ("a full date", &[("DATE", "2007-05-04")]),
        ("a lower case key", &[("description", "words")]),
        ("a zero track", &[("TRACKNUMBER", "0")]),
        ("a fraction rating", &[("FMPS_RATING", "0.8")]),
    ];
    let mut failures = Vec::new();
    for (name, extra) in cases {
        every_vorbis_format_takes(name, extra, &mut failures);
    }
    all_pass(&failures);
}

#[test]
fn a_track_number_written_with_its_total_keeps_both() {
    let mut list = audio::vorbis_list();
    list.retain(|(k, _)| k != "TRACKNUMBER" && k != "TRACKTOTAL");
    list.push(("TRACKNUMBER".to_owned(), "03/12".to_owned()));
    let (_folder, path) = folder_with("quirk", Kind::Flac, &audio::flac(&list, 1500));
    assert_eq!(tags::write(&path, &title("A new title")), Ok(()));
    let after = parts(Kind::Flac, &std::fs::read(&path).expect("read")).expect("parses");
    assert_eq!(after.of("TRACKNUMBER"), ["3"]);
    assert_eq!(after.of("TRACKTOTAL"), ["12"]);
}

#[test]
fn an_empty_vorbis_comment_does_not_stop_a_write() {
    let mut failures = Vec::new();
    every_vorbis_format_takes("an empty value", &[("COMMENT", "")], &mut failures);
    all_pass(&failures);
}

#[test]
fn a_vorbis_rating_does_not_stop_a_write() {
    let mut failures = Vec::new();
    for value in ["5", "80"] {
        every_vorbis_format_takes(value, &[("RATING", value)], &mut failures);
    }
    all_pass(&failures);
}

fn with_frame(id: &str, value: &[u8]) -> Vec<u8> {
    [
        audio::frame(3, "TIT2", &audio::latin("Old title")),
        audio::frame(3, id, value),
    ]
    .concat()
}

fn every_id3_format_takes(name: &str, frames: &[u8], failures: &mut Vec<String>) {
    let tag = audio::id3v2(3, frames);
    let mp3 = [tag.clone(), audio::mpeg(1500)].concat();
    takes_a_title(name, Kind::Mp3V23, &mp3, failures);
    takes_a_title(name, Kind::Wav, &audio::wav(Some(&tag), 1500), failures);
    takes_a_title(name, Kind::Aiff, &audio::aiff(Some(&tag), 1500), failures);
}

#[test]
fn ordinary_untidy_id3_frames_do_not_stop_a_write() {
    let cases = [
        ("an empty frame", with_frame("TALB", &audio::latin(""))),
        ("a play counter", with_frame("PCNT", &[0, 0, 0, 9])),
        (
            "a popularity",
            with_frame("POPM", b"a@example.lan\x00\xC4\x00\x00\x00\x01"),
        ),
    ];
    let mut failures = Vec::new();
    for (name, frames) in cases {
        every_id3_format_takes(name, &frames, &mut failures);
    }
    all_pass(&failures);
}

#[test]
fn a_numbered_genre_keeps_its_meaning() {
    let tag = audio::id3v2(3, &with_frame("TCON", &audio::latin("(17)")));
    for (kind, bytes) in [
        (Kind::Mp3V23, [tag.clone(), audio::mpeg(1500)].concat()),
        (Kind::Wav, audio::wav(Some(&tag), 1500)),
        (Kind::Aiff, audio::aiff(Some(&tag), 1500)),
    ] {
        let (_folder, path) = folder_with("quirk", kind, &bytes);
        assert_eq!(
            tags::write(&path, &title("A new title")),
            Ok(()),
            "{kind:?}"
        );
        assert_eq!(
            tags::read(&path, &[Field::Genre]),
            Ok(vec![(Field::Genre, vec!["Rock".to_owned()])]),
            "{kind:?}"
        );
    }
}

#[test]
fn a_year_that_is_not_one_year_does_not_stop_a_write() {
    let mut failures = Vec::new();
    for value in ["2007/2008", "unknown"] {
        let frames = with_frame("TYER", &audio::latin(value));
        every_id3_format_takes(value, &frames, &mut failures);
    }
    all_pass(&failures);
}

#[test]
fn a_year_that_is_not_one_year_stays_as_it_is_until_the_year_is_edited() {
    let odd = audio::frame(3, "TYER", &audio::latin("2007/2008"));
    let tag = audio::id3v2(3, &with_frame("TYER", &audio::latin("2007/2008")));
    let mut failures = Vec::new();
    for (kind, bytes) in [
        (Kind::Mp3V23, [tag.clone(), audio::mpeg(1500)].concat()),
        (Kind::Wav, audio::wav(Some(&tag), 1500)),
        (Kind::Aiff, audio::aiff(Some(&tag), 1500)),
    ] {
        let (_folder, path) = folder_with("quirk", kind, &bytes);
        assert_eq!(found(&bytes, &odd).len(), 1, "{kind:?}: fixture");
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("{kind:?}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        if found(&after, &odd).len() != 1 || !found(&after, b"XYER").is_empty() {
            failures.push(format!("{kind:?}: the year frame is not as it was"));
        }
        let year = vec![(Field::Year, vec!["2009".to_owned()])];
        if let Err(e) = tags::write(&path, &year) {
            failures.push(format!("{kind:?}: a new year: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        if !found(&after, b"2007/2008").is_empty() || !found(&after, b"XYER").is_empty() {
            failures.push(format!("{kind:?}: the old year is still there"));
        }
        if tags::read(&path, &[Field::Year, Field::Title])
            != Ok(vec![
                (Field::Year, vec!["2009".to_owned()]),
                (Field::Title, vec!["A new title".to_owned()]),
            ])
        {
            failures.push(format!("{kind:?}: the new year is not read back"));
        }
    }
    all_pass(&failures);
}

#[test]
fn an_m4a_number_lofty_would_write_differently_is_never_changed_without_a_word() {
    for (name, extra) in [
        ("a name nobody knows", atom(b"cpIx", &data(21, &[1]))),
        ("a flag that is not 0 or 1", atom(b"pgap", &data(21, &[2]))),
        ("a wide number", atom(b"xnum", &data(21, &[0, 0, 0, 7]))),
    ] {
        let bytes = m4a_with(extra.clone());
        let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
        let done = tags::write(&path, &title("A new title"));
        let after = std::fs::read(&path).expect("read");
        match done {
            Ok(()) => assert_eq!(found(&after, &extra).len(), 1, "{name}"),
            Err(e) => {
                assert!(matches!(e, FileError::OthersLost(_)), "{name}: {e:?}");
                assert_eq!(after, bytes, "{name}");
            }
        }
    }
}

#[test]
fn ape_flag_bits_that_mean_nothing_are_never_dropped_without_a_word() {
    let mut odd = audio::ape_item("Mood", b"calm", false);
    odd[4] |= 0x10;
    let mut items = audio::ape_items();
    items.push(odd.clone());
    for (kind, magic) in [(Kind::Ape, b"MAC "), (Kind::WavPack, b"wvpk")] {
        let bytes = [
            magic.to_vec(),
            audio::noise(7, 1500),
            audio::ape_tag(&items),
        ]
        .concat();
        let (_folder, path) = folder_with("quirk", kind, &bytes);
        let done = tags::write(&path, &title("A new title"));
        let after = std::fs::read(&path).expect("read");
        match done {
            Ok(()) => assert_eq!(found(&after, &odd).len(), 1, "{kind:?}"),
            Err(e) => {
                assert!(matches!(e, FileError::OthersLost(_)), "{kind:?}: {e:?}");
                assert_eq!(after, bytes, "{kind:?}");
            }
        }
    }
}

#[test]
fn a_repaired_wav_or_aiff_says_its_true_size() {
    let unmarked: Vec<u8> = std::iter::once(1)
        .chain("Old title".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let tag = audio::id3v2(3, &audio::frame(3, "TIT2", &unmarked));
    for (kind, bytes) in [
        (Kind::Wav, audio::wav(Some(&tag), 1501)),
        (Kind::Aiff, audio::aiff(Some(&tag), 1501)),
    ] {
        let (_folder, path) = folder_with("quirk", kind, &bytes);
        let album = vec![(Field::Album, vec!["An album".to_owned()])];
        assert_eq!(tags::write(&path, &album), Ok(()), "{kind:?}");
        let after = std::fs::read(&path).expect("read");
        let size = [after[4], after[5], after[6], after[7]];
        let said = match kind {
            Kind::Wav => u32::from_le_bytes(size),
            _ => u32::from_be_bytes(size),
        };
        assert_eq!(said as usize + 8, after.len(), "{kind:?}");
        assert_eq!(
            tags::read(&path, &[Field::Title, Field::Album]),
            Ok(vec![
                (Field::Title, vec!["Old title".to_owned()]),
                (Field::Album, vec!["An album".to_owned()]),
            ]),
            "{kind:?}"
        );
    }
}

#[test]
fn a_track_number_that_is_not_a_number_does_not_stop_a_write() {
    let mut failures = Vec::new();
    let frames = with_frame("TRCK", &audio::latin("A1"));
    every_id3_format_takes("A1", &frames, &mut failures);
    all_pass(&failures);
}

#[test]
fn ordinary_untidy_ape_items_do_not_stop_a_write() {
    let cases = [
        ("an empty value", audio::ape_item("Comment", b"", false)),
        ("two years", audio::ape_item("Catalog", b"2007/2008", false)),
        ("a lower case key", audio::ape_item("mood", b"calm", false)),
        (
            "a link",
            audio::ape_item("Related", b"http://example.lan", false),
        ),
    ];
    let mut failures = Vec::new();
    for (name, item) in cases {
        let mut items = audio::ape_items();
        items.push(item);
        for (kind, magic) in [(Kind::Ape, b"MAC "), (Kind::WavPack, b"wvpk")] {
            let bytes = [
                magic.to_vec(),
                audio::noise(7, 1500),
                audio::ape_tag(&items),
            ]
            .concat();
            takes_a_title(name, kind, &bytes, &mut failures);
        }
    }
    all_pass(&failures);
}

fn m4a_with(extra: Vec<u8>) -> Vec<u8> {
    let items = [audio::ilst(), extra].concat();
    audio::m4a_of(1500, false, false, Meta::Udta(items))
}

fn text_atom(kind: &[u8], value: &str) -> Vec<u8> {
    atom(kind, &data(1, value.as_bytes()))
}

#[test]
fn ordinary_untidy_m4a_atoms_do_not_stop_a_write() {
    let cases = [
        ("an encoder", text_atom(b"\xA9too", "an encoder")),
        ("an unknown atom", text_atom(b"zzzz", "words")),
        ("a second free form", audio::free_form("MOOD", "calm")),
        ("two years", text_atom(b"rldt", "2007/2008")),
    ];
    let mut failures = Vec::new();
    for (name, extra) in cases {
        takes_a_title(name, Kind::M4a, &m4a_with(extra), &mut failures);
    }
    all_pass(&failures);
}

#[test]
fn a_tempo_keeps_its_value() {
    let (_folder, path) = folder_with(
        "quirk",
        Kind::M4a,
        &m4a_with(atom(b"tmpo", &data(21, &[0, 120]))),
    );
    assert_eq!(tags::write(&path, &title("A new title")), Ok(()));
    let after = parts(Kind::M4a, &std::fs::read(&path).expect("read")).expect("parses");
    let held = after.items.iter().find(|i| i.0 == "tmpo").expect("tempo");
    assert_eq!(held.1.iter().map(|&b| u32::from(b)).sum::<u32>(), 120);
}

fn m4a_takes_a_title(bytes: &[u8]) {
    let (_folder, path) = folder_with("quirk", Kind::M4a, bytes);
    assert_eq!(tags::write(&path, &title("A new title")), Ok(()));
}

#[test]
fn padding_inside_the_m4a_tag_list_does_not_stop_a_write() {
    m4a_takes_a_title(&m4a_with(atom(b"free", &[0; 64])));
}

#[test]
fn an_m4a_with_a_numbered_genre_takes_a_title() {
    let items = [
        text_atom(b"\xA9nam", "Old title"),
        atom(b"gnre", &data(0, &[0, 18])),
    ]
    .concat();
    let bytes = audio::m4a_of(1500, false, false, Meta::Udta(items));
    m4a_takes_a_title(&bytes);
}

#[test]
fn an_m4a_with_the_same_atom_twice_takes_a_title() {
    m4a_takes_a_title(&m4a_with(text_atom(b"\xA9wrt", "another composer")));
}

#[test]
fn an_m4a_with_an_empty_text_takes_a_title() {
    m4a_takes_a_title(&m4a_with(text_atom(b"\xA9cmt", "")));
}

#[test]
fn an_m4a_with_its_tags_directly_under_moov_keeps_them() {
    let mut failures = Vec::new();
    let bytes = audio::m4a_of(1500, false, false, Meta::Moov(audio::ilst()));
    let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
    let done = tags::write(&path, &title("A new title"));
    let after = std::fs::read(&path).expect("read");
    match done {
        Ok(()) => {
            for kept in [&b"Old album"[..], b"A composer", b"MY RATING", audio::PNG] {
                if !after.windows(kept.len()).any(|w| w == kept) {
                    failures.push(format!("lost {}", String::from_utf8_lossy(kept)));
                }
            }
        }
        Err(_) => assert_eq!(after, bytes),
    }
    all_pass(&failures);
}

#[test]
fn an_m4a_item_lofty_would_drop_is_never_dropped_without_a_word() {
    let cases = [
        ("no data", atom(b"xyz1", b"")),
        ("unknown data type", atom(b"xyz2", &data(250, b"words"))),
        (
            "free form without a name",
            atom(
                b"----",
                &[
                    atom(b"mean", b"\0\0\0\0com.apple.iTunes"),
                    data(1, b"words"),
                ]
                .concat(),
            ),
        ),
        ("a number as text", atom(b"trkn", &data(1, b"7"))),
    ];
    let mut failures = Vec::new();
    for (name, extra) in cases {
        let bytes = m4a_with(extra.clone());
        let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
        let done = tags::write(&path, &title("A new title"));
        let after = std::fs::read(&path).expect("read");
        match done {
            Ok(()) => {
                let id = &extra[4..8];
                let count = |b: &[u8]| b.windows(4).filter(|w| *w == id).count();
                if count(&after) < count(&bytes) {
                    failures.push(format!("{name}: reported done, the item is gone"));
                }
            }
            Err(_) => assert_eq!(after, bytes, "{name}"),
        }
    }
    all_pass(&failures);
}

#[test]
fn legal_id3_layouts_are_written() {
    let frames = [
        audio::frame(3, "TIT2", &audio::latin("Old title")),
        audio::frame(3, "TALB", &audio::latin("Old album")),
    ]
    .concat();
    let tag = |major: u8, flags: u8, body: Vec<u8>| {
        let mut v = vec![b'I', b'D', b'3', major, 0, flags];
        v.extend(audio::synchsafe(body.len()));
        v.extend(body);
        v
    };
    let v4 = [
        audio::frame(4, "TIT2", &audio::latin("Old title")),
        audio::frame(4, "TALB", &audio::latin("Old album")),
    ]
    .concat();
    let mut footed = tag(4, 0x10, v4.clone());
    let footer = [b"3DI".as_slice(), &footed[3..10]].concat();
    footed.extend(footer);
    let v22: Vec<u8> = [("TT2", "Old title"), ("TAL", "Old album")]
        .iter()
        .flat_map(|(id, value)| {
            let body = audio::latin(value);
            let mut f = id.as_bytes().to_vec();
            f.extend(&(body.len() as u32).to_be_bytes()[1..]);
            f.extend(body);
            f
        })
        .collect();
    let mut failures = Vec::new();
    for (name, head) in [
        ("v2.4 footer", footed),
        ("v2.3 unsynchronised", tag(3, 0x80, frames.clone())),
        ("v2.2", tag(2, 0, v22)),
        ("v2.3 no padding", tag(3, 0, frames.clone())),
    ] {
        let bytes = [head, audio::mpeg(1500)].concat();
        let (_folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
        match tags::write(&path, &title("A new title")) {
            Ok(()) => {
                let held = tags::read(&path, &[Field::Title, Field::Album]).expect("read");
                if held[1].1 != ["Old album"] {
                    failures.push(format!("{name}: album {:?}", held[1].1));
                }
            }
            Err(e) => failures.push(format!("{name}: {e:?}")),
        }
    }
    all_pass(&failures);
}

#[test]
fn an_id3_extended_header_does_not_stop_a_write() {
    let mut failures = Vec::new();
    for (major, header) in [
        (3, &[0, 0, 0, 6, 0, 0, 0, 0, 0, 0][..]),
        (4, &[0, 0, 0, 6, 1, 0][..]),
    ] {
        let body = [
            header.to_vec(),
            audio::frame(major, "TIT2", &audio::latin("Old title")),
        ]
        .concat();
        let mut bytes = vec![b'I', b'D', b'3', major, 0, 0x40];
        bytes.extend(audio::synchsafe(body.len()));
        bytes.extend(body);
        bytes.extend(audio::mpeg(1500));
        let (_folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("v2.{major}: {e:?}"));
        }
        if tags::read(&path, &[Field::Title]) != Ok(title("A new title")) {
            failures.push(format!("v2.{major}: the title is not read back"));
        }
    }
    all_pass(&failures);
}

#[test]
fn an_id3_tag_that_cannot_be_walked_to_its_end_is_refused() {
    let good = audio::frame(3, "TIT2", &audio::latin("Old title"));
    let mut overrun = audio::frame(3, "TALB", &audio::latin("Old album"));
    overrun[6] = 0xFF;
    let odd_id = audio::frame(3, "TT2\0", &audio::latin("keep me"));
    let late = audio::frame(3, "TPE1", &audio::latin("Old artist"));
    for (name, broken) in [("overrun", overrun), ("odd id", odd_id)] {
        let frames = [&good[..], &broken, &late].concat();
        let bytes = [audio::id3v2(3, &frames), audio::mpeg(1500)].concat();
        let (folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
        let done = tags::write(&path, &title("A new title"));
        assert!(
            matches!(done, Err(FileError::OthersLost(_) | FileError::Unreadable)),
            "{name}: {done:?}"
        );
        assert_eq!(std::fs::read(&path).expect("read"), bytes, "{name}");
        assert_eq!(folder.names(), ["a.mp3"], "{name}");
    }
}

#[cfg(unix)]
#[test]
fn a_link_is_refused_as_a_link_and_read_through() {
    let folder = Folder::new("link");
    let target = folder.put("target.flac", &Kind::Flac.bytes());
    let link = folder.path().join("a.flac");
    std::os::unix::fs::symlink(&target, &link).expect("link");
    assert_eq!(tags::write(&link, &title("X")), Err(FileError::Link));
    assert_eq!(tags::read(&link, &[Field::Title]), Ok(title("Old title")));
    assert_eq!(
        FileError::Link.to_string(),
        "it is a link, not a file: left alone"
    );
    assert!(!FileError::Link.worth_retrying());
}

#[cfg(unix)]
#[test]
fn a_file_without_read_permission_is_said_to_be_so() {
    use std::os::unix::fs::PermissionsExt as _;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        println!("skipped: root reads anything");
        return;
    }
    let (folder, path) = folder_with("quirk", Kind::Flac, &Kind::Flac.bytes());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).expect("mode");
    assert_eq!(tags::read(&path, &[Field::Title]), Err(FileError::NoAccess));
    assert_eq!(tags::write(&path, &title("X")), Err(FileError::NoAccess));
    assert_eq!(folder.names(), ["a.flac"]);
    assert_eq!(
        FileError::NoAccess.to_string(),
        "the server has no permission to read the file"
    );
    assert!(FileError::NoAccess.worth_retrying());
}

#[cfg(unix)]
#[test]
fn a_folder_that_may_not_be_entered_is_not_called_read_only() {
    use std::os::unix::fs::PermissionsExt as _;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        println!("skipped: root enters anything");
        return;
    }
    let (folder, path) = folder_with("quirk", Kind::Flac, &Kind::Flac.bytes());
    std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o600)).expect("mode");
    let read = tags::read(&path, &[Field::Title]);
    let written = tags::write(&path, &title("X"));
    std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
    assert_eq!(std::fs::read(&path).expect("read"), Kind::Flac.bytes());
    assert_eq!(
        (read, written),
        (Err(FileError::NoAccess), Err(FileError::NoAccess))
    );
}

fn renamed(mut bytes: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
    let at = bytes
        .windows(from.len())
        .rposition(|w| w == from)
        .expect("the bytes to rename");
    bytes[at..at + to.len()].copy_from_slice(to);
    bytes
}

#[test]
fn an_m4a_without_udta_never_gains_a_second_tag_list() {
    let bytes = renamed(
        audio::m4a_of(1500, false, false, Meta::Moov(audio::ilst())),
        b"udta",
        b"free",
    );
    let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
    let done = tags::write(&path, &title("A new title"));
    let after = std::fs::read(&path).expect("read");
    match done {
        Ok(()) => assert_eq!(
            after.windows(4).filter(|w| w == b"ilst").count(),
            1,
            "reported done, a second tag list hides the first"
        ),
        Err(_) => assert_eq!(after, bytes),
    }
}

#[test]
fn an_m4a_with_its_tags_under_moov_beside_udta_shows_them() {
    let bytes = audio::m4a_of(1500, false, false, Meta::Moov(audio::ilst()));
    let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
    assert_eq!(
        tags::read(&path, &[Field::Album]),
        Ok(vec![(Field::Album, vec!["Old album".to_owned()])])
    );
}

#[test]
fn an_m4a_with_its_tags_under_moov_beside_udta_is_not_given_a_second_list() {
    let bytes = audio::m4a_of(1500, false, false, Meta::Moov(audio::ilst()));
    let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
    let done = tags::write(&path, &title("A new title"));
    assert!(matches!(done, Err(FileError::OthersLost(_))), "{done:?}");
    assert_eq!(std::fs::read(&path).expect("file"), bytes);
}

#[test]
fn a_flac_that_cannot_be_written_is_still_read() {
    let list = [("TITLE".to_owned(), "Old title".to_owned())];
    let mut bytes = audio::flac(&list, 1500);
    let after_stream_info = 4 + 4 + 34;
    let tiny_picture = audio::flac_block(6, false, &[0; 4]);
    bytes.splice(after_stream_info..after_stream_info, tiny_picture);
    let (_folder, path) = folder_with("quirk", Kind::Flac, &bytes);
    assert!(tags::write(&path, &title("A new title")).is_err());
    assert_eq!(
        tags::read(&path, &[Field::Title]),
        Ok(vec![(Field::Title, vec!["Old title".to_owned()])])
    );
}

#[test]
fn an_id3v22_file_with_an_unknown_year_is_still_read() {
    let frames: Vec<u8> = [
        ("TT2", audio::latin("Old title")),
        ("TYE", audio::latin("unknown")),
    ]
    .iter()
    .flat_map(|(id, body)| {
        let mut f = id.as_bytes().to_vec();
        f.extend(&(body.len() as u32).to_be_bytes()[1..]);
        f.extend(body);
        f
    })
    .collect();
    let bytes = [audio::id3v2(2, &frames), audio::mpeg(1500)].concat();
    let (_folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
    assert_eq!(
        tags::read(&path, &[Field::Title]),
        Ok(vec![(Field::Title, vec!["Old title".to_owned()])])
    );
}

#[test]
fn a_date_only_a_strict_reader_refuses_is_kept_as_it_is() {
    let odd = audio::frame(4, "TDEN", &audio::latin("2013 "));
    let frames = [
        audio::frame(4, "TIT2", &audio::latin("Old title")),
        odd.clone(),
    ]
    .concat();
    let tag = audio::id3v2(4, &frames);
    let mut failures = Vec::new();
    for (kind, bytes) in [
        (Kind::Mp3V24, [tag.clone(), audio::mpeg(1500)].concat()),
        (Kind::Wav, audio::wav(Some(&tag), 1500)),
        (Kind::Aiff, audio::aiff(Some(&tag), 1500)),
    ] {
        let (_folder, path) = folder_with("quirk", kind, &bytes);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("{kind:?}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        if found(&after, &odd).len() != 1 || !found(&after, b"XDEN").is_empty() {
            failures.push(format!("{kind:?}: the date frame is not as it was"));
        }
    }
    all_pass(&failures);
}

#[test]
fn an_id3_file_with_an_unknown_year_is_still_read() {
    let tag = audio::id3v2(3, &with_frame("TYER", &audio::latin("unknown")));
    let mut failures = Vec::new();
    for (kind, bytes) in [
        (Kind::Mp3V23, [tag.clone(), audio::mpeg(1500)].concat()),
        (Kind::Wav, audio::wav(Some(&tag), 1500)),
        (Kind::Aiff, audio::aiff(Some(&tag), 1500)),
    ] {
        let (_folder, path) = folder_with("quirk", kind, &bytes);
        let read = tags::read(&path, &[Field::Title]);
        if read != Ok(vec![(Field::Title, vec!["Old title".to_owned()])]) {
            failures.push(format!("{kind:?}: {read:?}"));
        }
    }
    all_pass(&failures);
}

#[test]
fn an_m4a_whose_sound_cannot_be_found_is_left_alone() {
    let mut bytes = audio::m4a_of(1500, false, false, Meta::Udta(audio::ilst()));
    let at = bytes
        .windows(4)
        .position(|w| w == b"mdat")
        .expect("sound atom");
    bytes[at..at + 4].copy_from_slice(b"skip");
    let (_folder, path) = folder_with("quirk", Kind::M4a, &bytes);
    let done = tags::write(&path, &title("A new title"));
    assert!(done.is_err(), "reported done with no sound to compare");
    assert_eq!(std::fs::read(&path).expect("read"), bytes);
}

fn found(hay: &[u8], needle: &[u8]) -> Vec<usize> {
    (0..=hay.len().saturating_sub(needle.len()))
        .filter(|&at| hay[at..].starts_with(needle))
        .collect()
}

#[test]
fn a_year_written_twice_does_not_stop_a_write() {
    let wide = |value: &str| -> Vec<u8> {
        [0xFF, 0xFE]
            .into_iter()
            .chain(value.encode_utf16().flat_map(u16::to_le_bytes))
            .collect()
    };
    let twice_wide = [&[1][..], &wide("2013"), &[0, 0], &wide("2013")].concat();
    let mut failures = Vec::new();
    for (name, major, id, body) in [
        ("v2.3 TYER", 3, "TYER", b"\x002013\x002013".to_vec()),
        (
            "v2.3 TYER closed",
            3,
            "TYER",
            b"\x002013\x002013\x00".to_vec(),
        ),
        ("v2.3 TYER wide", 3, "TYER", twice_wide),
        ("v2.4 TDRC", 4, "TDRC", b"\x032013\x002013".to_vec()),
    ] {
        let frames = [
            audio::frame(major, "TIT2", &audio::latin("Old title")),
            audio::frame(major, id, &body),
            audio::frame(major, "TALB", &audio::latin("Old album")),
        ]
        .concat();
        let bytes = [audio::id3v2(major, &frames), audio::mpeg(1500)].concat();
        let (_folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
        match tags::write(&path, &title("A new title")) {
            Ok(()) => {
                let held = tags::read(&path, &[Field::Title, Field::Year, Field::Album]);
                let expected: Values = vec![
                    (Field::Title, vec!["A new title".to_owned()]),
                    (Field::Year, vec!["2013".to_owned()]),
                    (Field::Album, vec!["Old album".to_owned()]),
                ];
                if held != Ok(expected) {
                    failures.push(format!("{name}: reads back {held:?}"));
                }
            }
            Err(e) => failures.push(format!("{name}: {e:?}")),
        }
    }
    all_pass(&failures);
}

#[test]
fn a_tag_that_needs_two_repairs_gets_both() {
    let unmarked: Vec<u8> = std::iter::once(1)
        .chain("Old album".encode_utf16().flat_map(u16::to_le_bytes))
        .collect();
    let frames = [
        audio::frame(3, "TIT2", &audio::latin("Old title")),
        audio::frame(3, "TYER", b"\x002013\x002013"),
        audio::frame(3, "TALB", &unmarked),
    ]
    .concat();
    let bytes = [audio::id3v2(3, &frames), audio::mpeg(1500)].concat();
    let (_folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
    assert_eq!(tags::write(&path, &title("A new title")), Ok(()));
    let expected: Values = vec![
        (Field::Title, vec!["A new title".to_owned()]),
        (Field::Year, vec!["2013".to_owned()]),
        (Field::Album, vec!["Old album".to_owned()]),
    ];
    assert_eq!(
        tags::read(&path, &[Field::Title, Field::Year, Field::Album]),
        Ok(expected)
    );
}

#[test]
fn a_year_written_twice_in_an_id3v22_tag_is_never_half_written() {
    let frames: Vec<u8> = [
        ("TT2", audio::latin("Old title")),
        ("TYE", b"\x002013\x002013".to_vec()),
        ("TAL", audio::latin("Old album")),
    ]
    .iter()
    .flat_map(|(id, body)| {
        let mut f = id.as_bytes().to_vec();
        f.extend(&(body.len() as u32).to_be_bytes()[1..]);
        f.extend(body);
        f
    })
    .collect();
    let mut head = vec![b'I', b'D', b'3', 2, 0, 0];
    head.extend(audio::synchsafe(frames.len()));
    head.extend(frames);
    let bytes = [head, audio::mpeg(1500)].concat();
    let (folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
    match tags::write(&path, &title("A new title")) {
        Ok(()) => {
            let held = tags::read(&path, &[Field::Title, Field::Album, Field::Year]).expect("read");
            assert_eq!(held[0].1, ["A new title"]);
            assert_eq!(held[1].1, ["Old album"]);
            assert_eq!(held[2].1.first().map(String::as_str), Some("2013"));
        }
        Err(e) => {
            assert_eq!(e, FileError::Unreadable);
            assert_eq!(std::fs::read(&path).expect("read"), bytes);
            assert_eq!(folder.names(), ["a.mp3"]);
        }
    }
}

#[test]
fn two_different_years_in_one_frame_are_not_merged() {
    let frames = [
        audio::frame(3, "TIT2", &audio::latin("Old title")),
        audio::frame(3, "TYER", b"\x002013\x002014"),
    ]
    .concat();
    let bytes = [audio::id3v2(3, &frames), audio::mpeg(1500)].concat();
    let (_folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
    if tags::write(&path, &title("A new title")).is_ok() {
        let after = std::fs::read(&path).expect("read");
        assert_eq!(found(&after, b"2014").len(), 1, "the second year is kept");
        assert_eq!(found(&after, b"2013").len(), 1, "the first year is kept");
    } else {
        assert_eq!(std::fs::read(&path).expect("read"), bytes);
    }
}

fn lyrics3(fields: &[u8]) -> Vec<u8> {
    let mut block = b"LYRICSBEGIN".to_vec();
    block.extend(fields);
    block.extend(format!("{:06}", block.len()).as_bytes());
    block.extend(b"LYRICS200");
    block
}

#[test]
fn a_lyrics3_block_is_kept_byte_for_byte() {
    let block = lyrics3(b"IND0000200CRC0000881DBA7F5LYR00012[00:01]words");
    let old = [
        b"LYRICSBEGIN".as_slice(),
        b"[00:01]older words",
        b"LYRICSEND",
    ]
    .concat();
    let v1 = audio::id3v1("v1 title");
    let sound = audio::mpeg(3000);
    let one = audio::id3v2(3, &audio::id3_frames(3));
    let two = [
        one.clone(),
        audio::id3v2(4, &audio::frame(4, "TDRC", &audio::latin("2006"))),
    ]
    .concat();
    let ape = audio::ape_tag(&audio::ape_items());
    let mut failures = Vec::new();
    for (name, head, tail) in [
        ("one tag", &one, [block.clone(), v1.clone()].concat()),
        ("two tags", &two, [block.clone(), v1.clone()].concat()),
        ("no ID3v1 after it", &one, block.clone()),
        (
            "after an APE tag",
            &one,
            [ape, block.clone(), v1.clone()].concat(),
        ),
        (
            "the first version",
            &one,
            [old.clone(), v1.clone()].concat(),
        ),
    ] {
        let kept = if name == "the first version" {
            &old
        } else {
            &block
        };
        let bytes = [head.clone(), sound.clone(), tail.clone()].concat();
        let (folder, path) = folder_with("quirk", Kind::Mp3V23, &bytes);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("{name}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        let (blocks, sounds) = (found(&after, kept), found(&after, &sound));
        if blocks.len() != 1 {
            failures.push(format!("{name}: the block is there {} times", blocks.len()));
            continue;
        }
        if sounds.len() != 1 || sounds[0] + sound.len() > blocks[0] {
            failures.push(format!("{name}: sound at {sounds:?}, block at {blocks:?}"));
        }
        let rest = &after[blocks[0] + kept.len()..];
        let ends_well = if tail.ends_with(&v1) {
            rest.len() == 128 && rest.starts_with(b"TAG")
        } else {
            rest.is_empty()
        };
        if !ends_well {
            failures.push(format!("{name}: {} bytes follow the block", rest.len()));
        }
        let read = tags::read(&path, &[Field::Title]);
        if read != Ok(vec![(Field::Title, vec!["A new title".to_owned()])]) {
            failures.push(format!("{name}: reads back {read:?}"));
        }
        if folder.names() != ["a.mp3"] {
            failures.push(format!("{name}: left {:?}", folder.names()));
        }
    }
    all_pass(&failures);
}

#[test]
fn a_flac_behind_an_id3_tag_is_written_and_keeps_that_tag() {
    let lead = audio::id3v2(3, &audio::frame(3, "TIT2", &audio::latin("before fLaC")));
    let mut unsynced = lead.clone();
    unsynced[5] = 0x80;
    let two = [lead.clone(), lead.clone()].concat();
    let v1 = audio::id3v1("v1 title");
    let flac = Kind::Flac.bytes();
    let mut failures = Vec::new();
    for (name, lead, tail) in [
        ("a tag first", &lead, Vec::new()),
        (
            "an unsynchronised tag first and ID3v1 last",
            &unsynced,
            v1.clone(),
        ),
        ("two tags first", &two, Vec::new()),
    ] {
        let bytes = [lead.clone(), flac.clone(), tail.clone()].concat();
        let (folder, path) = folder_with("quirk", Kind::Flac, &bytes);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("{name}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        if !after.starts_with(lead) || !after[lead.len()..].starts_with(b"fLaC") {
            failures.push(format!("{name}: the leading tag changed"));
        }
        if !after.ends_with(&tail) {
            failures.push(format!("{name}: the end changed"));
        }
        let sound = &flac[flac.len() - 1500..];
        if found(&after, sound).len() != 1 {
            failures.push(format!("{name}: the sound changed"));
        }
        let read = tags::read(&path, &[Field::Title, Field::Album]);
        let album = tags::read(&folder.put("b.flac", &flac), &[Field::Album]).expect("album");
        let expected = vec![
            (Field::Title, vec!["A new title".to_owned()]),
            album[0].clone(),
        ];
        if read != Ok(expected) {
            failures.push(format!("{name}: reads back {read:?}"));
        }
    }
    all_pass(&failures);
}

#[test]
fn a_flac_behind_an_id3_tag_that_gets_shorter_keeps_its_sound() {
    let lead = audio::id3v2(3, &audio::frame(3, "TIT2", &audio::latin("before fLaC")));
    let long = "long ".repeat(4000);
    let flac = audio::flac(&with(&[("TITLE", &long)]), 1500);
    let bytes = [lead.clone(), flac.clone()].concat();
    let (_folder, path) = folder_with("quirk", Kind::Flac, &bytes);
    tags::write(&path, &title("Short")).expect("write");
    let after = std::fs::read(&path).expect("read");
    assert!(after.len() + 10_000 < bytes.len(), "the file got shorter");
    assert!(after.starts_with(&lead) && after[lead.len()..].starts_with(b"fLaC"));
    assert!(after.ends_with(&flac[flac.len() - 1500..]), "the sound");
    assert_eq!(
        tags::read(&path, &[Field::Title]),
        Ok(vec![(Field::Title, vec!["Short".to_owned()])])
    );
}

fn picture_block(data: &[u8]) -> Vec<u8> {
    let mut v = 3u32.to_be_bytes().to_vec();
    v.extend(9u32.to_be_bytes());
    v.extend(b"image/png");
    v.extend([0; 20]);
    v.extend((data.len() as u32).to_be_bytes());
    v.extend(data);
    v
}

fn flac_blocks(bytes: &[u8]) -> Vec<(u8, Vec<u8>)> {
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

#[test]
fn a_cover_inside_the_comments_does_not_stop_a_write() {
    use base64::Engine as _;
    let inside = picture_block(&audio::noise(3, 400));
    let beside = picture_block(&audio::noise(4, 500));
    let coded = base64::engine::general_purpose::STANDARD.encode(&inside);
    let list = vec![
        ("TITLE".to_owned(), "Old title".to_owned()),
        ("ALBUM".to_owned(), "Old album".to_owned()),
        ("METADATA_BLOCK_PICTURE".to_owned(), coded),
    ];
    let sound = [vec![0xFF, 0xF8, 0xC4, 0x08], audio::noise(11, 900)].concat();
    let mut failures = Vec::new();
    for (name, blocks) in [
        ("alone", vec![]),
        ("beside a picture block", vec![beside.clone()]),
    ] {
        let mut bytes = b"fLaC".to_vec();
        bytes.extend(audio::flac_block(0, false, &audio::streaminfo()));
        bytes.extend(audio::flac_block(
            4,
            blocks.is_empty(),
            &audio::comment_block(&list),
        ));
        for (i, b) in blocks.iter().enumerate() {
            bytes.extend(audio::flac_block(6, i + 1 == blocks.len(), b));
        }
        bytes.extend(&sound);
        let (_folder, path) = folder_with("quirk", Kind::Flac, &bytes);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("{name}: {e:?}"));
            continue;
        }
        let after = std::fs::read(&path).expect("read");
        let mut pictures: Vec<Vec<u8>> = flac_blocks(&after)
            .into_iter()
            .filter(|b| b.0 == 6)
            .map(|b| b.1)
            .collect();
        pictures.sort();
        let mut expected = [vec![inside.clone()], blocks.clone()].concat();
        expected.sort();
        if pictures != expected {
            failures.push(format!(
                "{name}: {} picture blocks, not the two covers",
                pictures.len()
            ));
        }
        if !after.ends_with(&sound) {
            failures.push(format!("{name}: the sound changed"));
        }
        let read = tags::read(&path, &[Field::Title, Field::Album]);
        let expected = vec![
            (Field::Title, vec!["A new title".to_owned()]),
            (Field::Album, vec!["Old album".to_owned()]),
        ];
        if read != Ok(expected) {
            failures.push(format!("{name}: reads back {read:?}"));
        }
    }
    all_pass(&failures);
}
