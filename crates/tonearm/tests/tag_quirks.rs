#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;

use std::path::PathBuf;

use audio::{Folder, Kind, Meta, atom, data};
use inspect::{key, parts};
use tonearm::tidy::tags::{self, Field, Skip, Values};

fn title(value: &str) -> Values {
    vec![(Field::Title, vec![value.to_owned()])]
}

fn all_pass(failures: &[String]) {
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

fn folder_with(kind: Kind, bytes: &[u8]) -> (Folder, PathBuf) {
    let folder = Folder::new("quirk");
    let path = folder.put(kind.file(), bytes);
    (folder, path)
}

fn takes_a_title(name: &str, kind: Kind, bytes: &[u8], failures: &mut Vec<String>) {
    let (folder, path) = folder_with(kind, bytes);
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
    let (_folder, path) = folder_with(Kind::Flac, &audio::flac(&list, 1500));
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
        let (_folder, path) = folder_with(kind, &bytes);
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
#[ignore = "defect: a year like 2007/2008 makes an MP3, WAV or AIFF unwritable (Unreadable)"]
fn a_year_that_is_not_one_year_does_not_stop_a_write() {
    let mut failures = Vec::new();
    for value in ["2007/2008", "unknown"] {
        let frames = with_frame("TYER", &audio::latin(value));
        every_id3_format_takes(value, &frames, &mut failures);
    }
    all_pass(&failures);
}

#[test]
#[ignore = "defect: a vinyl side as track number makes an MP3, WAV or AIFF unwritable"]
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
    let (_folder, path) = folder_with(Kind::M4a, &m4a_with(atom(b"tmpo", &data(21, &[0, 120]))));
    assert_eq!(tags::write(&path, &title("A new title")), Ok(()));
    let after = parts(Kind::M4a, &std::fs::read(&path).expect("read")).expect("parses");
    let held = after.items.iter().find(|i| i.0 == "tmpo").expect("tempo");
    assert_eq!(held.1.iter().map(|&b| u32::from(b)).sum::<u32>(), 120);
}

fn m4a_takes_a_title(bytes: &[u8]) {
    let (_folder, path) = folder_with(Kind::M4a, bytes);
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
    let (_folder, path) = folder_with(Kind::M4a, &bytes);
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
        let (_folder, path) = folder_with(Kind::M4a, &bytes);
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
        let (_folder, path) = folder_with(Kind::Mp3V23, &bytes);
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
#[ignore = "defect: an ID3 tag with an extended header cannot be written (SoundChanged)"]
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
        let (_folder, path) = folder_with(Kind::Mp3V23, &bytes);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("v2.{major}: {e:?}"));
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
        let (folder, path) = folder_with(Kind::Mp3V23, &bytes);
        let done = tags::write(&path, &title("A new title"));
        assert!(
            matches!(done, Err(Skip::OthersLost(_) | Skip::Unreadable)),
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
    assert_eq!(tags::write(&link, &title("X")), Err(Skip::Link));
    assert_eq!(tags::read(&link, &[Field::Title]), Ok(title("Old title")));
    assert_eq!(Skip::Link.words(), "it is a link to a file, not a file");
    assert!(!Skip::Link.worth_retrying());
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
    let (folder, path) = folder_with(Kind::Flac, &Kind::Flac.bytes());
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o200)).expect("mode");
    assert_eq!(tags::read(&path, &[Field::Title]), Err(Skip::NoAccess));
    assert_eq!(tags::write(&path, &title("X")), Err(Skip::NoAccess));
    assert_eq!(folder.names(), ["a.flac"]);
    assert_eq!(
        Skip::NoAccess.words(),
        "the server has no permission to read the file"
    );
    assert!(Skip::NoAccess.worth_retrying());
}

#[cfg(unix)]
#[test]
#[ignore = "defect: a folder that may not be entered is reported as a read-only library on write"]
fn a_folder_that_may_not_be_entered_is_not_called_read_only() {
    use std::os::unix::fs::PermissionsExt as _;
    // SAFETY: geteuid has no preconditions and cannot fail.
    if unsafe { libc::geteuid() } == 0 {
        println!("skipped: root enters anything");
        return;
    }
    let (folder, path) = folder_with(Kind::Flac, &Kind::Flac.bytes());
    std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o600)).expect("mode");
    let read = tags::read(&path, &[Field::Title]);
    let written = tags::write(&path, &title("X"));
    std::fs::set_permissions(folder.path(), std::fs::Permissions::from_mode(0o755)).expect("mode");
    assert_eq!(std::fs::read(&path).expect("read"), Kind::Flac.bytes());
    assert_eq!((read, written), (Err(Skip::NoAccess), Err(Skip::NoAccess)));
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
    let (_folder, path) = folder_with(Kind::M4a, &bytes);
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
#[ignore = "defect: tags under moov/meta beside a udta are not read; a write is refused"]
fn an_m4a_with_its_tags_under_moov_beside_udta_shows_them() {
    let bytes = audio::m4a_of(1500, false, false, Meta::Moov(audio::ilst()));
    let (_folder, path) = folder_with(Kind::M4a, &bytes);
    assert_eq!(
        tags::read(&path, &[Field::Album]),
        Ok(vec![(Field::Album, vec!["Old album".to_owned()])])
    );
}

#[test]
fn an_m4a_with_its_tags_under_moov_beside_udta_is_not_given_a_second_list() {
    let bytes = audio::m4a_of(1500, false, false, Meta::Moov(audio::ilst()));
    let (_folder, path) = folder_with(Kind::M4a, &bytes);
    let done = tags::write(&path, &title("A new title"));
    assert!(matches!(done, Err(Skip::OthersLost(_))), "{done:?}");
    assert_eq!(std::fs::read(&path).expect("file"), bytes);
}

#[test]
fn a_flac_that_cannot_be_written_is_still_read() {
    let list = [("TITLE".to_owned(), "Old title".to_owned())];
    let mut bytes = audio::flac(&list, 1500);
    let after_stream_info = 4 + 4 + 34;
    let tiny_picture = audio::flac_block(6, false, &[0; 4]);
    bytes.splice(after_stream_info..after_stream_info, tiny_picture);
    let (_folder, path) = folder_with(Kind::Flac, &bytes);
    assert!(tags::write(&path, &title("A new title")).is_err());
    assert_eq!(
        tags::read(&path, &[Field::Title]),
        Ok(vec![(Field::Title, vec!["Old title".to_owned()])])
    );
}

#[test]
#[ignore = "defect: an MP3, WAV or AIFF with the year unknown cannot be read at all (Unreadable)"]
fn an_id3_file_with_an_unknown_year_is_still_read() {
    let tag = audio::id3v2(3, &with_frame("TYER", &audio::latin("unknown")));
    let mut failures = Vec::new();
    for (kind, bytes) in [
        (Kind::Mp3V23, [tag.clone(), audio::mpeg(1500)].concat()),
        (Kind::Wav, audio::wav(Some(&tag), 1500)),
        (Kind::Aiff, audio::aiff(Some(&tag), 1500)),
    ] {
        let (_folder, path) = folder_with(kind, &bytes);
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
    let (_folder, path) = folder_with(Kind::M4a, &bytes);
    let done = tags::write(&path, &title("A new title"));
    assert!(done.is_err(), "reported done with no sound to compare");
    assert_eq!(std::fs::read(&path).expect("read"), bytes);
}
