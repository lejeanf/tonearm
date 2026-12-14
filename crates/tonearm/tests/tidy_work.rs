mod support;

use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::*;
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong};
use tonearm::mpd::{Client, Endpoint};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FILES: usize = 800;
const AUDIO: usize = 16 * 1024;

fn flac() -> Vec<u8> {
    let mut v = b"fLaC".to_vec();
    v.extend([0x80, 0, 0, 34]);
    v.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
    v.extend([0x01, 0xF4, 0x00, 0xF0, 0, 0, 0, 0]);
    v.extend([0; 16]);
    v.extend([0xFF, 0xF8, 0xC4, 0x08]);
    v.resize(AUDIO, 0x55);
    v
}

fn uri(n: usize) -> String {
    format!("A/Big/{n:04}.flac")
}

async fn next_work(ws: &mut Ws) -> Result<Value, Box<dyn std::error::Error>> {
    loop {
        let msg = next_json(ws).await?;
        if msg["type"] == "job" {
            assert_eq!(msg["of"], "tidy", "{msg}");
            return Ok(msg["status"].clone());
        }
    }
}

struct Rig {
    h: Harness,
    _mpd: tonearm::mpd::fake::Server,
    _dir: TempDir,
}

async fn rig(files: usize) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = TempDir::new("tidy-work")?;
    let state = dir.join("state");
    let music = dir.join("music");
    std::fs::create_dir_all(&state)?;
    std::fs::create_dir_all(music.join("A/Big"))?;
    let bytes = flac();
    let mut songs = Vec::new();
    for n in 1..=files {
        std::fs::write(music.join(uri(n)), &bytes)?;
        songs.push(FakeSong::new(&uri(n), "Old", "A", "Big", 200).album_artist("A"));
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

async fn edit(h: &Harness, changes: &[Value]) -> Result<HttpResp, Box<dyn std::error::Error>> {
    let body = json!({ "changes": changes }).to_string();
    http_request_within(
        Duration::from_secs(20),
        h.addr,
        "POST",
        "/api/tidy/edit",
        &[("Content-Type", "application/json")],
        Some(body.as_bytes()),
    )
    .await
}

#[tokio::test]
async fn the_most_changes_an_edit_may_hold_fit_in_one_request() -> TestResult {
    let rig = rig(1).await?;
    let long = "long folder name ".repeat(12);
    let changes: Vec<Value> = (0..tonearm_proto::tidy::MAX_EDITS)
        .map(|n| json!({"file": format!("{long}/{n:04}.flac"), "field": "Title", "old": "Old", "new": "é".repeat(60)}))
        .collect();
    let r = edit(&rig.h, &changes).await?;
    let said = String::from_utf8_lossy(&r.body).into_owned();
    assert_eq!(
        (r.status, said.as_str()),
        (409, "that file is not in the library any more")
    );
    Ok(())
}

#[tokio::test]
async fn a_client_that_connects_mid_job_gets_the_running_state_then_the_end() -> TestResult {
    let rig = rig(FILES).await?;
    let h = &rig.h;

    let mut early = connect(h).await?;
    assert_eq!(next_json(&mut early).await?["type"], "welcome");
    let idle = next_work(&mut early).await?;
    assert_eq!(idle["running"], false, "{idle}");
    assert_eq!(idle["summary"], "", "{idle}");

    let changes: Vec<Value> = (1..=FILES)
        .map(|n| json!({"file": uri(n), "field": "Title", "old": "Old", "new": "New"}))
        .collect();
    let started = Instant::now();
    let r = edit(h, &changes).await?;
    assert_eq!(r.status, 204, "{}", String::from_utf8_lossy(&r.body));

    let mut ws = connect(h).await?;
    assert_eq!(next_json(&mut ws).await?["type"], "welcome");
    let mut now = next_work(&mut ws).await?;
    assert_eq!(now["running"], true, "{now}");
    let mut seen = vec![now["done"].as_u64().unwrap_or_default()];
    let mut messages = 1u32;
    while now["running"] == true {
        now = next_work(&mut ws).await?;
        messages += 1;
        if now["what"] == "Writing tags" && now["running"] == true {
            assert_eq!(now["total"], FILES, "{now}");
            seen.push(now["done"].as_u64().unwrap_or_default());
        }
    }
    let secs = started.elapsed().as_secs_f64();
    assert_eq!(
        now["summary"],
        format!("Wrote tags in {FILES} tracks: Edit: A · Big"),
        "{now}"
    );
    assert!(seen.is_sorted(), "{seen:?}");
    assert!(seen.windows(2).any(|w| w[1] > w[0]), "{seen:?}");
    assert!(
        f64::from(messages) <= secs * 5.0 + 4.0,
        "{messages} messages in {secs:.1} s"
    );

    let mut late = connect(h).await?;
    let after = next_work(&mut late).await?;
    assert_eq!(after["running"], false);
    assert_eq!(after["summary"], now["summary"]);
    Ok(())
}

async fn read(h: &Harness, path: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let r = http_request_within(Duration::from_secs(20), h.addr, "GET", path, &[], None).await?;
    let said = String::from_utf8_lossy(&r.body).into_owned();
    assert_eq!(r.status, 200, "{path}: {said}");
    Ok(serde_json::from_slice(&r.body)?)
}

async fn retitle_one(rig: &Rig, n: usize, title: &str) -> TestResult {
    let h = &rig.h;
    let mut ws = connect(h).await?;
    let change = json!({"file": uri(n), "field": "Title", "old": "Old", "new": title});
    let r = edit(h, &[change]).await?;
    assert_eq!(r.status, 204, "{}", String::from_utf8_lossy(&r.body));
    let mut ran = false;
    loop {
        let now = next_work(&mut ws).await?;
        ran |= now["running"] == true;
        if ran && now["running"] == false {
            return Ok(());
        }
    }
}

#[tokio::test]
async fn the_log_and_the_older_changes_are_read_after_a_number() -> TestResult {
    let rig = rig(3).await?;
    let h = &rig.h;
    retitle_one(&rig, 1, "First").await?;
    let first = read(h, "/api/tidy/log?after=0").await?;
    assert_eq!(first["lines"][0]["file"], uri(1), "{first}");
    assert_eq!(first["lines"][0]["result"], "written", "{first}");
    let n = first["lines"][0]["n"].as_u64().ok_or("a number")?;
    let none = read(h, &format!("/api/tidy/log?after={n}")).await?;
    assert_eq!(none["lines"], json!([]));
    assert_eq!(none["run"], first["run"]);

    retitle_one(&rig, 2, "Second").await?;
    let work = read(h, "/api/tidy/work").await?;
    let newest = work["batches"][0]["id"].as_u64().ok_or("an id")?;
    let oldest = work["batches"][1]["id"].as_u64().ok_or("an id")?;
    let older = read(h, &format!("/api/tidy/batches?before={newest}")).await?;
    assert_eq!(older.as_array().map(Vec::len), Some(1), "{older}");
    assert_eq!(older[0]["id"], oldest);
    let older = read(h, &format!("/api/tidy/batches?before={oldest}")).await?;
    assert_eq!(older, json!([]));
    Ok(())
}
