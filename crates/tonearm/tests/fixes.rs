//! The counts of the fixing pages over the socket: they are the lengths of the lists the
//! pages read, and a library that changed gives new counts and a new `rev`.

mod support;

use std::path::PathBuf;
use std::time::Duration;

use serde_json::Value;
use support::*;
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm_proto::duplicates::DupOverview;
use tonearm_proto::tidy::{NamePlan, Overview};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    web: Harness,
    mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn tidy_album() -> Vec<FakeSong> {
    vec![
        FakeSong::new("A/One/01 First.flac", "First", "A", "One", 200)
            .album_artist("A")
            .date("1999")
            .track(1),
    ]
}

fn with_copies() -> Vec<FakeSong> {
    let mut songs = tidy_album();
    songs.push(FakeSong::new("B/Two/01 Song.flac", "Song", "B", "Two", 180).track(1));
    songs.push(FakeSong::new("Downloads/B/Two/01 Song.flac", "Song", "B", "Two", 180).track(1));
    songs
}

async fn rig(tag: &str) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("tonearm-fixes-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let state = dir.join("state");
    let music = dir.join("music");
    std::fs::create_dir_all(&state)?;
    std::fs::create_dir_all(&music)?;
    let mpd = FakeMpd::new(tidy_album());
    let socket = dir.join("mpd.sock");
    let server = mpd.serve_unix(&socket)?;
    let client = Client::new(Endpoint::Unix(socket), None);
    let library = library::spawn(LibraryConfig {
        client: client.clone(),
        state_dir: Some(state.clone()),
        music_root: Some(music.clone()),
        photos: None,
    });
    let web = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.library = Some(library);
        cfg.mpd = Some(client);
        cfg.music_root = music;
        cfg.state_dir = Some(state);
        cfg.cover_sources = false;
        cfg.request_timeout = Duration::from_secs(20);
    })
    .await?;
    Ok(Rig {
        web,
        mpd,
        _server: server,
        dir,
    })
}

async fn next_fixes(ws: &mut Ws) -> Result<Value, Box<dyn std::error::Error>> {
    loop {
        let msg = next_json(ws).await?;
        if msg["type"] == "fixes" {
            return Ok(msg);
        }
    }
}

async fn get<T: serde::de::DeserializeOwned>(
    rig: &Rig,
    path: &str,
) -> Result<T, Box<dyn std::error::Error>> {
    let r = http_get(rig.web.addr, path).await?;
    assert_eq!(r.status, 200, "{path}");
    Ok(serde_json::from_slice(&r.body)?)
}

/// What each page lists now: albums to fix, files to rename, songs with copies.
async fn listed(rig: &Rig) -> Result<(u64, u64, u64), Box<dyn std::error::Error>> {
    let tags: Overview = get(rig, "/api/tidy").await?;
    let names: NamePlan = get(rig, "/api/tidy/names").await?;
    let copies: DupOverview = get(rig, "/api/duplicates").await?;
    Ok((
        tags.albums.iter().filter(|a| a.to_fix()).count() as u64,
        u64::from(names.renames),
        copies.groups.len() as u64,
    ))
}

fn counted(fixes: &Value) -> (u64, u64, u64) {
    let n = |k: &str| fixes[k].as_u64().unwrap_or(u64::MAX);
    (n("tags"), n("names"), n("duplicates"))
}

#[tokio::test]
async fn the_counts_are_the_lengths_of_the_lists_and_follow_the_library() -> TestResult {
    let rig = rig("follow").await?;
    let mut ws = connect(&rig.web).await?;
    let mut fixes = next_fixes(&mut ws).await?;
    while counted(&fixes).0 == 0 {
        fixes = next_fixes(&mut ws).await?;
    }
    let first = listed(&rig).await?;
    assert_eq!(counted(&fixes), first, "{fixes}");
    assert_eq!(first.0, 1, "one album lacks a genre");
    assert_eq!(first.2, 0, "no copies yet");
    let rev = fixes["rev"].as_u64().unwrap_or(0);

    rig.mpd.set_library(with_copies());
    let mut after = next_fixes(&mut ws).await?;
    while counted(&after).2 == 0 {
        after = next_fixes(&mut ws).await?;
    }
    assert!(
        after["rev"].as_u64().unwrap_or(0) > rev,
        "open pages are told to read again: {after}"
    );
    assert_eq!(counted(&after), listed(&rig).await?, "{after}");
    assert_eq!(counted(&after).2, 1, "one song has two copies");
    Ok(())
}
