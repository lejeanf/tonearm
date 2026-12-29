#[path = "support/tag_audio.rs"]
mod audio;
#[path = "support/tag_inspect.rs"]
mod inspect;
mod support;

use std::path::{Path, PathBuf};
use std::time::Duration;

use audio::{Kind, Meta, atom, data};
use inspect::{key, parts};
use serde_json::{Value, json};
use support::*;
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong};
use tonearm::mpd::{Client, Endpoint};
use tonearm::tidy::tags::Field;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const ARTIST_ID: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";
const OTHER_ID: &str = "1f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Merge,
    MergeAll,
    Edit,
    AlbumFix,
    FixAll,
    Set,
    Link,
    Undo,
    Retry,
}

const WRITES_TAGS: [(&str, Way); 9] = [
    ("/api/tidy/spelling", Way::Merge),
    ("/api/tidy/spellings", Way::MergeAll),
    ("/api/tidy/edit", Way::Edit),
    ("/api/tidy/album/{id}/apply", Way::AlbumFix),
    ("/api/tidy/apply-confident", Way::FixAll),
    ("/api/tidy/set", Way::Set),
    ("/api/tidy/artists/link", Way::Link),
    ("/api/tidy/batch/{id}/undo", Way::Undo),
    ("/api/tidy/retry", Way::Retry),
];

const WRITES_NO_TAGS: [&str; 8] = [
    "/api/tidy/run/{id}/undo",
    "/api/tidy/artists/lookup",
    "/api/tidy/lookup",
    "/api/tidy/album/{id}/search",
    "/api/tidy/lidarr/apply",
    "/api/tidy/tags",
    "/api/tidy/rename",
    "/api/tidy/stop",
];

const WRITER_CALLS: [(&str, &str, usize); 6] = [
    ("tidy/work.rs", "tags::write(", 1),
    ("tidy/tags.rs", ".save_to(", 1),
    ("tidy/tags.rs", "file.write_all(", 1),
    ("tidy/id3.rs", ".dump_to(", 1),
    ("tidy/id3.rs", "file.write_all(", 1),
    ("tidy/behind.rs", "file.write_all(", 1),
];

const READS_TAG_LIBRARY: [&str; 4] = [
    "tidy/behind.rs",
    "tidy/id3.rs",
    "tidy/sound.rs",
    "tidy/tags.rs",
];

const KINDS: [Kind; 6] = [
    Kind::Mp3V23,
    Kind::Mp3V24,
    Kind::Flac,
    Kind::M4a,
    Kind::Ogg,
    Kind::Opus,
];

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

fn tagged(kind: Kind) -> Vec<u8> {
    let id3 = |version: u8| {
        let text = |id: &str, value: &str| audio::frame(version, id, &audio::text(version, value));
        let frames = [
            audio::id3_frames(version),
            text("TSOP", "Artist, Old"),
            text("TSOA", "Old album"),
            text("TSOT", "Old title"),
            text("TSO2", "Artist, Old album"),
            user_text(version, "MusicBrainz Artist Id", ARTIST_ID),
            user_text(version, "replaygain_track_gain", "-6.50 dB"),
            user_text(version, "MOOD", "calm"),
            user_text(version, "MOOD", "slow"),
        ]
        .concat();
        [audio::id3v2(version, &frames), audio::mpeg(1500)].concat()
    };
    let vorbis = || {
        let mut list = audio::vorbis_list();
        for (k, v) in [
            ("COMMENT", "a comment"),
            ("ARTISTSORT", "Artist, Old"),
            ("ALBUMARTISTSORT", "Artist, Old album"),
            ("MUSICBRAINZ_ARTISTID", ARTIST_ID),
            ("MOOD", "calm"),
            ("MOOD", "slow"),
        ] {
            list.push((k.to_owned(), v.to_owned()));
        }
        list
    };
    match kind {
        Kind::Mp3V23 => id3(3),
        Kind::Mp3V24 => id3(4),
        Kind::Flac => audio::flac(&vorbis(), 1500),
        Kind::Ogg => audio::ogg(false, &vorbis(), 1500),
        Kind::Opus => audio::ogg(true, &vorbis(), 1500),
        _ => {
            let text = |kind: &[u8], value: &str| atom(kind, &data(1, value.as_bytes()));
            let items = [
                audio::ilst(),
                text(b"\xA9cmt", "a comment"),
                text(b"soar", "Artist, Old"),
                text(b"soaa", "Artist, Old album"),
                audio::free_form("MusicBrainz Artist Id", ARTIST_ID),
                audio::free_form("replaygain_track_gain", "-6.50 dB"),
            ]
            .concat();
            audio::m4a_of(1500, false, false, Meta::Udta(items))
        }
    }
}

fn file_of(folder: &str, n: usize, kind: Kind) -> String {
    format!(
        "{folder}/{:02}.{}",
        n + 1,
        kind.file().trim_start_matches("a.")
    )
}

struct Rig {
    h: Harness,
    music: PathBuf,
    files: Vec<(Kind, String, Vec<u8>)>,
    mpd: FakeMpd,
    _mpd: tonearm::mpd::fake::Server,
    _dir: TempDir,
}

async fn rig(way: Way) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = TempDir::new("tag-paths")?;
    let state = dir.join("state");
    let music = dir.join("music");
    std::fs::create_dir_all(&state)?;
    let guessed = matches!(way, Way::AlbumFix | Way::FixAll | Way::Set | Way::Link);
    let (folder, artist, album) = if guessed {
        ("Beth/Unknown Album", "Beth", "Unknown Album")
    } else {
        ("Sigur Ros/Von", "Sigur Ros", "Von")
    };
    std::fs::create_dir_all(music.join(folder))?;
    let mut songs = Vec::new();
    let mut files = Vec::new();
    for (n, kind) in KINDS.into_iter().enumerate() {
        let uri = file_of(folder, n, kind);
        let bytes = tagged(kind);
        std::fs::write(music.join(&uri), &bytes)?;
        let title = if guessed {
            format!("{:02} - BETH - Song {}", n + 1, n + 1)
        } else {
            format!("Song {}", n + 1)
        };
        songs.push(FakeSong::new(&uri, &title, artist, album, 200).album_artist(artist));
        files.push((kind, uri, bytes));
    }
    for n in 1..=8 {
        let uri = format!("Sigur Rós/Takk/{n:02}.flac");
        songs.push(
            FakeSong::new(&uri, "A song", "Sigur Rós", "Takk", 200).album_artist("Sigur Rós"),
        );
    }
    if matches!(way, Way::Merge | Way::MergeAll) {
        for (n, artist) in ["Mum", "Múm", "Múm"].into_iter().enumerate() {
            let uri = file_of(&format!("{artist}/Loksins"), n, Kind::Flac);
            std::fs::create_dir_all(music.join(format!("{artist}/Loksins")))?;
            std::fs::write(music.join(&uri), tagged(Kind::Flac))?;
            songs.push(FakeSong::new(&uri, "A song", artist, "Loksins", 200).album_artist(artist));
        }
    }
    let mpd = FakeMpd::new(songs);
    let socket = dir.join("mpd.sock");
    let served = mpd.serve_unix(&socket)?;
    let client = Client::new(Endpoint::Unix(socket), None);
    let library = library::spawn(LibraryConfig {
        client: client.clone(),
        state_dir: Some(state.clone()),
        music_root: Some(music.clone()),
        photos: None,
    });
    let root = music.clone();
    let h = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.library = Some(library);
        cfg.mpd = Some(client);
        cfg.music_root = root;
        cfg.state_dir = Some(state);
        cfg.cover_sources = false;
        cfg.request_timeout = Duration::from_secs(20);
    })
    .await?;
    Ok(Rig {
        h,
        music,
        files,
        mpd,
        _mpd: served,
        _dir: dir,
    })
}

async fn call(h: &Harness, method: &str, path: &str, body: Option<Value>) -> Result<Value, String> {
    let sent = body.map(|b| b.to_string());
    let r = http_request_within(
        Duration::from_secs(20),
        h.addr,
        method,
        path,
        &[("Content-Type", "application/json")],
        sent.as_deref().map(str::as_bytes),
    )
    .await
    .map_err(|e| format!("{method} {path}: {e}"))?;
    if !(200..300).contains(&r.status) {
        let said = String::from_utf8_lossy(&r.body);
        return Err(format!("{method} {path}: {} {said}", r.status));
    }
    Ok(serde_json::from_slice(&r.body).unwrap_or(Value::Null))
}

async fn ended(h: &Harness) -> Result<Value, String> {
    for _ in 0..1200 {
        let work = call(h, "GET", "/api/tidy/work", None).await?;
        if work["status"]["running"] == false && work["status"]["summary"] != "" {
            return Ok(work);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("the job never ended".to_owned())
}

async fn written(h: &Harness, what: &str) -> Result<Value, String> {
    let work = ended(h).await?;
    let status = &work["status"];
    let failed = status["failed"].as_array().map_or(0, Vec::len);
    let summary = status["summary"].as_str().unwrap_or_default();
    if failed > 0 || summary.contains("failed") || summary.contains("left") {
        return Err(format!("{what}: {status}"));
    }
    Ok(work)
}

async fn genre_edit(rig: &Rig) -> Result<(), String> {
    let uris: Vec<&str> = rig.files.iter().map(|f| f.1.as_str()).collect();
    let rows = call(
        &rig.h,
        "POST",
        "/api/tidy/tags",
        Some(json!({ "files": uris })),
    )
    .await?;
    let changes: Vec<Value> = rows["rows"]
        .as_array()
        .ok_or("no rows")?
        .iter()
        .map(|r| json!({"file": r["file"], "field": "Genre", "old": r["genre"], "new": "Folk"}))
        .collect();
    if changes.len() != rig.files.len() {
        return Err(format!(
            "{} of {} files are known",
            changes.len(),
            rig.files.len()
        ));
    }
    call(
        &rig.h,
        "POST",
        "/api/tidy/edit",
        Some(json!({ "changes": changes })),
    )
    .await?;
    Ok(())
}

fn writable(rig: &Rig, yes: bool) {
    use std::os::unix::fs::PermissionsExt as _;
    for (_, uri, _) in &rig.files {
        let mode = if yes { 0o644 } else { 0o444 };
        std::fs::set_permissions(rig.music.join(uri), std::fs::Permissions::from_mode(mode))
            .expect("mode");
    }
}

async fn guessed_album(rig: &Rig) -> Result<Value, String> {
    let seen = call(&rig.h, "GET", "/api/tidy", None).await?;
    seen["albums"]
        .as_array()
        .and_then(|a| a.iter().find(|a| a["artist"] == "Beth"))
        .cloned()
        .ok_or_else(|| format!("no album to fix: {seen}"))
}

async fn fix_all(rig: &Rig) -> Result<(), String> {
    guessed_album(rig).await?;
    let seen = call(&rig.h, "GET", "/api/tidy", None).await?;
    let picks: Vec<Value> = seen["albums"]
        .as_array()
        .ok_or("no albums")?
        .iter()
        .filter(|a| !a["sure"].is_null())
        .map(|a| json!({"id": a["id"], "version": a["sure"]["version"]}))
        .collect();
    call(
        &rig.h,
        "POST",
        "/api/tidy/apply-confident",
        Some(json!({ "albums": picks })),
    )
    .await?;
    Ok(())
}

async fn undone(h: &Harness, what: &str) -> Result<(), String> {
    for _ in 0..1200 {
        let work = call(h, "GET", "/api/tidy/work", None).await?;
        let status = &work["status"];
        let batches = work["batches"].as_array().ok_or("no changes")?;
        if status["running"] == false && batches.iter().all(|b| b["undone"] == true) {
            return match status["failed"].as_array().map_or(0, Vec::len) {
                0 => Ok(()),
                _ => Err(format!("{what}: {status}")),
            };
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err(format!("{what}: never undone"))
}

const GUESSED: [Field; 8] = [
    Field::Title,
    Field::Artist,
    Field::AlbumArtist,
    Field::Album,
    Field::Track,
    Field::Disc,
    Field::Year,
    Field::Genre,
];

async fn run(way: Way, rig: &Rig) -> Result<Vec<(Field, Option<&'static str>)>, String> {
    let h = &rig.h;
    let any = |fields: &[Field]| fields.iter().map(|f| (*f, None)).collect();
    Ok(match way {
        Way::Merge => {
            call(
                h,
                "POST",
                "/api/tidy/spelling",
                Some(json!({"name": "Sigur Rós"})),
            )
            .await?;
            written(h, "merge").await?;
            vec![
                (Field::Artist, Some("Sigur Rós")),
                (Field::AlbumArtist, Some("Sigur Rós")),
            ]
        }
        Way::MergeAll => {
            call(
                h,
                "POST",
                "/api/tidy/spellings",
                Some(json!({"names": ["Sigur Rós"]})),
            )
            .await?;
            written(h, "merge all").await?;
            vec![
                (Field::Artist, Some("Sigur Rós")),
                (Field::AlbumArtist, Some("Sigur Rós")),
            ]
        }
        Way::Edit => {
            genre_edit(rig).await?;
            written(h, "edit").await?;
            vec![(Field::Genre, Some("Folk"))]
        }
        Way::Retry => {
            writable(rig, false);
            genre_edit(rig).await?;
            let stuck = ended(h).await?;
            if stuck["status"]["retry"] != rig.files.len() {
                return Err(format!("nothing to retry: {}", stuck["status"]));
            }
            writable(rig, true);
            call(h, "POST", "/api/tidy/retry", None).await?;
            written(h, "retry").await?;
            vec![(Field::Genre, Some("Folk"))]
        }
        Way::Undo => {
            genre_edit(rig).await?;
            let work = written(h, "edit").await?;
            let id = work["batches"][0]["id"].as_u64().ok_or("no batch")?;
            call(h, "POST", &format!("/api/tidy/batch/{id}/undo"), None).await?;
            undone(h, "undo").await?;
            Vec::new()
        }
        Way::AlbumFix => {
            let album = guessed_album(rig).await?;
            let id = album["id"].as_str().ok_or("no id")?;
            let fix = call(h, "GET", &format!("/api/tidy/album/{id}"), None).await?;
            let body = json!({"version": fix["version"], "candidate": 0});
            call(
                h,
                "POST",
                &format!("/api/tidy/album/{id}/apply"),
                Some(body),
            )
            .await?;
            written(h, "album fix").await?;
            any(&GUESSED)
        }
        Way::Set => {
            let album = guessed_album(rig).await?;
            let body = json!({"albums": [album["id"]], "field": "Genre", "value": "Folk"});
            call(h, "POST", "/api/tidy/set", Some(body)).await?;
            written(h, "set").await?;
            vec![(Field::Genre, Some("Folk"))]
        }
        Way::Link => {
            let body = json!({"artists": [{"key": "beth", "id": OTHER_ID}]});
            call(h, "POST", "/api/tidy/artists/link", Some(body)).await?;
            written(h, "link").await?;
            vec![(Field::MbArtist, Some(OTHER_ID))]
        }
        Way::FixAll => {
            fix_all(rig).await?;
            written(h, "fix all").await?;
            any(&GUESSED)
        }
    })
}

fn kept(
    kind: Kind,
    was: &[u8],
    now: &[u8],
    edited: &[(Field, Option<&'static str>)],
) -> Vec<String> {
    let (Some(before), Some(after)) = (parts(kind, was), parts(kind, now)) else {
        return vec!["does not parse".to_owned()];
    };
    let mut named: Vec<&str> = edited.iter().map(|e| key(kind, e.0)).collect();
    named.push("/moov/udta/meta/hdlr");
    let (old, new) = (before.without(&named), after.without(&named));
    let mut out: Vec<String> = old
        .iter()
        .filter(|i| !i.1.is_empty() && !new.contains(i))
        .map(|i| format!("lost {}", i.0))
        .collect();
    if after.sound != before.sound {
        out.push("the sound changed".to_owned());
    }
    for (field, value) in edited {
        if let Some(value) = value
            && after.of(key(kind, *field)) != [*value]
        {
            out.push(format!("{field:?} is {:?}", after.of(key(kind, *field))));
        }
    }
    if edited.is_empty() && now == was {
        out.push("nothing was written".to_owned());
    }
    out
}

async fn sweep(way: Way) -> Vec<String> {
    let rig = match rig(way).await {
        Ok(rig) => rig,
        Err(e) => return vec![format!("{way:?}: {e}")],
    };
    let edited = match run(way, &rig).await {
        Ok(edited) => edited,
        Err(e) => return vec![format!("{way:?}: {e}")],
    };
    let mut failures = Vec::new();
    for (kind, uri, was) in &rig.files {
        let now = std::fs::read(rig.music.join(uri)).expect("read");
        if !edited.is_empty() && &now == was {
            failures.push(format!("{way:?} {kind:?}: nothing was written"));
        }
        for problem in kept(*kind, was, &now, &edited) {
            failures.push(format!("{way:?} {kind:?}: {problem}"));
        }
    }
    failures
}

#[tokio::test]
async fn merging_an_artist_writes_every_file_and_keeps_its_other_tags() -> TestResult {
    let failures = sweep(Way::Merge).await;
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    Ok(())
}

fn rescans(rig: &Rig) -> usize {
    let seen = rig.mpd.commands_seen();
    seen.iter().filter(|c| c.as_str() == "update").count()
}

#[tokio::test]
async fn a_merge_during_the_settle_delay_is_written_at_once_and_the_library_rescans_once()
-> TestResult {
    let rig = rig(Way::Merge).await?;
    let h = &rig.h;
    let before = rescans(&rig);
    let merge = |name: &'static str| async move {
        call(h, "POST", "/api/tidy/spelling", Some(json!({"name": name}))).await
    };
    merge("Sigur Rós").await?;
    written(h, "the first merge").await?;
    tokio::time::sleep(Duration::from_millis(1000)).await;
    merge("Múm").await?;
    let work = written(h, "the second merge").await?;
    assert_eq!(
        work["status"]["summary"],
        "Wrote tags in 1 track: Spelling: Múm"
    );
    tokio::time::sleep(Duration::from_millis(1400)).await;
    assert_eq!(
        rescans(&rig) - before,
        0,
        "a merge added during the delay postpones the rescan"
    );
    tokio::time::sleep(Duration::from_millis(2500)).await;
    assert_eq!(
        rescans(&rig) - before,
        1,
        "one rescan after the merges settled"
    );
    let labels: Vec<&str> = work["batches"]
        .as_array()
        .map(|b| b.iter().filter_map(|b| b["label"].as_str()).collect())
        .unwrap_or_default();
    assert_eq!(
        labels,
        ["Spelling: Múm", "Spelling: Sigur Rós"],
        "one undo per merge"
    );
    Ok(())
}

#[tokio::test]
async fn every_way_of_writing_tags_keeps_the_other_tags_in_every_format() -> TestResult {
    let mut failures = Vec::new();
    for (route, way) in WRITES_TAGS {
        let found = sweep(way).await;
        println!("{route}: {way:?} over {KINDS:?}: {} problems", found.len());
        failures.extend(found);
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
    Ok(())
}

fn source(file: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file);
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{file}: {e}"));
    let Some(start) = text.find("#[cfg(test)]\nmod tests") else {
        return text;
    };
    let end = text[start..]
        .find("\n}\n")
        .map_or(text.len(), |at| start + at + 3);
    [&text[..start], &text[end..]].concat()
}

fn sources(dir: &Path, out: &mut Vec<String>) {
    for entry in std::fs::read_dir(dir).expect("src").flatten() {
        let path = entry.path();
        if path.is_dir() {
            sources(&path, out);
        } else if path.extension().is_some_and(|e| e == "rs") {
            let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
            let rel = path.strip_prefix(&root).expect("under src");
            out.push(rel.to_string_lossy().replace('\\', "/"));
        }
    }
}

#[test]
fn every_route_and_call_that_writes_tags_has_a_row_in_the_sweep() {
    let api = source("web/tidy_api.rs");
    let mut posts: Vec<&str> = api
        .lines()
        .filter(|l| l.contains(".route(") && l.contains("post("))
        .filter_map(|l| l.split('"').nth(1))
        .collect();
    posts.sort_unstable();
    let mut declared: Vec<&str> = WRITES_TAGS
        .iter()
        .map(|r| r.0)
        .chain(WRITES_NO_TAGS)
        .collect();
    declared.sort_unstable();
    println!("routes that change something under /api/tidy: {posts:?}");
    assert_eq!(
        posts, declared,
        "a route that changes something has no row: add it to WRITES_TAGS with a sweep, or to WRITES_NO_TAGS"
    );

    let mut files = Vec::new();
    sources(
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("src"),
        &mut files,
    );
    files.sort();
    let mut readers = Vec::new();
    for file in &files {
        let text = source(file);
        if text.contains("lofty::") {
            readers.push(file.as_str());
        }
        for needle in [
            "tags::write(",
            ".save_to(",
            ".save_to_path(",
            ".dump_to(",
            "file.write_all(",
        ] {
            let expected = WRITER_CALLS
                .iter()
                .find(|c| c.0 == file && c.1 == needle)
                .map_or(0, |c| c.2);
            let found = text.matches(needle).count();
            let tidy = file.starts_with("tidy/");
            if tidy || needle == "tags::write(" {
                assert_eq!(
                    found, expected,
                    "{file}: {found} calls of {needle} where the sweep knows {expected}"
                );
            }
        }
    }
    println!(
        "{} source files examined; the tag library is used in {readers:?}",
        files.len()
    );
    assert_eq!(
        readers, READS_TAG_LIBRARY,
        "a new file uses the tag library"
    );
}
