#![cfg(unix)]

#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;
mod support;

use std::fs::{File, OpenOptions};
use std::os::unix::fs::{MetadataExt as _, symlink};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use audio::{EVERY, Folder, Kind, Rng, all_pass, folder_with};
use inspect::{Parts, key, parts};
use support::set_mode;
use tonearm::fileerror::FileError;
use tonearm::tidy::tags::{self, Field, Values};

const TITLE: [Field; 1] = [Field::Title];
const MARK: usize = 24;
const SOUND: usize = 200;

fn title(value: &str) -> Values {
    vec![(Field::Title, vec![value.to_owned()])]
}

fn mode(path: &Path) -> u32 {
    std::fs::metadata(path).expect("metadata").mode() & 0o7777
}

fn is_root() -> bool {
    // SAFETY: geteuid has no preconditions and cannot fail.
    unsafe { libc::geteuid() == 0 }
}

fn legal(kind: Kind, name: &str) -> bool {
    match kind {
        Kind::Flac | Kind::Ogg | Kind::Opus => name
            .bytes()
            .all(|b| (0x20..=0x7D).contains(&b) && b != b'='),
        Kind::Mp3V23 | Kind::Mp3V24 | Kind::Wav | Kind::Aiff => {
            let id = name.split(':').next().unwrap_or_default();
            name.starts_with("ape:")
                || matches!(id, "v1" | "date" | "chunk")
                || id.len() == 4
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        }
        _ => true,
    }
}

fn kept_but_the_title(kind: Kind, before: &[u8], after: &[u8]) -> Result<(), String> {
    let Some(old) = parts(kind, before) else {
        return sound_marks_kept(kind, before, after);
    };
    let new = parts(kind, after).ok_or("the written file does not parse")?;
    let named = [key(kind, Field::Title), "/moov/udta/meta/hdlr"];
    let (mut was, mut is) = (old.without(&named), new.without(&named));
    was.retain(|(name, _)| legal(kind, name));
    for (_, value) in was.iter_mut().chain(&mut is) {
        while value.last() == Some(&0) {
            value.pop();
        }
    }
    was.retain(|(_, value)| !value.is_empty());
    for item in is {
        if let Some(at) = was.iter().position(|w| *w == item) {
            was.swap_remove(at);
        }
    }
    if !was.is_empty() {
        let lost: Vec<&String> = was.iter().map(|i| &i.0).collect();
        return Err(format!("lost {lost:?}"));
    }
    if new.sound != old.sound {
        return Err("the sound changed".to_owned());
    }
    Ok(())
}

fn has(bytes: &[u8], mark: &[u8]) -> bool {
    bytes.windows(mark.len()).any(|w| w == mark)
}

fn marks(kind: Kind) -> [Vec<u8>; 2] {
    let sound = parts(kind, &kind.build(SOUND)).expect("parses").sound;
    assert!(sound.len() >= 2 * MARK, "{kind:?}: too little sound");
    [sound[..MARK].to_vec(), sound[sound.len() - MARK..].to_vec()]
}

fn sound_marks_kept(kind: Kind, before: &[u8], after: &[u8]) -> Result<(), String> {
    match marks(kind).iter().any(|m| has(before, m) && !has(after, m)) {
        true => Err("written, and sound it had is gone".to_owned()),
        false => Ok(()),
    }
}

#[derive(Default)]
struct Tally {
    written: u32,
    unread: u32,
    marked: u32,
}

impl Tally {
    fn shown(&self, what: &str) {
        println!(
            "{what}: {} writes done and examined, {} of them on a file the inspector cannot read (held to the first and last {MARK} bytes of sound, where the file had them: {})",
            self.written, self.unread, self.marked
        );
        assert!(self.written > 0, "{what}: no write was examined");
    }
}

fn whole(kind: Kind, path: &Path) -> Parts {
    parts(kind, &std::fs::read(path).expect("read")).expect("parses")
}

#[test]
fn a_file_without_a_write_bit_is_left_alone() {
    for kind in EVERY {
        for bits in [0o444, 0o400, 0o440] {
            let (folder, path) = folder_with("readonly", kind, &kind.bytes());
            set_mode(&path, bits);
            let done = tags::write(&path, &title("X"));
            assert_eq!(done, Err(FileError::ReadOnly), "{kind:?} {bits:o}");
            assert_eq!(
                std::fs::read(&path).expect("read"),
                kind.bytes(),
                "{kind:?}"
            );
            assert_eq!(mode(&path), bits, "{kind:?}");
            assert_eq!(folder.names(), [kind.file()], "{kind:?}");
            assert!(tags::read(&path, &TITLE).is_ok(), "{kind:?}");
        }
    }
    assert_eq!(
        FileError::ReadOnly.to_string(),
        "it cannot be written: read-only, or no permission"
    );
    assert!(FileError::ReadOnly.worth_retrying());
}

#[test]
fn a_file_in_a_read_only_folder_is_left_alone() {
    if is_root() {
        println!("skipped: root writes into read-only folders");
        return;
    }
    for kind in EVERY {
        let (folder, path) = folder_with("locked", kind, &kind.bytes());
        set_mode(folder.path(), 0o555);
        let done = tags::write(&path, &title("X"));
        assert_eq!(done, Err(FileError::ReadOnly), "{kind:?}");
        assert_eq!(
            std::fs::read(&path).expect("read"),
            kind.bytes(),
            "{kind:?}"
        );
        assert_eq!(folder.names(), [kind.file()], "{kind:?}");
        assert!(tags::read(&path, &TITLE).is_ok(), "{kind:?}");
    }
    assert!(FileError::ReadOnlyFolder.to_string().contains("read-only"));
    assert!(FileError::ReadOnlyFolder.worth_retrying());
}

#[test]
fn a_file_that_is_not_there_is_gone() {
    for kind in EVERY {
        let folder = Folder::new("gone");
        for path in [
            folder.path().join(kind.file()),
            folder.path().join("no such folder").join(kind.file()),
        ] {
            assert_eq!(
                tags::write(&path, &title("X")),
                Err(FileError::Missing),
                "{kind:?}"
            );
            assert_eq!(
                tags::read(&path, &TITLE),
                Err(FileError::Missing),
                "{kind:?}"
            );
        }
        assert!(folder.names().is_empty(), "{kind:?}");
    }
    assert!(!FileError::Missing.worth_retrying());
}

#[test]
fn a_folder_named_like_a_song_is_left_alone() {
    let folder = Folder::new("dir");
    let path = folder.path().join("a.mp3");
    std::fs::create_dir(&path).expect("dir");
    assert!(tags::write(&path, &title("X")).is_err());
    assert!(tags::read(&path, &TITLE).is_err());
    assert_eq!(folder.names(), ["a.mp3"]);
    assert!(std::fs::metadata(&path).expect("still").is_dir());
}

#[test]
fn what_is_not_audio_is_left_alone() {
    let names = [
        "a.mp3", "a.flac", "a.m4a", "a.ogg", "a.opus", "a.wav", "a.aiff", "a.ape", "a.wv", "a.txt",
        "a",
    ];
    let contents: [&[u8]; 4] = [
        b"",
        b"not audio at all",
        b"<!doctype html><title>404</title>",
        audio::PNG,
    ];
    let mut failures = Vec::new();
    for name in names {
        for content in contents {
            let folder = Folder::new("junk");
            let path = folder.put(name, content);
            let done = tags::write(&path, &title("X"));
            if !matches!(
                done,
                Err(FileError::Unsupported | FileError::Unreadable | FileError::Unsaved)
            ) {
                failures.push(format!("{name} {} bytes: {done:?}", content.len()));
            }
            assert_eq!(std::fs::read(&path).expect("read"), content, "{name}");
            assert_eq!(folder.names(), [name]);
        }
    }
    all_pass(&failures);
    let folder = Folder::new("junk");
    let path = folder.put("a.txt", b"words");
    assert_eq!(tags::write(&path, &title("X")), Err(FileError::Unsupported));
    assert_eq!(tags::read(&path, &TITLE), Err(FileError::Unsupported));
}

type Verdict = fn(Kind, &[u8], &[u8]) -> Result<(), String>;

fn sound_is_kept(kind: Kind, before: &[u8], after: &[u8]) -> Result<(), String> {
    match (parts(kind, before), parts(kind, after)) {
        (Some(old), Some(new)) if old.sound != new.sound => Err("the sound changed".to_owned()),
        (Some(_), None) => Err("the written file does not parse".to_owned()),
        (None, _) => sound_marks_kept(kind, before, after),
        _ => Ok(()),
    }
}

fn damaged(
    kind: Kind,
    bytes: &[u8],
    what: &str,
    holds: Verdict,
    tally: &mut Tally,
    failures: &mut Vec<String>,
) {
    let (folder, path) = folder_with("damaged", kind, bytes);
    let done = catch_unwind(AssertUnwindSafe(|| {
        let _ = tags::read(&path, &TITLE);
        tags::write(&path, &title("A new title"))
    }));
    assert_eq!(folder.names(), [kind.file()], "{kind:?} {what}");
    let after = std::fs::read(&path).expect("read");
    let verdict = match done {
        Err(_) => Err("panic".to_owned()),
        Ok(Err(_)) if after != bytes => Err("refused, but the file changed".to_owned()),
        Ok(Err(_)) => Ok(()),
        Ok(Ok(())) => {
            tally.written += 1;
            if parts(kind, bytes).is_none() {
                tally.unread += 1;
                tally.marked += u32::from(marks(kind).iter().any(|m| has(bytes, m)));
            }
            holds(kind, bytes, &after)
        }
    };
    if let Err(why) = verdict {
        failures.push(format!("{kind:?} {what}: {why}"));
    }
}

#[test]
fn a_file_cut_short_anywhere_is_never_made_worse() {
    let (mut failures, mut tally) = (Vec::new(), Tally::default());
    for kind in EVERY {
        let bytes = kind.build(SOUND);
        for cut in (0..bytes.len()).step_by(3) {
            let what = format!("cut at {cut}");
            damaged(
                kind,
                &bytes[..cut],
                &what,
                kept_but_the_title,
                &mut tally,
                &mut failures,
            );
            if failures.len() > 40 {
                all_pass(&failures);
            }
        }
    }
    tally.shown("cut short");
    all_pass(&failures);
}

fn wrong_bytes(kinds: &[Kind], holds: Verdict) {
    let (mut failures, mut tally) = (Vec::new(), Tally::default());
    for &kind in kinds {
        let bytes = kind.build(SOUND);
        let mut rng = Rng(kind as u64 * 977 + 5);
        for case in 0..600 {
            let mut broken = bytes.clone();
            for _ in 0..1 + rng.below(3) {
                let at = 4 + rng.below(broken.len() - 4);
                broken[at] = match rng.below(4) {
                    0 => 0,
                    1 => 0xFF,
                    2 => broken[at] ^ (1 << rng.below(8)),
                    _ => (rng.next() & 0xFF) as u8,
                };
            }
            let what = format!("case {case}");
            damaged(kind, &broken, &what, holds, &mut tally, &mut failures);
            if failures.len() > 40 {
                all_pass(&failures);
            }
        }
    }
    tally.shown("wrong bytes");
    all_pass(&failures);
}

#[test]
#[ignore = "defect: text named .mp3 or .wv is refused as a layout that cannot be rewritten"]
fn what_is_not_audio_is_called_that() {
    for name in ["a.mp3", "a.wv"] {
        let folder = Folder::new("junk");
        let path = folder.put(name, b"<!doctype html><title>404</title>");
        let done = tags::write(&path, &title("X"));
        assert!(
            matches!(done, Err(FileError::Unsupported | FileError::Unreadable)),
            "{name}: {done:?}"
        );
    }
}

#[test]
#[ignore = "defect: a FLAC that starts with an ID3v2 tag cannot be written (Unsaved)"]
fn a_flac_that_starts_with_an_id3_tag_is_written() {
    let lead = audio::id3v2(4, &audio::frame(4, "TIT2", &audio::latin("before fLaC")));
    let bytes = [lead, Kind::Flac.bytes()].concat();
    let (folder, path) = folder_with("leading", Kind::Flac, &bytes);
    assert_eq!(tags::write(&path, &title("A new title")), Ok(()));
    let after = std::fs::read(&path).expect("read");
    assert_eq!(kept_but_the_title(Kind::Flac, &bytes, &after), Ok(()));
    assert_eq!(folder.names(), ["a.flac"]);
}

#[test]
fn a_field_with_an_odd_name_is_kept_or_the_write_refused() {
    let mut list = audio::vorbis_list();
    list.push(("\u{c9}VALUATION".to_owned(), "keep me".to_owned()));
    let odd = audio::id3v2(
        3,
        &[
            audio::frame(3, "TIT2", &audio::latin("Old title")),
            audio::frame(3, "TT2\0", &audio::latin("keep me")),
        ]
        .concat(),
    );
    let mut failures = Vec::new();
    for (kind, bytes) in [
        (Kind::Flac, audio::flac(&list, 1500)),
        (Kind::Ogg, audio::ogg(false, &list, 1500)),
        (Kind::Opus, audio::ogg(true, &list, 1500)),
        (Kind::Mp3V23, [odd, audio::mpeg(1500)].concat()),
    ] {
        let (_folder, path) = folder_with("odd", kind, &bytes);
        if tags::write(&path, &title("A new title")).is_ok() {
            let after = std::fs::read(&path).expect("read");
            if !after.windows(7).any(|w| w == b"keep me") {
                failures.push(format!("{kind:?}: the field is gone"));
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn a_file_with_wrong_bytes_never_loses_its_sound() {
    wrong_bytes(&EVERY, sound_is_kept);
}

fn holds_odd_items(kind: Kind) -> bool {
    matches!(
        kind,
        Kind::M4a | Kind::M4aSoundFirst | Kind::Ape | Kind::WavPack
    )
}

#[test]
fn a_file_with_wrong_bytes_is_never_made_worse() {
    let kinds: Vec<Kind> = EVERY.into_iter().filter(|k| !holds_odd_items(*k)).collect();
    wrong_bytes(&kinds, kept_but_the_title);
}

#[test]
#[ignore = "defect: an M4A atom with an unknown name or a flag that is not 0 or 1 is written back in another width or as 1, and an APE item loses flag bits that mean nothing, in a write reported as done: 5 of 2400 seeded cases"]
fn an_m4a_or_ape_file_with_wrong_bytes_is_never_made_worse() {
    let kinds: Vec<Kind> = EVERY.into_iter().filter(|k| holds_odd_items(*k)).collect();
    wrong_bytes(&kinds, kept_but_the_title);
}

#[test]
fn a_wav_with_an_odd_info_chunk_keeps_its_id3_tag() {
    let bytes = replaced(Kind::Wav.bytes(), b"IART", b"\x8DART");
    let (_folder, path) = folder_with("info", Kind::Wav, &bytes);
    let held = vec![(Field::Artist, vec!["Old artist".to_owned()])];
    let read = tags::read(&path, &[Field::Artist]);
    if tags::write(&path, &title("A new title")).is_ok() {
        assert_eq!(whole(Kind::Wav, &path).of("TPE1"), ["Old artist"]);
        assert_eq!(read, Ok(held));
    } else {
        assert_eq!(std::fs::read(&path).expect("read"), bytes);
    }
}

fn replaced(mut bytes: Vec<u8>, from: &[u8], to: &[u8]) -> Vec<u8> {
    assert_eq!(from.len(), to.len());
    let at = bytes
        .windows(from.len())
        .position(|w| w == from)
        .expect("in the fixture");
    bytes[at..at + to.len()].copy_from_slice(to);
    bytes
}

fn with_a_latin_album(kind: Kind) -> Vec<u8> {
    let tag: &[u8] = match kind {
        Kind::Ape | Kind::WavPack => b"Album\0Old album",
        Kind::M4a => b"\0\0\0\0Old album",
        _ => b"ALBUM=Old album",
    };
    let mut odd = tag.to_vec();
    let at = odd.len() - 6;
    odd[at] = 0xE9;
    let bytes = replaced(kind.bytes(), tag, &odd);
    if matches!(kind, Kind::Ogg | Kind::Opus) {
        repaged(&bytes)
    } else {
        bytes
    }
}

fn a_latin_album_is_kept(kinds: &[Kind]) {
    let cases = kinds
        .iter()
        .map(|&kind| (kind, with_a_latin_album(kind)))
        .collect::<Vec<_>>();
    let mut failures = Vec::new();
    for (kind, bytes) in cases {
        let (_folder, path) = folder_with("latin", kind, &bytes);
        let done = tags::write(&path, &title("A new title"));
        let after = std::fs::read(&path).expect("read");
        match done {
            Ok(()) if !after.windows(9).any(|w| w == b"Old\xE9album") => {
                failures.push(format!("{kind:?}: reported done, the album is gone"));
            }
            Ok(()) => {}
            Err(_) => assert_eq!(after, bytes, "{kind:?}"),
        }
    }
    all_pass(&failures);
}

#[test]
fn a_text_that_is_not_utf8_in_an_ape_tag_is_kept_or_the_write_refused() {
    a_latin_album_is_kept(&[Kind::Ape, Kind::WavPack]);
}

#[test]
fn a_text_that_is_not_utf8_is_kept_or_the_write_refused() {
    a_latin_album_is_kept(&[Kind::Flac, Kind::Ogg, Kind::Opus, Kind::M4a]);
}

fn repaged(bytes: &[u8]) -> Vec<u8> {
    let mut out = bytes.to_vec();
    let mut at = 0;
    while at < out.len() {
        let segments = usize::from(out[at + 26]);
        let body: usize = out[at + 27..at + 27 + segments]
            .iter()
            .map(|&l| usize::from(l))
            .sum();
        let end = at + 27 + segments + body;
        out[at + 22..at + 26].fill(0);
        let crc = audio::ogg_crc(&out[at..end]);
        out[at + 22..at + 26].copy_from_slice(&crc.to_le_bytes());
        at = end;
    }
    out
}

#[test]
fn tags_before_and_after_the_sound_are_kept() {
    let ape = audio::ape_tag(&audio::ape_items());
    let v1 = audio::id3v1("v1 title");
    let tagged = audio::mp3(4, 1500);
    let cases: Vec<(&str, Kind, Vec<u8>)> = vec![
        ("mp3 v1", Kind::Mp3V24, [&tagged[..], &v1].concat()),
        ("mp3 ape", Kind::Mp3V24, [&tagged[..], &ape].concat()),
        (
            "mp3 ape v1",
            Kind::Mp3V24,
            [&tagged[..], &ape, &v1].concat(),
        ),
        (
            "mp3 only v1",
            Kind::Mp3V24,
            [&audio::mpeg(1500)[..], &v1].concat(),
        ),
        (
            "flac v1",
            Kind::Flac,
            [&Kind::Flac.bytes()[..], &v1].concat(),
        ),
        ("ape v1", Kind::Ape, [&Kind::Ape.bytes()[..], &v1].concat()),
        (
            "wavpack v1",
            Kind::WavPack,
            [&Kind::WavPack.bytes()[..], &v1].concat(),
        ),
    ];
    let mut failures = Vec::new();
    for (name, kind, bytes) in cases {
        let (folder, path) = folder_with("trailing", kind, &bytes);
        let before = parts(kind, &bytes).expect(name);
        if let Err(e) = tags::write(&path, &title("A new title")) {
            failures.push(format!("{name}: {e:?}"));
        } else {
            let after = std::fs::read(&path).expect("read");
            if let Err(why) = kept_but_the_title(kind, &bytes, &after) {
                failures.push(format!("{name}: {why}"));
            }
            let now = parts(kind, &after).expect(name);
            if now.of(key(kind, Field::Title)) != ["A new title"] {
                failures.push(format!("{name}: {:?}", now.of(key(kind, Field::Title))));
            }
            if now.of("v1").len() != before.of("v1").len() {
                failures.push(format!("{name}: ID3v1 tags {}", now.of("v1").len()));
            }
        }
        assert_eq!(folder.names(), [kind.file()], "{name}");
    }
    all_pass(&failures);
}

fn unmarked(value: &str) -> Vec<u8> {
    std::iter::once(1)
        .chain(value.encode_utf16().flat_map(u16::to_le_bytes))
        .collect()
}

fn defects() -> Vec<(&'static str, Vec<u8>)> {
    let unmarked_tag = audio::id3v2(
        3,
        &[
            audio::frame(3, "TIT2", &unmarked("Old title")),
            audio::frame(3, "TPE1", &unmarked("Sigur Rós")),
            audio::frame(3, "TALB", &unmarked("Кино")),
        ]
        .concat(),
    );
    let mut comm = b"\x00\x00\x00\x00note\x00".to_vec();
    comm.extend(b"a comment");
    let blank_language = audio::id3v2(
        3,
        &[
            audio::frame(3, "TIT2", &audio::latin("Old title")),
            audio::frame(3, "TPE1", &audio::latin("Sigur Rós")),
            audio::frame(3, "COMM", &comm),
        ]
        .concat(),
    );
    vec![
        ("UTF-16 without a byte order mark", unmarked_tag),
        ("blank comment language", blank_language),
    ]
}

fn defect_is_handled(name: &str, kind: Kind, bytes: &[u8], failures: &mut Vec<String>) {
    let (folder, path) = folder_with("defect", kind, bytes);
    let fields = [Field::Title, Field::Artist];
    match tags::read(&path, &fields) {
        Ok(v) if v[0].1 == ["Old title"] => {}
        other => failures.push(format!("{kind:?} {name}: read {other:?}")),
    }
    match tags::write(&path, &title("A new title")) {
        Ok(()) => {
            let back = tags::read(&path, &TITLE).expect("read");
            assert_eq!(back, title("A new title"), "{kind:?} {name}");
        }
        Err(e) => {
            failures.push(format!("{kind:?} {name}: write {e:?}"));
            assert_eq!(
                std::fs::read(&path).expect("read"),
                bytes,
                "{kind:?} {name}"
            );
        }
    }
    assert_eq!(folder.names(), [kind.file()], "{kind:?} {name}");
}

#[test]
fn broken_id3_tags_on_an_mp3_are_read_and_written() {
    let mut failures = Vec::new();
    for (name, tag) in defects() {
        let file = [&tag[..], &audio::mpeg(1500)].concat();
        defect_is_handled(name, Kind::Mp3V23, &file, &mut failures);
    }
    all_pass(&failures);
}

#[test]
#[ignore = "defect: ID3 repairs exist for MP3 only, WAV and AIFF are refused or misread"]
fn broken_id3_tags_in_wav_and_aiff_are_read_and_written() {
    let mut failures = Vec::new();
    for (name, tag) in defects() {
        defect_is_handled(
            name,
            Kind::Wav,
            &audio::wav(Some(&tag), 1500),
            &mut failures,
        );
        defect_is_handled(
            name,
            Kind::Aiff,
            &audio::aiff(Some(&tag), 1500),
            &mut failures,
        );
    }
    all_pass(&failures);
}

#[test]
fn stacked_id3_tags_become_one_and_the_first_wins() {
    let first = audio::id3v2(
        3,
        &[
            audio::frame(3, "TIT2", &audio::latin("Old title")),
            audio::frame(3, "TPE1", &audio::latin("First artist")),
            audio::frame(3, "PRIV", b"example.owner\x00\x01\x02\x03"),
        ]
        .concat(),
    );
    let second = audio::id3v2(
        3,
        &[
            audio::frame(3, "TPE1", &audio::latin("Second artist")),
            audio::frame(3, "TSSE", &audio::latin("an encoder")),
            audio::frame(3, "TXXX", b"\x00MY RATING\x00five"),
        ]
        .concat(),
    );
    for gap in [0, 1, 1500, 200_000] {
        let file = [&first[..], &second, &vec![0; gap], &audio::mpeg(1500)].concat();
        let (folder, path) = folder_with("stacked", Kind::Mp3V23, &file);
        let fields = [Field::Title, Field::Artist];
        let held = vec![
            (Field::Title, vec!["Old title".to_owned()]),
            (Field::Artist, vec!["First artist".to_owned()]),
        ];
        assert_eq!(tags::read(&path, &fields), Ok(held), "gap {gap}");
        assert_eq!(
            tags::write(&path, &title("A new title")),
            Ok(()),
            "gap {gap}"
        );
        let now = whole(Kind::Mp3V23, &path);
        assert_eq!(now.of("TPE1"), ["First artist"], "gap {gap}");
        assert_eq!(now.of("TSSE"), ["an encoder"], "gap {gap}");
        assert_eq!(now.of("TXXX:MY RATING"), ["five"], "gap {gap}");
        assert!(!now.of("PRIV:example.owner").is_empty(), "gap {gap}");
        assert_eq!(now.sound, audio::mpeg(1500), "gap {gap}");
        assert_eq!(folder.names(), ["a.mp3"]);
    }
}

#[test]
fn junk_between_the_tag_and_the_sound_does_not_stop_a_write() {
    let tag = audio::id3v2(4, &audio::id3_frames(4));
    let mut failures = Vec::new();
    for gap in [1, 1023, 1025, 4096, 65_537, 700_000] {
        let file = [&tag[..], &vec![0; gap], &audio::mpeg(1500)].concat();
        let (folder, path) = folder_with("padding", Kind::Mp3V24, &file);
        match tags::write(&path, &title("A new title")) {
            Ok(()) => {
                let now = whole(Kind::Mp3V24, &path);
                assert_eq!(now.sound, audio::mpeg(1500), "gap {gap}");
                assert_eq!(now.of("TIT2"), ["A new title"], "gap {gap}");
            }
            Err(e) => failures.push(format!("{gap} zeros: {e:?}")),
        }
        assert_eq!(folder.names(), ["a.mp3"]);
    }
    all_pass(&failures);
}

fn whole_seconds(path: &Path) -> u64 {
    let t = std::fs::metadata(path).expect("metadata").modified();
    t.expect("time")
        .duration_since(UNIX_EPOCH)
        .expect("after 1970")
        .as_secs()
}

#[test]
fn the_time_moves_forward_by_at_least_a_second() {
    for kind in EVERY {
        for offset in [-100_000_000i64, -2, 0, 3600, 100_000_000] {
            let (_folder, path) = folder_with("mtime", kind, &kind.bytes());
            let now = SystemTime::now();
            let by = Duration::from_secs(offset.unsigned_abs());
            let stamp = if offset < 0 { now - by } else { now + by };
            let file = OpenOptions::new().write(true).open(&path).expect("open");
            file.set_modified(stamp).expect("stamp");
            drop(file);
            let was = whole_seconds(&path);
            tags::write(&path, &title("X")).expect("write");
            assert!(whole_seconds(&path) > was, "{kind:?} {offset}");
        }
    }
}

#[test]
fn the_mode_bits_and_the_owner_are_kept() {
    for kind in EVERY {
        for bits in [0o600, 0o604, 0o640, 0o660, 0o664, 0o666, 0o755, 0o200] {
            let (_folder, path) = folder_with("mode", kind, &kind.bytes());
            set_mode(&path, bits);
            let was = std::fs::metadata(&path).expect("metadata");
            let done = tags::write(&path, &title("X"));
            if bits == 0o200 && !is_root() {
                assert!(done.is_err(), "{kind:?}");
            } else {
                assert_eq!(done, Ok(()), "{kind:?} {bits:o}");
            }
            let now = std::fs::metadata(&path).expect("metadata");
            assert_eq!(mode(&path), bits, "{kind:?}");
            assert_eq!((now.uid(), now.gid()), (was.uid(), was.gid()), "{kind:?}");
        }
    }
}

#[test]
fn a_group_other_than_the_writers_own_is_kept() {
    let mut groups = [0; 64];
    // SAFETY: the buffer holds as many entries as the size passed.
    let count = unsafe { libc::getgroups(64, groups.as_mut_ptr()) };
    // SAFETY: getegid has no preconditions and cannot fail.
    let own = unsafe { libc::getegid() };
    let held = &groups[..usize::try_from(count).unwrap_or(0)];
    let Some(other) = held.iter().copied().find(|g| *g != own) else {
        println!("skipped: this user has no second group");
        return;
    };
    println!("checking with group {other}");
    for kind in EVERY {
        let (_folder, path) = folder_with("group", kind, &kind.bytes());
        std::os::unix::fs::chown(&path, None, Some(other)).expect("chown");
        tags::write(&path, &title("X")).expect("write");
        assert_eq!(
            std::fs::metadata(&path).expect("metadata").gid(),
            other,
            "{kind:?}"
        );
    }
}

#[test]
fn other_files_in_the_folder_are_not_touched() {
    let (folder, path) = folder_with("others", Kind::Flac, &Kind::Flac.bytes());
    let others = [
        ".tonearm-copy-1-0.tmp",
        ".tonearm-7-7.tmp",
        "b.flac",
        "cover.jpg",
    ];
    for name in others {
        folder.put(name, name.as_bytes());
    }
    tags::write(&path, &title("X")).expect("write");
    for name in others {
        let held = std::fs::read(folder.path().join(name)).expect("read");
        assert_eq!(held, name.as_bytes(), "{name}");
    }
    assert_eq!(folder.names().len(), others.len() + 1);
}

#[test]
fn a_very_long_file_name_is_written() {
    let folder = Folder::new("name");
    let name = format!("{}.flac", "é".repeat(120));
    let path = folder.put(&name, &Kind::Flac.bytes());
    assert_eq!(tags::write(&path, &title("X")), Ok(()));
    assert_eq!(folder.names(), [name]);
}

fn linked(kind: Kind) -> (Folder, PathBuf, PathBuf) {
    let folder = Folder::new("link");
    let target = folder.put(&format!("target-{}", kind.file()), &kind.bytes());
    let link = folder.path().join(kind.file());
    symlink(&target, &link).expect("link");
    (folder, target, link)
}

#[test]
fn a_symlink_is_never_replaced_by_a_copy() {
    for kind in EVERY {
        let (folder, target, link) = linked(kind);
        let done = tags::write(&link, &title("X"));
        assert!(
            std::fs::symlink_metadata(&link).expect("link").is_symlink(),
            "{kind:?}"
        );
        if done.is_err() {
            assert_eq!(
                std::fs::read(&target).expect("read"),
                kind.bytes(),
                "{kind:?}"
            );
        }
        assert_eq!(folder.names().len(), 2, "{kind:?}");
    }
    let folder = Folder::new("dangling");
    let link = folder.path().join("a.mp3");
    symlink(folder.path().join("nowhere.mp3"), &link).expect("link");
    assert_eq!(tags::write(&link, &title("X")), Err(FileError::Link));
    assert_eq!(folder.names(), ["a.mp3"]);
}

#[test]
fn a_symlink_is_refused_for_what_it_is_or_written_through() {
    let (_folder, _target, link) = linked(Kind::Flac);
    let done = tags::write(&link, &title("X"));
    assert_ne!(done, Err(FileError::Changed));
}

#[test]
fn a_file_that_cannot_be_read_is_not_called_a_read_only_library() {
    if is_root() {
        println!("skipped: root reads anything");
        return;
    }
    let (folder, path) = folder_with("noread", Kind::Flac, &Kind::Flac.bytes());
    set_mode(&path, 0o200);
    let read = tags::read(&path, &TITLE);
    let written = tags::write(&path, &title("X"));
    set_mode(&path, 0o644);
    assert_eq!(std::fs::read(&path).expect("read"), Kind::Flac.bytes());
    assert_eq!(folder.names(), ["a.flac"]);
    assert!(read.is_err() && written.is_err());
    assert_ne!(read, Err(FileError::ReadOnly));
    assert_ne!(written, Err(FileError::ReadOnly));
}

fn once_the_copy_appears(folder: &Path, done: &AtomicBool, act: impl FnOnce()) -> bool {
    while !done.load(Ordering::SeqCst) {
        let copy = std::fs::read_dir(folder).expect("list").any(|e| {
            let name = e.expect("entry").file_name();
            name.to_string_lossy().starts_with(".tonearm-")
        });
        if copy {
            act();
            return true;
        }
    }
    false
}

struct Race {
    written: Result<(), FileError>,
    folder: Folder,
    path: PathBuf,
}

fn raced(act: impl Fn(&Path, &Path) + Sync) -> Race {
    let original = Kind::Flac.build(24 << 20);
    let mut changed = original.clone();
    *changed.last_mut().expect("byte") ^= 1;
    for _ in 0..5 {
        let (folder, path) = folder_with("race", Kind::Flac, &original);
        let aside = Folder::new("aside");
        let spare = aside.put("spare", &changed);
        let was = std::fs::metadata(&path).expect("metadata");
        let file = File::options().write(true).open(&spare).expect("open");
        file.set_modified(was.modified().expect("time"))
            .expect("stamp");
        drop(file);
        let done = AtomicBool::new(false);
        let (written, acted) = std::thread::scope(|s| {
            let watcher =
                s.spawn(|| once_the_copy_appears(folder.path(), &done, || act(&path, &spare)));
            let written = tags::write(&path, &title("X"));
            done.store(true, Ordering::SeqCst);
            (written, watcher.join().expect("watcher"))
        });
        if !acted {
            continue;
        }
        let left = folder.names();
        assert!(left.iter().all(|n| !n.ends_with(".tmp")), "{left:?}");
        return Race {
            written,
            folder,
            path,
        };
    }
    panic!("the other writer never got in while the copy was there");
}

fn rewrite(path: &Path, _spare: &Path) {
    std::fs::write(path, b"someone else").expect("other writer");
}

#[test]
fn a_file_rewritten_meanwhile_keeps_the_other_writers_bytes() {
    let race = raced(rewrite);
    assert!(race.written.is_err(), "{:?}", race.written);
    assert_eq!(std::fs::read(&race.path).expect("read"), b"someone else");
}

#[test]
fn a_file_rewritten_meanwhile_is_reported_as_changed() {
    assert_eq!(raced(rewrite).written, Err(FileError::Changed));
}

#[test]
fn a_file_deleted_meanwhile_does_not_come_back() {
    let race = raced(|path, _| std::fs::remove_file(path).expect("delete"));
    assert!(race.written.is_err(), "{:?}", race.written);
    assert!(race.folder.names().is_empty());
}

#[test]
fn a_file_swapped_for_one_of_the_same_size_and_time_is_noticed() {
    let race = raced(|path, spare| std::fs::rename(spare, path).expect("swap"));
    assert_eq!(race.written, Err(FileError::Changed));
    let now = std::fs::read(&race.path).expect("read");
    assert_eq!(
        now.last(),
        Some(&(Kind::Flac.build(24 << 20).last().expect("byte") ^ 1))
    );
}

fn grown_to(kind: Kind, len: u64) -> (Folder, PathBuf) {
    let (folder, path) = folder_with("large", kind, &kind.bytes());
    let file = OpenOptions::new().write(true).open(&path).expect("open");
    file.set_len(len).expect("grow");
    (folder, path)
}

#[test]
fn a_file_too_large_to_rewrite_is_refused_and_left_alone() {
    for (kind, limit) in [
        (Kind::M4a, 64u64 << 20),
        (Kind::Ogg, 64 << 20),
        (Kind::Opus, 64 << 20),
        (Kind::Wav, 64 << 20),
        (Kind::Aiff, 64 << 20),
        (Kind::Ape, 64 << 20),
        (Kind::WavPack, 64 << 20),
        (Kind::Mp3V23, 4 << 30),
        (Kind::Flac, 4 << 30),
    ] {
        let (folder, path) = grown_to(kind, limit + 1);
        assert_eq!(
            tags::write(&path, &title("X")),
            Err(FileError::TooLarge),
            "{kind:?}"
        );
        assert_eq!(
            tags::read(&path, &TITLE),
            Err(FileError::TooLarge),
            "{kind:?}"
        );
        assert_eq!(std::fs::metadata(&path).expect("size").len(), limit + 1);
        assert_eq!(folder.names(), [kind.file()], "{kind:?}");
    }
    assert!(!FileError::TooLarge.worth_retrying());
}

#[test]
fn a_file_of_exactly_the_largest_size_is_not_refused_as_too_large() {
    for kind in [Kind::Ogg, Kind::Ape] {
        let (_folder, path) = grown_to(kind, 64 << 20);
        assert_ne!(
            tags::read(&path, &TITLE),
            Err(FileError::TooLarge),
            "{kind:?}"
        );
    }
}

#[test]
fn every_way_of_failing_has_its_own_words() {
    let all = [
        FileError::Missing,
        FileError::Link,
        FileError::NoAccess,
        FileError::ReadOnly,
        FileError::ReadOnlyFolder,
        FileError::DeniedFolder,
        FileError::LowSpace,
        FileError::Changed,
        FileError::Replanned,
        FileError::TooLarge,
        FileError::Full,
        FileError::Unsupported,
        FileError::Unreadable,
        FileError::Unsaved,
        FileError::OthersLost("TSOP".to_owned()),
        FileError::SoundChanged,
        FileError::NotBack,
        FileError::Taken,
        FileError::Outside("somewhere outside".to_owned()),
        FileError::NoAnswer,
        FileError::Unconfirmed,
        FileError::Other("something else".to_owned()),
    ];
    let words: std::collections::BTreeSet<String> = all.iter().map(ToString::to_string).collect();
    assert_eq!(words.len(), all.len());
    assert!(words.iter().all(|w| w.len() > 10), "{words:?}");
    for said in [
        "it is a link, not a file: left alone",
        "the file changed on disk while Tonearm was working on it",
        "the disk is full",
        "it cannot be written: read-only, or no permission",
    ] {
        assert!(words.contains(said), "{said:?} is not among {words:?}");
    }
    let retried: Vec<&FileError> = all.iter().filter(|s| s.worth_retrying()).collect();
    assert_eq!(
        retried,
        [
            &FileError::NoAccess,
            &FileError::ReadOnly,
            &FileError::ReadOnlyFolder,
            &FileError::DeniedFolder,
            &FileError::LowSpace,
            &FileError::Full,
            &FileError::NoAnswer,
            &FileError::Unconfirmed,
            &FileError::Other("something else".to_owned())
        ]
    );
}
