mod support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong};
use tonearm::mpd::{Client, Endpoint};

type Failure = Box<dyn std::error::Error>;
type TestResult = Result<(), Failure>;

const NOVA: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789a1";
const OTHER_NOVA: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789a2";
const TALLOW: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789a3";
const NIGHT: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789b1";

struct Song {
    uri: String,
    title: String,
    artist: &'static str,
    album: &'static str,
    track: u16,
    broken: bool,
    filed: bool,
}

fn song(folder: &str, name: &str, artist: &'static str, album: &'static str) -> Song {
    Song {
        uri: format!("{folder}/{name}.flac"),
        title: name.to_owned(),
        artist,
        album,
        track: 0,
        broken: false,
        filed: true,
    }
}

fn flac(s: &Song) -> Vec<u8> {
    let mut comments = vec![
        format!("TITLE={}", s.title),
        format!("ARTIST={}", s.artist),
        format!("ALBUMARTIST={}", s.artist),
        format!("ALBUM={}", s.album),
    ];
    if s.track > 0 {
        comments.push(format!("TRACKNUMBER={}", s.track));
    }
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
    if s.broken {
        v[46..50].fill(0xFF);
    }
    v
}

fn credit(name: &str, id: &str) -> Value {
    json!([{"name": name, "artist": {"id": id, "name": name}}])
}

fn found_release(title: &str, name: &str, artist: &str) -> Value {
    json!({
        "id": NIGHT, "score": 100, "title": title, "track-count": 16,
        "artist-credit": credit(name, artist),
    })
}

fn told(path: &str) -> Value {
    let releases = |all: Vec<Value>| json!({"count": all.len(), "releases": all});
    let artists = |ids: &[&str], name: &str| {
        let all: Vec<Value> = ids
            .iter()
            .map(|id| json!({"id": id, "name": name, "score": 100}))
            .collect();
        json!({"count": all.len(), "artists": all})
    };
    if path.starts_with(&format!("/ws/2/release/{NIGHT}")) {
        let tracks: Vec<Value> = (1..=16)
            .map(|n| {
                json!({
                    "id": format!("0f5a2f3c-1b2a-4c3d-9e8f-0123456700{n:02}"),
                    "position": n, "number": n.to_string(), "title": format!("Real title {n}"),
                    "length": 200_000,
                    "recording": {
                        "id": format!("0f5a2f3c-1b2a-4c3d-9e8f-0123456800{n:02}"),
                        "title": format!("Real title {n}"), "length": 200_000
                    }
                })
            })
            .collect();
        return json!({
            "id": NIGHT, "title": "Night Ferry", "date": "2003-05-01", "country": "GB",
            "artist-credit": credit("Ada Vale", TALLOW),
            "media": [{"position": 1, "format": "CD", "track-count": 16, "tracks": tracks}],
        });
    }
    if path.starts_with("/ws/2/release/") {
        if path.contains("tracks") {
            return releases(Vec::new());
        }
        if path.contains("Tallow") {
            return releases(vec![
                found_release("Low Tide", "Tallow", TALLOW),
                found_release("High Tide", "Tallow", TALLOW),
            ]);
        }
        if path.contains("Nova") {
            return releases(vec![found_release("Blue Hour", "Nova", NOVA)]);
        }
        if path.contains("Vale") {
            return releases(vec![found_release("Night Ferry", "Ada Vale", TALLOW)]);
        }
        return releases(Vec::new());
    }
    if path.starts_with("/ws/2/artist/") && path.contains("Nova") {
        return artists(&[NOVA, OTHER_NOVA], "Nova");
    }
    artists(&[], "")
}

async fn musicbrainz() -> Result<(u16, Arc<Mutex<Vec<String>>>), Failure> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut buf = vec![0u8; 8192];
            let n = s.read(&mut buf).await.unwrap_or(0);
            let asked = String::from_utf8_lossy(&buf[..n]).into_owned();
            let path = asked.split_whitespace().nth(1).unwrap_or("/").to_owned();
            let body = told(&path).to_string();
            if let Ok(mut log) = log.lock() {
                log.push(path);
            }
            let head = format!(
                "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(body.as_bytes()).await;
        }
    });
    Ok((port, seen))
}

struct Rig {
    h: Harness,
    music: PathBuf,
    asked: Arc<Mutex<Vec<String>>>,
    _mpd: tonearm::mpd::fake::Server,
    _dir: TempDir,
}

async fn rig(songs: &[Song]) -> Result<Rig, Failure> {
    let dir = TempDir::new("tidy-match")?;
    let state = dir.join("state");
    let music = dir.join("music");
    std::fs::create_dir_all(&state)?;
    let mut held = Vec::new();
    for s in songs {
        let path = music.join(&s.uri);
        std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
        std::fs::write(path, flac(s))?;
        held.push(
            FakeSong::new(&s.uri, &s.title, s.artist, s.album, 200)
                .album_artist(if s.filed { s.artist } else { "" })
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
    let (port, asked) = musicbrainz().await?;
    let root = music.clone();
    let h = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.library = Some(library);
        cfg.mpd = Some(client);
        cfg.music_root = root;
        cfg.state_dir = Some(state);
        cfg.cover_urls.musicbrainz = format!("http://musicbrainz.example.com:{port}");
        cfg.covers_connect_to = Some(std::net::SocketAddr::from(([127, 0, 0, 1], port)));
        cfg.request_timeout = Duration::from_secs(20);
    })
    .await?;
    Ok(Rig {
        h,
        music,
        asked,
        _mpd: served,
        _dir: dir,
    })
}

async fn call(
    h: &Harness,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> Result<Value, Failure> {
    let sent = body.map(|b| b.to_string());
    let r = http_request_within(
        Duration::from_secs(20),
        h.addr,
        method,
        path,
        &[("Content-Type", "application/json")],
        sent.as_deref().map(str::as_bytes),
    )
    .await?;
    if !(200..300).contains(&r.status) {
        let said = String::from_utf8_lossy(&r.body);
        return Err(format!("{method} {path}: {} {said}", r.status).into());
    }
    Ok(serde_json::from_slice(&r.body).unwrap_or(Value::Null))
}

async fn get_until(
    h: &Harness,
    path: &str,
    ready: impl Fn(&Value) -> bool,
) -> Result<Value, Failure> {
    let mut last = Value::Null;
    for _ in 0..1200 {
        last = call(h, "GET", path, None).await?;
        if ready(&last) {
            return Ok(last);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Err(format!("{path} never got there: {last}").into())
}

async fn write(h: &Harness, path: &str, body: Value) -> Result<Value, Failure> {
    call(h, "POST", path, Some(body)).await?;
    let ended = |w: &Value| w["status"]["running"] == false && w["status"]["summary"] != "";
    get_until(h, "/api/tidy/work", ended).await
}

async fn album(h: &Harness, title: &str) -> Result<Value, Failure> {
    let of = |v: &Value| {
        let all = v["albums"].as_array()?;
        all.iter().find(|a| a["title"] == title).cloned()
    };
    let seen = get_until(h, "/api/tidy", |v| of(v).is_some()).await?;
    Ok(of(&seen).ok_or("no album")?)
}

fn holds(rig: &Rig, uri: &str, text: &str) -> bool {
    let bytes = std::fs::read(rig.music.join(uri)).unwrap_or_default();
    bytes.windows(text.len()).any(|w| w == text.as_bytes())
}

fn numbered() -> Vec<Song> {
    [1, 2, 3, 4, 5, 6, 8, 9, 11, 12, 14, 16]
        .iter()
        .map(|n| {
            let mut s = song(
                "Ada Vale/Night Ferry",
                &format!("Ada Vale - Night Ferry Tr {n:02}"),
                "Ada Vale",
                "Night Ferry",
            );
            s.title = String::new();
            s
        })
        .collect()
}

fn released(fix: &Value) -> Option<usize> {
    let all = fix["candidates"].as_array()?;
    all.iter().position(|c| c["release"].is_object())
}

#[tokio::test]
async fn an_incomplete_album_with_numbered_files_is_offered_its_titles_and_is_not_certain()
-> TestResult {
    let rig = rig(&numbered()).await?;
    let id = album(&rig.h, "Night Ferry").await?["id"].clone();
    let id = id.as_str().ok_or("no id")?;
    call(
        &rig.h,
        "POST",
        &format!("/api/tidy/album/{id}/search"),
        None,
    )
    .await?;
    let path = format!("/api/tidy/album/{id}");
    let fix = get_until(&rig.h, &path, |f| released(f).is_some()).await?;
    let at = released(&fix).ok_or("no release")?;
    let best = &fix["candidates"][at];
    assert_eq!(best["confident"], false, "numbers alone are not certain");
    let titles: Vec<(&str, &str)> = best["changes"]
        .as_array()
        .ok_or("no changes")?
        .iter()
        .filter(|c| c["field"] == "Title")
        .filter_map(|c| Some((c["file"].as_str()?, c["new"].as_str()?)))
        .collect();
    assert_eq!(titles.len(), 12, "every file gets its title: {titles:?}");
    for (file, title) in titles {
        let n: u32 = file
            .trim_end_matches(".flac")
            .rsplit(' ')
            .next()
            .unwrap_or("")
            .parse()?;
        assert_eq!(title, format!("Real title {n}"), "{file}");
    }
    let edits = json!([
        {"file": numbered()[0].uri, "field": "Title", "old": "", "new": "By hand"},
        {"file": numbered()[1].uri, "field": "Title", "old": "", "new": ""}
    ]);
    let body = json!({"version": fix["version"], "candidate": at, "edits": edits});
    let work = write(&rig.h, &format!("{path}/apply"), body).await?;
    assert_eq!(work["status"]["failed"], json!([]), "{}", work["status"]);
    let files = numbered();
    assert!(holds(&rig, &files[0].uri, "TITLE=By hand"));
    assert!(!holds(&rig, &files[1].uri, "Real title"), "left as it was");
    assert!(holds(&rig, &files[2].uri, "TITLE=Real title 3"));
    assert_eq!(work["batches"].as_array().map(Vec::len), Some(1));
    Ok(())
}

fn unlinked() -> Vec<Song> {
    let mut all = vec![
        song("Tallow/Low Tide", "One", "Tallow", "Low Tide"),
        song("Tallow/High Tide", "Two", "Tallow", "High Tide"),
        song("Nova/Blue Hour", "Three", "Nova", "Blue Hour"),
        song("Vera/Sleet", "Four", "Vera", "Sleet"),
    ];
    for s in &mut all {
        s.track = 1;
    }
    all
}

#[tokio::test]
async fn artists_are_looked_up_once_and_only_the_certain_ones_are_ready_to_link() -> TestResult {
    let rig = rig(&unlinked()).await?;
    get_until(&rig.h, "/api/tidy/artists", |v| {
        v["artists"].as_array().map(Vec::len) == Some(3)
    })
    .await?;
    let look_up = json!({"action": "start"});
    call(
        &rig.h,
        "POST",
        "/api/tidy/artists/lookup",
        Some(look_up.clone()),
    )
    .await?;
    let idle = |v: &Value| v["job"]["running"] == false && v["artists"][0]["lookup"] != "not";
    let seen = get_until(&rig.h, "/api/tidy/artists", idle).await?;
    let all = seen["artists"].as_array().ok_or("no artists")?;
    let of = |name: &str| all.iter().find(|a| a["name"] == name).cloned();
    let (tallow, nova, vera) = (of("Tallow"), of("Nova"), of("Vera"));
    let (tallow, nova) = (tallow.ok_or("no Tallow")?, nova.ok_or("no Nova")?);
    assert_eq!(tallow["lookup"], "confident", "two albums agree");
    assert_eq!(tallow["found"][0]["id"], TALLOW);
    assert_eq!(nova["lookup"], "choose", "a namesake exists");
    assert_eq!(
        nova["found"][0]["id"], NOVA,
        "the one with the album is first"
    );
    assert_eq!(nova["found"].as_array().map(Vec::len), Some(2));
    assert_eq!(vera.ok_or("no Vera")?["lookup"], "nothing");
    let asked = rig.asked.lock().map_err(|_| "log")?.len();
    assert_eq!(
        asked, 5,
        "one request for Tallow, two for each other artist"
    );
    call(&rig.h, "POST", "/api/tidy/artists/lookup", Some(look_up)).await?;
    get_until(&rig.h, "/api/tidy/artists", idle).await?;
    let again = rig.asked.lock().map_err(|_| "log")?.len();
    assert_eq!(
        again, asked,
        "an artist looked up before is not asked again"
    );

    let links = json!({"artists": [
        {"key": tallow["key"], "id": TALLOW}, {"key": nova["key"], "id": NOVA}
    ]});
    let work = write(&rig.h, "/api/tidy/artists/link", links).await?;
    assert_eq!(work["status"]["failed"], json!([]), "{}", work["status"]);
    for (s, id) in unlinked().iter().zip([TALLOW, TALLOW, NOVA]) {
        assert!(holds(&rig, &s.uri, id), "{} has its artist's id", s.uri);
    }
    let runs: Vec<&Value> = work["batches"]
        .as_array()
        .ok_or("no changes")?
        .iter()
        .map(|b| &b["run"])
        .collect();
    assert!(runs.iter().all(|r| *r == runs[0]), "one entry: {runs:?}");
    let bad = json!({"artists": [{"key": "vera", "id": "nonsense"}]});
    assert!(write(&rig.h, "/api/tidy/artists/link", bad).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_tag_is_set_on_several_albums_at_once_and_undone_in_one_go() -> TestResult {
    let songs = unlinked();
    let rig = rig(&songs).await?;
    let one = album(&rig.h, "Low Tide").await?["id"].clone();
    let two = album(&rig.h, "Sleet").await?["id"].clone();
    let body = json!({"albums": [one, two], "field": "Genre", "value": "Folk"});
    let work = write(&rig.h, "/api/tidy/set", body).await?;
    assert_eq!(work["status"]["failed"], json!([]), "{}", work["status"]);
    assert!(holds(&rig, &songs[0].uri, "GENRE=Folk"));
    assert!(!holds(&rig, &songs[1].uri, "GENRE=Folk"), "not chosen");
    assert!(holds(&rig, &songs[3].uri, "GENRE=Folk"));
    let title = json!({"albums": ["x"], "field": "Title", "value": "Same"});
    assert!(
        call(&rig.h, "POST", "/api/tidy/set", Some(title))
            .await
            .is_err(),
        "a title is never set on whole albums"
    );
    let batch = &work["batches"][0];
    let undo = match batch["run"].as_u64() {
        Some(run) if run > 0 => format!("/api/tidy/run/{run}/undo"),
        _ => format!("/api/tidy/batch/{}/undo", batch["id"]),
    };
    call(&rig.h, "POST", &undo, None).await?;
    get_until(&rig.h, "/api/tidy/work", |w| {
        let all = w["batches"].as_array();
        w["status"]["running"] == false
            && all.is_some_and(|b| b.iter().all(|b| b["undone"] == true))
    })
    .await?;
    assert!(!holds(&rig, &songs[0].uri, "GENRE=Folk"));
    assert!(!holds(&rig, &songs[3].uri, "GENRE=Folk"));
    Ok(())
}

#[tokio::test]
async fn an_album_with_a_refused_file_says_why_and_leaves_the_certain_ones() -> TestResult {
    let mut songs: Vec<Song> = ["Copper", "Tin", "Lead"]
        .iter()
        .zip(1..)
        .map(|(title, n)| {
            let name = format!("{n:02} - {title}");
            let mut s = song("Ada Vale/Night Ferry", &name, "Ada Vale", "Night Ferry");
            s.title = (*title).to_owned();
            s.filed = false;
            s
        })
        .collect();
    songs[2].broken = true;
    let rig = rig(&songs).await?;
    let before = album(&rig.h, "Night Ferry").await?;
    assert!(before["sure"].is_object(), "certain at first: {before}");
    let edits: Vec<Value> = songs
        .iter()
        .map(|s| json!({"file": s.uri, "field": "Genre", "old": "", "new": "Folk"}))
        .collect();
    let work = write(&rig.h, "/api/tidy/edit", json!({"changes": edits})).await?;
    assert_eq!(work["status"]["failed"].as_array().map(Vec::len), Some(1));
    assert!(
        holds(&rig, &songs[0].uri, "GENRE=Folk"),
        "the others are written"
    );
    let path = "/api/tidy";
    let refused = |v: &Value| {
        let all = v["albums"].as_array()?;
        let one = all.iter().find(|a| a["id"] == before["id"])?;
        one["refused"].is_object().then(|| one.clone())
    };
    let seen = get_until(&rig.h, path, |v| refused(v).is_some()).await?;
    let now = refused(&seen).ok_or("not refused")?;
    assert_eq!(now["refused"]["files"], 1, "{now}");
    assert!(
        !now["refused"]["why"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );
    assert!(now["sure"].is_null(), "it is not among the certain fixes");
    Ok(())
}
