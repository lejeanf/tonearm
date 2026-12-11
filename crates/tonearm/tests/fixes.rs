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
use tonearm_proto::album_check::{AlbumCheck, AlbumProblemKind as ProblemKind};
use tonearm_proto::duplicates::DupOverview;
use tonearm_proto::tidy::{NamePlan, Overview};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    web: Harness,
    mpd: FakeMpd,
    server: Option<Server>,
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
        server: Some(server),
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

/// The album a file belongs to.
async fn album_of(rig: &Rig, path: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let r = http_get(
        rig.web.addr,
        &format!("/api/library/track?uri={}", path.replace(' ', "%20")),
    )
    .await?;
    assert_eq!(r.status, 200, "{path}");
    let v: Value = serde_json::from_slice(&r.body)?;
    Ok(u32::try_from(v.as_u64().ok_or("no album id")?)?)
}

fn of(check: &AlbumCheck, kind: ProblemKind) -> Vec<(u32, String)> {
    check
        .problems
        .iter()
        .filter(|p| p.kind == kind)
        .map(|p| (p.count, p.target.clone()))
        .collect()
}

#[tokio::test]
async fn checking_an_album_finds_what_the_counts_count_there_and_only_there() -> TestResult {
    let mut rig = rig("check").await?;
    let mut known = None;
    for _ in 0..500 {
        let r = http_get(rig.web.addr, "/api/library/track?uri=A/One/01%20First.flac").await?;
        if r.status == 200 {
            known = Some(serde_json::from_slice::<u32>(&r.body)?);
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let first = known.ok_or("the library was never read")?;
    let before: AlbumCheck = get(&rig, &format!("/api/library/album/{first}/check")).await?;
    assert!(
        before
            .unchecked
            .iter()
            .any(|u| u.kind == ProblemKind::Tags && u.why == "not scanned yet"),
        "the check never starts a scan: {before:?}"
    );
    let mut ws = connect(&rig.web).await?;
    rig.mpd.set_library(with_copies());
    let mut fixes = next_fixes(&mut ws).await?;
    while counted(&fixes).2 == 0
        || counted(&fixes).0 == 0
        || fixes["covers"].as_u64().unwrap_or(0) == 0
    {
        fixes = next_fixes(&mut ws).await?;
    }
    let one = album_of(&rig, "A/One/01 First.flac").await?;
    let kept = album_of(&rig, "B/Two/01 Song.flac").await?;
    let copy = album_of(&rig, "Downloads/B/Two/01 Song.flac").await?;
    let mut checks = Vec::new();
    for id in [one, kept, copy] {
        let c: AlbumCheck = get(&rig, &format!("/api/library/album/{id}/check")).await?;
        assert_eq!(c.album, id);
        assert!(c.unchecked.is_empty(), "{c:?}");
        checks.push(c);
    }
    let copies: DupOverview = get(&rig, "/api/duplicates").await?;
    for c in copies.groups.iter().flat_map(|g| &g.copies) {
        assert_eq!(
            c.album_id,
            album_of(&rig, &c.path).await?,
            "each copy names its library album: {}",
            c.path
        );
    }
    let tags: Overview = get(&rig, "/api/tidy").await?;
    let to_fix: Vec<(u32, String)> = tags
        .albums
        .iter()
        .filter(|a| a.to_fix())
        .map(|a| (a.tracks, a.id.clone()))
        .collect();
    let found: Vec<(u32, String)> = checks
        .iter()
        .flat_map(|c| of(c, ProblemKind::Tags))
        .collect();
    assert_eq!(
        found, to_fix,
        "the albums Tags & names lists, each under its own album, with its tracks"
    );
    let names: u64 = checks
        .iter()
        .flat_map(|c| of(c, ProblemKind::Names))
        .map(|p| u64::from(p.0))
        .sum();
    assert_eq!(
        names,
        counted(&fixes).1,
        "every file File names would rename"
    );
    let covers = checks
        .iter()
        .flat_map(|c| of(c, ProblemKind::Cover))
        .count() as u64;
    assert_eq!(covers, fixes["covers"].as_u64().unwrap_or(u64::MAX));
    assert!(
        of(&checks[0], ProblemKind::Duplicates).is_empty(),
        "no copies of album One"
    );
    for (c, id) in [(&checks[1], kept), (&checks[2], copy)] {
        assert_eq!(
            of(c, ProblemKind::Duplicates),
            [(1, id.to_string())],
            "a song with copies in two albums counts in both: {c:?}"
        );
    }
    let in_albums: u64 = checks
        .iter()
        .flat_map(|c| of(c, ProblemKind::Duplicates))
        .map(|p| u64::from(p.0))
        .sum();
    assert!(
        in_albums >= counted(&fixes).2,
        "every song with copies is under an album"
    );
    assert_eq!(
        http_get(rig.web.addr, "/api/library/album/999999/check")
            .await?
            .status,
        404
    );

    rig.server = None;
    let c: AlbumCheck = get(&rig, &format!("/api/library/album/{one}/check")).await?;
    assert_eq!(
        c, checks[0],
        "MPD gone: the last scan still answers, nothing is read"
    );
    Ok(())
}
