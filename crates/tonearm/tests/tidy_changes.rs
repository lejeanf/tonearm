#[path = "support/tag_audio.rs"]
mod audio;
mod support;

use std::time::Duration;

use serde_json::{Value, json};
use support::*;
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong};
use tonearm::mpd::{Client, Endpoint};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const GARBLED: &str = "\u{4300}\u{6100}\u{6600}\u{e900}\u{2000}\u{5400}\u{6900}\u{6400}\u{6500}";
const READABLE: &str = "Caf\u{e9} Tide";

struct Song {
    uri: &'static str,
    title: &'static str,
    album: &'static str,
    track: u16,
}

fn flac(song: &Song) -> Vec<u8> {
    let comments = [
        format!("TITLE={}", song.title),
        "ARTIST=Nova Harbor".to_owned(),
        "ALBUMARTIST=Nova Harbor".to_owned(),
        format!("ALBUM={}", song.album),
        match song.track {
            0 => "TRACKNUMBER=A1".to_owned(),
            n => format!("TRACKNUMBER={n}"),
        },
    ];
    let mut block = 4u32.to_le_bytes().to_vec();
    block.extend(b"test");
    block.extend((comments.len() as u32).to_le_bytes());
    for c in &comments {
        block.extend((c.len() as u32).to_le_bytes());
        block.extend(c.as_bytes());
    }
    let mut v = b"fLaC".to_vec();
    v.extend([0, 0, 0, 34]);
    v.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
    v.extend([0x0A, 0xC4, 0x42, 0xF0, 0, 0, 0, 0]);
    v.extend([0; 16]);
    v.push(0x84);
    v.extend(&(block.len() as u32).to_be_bytes()[1..]);
    v.extend(block);
    v.extend([0xFF, 0xF8, 0xC9, 0x18]);
    v.resize(v.len() + 4096, 0x55);
    v
}

fn mp3(song: &Song) -> Vec<u8> {
    let side = match song.track {
        0 => "A1".to_owned(),
        n => n.to_string(),
    };
    let frames = [
        audio::frame(3, "TIT2", &audio::latin(song.title)),
        audio::frame(3, "TRCK", &audio::latin(&side)),
    ]
    .concat();
    [audio::id3v2(3, &frames), audio::mpeg(1500)].concat()
}

struct Rig {
    h: Harness,
    _mpd: tonearm::mpd::fake::Server,
    _dir: TempDir,
}

async fn rig(songs: &[Song]) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = TempDir::new("tidy-changes")?;
    let state = dir.join("state");
    let music = dir.join("music");
    std::fs::create_dir_all(&state)?;
    let mut held = Vec::new();
    for s in songs {
        let path = music.join(s.uri);
        std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
        let bytes = match s.uri.ends_with(".mp3") {
            true => mp3(s),
            false => flac(s),
        };
        std::fs::write(path, bytes)?;
        held.push(
            FakeSong::new(s.uri, s.title, "Nova Harbor", s.album, 200)
                .album_artist("Nova Harbor")
                .track(s.track),
        );
    }
    let mpd = FakeMpd::new(held);
    let socket = dir.join("mpd.sock");
    let served = mpd.serve_unix(&socket)?;
    let client = Client::new(Endpoint::Unix(socket), None);
    let library = library::spawn(LibraryConfig {
        client: client.clone(),
        state_dir: Some(state.clone()),
        music_root: Some(music.clone()),
        photos: None,
    });
    let h = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.library = Some(library);
        cfg.mpd = Some(client);
        cfg.music_root = music;
        cfg.state_dir = Some(state);
        cfg.cover_sources = false;
        cfg.request_timeout = Duration::from_secs(20);
    })
    .await?;
    Ok(Rig {
        h,
        _mpd: served,
        _dir: dir,
    })
}

async fn send(
    h: &Harness,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let body = body.map(|b| b.to_string());
    let r = http_request_within(
        Duration::from_secs(20),
        h.addr,
        method,
        path,
        &[("Content-Type", "application/json")],
        body.as_deref().map(str::as_bytes),
    )
    .await?;
    let value = serde_json::from_slice(&r.body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&r.body).into_owned()));
    Ok((r.status, value))
}

async fn get(h: &Harness, path: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, value) = send(h, "GET", path, None).await?;
    if status != 200 {
        return Err(format!("GET {path}: {status} {value}").into());
    }
    Ok(value)
}

async fn done(h: &Harness, path: &str, body: Value) -> Result<Value, Box<dyn std::error::Error>> {
    let (status, value) = send(h, "POST", path, Some(body)).await?;
    if status != 204 {
        return Err(format!("POST {path}: {status} {value}").into());
    }
    for _ in 0..600 {
        let work = get(h, "/api/tidy/work").await?;
        if work["status"]["running"] == false {
            return Ok(work["batches"][0].clone());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err("the job did not end".into())
}

fn change(file: &str, field: &str, old: &str, new: &str) -> Value {
    json!({"file": file, "field": field, "old": old, "new": new})
}

fn garbled() -> Vec<Song> {
    vec![
        Song {
            uri: "Nova Harbor/Tide/01.flac",
            title: "One",
            album: GARBLED,
            track: 1,
        },
        Song {
            uri: "Nova Harbor/Tide/02.flac",
            title: "Two",
            album: GARBLED,
            track: 2,
        },
    ]
}

async fn first_album(h: &Harness) -> Result<Value, Box<dyn std::error::Error>> {
    for _ in 0..600 {
        let overview = get(h, "/api/tidy").await?;
        if let Some(album) = overview["albums"].as_array().and_then(|a| a.first()) {
            return Ok(album.clone());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err("no album".into())
}

#[tokio::test]
async fn a_vinyl_side_is_told_beside_the_missing_number() -> TestResult {
    let songs = [
        ("Nova Harbor/Tide/a.flac", 0),
        ("Nova Harbor/Tide/b.mp3", 0),
        ("Nova Harbor/Tide/c.mp3", 2),
    ]
    .map(|(uri, track)| Song {
        uri,
        title: "One",
        album: "Tide",
        track,
    });
    let rig = rig(&songs).await?;
    first_album(&rig.h).await?;
    let files: Vec<&str> = songs.iter().map(|s| s.uri).collect();
    let asked = Some(json!({ "files": files }));
    let (_, told) = send(&rig.h, "POST", "/api/tidy/tags", asked).await?;
    let sides = [0, 1, 2].map(|i| &told["rows"][i]["track_text"]);
    let wanted = [&json!("A1"), &json!("A1"), &Value::Null];
    assert_eq!(sides, wanted, "track_text of {told}");
    let edit = [change(files[0], "Track", "", "1")];
    done(&rig.h, "/api/tidy/edit", json!({ "changes": edit })).await?;
    Ok(())
}

#[tokio::test]
async fn an_edit_of_a_garbled_album_is_listed_under_the_readable_name() -> TestResult {
    let rig = rig(&garbled()).await?;
    first_album(&rig.h).await?;
    let changes: Vec<Value> = garbled()
        .iter()
        .map(|s| change(s.uri, "Album", GARBLED, READABLE))
        .collect();
    let batch = done(&rig.h, "/api/tidy/edit", json!({ "changes": changes })).await?;
    assert_eq!(
        batch["label"],
        format!("Edit: Nova Harbor \u{b7} {READABLE}"),
        "the edit is listed under the readable name"
    );
    Ok(())
}

#[tokio::test]
async fn a_fix_of_a_garbled_album_is_listed_under_the_readable_name() -> TestResult {
    let rig = rig(&garbled()).await?;
    let id = first_album(&rig.h).await?["id"]
        .as_str()
        .ok_or("no id")?
        .to_owned();
    let fix = get(&rig.h, &format!("/api/tidy/album/{id}")).await?;
    let candidate = fix["candidates"]
        .as_array()
        .and_then(|c| {
            c.iter().position(|c| {
                c["changes"]
                    .as_array()
                    .is_some_and(|c| c.iter().any(|c| c["new"] == READABLE))
            })
        })
        .ok_or("no repair offered")?;
    let batch = done(
        &rig.h,
        &format!("/api/tidy/album/{id}/apply"),
        json!({"version": fix["version"], "candidate": candidate}),
    )
    .await?;
    assert_eq!(
        batch["label"],
        format!("Tags: Nova Harbor \u{b7} {READABLE}"),
        "the fix is listed under the readable name"
    );
    Ok(())
}

#[tokio::test]
async fn a_confident_fix_of_a_garbled_album_is_listed_under_the_readable_name() -> TestResult {
    let rig = rig(&garbled()).await?;
    let album = first_album(&rig.h).await?;
    let picks = json!({"albums": [{"id": album["id"], "version": album["sure"]["version"]}]});
    let batch = done(&rig.h, "/api/tidy/apply-confident", picks).await?;
    assert_eq!(
        batch["label"],
        format!("Tags: Nova Harbor \u{b7} {READABLE}"),
        "the confident fix is listed under the readable name"
    );
    Ok(())
}

fn plain() -> Vec<Song> {
    vec![
        Song {
            uri: "Nova Harbor/Unknown/01.flac",
            title: "Track 01",
            album: "Unknown Album",
            track: 1,
        },
        Song {
            uri: "Nova Harbor/Unknown/02.flac",
            title: "Track 02",
            album: "Unknown Album",
            track: 2,
        },
    ]
}

async fn edited(h: &Harness) -> Result<Value, Box<dyn std::error::Error>> {
    first_album(h).await?;
    let [one, two] = ["Nova Harbor/Unknown/01.flac", "Nova Harbor/Unknown/02.flac"];
    let changes = vec![
        change(one, "Album", "Unknown Album", "Low Tide"),
        change(two, "Album", "Unknown Album", "Low Tide"),
        change(one, "Title", "Track 01", "Blue Lantern"),
        change(two, "Title", "Track 02", "Paper Boats"),
        change(one, "Year", "", "2014"),
        change(two, "Year", "", "2014"),
        change(two, "Track", "2", "3"),
    ];
    done(h, "/api/tidy/edit", json!({ "changes": changes })).await
}

#[tokio::test]
async fn a_listed_change_says_what_changed_and_how_often() -> TestResult {
    let rig = rig(&plain()).await?;
    let batch = edited(&rig.h).await?;
    let mut summary = batch["summary"].as_array().ok_or("no summary")?.clone();
    summary.sort_by_key(|s| s["field"].as_str().unwrap_or_default().to_owned());
    assert_eq!(
        Value::Array(summary),
        json!([
            {"field": "Album", "old": "Unknown Album", "new": "Low Tide", "files": 2},
            {"field": "Title", "old": "", "new": "", "files": 2},
            {"field": "Track", "old": "2", "new": "3", "files": 1},
            {"field": "Year", "old": "", "new": "2014", "files": 2},
        ]),
        "what the change says it changed"
    );
    Ok(())
}

#[tokio::test]
async fn a_change_unfolds_to_before_and_after_per_file_and_field() -> TestResult {
    let rig = rig(&plain()).await?;
    let batch = edited(&rig.h).await?;
    let id = batch["id"].as_u64().ok_or("no id")?;
    let detail = get(&rig.h, &format!("/api/tidy/batch/{id}")).await?;
    let mut said: Vec<String> = detail["changes"]
        .as_array()
        .ok_or("no changes")?
        .iter()
        .map(|c| {
            let text = |key: &str| c[key].as_str().unwrap_or("?").to_owned();
            let file = text("file");
            let file = file.rsplit('/').next().unwrap_or_default();
            format!(
                "{file} {}: {} > {}",
                text("field"),
                text("old"),
                text("new")
            )
        })
        .collect();
    said.sort();
    assert_eq!(
        said,
        [
            "01.flac Album: Unknown Album > Low Tide",
            "01.flac Title: Track 01 > Blue Lantern",
            "01.flac Year:  > 2014",
            "02.flac Album: Unknown Album > Low Tide",
            "02.flac Title: Track 02 > Paper Boats",
            "02.flac Track: 2 > 3",
            "02.flac Year:  > 2014",
        ]
    );
    assert_eq!(detail["moves"], json!([]));
    Ok(())
}

#[tokio::test]
async fn a_change_that_is_not_there_is_not_found() -> TestResult {
    let rig = rig(&plain()).await?;
    let batch = edited(&rig.h).await?;
    let id = batch["id"].as_u64().ok_or("no id")?;
    let (there, _) = send(&rig.h, "GET", &format!("/api/tidy/batch/{id}"), None).await?;
    let (gone, said) = send(&rig.h, "GET", &format!("/api/tidy/batch/{}", id + 1), None).await?;
    assert_eq!((there, gone), (200, 404), "{said}");
    Ok(())
}

#[tokio::test]
async fn a_rename_is_listed_with_its_folders_and_unfolds_to_the_paths() -> TestResult {
    let songs = [
        Song {
            uri: "Nova Harbor/tide stuff/01.flac",
            title: "One",
            album: "Low Tide",
            track: 1,
        },
        Song {
            uri: "Nova Harbor/tide stuff/02.flac",
            title: "Two",
            album: "Low Tide",
            track: 2,
        },
    ];
    let rig = rig(&songs).await?;
    first_album(&rig.h).await?;
    let batch = done(&rig.h, "/api/tidy/rename", json!({"album": null})).await?;
    let folder = &batch["summary"][0];
    assert_eq!(
        (&folder["field"], &folder["old"], &folder["files"]),
        (
            &json!("Folder"),
            &json!("Nova Harbor/tide stuff"),
            &json!(2)
        ),
        "{batch}"
    );
    let new = folder["new"].as_str().ok_or("no new folder")?;
    assert!(
        new.starts_with("Nova Harbor/") && new.contains("Low Tide"),
        "{new}"
    );
    let id = batch["id"].as_u64().ok_or("no id")?;
    let detail = get(&rig.h, &format!("/api/tidy/batch/{id}")).await?;
    let moves = detail["moves"].as_array().ok_or("no moves")?;
    assert_eq!(moves.len(), 2, "the paths of the rename: {detail}");
    assert_eq!(moves[0]["from"], songs[0].uri);
    assert!(
        moves[0]["to"]
            .as_str()
            .is_some_and(|to| to.starts_with(new)),
        "{detail}"
    );
    assert_eq!(detail["changes"], json!([]));
    Ok(())
}

async fn flagged(h: &Harness) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let list = get(h, "/api/duplicates/flagged").await?;
    Ok(list["items"]
        .as_array()
        .ok_or("no items")?
        .iter()
        .filter_map(|i| i["path"].as_str().map(str::to_owned))
        .collect())
}

#[tokio::test]
async fn a_flagged_copy_stays_flagged_when_tonearm_renames_it_and_when_that_is_undone() -> TestResult
{
    let songs = [
        Song {
            uri: "Nova Harbor/tide stuff/01.flac",
            title: "One",
            album: "Low Tide",
            track: 1,
        },
        Song {
            uri: "Nova Harbor/best stuff/05.flac",
            title: "One",
            album: "High Tide",
            track: 5,
        },
    ];
    let rig = rig(&songs).await?;
    let started = std::time::Instant::now();
    while get(&rig.h, "/api/duplicates").await?["groups"] == json!([]) {
        assert!(started.elapsed() < Duration::from_secs(30), "no group");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let old = songs[1].uri;
    let (status, said) = send(
        &rig.h,
        "POST",
        "/api/duplicates/flag",
        Some(json!({ "paths": [old] })),
    )
    .await?;
    assert_eq!((status, &said["done"]), (200, &json!(1)), "{said}");
    first_album(&rig.h).await?;
    let batch = done(&rig.h, "/api/tidy/rename", json!({"album": null})).await?;
    let id = batch["id"].as_u64().ok_or("no id")?;
    let detail = get(&rig.h, &format!("/api/tidy/batch/{id}")).await?;
    let new = detail["moves"]
        .as_array()
        .and_then(|m| m.iter().find(|m| m["from"] == old))
        .and_then(|m| m["to"].as_str())
        .ok_or_else(|| format!("the copy was not renamed: {detail}"))?
        .to_owned();
    assert_eq!(
        flagged(&rig.h).await?,
        [new],
        "the flag stayed on the old name"
    );
    done(&rig.h, &format!("/api/tidy/batch/{id}/undo"), json!({})).await?;
    assert_eq!(flagged(&rig.h).await?, [old], "the undo lost the flag");
    Ok(())
}

#[tokio::test]
async fn an_album_to_fix_lists_every_file_of_its_folder() -> TestResult {
    let rig = rig(&garbled()).await?;
    let id = first_album(&rig.h).await?["id"]
        .as_str()
        .ok_or("no id")?
        .to_owned();
    let fix = get(&rig.h, &format!("/api/tidy/album/{id}")).await?;
    assert_eq!(
        fix["files"],
        json!(["Nova Harbor/Tide/01.flac", "Nova Harbor/Tide/02.flac"]),
        "every file of the folder"
    );
    Ok(())
}
