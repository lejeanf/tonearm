#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;

use audio::{Folder, Kind, Meta, atom, data};
use inspect::{key, parts};
use tonearm::tidy::tags::{self, Field, Values};

const MERGED: &str = "Sigur Rós";
const ID_ONE: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";
const ID_TWO: &str = "1f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

fn merges() -> [Values; 3] {
    let to = |f: Field| (f, vec![MERGED.to_owned()]);
    [
        vec![to(Field::Artist)],
        vec![to(Field::AlbumArtist)],
        vec![to(Field::Artist), to(Field::AlbumArtist)],
    ]
}

fn merged(name: &str, kind: Kind, bytes: &[u8], failures: &mut Vec<String>) {
    let before = parts(kind, bytes).unwrap_or_else(|| panic!("{kind:?} {name}: fixture"));
    for edits in merges() {
        let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
        let folder = Folder::new("merge");
        let path = folder.put(kind.file(), bytes);
        let what = format!("{kind:?} {name} {fields:?}");
        if let Err(e) = tags::write(&path, &edits) {
            failures.push(format!("{what}: {e:?}"));
            continue;
        }
        let after = parts(kind, &std::fs::read(&path).expect("read"))
            .unwrap_or_else(|| panic!("{what}: written"));
        let mut named: Vec<&str> = fields.iter().map(|f| key(kind, *f)).collect();
        named.push("/moov/udta/meta/hdlr");
        if fields.contains(&Field::AlbumArtist) {
            named.push("ALBUM ARTIST");
        }
        let (was, is) = (before.without(&named), after.without(&named));
        let lost: Vec<&String> = was
            .iter()
            .filter(|i| !i.1.is_empty() && !is.contains(i))
            .map(|i| &i.0)
            .collect();
        if !lost.is_empty() {
            failures.push(format!("{what}: lost {lost:?}"));
        }
        if after.sound != before.sound {
            failures.push(format!("{what}: the sound changed"));
        }
        for field in fields {
            if after.of(key(kind, field)) != [MERGED] {
                failures.push(format!("{what}: {field:?} is not the merged name"));
            }
        }
        assert_eq!(folder.names(), [kind.file()], "{what}");
    }
}

fn user_text(version: u8, name: &str, value: &str) -> Vec<u8> {
    let body = [
        &[3 * u8::from(version == 4)],
        name.as_bytes(),
        &[0],
        value.as_bytes(),
    ]
    .concat();
    audio::frame(version, "TXXX", &body)
}

fn several(version: u8, values: &[&str]) -> String {
    values.join(if version == 4 { "\0" } else { "/" })
}

fn id3_cases(version: u8) -> Vec<(String, Vec<u8>)> {
    let text = |id: &str, value: &str| audio::frame(version, id, &audio::text(version, value));
    let mut cases: Vec<(String, Vec<u8>)> = [
        ("MusicBrainz Artist Id", ID_ONE),
        ("MusicBrainz Album Artist Id", ID_ONE),
        ("MusicBrainz Album Id", ID_ONE),
        ("MusicBrainz Release Group Id", ID_ONE),
        ("MusicBrainz Release Track Id", ID_ONE),
        ("MusicBrainz Album Type", "album"),
        ("MusicBrainz Album Status", "official"),
        ("MusicBrainz Album Release Country", "IS"),
        ("ARTISTS", "Sigur Ros"),
        ("Artists", "Sigur Ros"),
        ("ALBUMARTISTSORT", "Ros, Sigur"),
        ("ARTISTSORT", "Ros, Sigur"),
        ("SCRIPT", "Latn"),
        ("ASIN", "B00000EXAM"),
        ("BARCODE", "0000000000000"),
        ("CATALOGNUMBER", "EX 1"),
        ("originalyear", "1999"),
        ("Acoustid Id", ID_TWO),
        ("replaygain_track_gain", "-6.50 dB"),
    ]
    .into_iter()
    .map(|(name, value)| (format!("TXXX {name}"), user_text(version, name, value)))
    .collect();
    cases.push((
        "two artist ids".to_owned(),
        user_text(
            version,
            "MusicBrainz Artist Id",
            &several(version, &[ID_ONE, ID_TWO]),
        ),
    ));
    cases.push((
        "two artists in ARTISTS".to_owned(),
        user_text(version, "ARTISTS", &several(version, &["Sigur", "Ros"])),
    ));
    cases.push((
        "the same user text twice".to_owned(),
        [
            user_text(version, "MOOD", "calm"),
            user_text(version, "MOOD", "slow"),
        ]
        .concat(),
    ));
    for (id, value) in [
        ("TSOP", "Ros, Sigur"),
        ("TSO2", "Ros, Sigur"),
        ("TSOA", "Old album"),
        ("TSOT", "Old title"),
        ("TPE3", "A conductor"),
        ("TPE4", "A remixer"),
        ("TEXT", "A lyricist"),
        ("TMED", "CD"),
        ("TPUB", "A label"),
        ("TSRC", "ISEXA9900001"),
        ("TLAN", "isl"),
        ("TBPM", "120"),
        ("TCMP", "1"),
        ("TOPE", "An original artist"),
    ] {
        cases.push((id.to_owned(), text(id, value)));
    }
    let people = several(4, &["producer", "A producer", "mix", "A mixer"]);
    if version == 4 {
        cases.push(("TIPL".to_owned(), text("TIPL", &people)));
        cases.push((
            "TMCL".to_owned(),
            text("TMCL", &several(4, &["guitar", "A player"])),
        ));
        cases.push(("TDOR".to_owned(), text("TDOR", "1999")));
    } else {
        let mut body = vec![1, 0xFF, 0xFE];
        body.extend(people.encode_utf16().flat_map(u16::to_le_bytes));
        cases.push(("IPLS".to_owned(), audio::frame(3, "IPLS", &body)));
        cases.push(("TORY".to_owned(), text("TORY", "1999")));
        cases.push(("TDAT".to_owned(), text("TDAT", "0405")));
    }
    cases.push((
        "a MusicBrainz file id".to_owned(),
        audio::frame(
            version,
            "UFID",
            &[b"http://musicbrainz.org\0".as_slice(), ID_ONE.as_bytes()].concat(),
        ),
    ));
    cases.push((
        "lyrics".to_owned(),
        audio::frame(version, "USLT", b"\x00eng\x00some words"),
    ));
    let all: Vec<u8> = cases
        .iter()
        .filter(|c| !c.0.starts_with("two ") && c.0 != "TXXX ARTISTS")
        .flat_map(|c| c.1.clone())
        .collect();
    cases.push(("everything a tagger writes".to_owned(), all));
    cases
}

fn id3_with(version: u8, artists: &[&str], extra: &[u8]) -> Vec<u8> {
    let mut frames = Vec::new();
    let all = audio::id3_frames(version);
    let mut at = 0;
    while at < all.len() {
        let size = if version == 4 {
            all[at + 4..at + 8]
                .iter()
                .fold(0usize, |n, b| (n << 7) | usize::from(*b))
        } else {
            u32::from_be_bytes([all[at + 4], all[at + 5], all[at + 6], all[at + 7]]) as usize
        };
        let end = at + 10 + size;
        if &all[at..at + 4] != b"TPE1" {
            frames.extend(&all[at..end]);
        }
        at = end;
    }
    frames.extend(audio::frame(
        version,
        "TPE1",
        &audio::text(version, &several(version, artists)),
    ));
    frames.extend(extra);
    audio::id3v2(version, &frames)
}

#[test]
fn an_artist_merge_keeps_what_a_tagger_wrote_in_id3() {
    let mut failures = Vec::new();
    for (version, kind) in [(3, Kind::Mp3V23), (4, Kind::Mp3V24)] {
        for (name, extra) in id3_cases(version) {
            for artists in [&["Sigur Ros"][..], &["Sigur Ros", "A guest"][..]] {
                let name = format!("{name}, {} artist(s)", artists.len());
                let tag = id3_with(version, artists, &extra);
                merged(
                    &name,
                    kind,
                    &[tag.clone(), audio::mpeg(1500)].concat(),
                    &mut failures,
                );
                if version == 3 && artists.len() == 1 {
                    merged(
                        &name,
                        Kind::Wav,
                        &audio::wav(Some(&tag), 1500),
                        &mut failures,
                    );
                    merged(
                        &name,
                        Kind::Aiff,
                        &audio::aiff(Some(&tag), 1500),
                        &mut failures,
                    );
                }
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

fn vorbis_with(extra: &[(&str, &str)]) -> Vec<(String, String)> {
    let mut list = audio::vorbis_list();
    list.extend(
        extra
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
    );
    list
}

#[test]
fn an_artist_merge_keeps_what_a_tagger_wrote_in_vorbis_comments() {
    let cases: [(&str, &[(&str, &str)]); 14] = [
        ("ARTISTS", &[("ARTISTS", "Sigur"), ("ARTISTS", "Ros")]),
        ("ARTISTSORT", &[("ARTISTSORT", "Ros, Sigur")]),
        ("ALBUMARTISTSORT", &[("ALBUMARTISTSORT", "Ros, Sigur")]),
        (
            "two artist ids",
            &[
                ("MUSICBRAINZ_ARTISTID", ID_ONE),
                ("MUSICBRAINZ_ARTISTID", ID_TWO),
            ],
        ),
        (
            "an album artist id",
            &[("MUSICBRAINZ_ALBUMARTISTID", ID_ONE)],
        ),
        ("an album id", &[("MUSICBRAINZ_ALBUMID", ID_ONE)]),
        ("a track id", &[("MUSICBRAINZ_TRACKID", ID_ONE)]),
        (
            "a release group id",
            &[("MUSICBRAINZ_RELEASEGROUPID", ID_ONE)],
        ),
        ("a second artist", &[("ARTIST", "A guest")]),
        ("a second album artist", &[("ALBUMARTIST", "A guest")]),
        ("ALBUM ARTIST", &[("ALBUM ARTIST", "Old album artist")]),
        ("a lower case artist", &[("artist", "A guest")]),
        ("ENSEMBLE", &[("ENSEMBLE", "Old album artist")]),
        (
            "everything a tagger writes",
            &[
                ("ARTISTS", "Sigur Ros"),
                ("ARTISTSORT", "Ros, Sigur"),
                ("ALBUMARTISTSORT", "Ros, Sigur"),
                ("MUSICBRAINZ_ARTISTID", ID_ONE),
                ("MUSICBRAINZ_ALBUMARTISTID", ID_ONE),
                ("MUSICBRAINZ_ALBUMID", ID_ONE),
                ("MUSICBRAINZ_TRACKID", ID_ONE),
                ("MUSICBRAINZ_RELEASEGROUPID", ID_ONE),
                ("MUSICBRAINZ_RELEASETRACKID", ID_ONE),
                ("RELEASETYPE", "album"),
                ("RELEASESTATUS", "official"),
                ("RELEASECOUNTRY", "IS"),
                ("SCRIPT", "Latn"),
                ("ORIGINALDATE", "1999"),
                ("ORIGINALYEAR", "1999"),
                ("LABEL", "A label"),
                ("MEDIA", "CD"),
                ("ISRC", "ISEXA9900001"),
                ("ACOUSTID_ID", ID_TWO),
            ],
        ),
    ];
    let mut failures = Vec::new();
    for (name, extra) in cases {
        let list = vorbis_with(extra);
        merged(name, Kind::Flac, &audio::flac(&list, 1500), &mut failures);
        merged(
            name,
            Kind::Ogg,
            &audio::ogg(false, &list, 1500),
            &mut failures,
        );
        merged(
            name,
            Kind::Opus,
            &audio::ogg(true, &list, 1500),
            &mut failures,
        );
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

fn text_atom(kind: &[u8], value: &str) -> Vec<u8> {
    atom(kind, &data(1, value.as_bytes()))
}

#[test]
fn an_artist_merge_keeps_what_a_tagger_wrote_in_m4a() {
    let free = audio::free_form;
    let mut cases: Vec<(&str, Vec<u8>)> = vec![
        ("an artist id", free("MusicBrainz Artist Id", ID_ONE)),
        (
            "two artist ids",
            [
                free("MusicBrainz Artist Id", ID_ONE),
                free("MusicBrainz Artist Id", ID_TWO),
            ]
            .concat(),
        ),
        (
            "an album artist id",
            free("MusicBrainz Album Artist Id", ID_ONE),
        ),
        ("an album id", free("MusicBrainz Album Id", ID_ONE)),
        ("a track id", free("MusicBrainz Track Id", ID_ONE)),
        (
            "a release group id",
            free("MusicBrainz Release Group Id", ID_ONE),
        ),
        (
            "ARTISTS",
            [free("ARTISTS", "Sigur"), free("ARTISTS", "Ros")].concat(),
        ),
        ("an artist sort name", text_atom(b"soar", "Ros, Sigur")),
        (
            "an album artist sort name",
            text_atom(b"soaa", "Ros, Sigur"),
        ),
        ("an album sort name", text_atom(b"soal", "Old album")),
        ("a second artist atom", text_atom(b"\xA9ART", "A guest")),
        ("a second album artist atom", text_atom(b"aART", "A guest")),
        ("a release type", free("MusicBrainz Album Type", "album")),
        ("a label", free("LABEL", "A label")),
        ("an ISRC", free("ISRC", "ISEXA9900001")),
        ("a script", free("SCRIPT", "Latn")),
    ];
    let all: Vec<u8> = cases
        .iter()
        .filter(|c| !c.0.contains("second") && !c.0.starts_with("two "))
        .flat_map(|c| c.1.clone())
        .collect();
    cases.push(("everything a tagger writes", all));
    let mut failures = Vec::new();
    for (name, extra) in cases {
        let items = [audio::ilst(), extra].concat();
        for (kind, sound_first) in [(Kind::M4a, false), (Kind::M4aSoundFirst, true)] {
            let bytes = audio::m4a_of(1500, sound_first, false, Meta::Udta(items.clone()));
            merged(name, kind, &bytes, &mut failures);
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn an_artist_merge_keeps_what_a_tagger_wrote_in_ape_tags() {
    let cases: [(&str, &[(&str, &str)]); 6] = [
        ("Artists", &[("Artists", "Sigur Ros")]),
        ("an artist id", &[("MUSICBRAINZ_ARTISTID", ID_ONE)]),
        (
            "an album artist id",
            &[("MUSICBRAINZ_ALBUMARTISTID", ID_ONE)],
        ),
        ("an album id", &[("MUSICBRAINZ_ALBUMID", ID_ONE)]),
        (
            "sort names",
            &[
                ("ARTISTSORT", "Ros, Sigur"),
                ("ALBUMARTISTSORT", "Ros, Sigur"),
            ],
        ),
        (
            "two artist ids",
            &[("MUSICBRAINZ_ARTISTID", "0f5a\x001f5a")],
        ),
    ];
    let mut failures = Vec::new();
    for (name, extra) in cases {
        let mut items = audio::ape_items();
        items.extend(
            extra
                .iter()
                .map(|(k, v)| audio::ape_item(k, v.as_bytes(), false)),
        );
        for (kind, magic) in [(Kind::Ape, b"MAC "), (Kind::WavPack, b"wvpk")] {
            let bytes = [
                magic.to_vec(),
                audio::noise(7, 1500),
                audio::ape_tag(&items),
            ]
            .concat();
            merged(name, kind, &bytes, &mut failures);
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}
