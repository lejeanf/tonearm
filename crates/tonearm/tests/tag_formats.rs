#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;

use std::path::Path;

use audio::{EVERY, Folder, Kind, Rng, all_pass};
use inspect::{Parts, key, parts};
use tonearm::tidy::tags::{self, Field, Values};

const FIELDS: [Field; 11] = [
    Field::Title,
    Field::Artist,
    Field::AlbumArtist,
    Field::Album,
    Field::Track,
    Field::Disc,
    Field::Year,
    Field::Genre,
    Field::MbTrack,
    Field::MbAlbum,
    Field::MbArtist,
];

fn new_value(field: Field) -> &'static str {
    match field {
        Field::Title => "Þögn",
        Field::Artist => "Sigur Rós",
        Field::AlbumArtist => "Кино",
        Field::Album => "中文 album",
        Field::Track => "7",
        Field::Disc => "2",
        Field::Year => "1999",
        Field::Genre => "Folk",
        Field::MbTrack => "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab",
        Field::MbAlbum => "1f5a2f3c-1b2a-4c3d-9e8f-0123456789ab",
        Field::MbArtist => "2f5a2f3c-1b2a-4c3d-9e8f-0123456789ab",
    }
}

fn values(fields: &[Field], mut of: impl FnMut(Field) -> Vec<String>) -> Values {
    fields.iter().map(|f| (*f, of(*f))).collect()
}

fn id3(kind: Kind) -> bool {
    matches!(kind, Kind::Mp3V23 | Kind::Mp3V24 | Kind::Wav | Kind::Aiff)
}

fn refused_today(kind: Kind, field: Field) -> bool {
    let beside_a_total = matches!(field, Field::Track | Field::Disc)
        && (id3(kind) || matches!(kind, Kind::Ape | Kind::WavPack));
    let second_user_text = field == Field::MbArtist && id3(kind);
    beside_a_total || second_user_text
}

fn clearable(kind: Kind) -> Vec<Field> {
    FIELDS
        .into_iter()
        .filter(|f| !refused_today(kind, *f))
        .collect()
}

fn clearable_untagged(kind: Kind) -> Vec<Field> {
    if !id3(kind) {
        return clearable(kind);
    }
    FIELDS
        .into_iter()
        .filter(|f| *f != Field::MbArtist)
        .collect()
}

fn filled(fields: &[Field]) -> Values {
    values(fields, |f| vec![new_value(f).to_owned()])
}

fn emptied(fields: &[Field]) -> Values {
    values(fields, |_| Vec::new())
}

fn on_disk(kind: Kind, path: &Path) -> Result<Parts, String> {
    parts(kind, &std::fs::read(path).map_err(|e| e.to_string())?)
        .ok_or_else(|| "the written file does not parse".to_owned())
}

fn apply(kind: Kind, path: &Path, edits: &Values) -> Result<(), String> {
    apply_and(kind, path, edits, &[])
}

fn apply_and(kind: Kind, path: &Path, edits: &Values, also: &[&str]) -> Result<(), String> {
    let before = on_disk(kind, path)?;
    tags::write(path, edits).map_err(|e| format!("write: {e:?}"))?;
    let after = on_disk(kind, path)?;
    let mut named: Vec<&str> = edits.iter().map(|e| key(kind, e.0)).collect();
    named.extend(also);
    for (field, new) in edits {
        let held = after.of(key(kind, *field));
        if held != *new {
            return Err(format!("{field:?}: the file holds {held:?}, not {new:?}"));
        }
    }
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    let back = tags::read(path, &fields).map_err(|e| format!("read: {e:?}"))?;
    if back != *edits {
        return Err(format!("read back {back:?}, not {edits:?}"));
    }
    if before.of("/moov/udta/meta/hdlr").is_empty() {
        named.push("/moov/udta/meta/hdlr");
    }
    if after.without(&named) != before.without(&named) {
        let (old, new) = (before.without(&named), after.without(&named));
        let lost: Vec<&String> = old
            .iter()
            .filter(|i| !new.contains(i))
            .map(|i| &i.0)
            .collect();
        let grown: Vec<&String> = new
            .iter()
            .filter(|i| !old.contains(i))
            .map(|i| &i.0)
            .collect();
        return Err(format!(
            "items the edit does not name changed: lost {lost:?}, gained {grown:?}"
        ));
    }
    if after.sound != before.sound {
        return Err("the sound changed".to_owned());
    }
    Ok(())
}

fn folder_of(kind: Kind, bytes: &[u8]) -> (Folder, std::path::PathBuf) {
    let folder = Folder::new("formats");
    let path = folder.put(kind.file(), bytes);
    (folder, path)
}

#[test]
fn the_fixtures_parse_and_hold_a_picture_and_an_unnamed_item() {
    for kind in EVERY {
        let found = parts(kind, &kind.bytes()).unwrap_or_else(|| panic!("{kind:?}"));
        let named: Vec<&str> = FIELDS.iter().map(|f| key(kind, *f)).collect();
        let others = found.without(&named);
        assert!(others.len() >= 2, "{kind:?}: {others:?}");
        assert!(!found.sound.is_empty(), "{kind:?}");
        assert!(
            found
                .items
                .iter()
                .any(|(_, v)| v.windows(audio::PNG.len()).any(|w| w == audio::PNG)),
            "{kind:?}: no picture"
        );
        let untagged = parts(kind, &kind.untagged()).unwrap_or_else(|| panic!("{kind:?} untagged"));
        assert!(untagged.of(key(kind, Field::Title)).is_empty(), "{kind:?}");
    }
}

#[test]
fn every_field_is_written_cleared_and_restored_in_every_format() {
    let mut failures = Vec::new();
    for kind in EVERY {
        let (folder, path) = folder_of(kind, &kind.bytes());
        let original = match tags::read(&path, &FIELDS) {
            Ok(v) => v,
            Err(e) => {
                failures.push(format!("{kind:?}: read: {e:?}"));
                continue;
            }
        };
        let restore = original
            .iter()
            .filter(|(f, v)| !v.is_empty() || !refused_today(kind, *f))
            .cloned()
            .collect();
        for (step, edits) in [
            ("write", filled(&FIELDS)),
            ("clear", emptied(&clearable(kind))),
            ("restore", restore),
        ] {
            if let Err(why) = apply(kind, &path, &edits) {
                failures.push(format!("{kind:?} {step}: {why}"));
            }
        }
        assert_eq!(folder.names(), [kind.file()], "{kind:?}");
    }
    all_pass(&failures);
}

#[test]
fn one_field_at_a_time_leaves_the_others_as_they_were() {
    let mut failures = Vec::new();
    for kind in EVERY {
        for field in FIELDS {
            let (folder, path) = folder_of(kind, &kind.bytes());
            let original = tags::read(&path, &[field]).expect("read");
            for (step, edits) in [
                ("write", filled(&[field])),
                ("clear", emptied(&[field])),
                ("write again", filled(&[field])),
                ("restore", original.clone()),
            ] {
                if refused_today(kind, field) && edits.iter().any(|e| e.1.is_empty()) {
                    continue;
                }
                if let Err(why) = apply(kind, &path, &edits) {
                    failures.push(format!("{kind:?} {field:?} {step}: {why}"));
                    break;
                }
            }
            assert_eq!(folder.names(), [kind.file()], "{kind:?}");
        }
    }
    all_pass(&failures);
}

#[test]
fn a_file_without_tags_takes_them_and_gives_them_up() {
    let mut failures = Vec::new();
    for kind in EVERY {
        let (folder, path) = folder_of(kind, &kind.untagged());
        match tags::read(&path, &FIELDS) {
            Ok(v) => assert!(v.iter().all(|(_, v)| v.is_empty()), "{kind:?}: {v:?}"),
            Err(e) => {
                failures.push(format!("{kind:?}: read: {e:?}"));
                continue;
            }
        }
        for (step, edits) in [
            ("write", filled(&FIELDS)),
            ("clear", emptied(&clearable_untagged(kind))),
        ] {
            if let Err(why) = apply(kind, &path, &edits) {
                failures.push(format!("{kind:?} {step}: {why}"));
            }
        }
        assert_eq!(folder.names(), [kind.file()], "{kind:?}");
    }
    all_pass(&failures);
}

fn awkward() -> Vec<String> {
    [
        "  spaced  ",
        "AC/DC",
        "a; b",
        "semi;colon",
        "key=value",
        "line\nbreak",
        "e\u{301} decomposed",
        "🎵 𝄞",
        "עברית",
        "日本語のタイトル",
        "trailing dot.",
        "-",
        "?",
    ]
    .into_iter()
    .map(str::to_owned)
    .chain(["long ".repeat(400), "é".repeat(40_000), "x".repeat(200_000)])
    .collect()
}

#[test]
fn awkward_and_very_long_values_come_back_exactly() {
    let mut failures = Vec::new();
    for kind in EVERY {
        for value in awkward() {
            let (folder, path) = folder_of(kind, &kind.bytes());
            let edits = vec![
                (Field::Title, vec![value.clone()]),
                (Field::Artist, vec![value.clone()]),
            ];
            if let Err(why) = apply(kind, &path, &edits) {
                let short: String = value.chars().take(16).collect();
                let why: String = why.chars().take(120).collect();
                failures.push(format!("{kind:?} {short:?}: {why}"));
            }
            assert_eq!(folder.names(), [kind.file()], "{kind:?}");
        }
    }
    all_pass(&failures);
}

#[test]
fn several_values_stay_several() {
    let mut failures = Vec::new();
    for kind in EVERY {
        for field in [Field::Artist, Field::AlbumArtist, Field::Genre] {
            if field == Field::Genre && matches!(kind, Kind::Mp3V23 | Kind::Wav | Kind::Aiff) {
                continue;
            }
            let (_folder, path) = folder_of(kind, &kind.bytes());
            let edits = vec![(field, vec!["One".to_owned(), "Two".to_owned()])];
            let done = apply(kind, &path, &edits)
                .and_then(|()| apply(kind, &path, &filled(&[Field::Title])));
            if let Err(why) = done {
                failures.push(format!("{kind:?} {field:?}: {why}"));
                continue;
            }
            let kept = tags::read(&path, &[field]).expect("read");
            if kept != edits {
                failures.push(format!("{kind:?} {field:?}: after another edit {kept:?}"));
            }
        }
    }
    all_pass(&failures);
}

#[test]
fn random_edits_in_a_row_change_only_what_they_name() {
    let pool = awkward();
    let mut failures = Vec::new();
    for kind in EVERY {
        let mut rng = Rng(kind as u64 + 41);
        let (folder, path) = folder_of(kind, &kind.bytes());
        for step in 0..30 {
            let mut fields = FIELDS.to_vec();
            while fields.len() > 1 && rng.below(3) != 0 {
                fields.remove(rng.below(fields.len()));
            }
            let edits = values(&fields, |f| {
                if rng.below(4) == 0 && !refused_today(kind, f) {
                    return Vec::new();
                }
                match f {
                    Field::Title | Field::Artist | Field::AlbumArtist | Field::Album => {
                        vec![pool[rng.below(pool.len() - 2)].trim().to_owned()]
                    }
                    Field::Track | Field::Disc => vec![(1 + rng.below(99)).to_string()],
                    Field::Year => vec![(1900 + rng.below(120)).to_string()],
                    _ => vec![new_value(f).to_owned()],
                }
            });
            if let Err(why) = apply(kind, &path, &edits) {
                failures.push(format!("{kind:?} step {step}: {why}, writing {edits:.60?}"));
                break;
            }
        }
        assert_eq!(folder.names(), [kind.file()], "{kind:?}");
    }
    all_pass(&failures);
}

#[test]
fn chunk_offsets_of_every_width_still_point_at_the_sound() {
    for (sound_first, wide) in [(false, false), (false, true), (true, false), (true, true)] {
        for tagged in [true, false] {
            let bytes = audio::m4a(3000, sound_first, wide, tagged);
            let (_folder, path) = folder_of(Kind::M4a, &bytes);
            let long = vec![(Field::Title, vec!["a long title ".repeat(300)])];
            apply(Kind::M4a, &path, &long).expect("grow");
            apply(Kind::M4a, &path, &emptied(&[Field::Title])).expect("shrink");
        }
    }
}

#[test]
fn the_format_is_taken_from_the_content_not_the_name() {
    let mut failures = Vec::new();
    for kind in EVERY {
        let folder = Folder::new("name");
        let wrong = if kind == Kind::Flac {
            "a.mp3"
        } else {
            "a.flac"
        };
        let path = folder.put(wrong, &kind.bytes());
        if let Err(why) = apply(kind, &path, &filled(&[Field::Title])) {
            failures.push(format!("{kind:?}: {why}"));
        }
        assert_eq!(folder.names(), [wrong], "{kind:?}");
    }
    all_pass(&failures);
}

#[test]
fn a_number_beside_a_total_can_be_cleared() {
    let mut failures = Vec::new();
    for kind in EVERY {
        for field in [Field::Track, Field::Disc] {
            let (folder, path) = folder_of(kind, &kind.bytes());
            let total = format!("{}:total", key(kind, field));
            let one_value = matches!(
                kind,
                Kind::Mp3V23 | Kind::Mp3V24 | Kind::Wav | Kind::Aiff | Kind::Ape | Kind::WavPack
            );
            let also: &[&str] = if one_value { &[&total] } else { &[] };
            if let Err(why) = apply_and(kind, &path, &emptied(&[field]), also) {
                failures.push(format!("{kind:?} {field:?}: {why}"));
            }
            if one_value && !on_disk(kind, &path).expect("tags").of(&total).is_empty() {
                failures.push(format!("{kind:?} {field:?}: a total is left alone"));
            }
            assert_eq!(folder.names(), [kind.file()], "{kind:?}");
        }
    }
    all_pass(&failures);
}

#[test]
fn several_genres_stay_several_in_every_format() {
    let mut failures = Vec::new();
    for kind in EVERY {
        let (_folder, path) = folder_of(kind, &kind.bytes());
        let edits = vec![(Field::Genre, vec!["One".to_owned(), "Two".to_owned()])];
        if matches!(kind, Kind::Mp3V23 | Kind::Wav | Kind::Aiff) {
            tags::write(&path, &edits).expect("write");
            let genre = key(kind, Field::Genre);
            let held = on_disk(kind, &path).expect("tags").of(genre);
            if held != ["One/Two"] {
                failures.push(format!("{kind:?}: ID3v2.3 holds {held:?}"));
            }
        } else if let Err(why) = apply(kind, &path, &edits) {
            failures.push(format!("{kind:?}: {why}"));
        }
    }
    all_pass(&failures);
}

#[test]
fn a_tag_can_be_taken_back_from_a_file_that_had_none() {
    let mut failures = Vec::new();
    for kind in EVERY {
        let (_folder, path) = folder_of(kind, &kind.untagged());
        let done = apply(kind, &path, &filled(&[Field::Title]))
            .and_then(|()| apply(kind, &path, &emptied(&[Field::Title])));
        if let Err(why) = done {
            failures.push(format!("{kind:?}: {why}"));
        }
    }
    all_pass(&failures);
}

#[test]
fn all_musicbrainz_ids_can_be_cleared_at_once() {
    let ids = [Field::MbTrack, Field::MbAlbum, Field::MbArtist];
    let mut failures = Vec::new();
    for kind in EVERY {
        let (_folder, path) = folder_of(kind, &kind.bytes());
        let done =
            apply(kind, &path, &filled(&ids)).and_then(|()| apply(kind, &path, &emptied(&ids)));
        if let Err(why) = done {
            failures.push(format!("{kind:?}: {why}"));
        }
    }
    all_pass(&failures);
}
