//! The library against the fake MPD: the index over REST and its hash over the WebSocket,
//! covers, play and queue commands, rescans and database changes, the disk snapshot, and the
//! scale budget of a generated library.

mod support;

use std::io::Read as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use support::*;
use tokio_tungstenite::tungstenite::Message;
use tonearm::engine::{self, EngineConfig};
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server, demo_library, generated_library};
use tonearm::mpd::{Client, Endpoint};
use tonearm_proto::library::{
    AlbumTracks, CoverFlag, LibItem, LibraryIndex, LibraryStatus, THUMB_SMALL, TrackHits,
};
use tonearm_proto::{ClientMsg, Command, ServerMsg};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
    /// Leave the directory when dropped (a restart follows).
    keep: bool,
    library: library::Handle,
    web: Harness,
}

fn temp_dir(tag: &str) -> Result<PathBuf, Box<dyn std::error::Error>> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tonearm-lib-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

impl Rig {
    async fn start(mpd: FakeMpd, dir: PathBuf) -> Result<Self, Box<dyn std::error::Error>> {
        let socket = dir.join("mpd.sock");
        let server = mpd.serve_unix(&socket)?;
        let client = Client::new(Endpoint::Unix(socket), None);
        let player = engine::spawn(EngineConfig {
            client: client.clone(),
            state_dir: None,
        });
        let library = library::spawn(LibraryConfig {
            client,
            state_dir: Some(dir.join("state")),
            music_root: None,
            photos: None,
        });
        std::fs::create_dir_all(dir.join("state"))?;
        let (p, l) = (player.clone(), library.clone());
        let web = harness_tuned(None, fixture_assets(), move |cfg| {
            cfg.player = Some(p);
            cfg.library = Some(l);
        })
        .await?;
        Ok(Self {
            mpd,
            _server: server,
            dir,
            keep: false,
            library,
            web,
        })
    }

    /// Wait until the status satisfies `ok`.
    async fn wait(
        &self,
        what: &str,
        ok: impl Fn(&LibraryStatus) -> bool,
    ) -> Result<LibraryStatus, Box<dyn std::error::Error>> {
        let t0 = Instant::now();
        loop {
            let s = self.library.status();
            if ok(&s) {
                return Ok(s);
            }
            if t0.elapsed() > Duration::from_secs(20) {
                return Err(format!("{what}: never happened (last status {s:?})").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn index(&self, hash: &str) -> Result<LibraryIndex, Box<dyn std::error::Error>> {
        let r = http_request(
            self.web.addr,
            "GET",
            &format!("/api/library/index/{hash}"),
            &[("Accept-Encoding", "gzip, br")],
            None,
        )
        .await?;
        assert_eq!(r.status, 200);
        assert_eq!(r.header("content-encoding").as_deref(), Some("gzip"));
        assert!(
            r.header("cache-control")
                .unwrap_or_default()
                .contains("immutable"),
            "{}",
            r.headers
        );
        let mut json = String::new();
        flate2::read::GzDecoder::new(&r.body[..]).read_to_string(&mut json)?;
        Ok(serde_json::from_str(&json)?)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        if !self.keep {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

async fn next_msg(ws: &mut Ws) -> Result<ServerMsg, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(next_json(ws).await?)?)
}

async fn send(
    ws: &mut Ws,
    id: u32,
    cmd: Command,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let msg = ClientMsg::Command { id, cmd };
    ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
    for _ in 0..500 {
        if let ServerMsg::Ack(a) = next_msg(ws).await?
            && a.id == id
        {
            return Ok(a.error);
        }
    }
    Err("no ack".into())
}

async fn wait_queue(mpd: &FakeMpd, ok: impl Fn(&[String]) -> bool) -> TestResult {
    let t0 = Instant::now();
    while !ok(&mpd.queue_uris()) {
        if t0.elapsed() > Duration::from_secs(5) {
            return Err(format!("queue never matched: {:?}", mpd.queue_uris()).into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test]
async fn the_index_is_served_by_hash_and_announced_on_the_websocket() -> TestResult {
    let rig = Rig::start(FakeMpd::new(demo_library()), temp_dir("index")?).await?;
    let status = rig.wait("built", |s| !s.hash.is_empty()).await?;
    assert_eq!((status.albums, status.tracks), (3, 13));
    assert_eq!(status.artists, 3);

    // The WebSocket names the same hash after the greeting.
    let mut ws = connect(&rig.web).await?;
    let mut seen = None;
    for _ in 0..10 {
        if let ServerMsg::Library(l) = next_msg(&mut ws).await? {
            seen = Some(l);
            break;
        }
    }
    let seen = seen.ok_or("no library message")?;
    assert!(!seen.hash.is_empty());

    let index = rig.index(&rig.library.status().hash).await?;
    let names: Vec<&str> = index.artists.iter().map(|a| a.name.as_str()).collect();
    assert_eq!(
        names,
        ["The Example Band", "Sample Quartet", "Various Artists"]
    );
    let mix = index
        .albums
        .iter()
        .find(|a| a.title == "Station Mix")
        .ok_or("no compilation")?;
    assert!(mix.compilation && mix.multi_disc);
    assert_eq!(mix.tracks, 3);
    let first = index
        .albums
        .iter()
        .find(|a| a.title == "First Light")
        .ok_or("no album")?;
    assert_eq!(first.year, Some(2001));
    assert_eq!(first.format, "FLAC \u{b7} 44.1 kHz \u{b7} 16-bit");

    // A stale hash is not served (and not cached).
    let r = http_get(rig.web.addr, "/api/library/index/0123456789abcdef").await?;
    assert_eq!(r.status, 404);
    assert_eq!(r.header("cache-control").as_deref(), Some("no-store"));
    // Without gzip the JSON comes plain.
    let r = http_get(rig.web.addr, &format!("/api/library/index/{}", index.hash)).await?;
    assert_eq!(r.status, 200);
    assert!(r.header("content-encoding").is_none());
    assert_eq!(serde_json::from_slice::<LibraryIndex>(&r.body)?, index);

    // An album's tracks, in disc order, with their own artists on a compilation.
    let r = http_get(
        rig.web.addr,
        &format!("/api/library/album/{}?v={}", mix.id, index.hash),
    )
    .await?;
    assert_eq!(r.status, 200);
    assert!(
        r.header("cache-control")
            .unwrap_or_default()
            .contains("immutable")
    );
    let tracks: AlbumTracks = serde_json::from_slice(&r.body)?;
    let t: Vec<(u16, u16, &str)> = tracks
        .tracks
        .iter()
        .map(|t| (t.disc, t.no, t.artist.as_str()))
        .collect();
    assert_eq!(
        t,
        [
            (1, 1, "Glass Wave"),
            (1, 2, "Lumen Park"),
            (2, 1, "Orla Keene")
        ]
    );
    assert_eq!(
        http_get(rig.web.addr, "/api/library/album/1").await?.status,
        404
    );

    // Track search, folded.
    let r = http_get(rig.web.addr, "/api/library/search?q=MIDNIGHT%20exp").await?;
    let hits: TrackHits = serde_json::from_slice(&r.body)?;
    assert_eq!(hits.hits.len(), 1);
    assert_eq!(hits.hits[0].track.title, "Midnight Express");
    let r = http_get(rig.web.addr, "/api/library/search?q=a").await?;
    let hits: TrackHits = serde_json::from_slice(&r.body)?;
    assert!(hits.hits.is_empty(), "one letter finds nothing");
    Ok(())
}

#[tokio::test]
async fn covers_are_found_flagged_and_served_as_thumbnails() -> TestResult {
    let rig = Rig::start(FakeMpd::new(demo_library()), temp_dir("covers")?).await?;
    let s = rig
        .wait("covers checked", |s| {
            !s.hash.is_empty() && s.covers.unchecked == 0
        })
        .await?;
    assert_eq!((s.covers.missing, s.covers.low_res), (1, 1));
    let index = rig.index(&s.hash).await?;
    let by = |t: &str| index.albums.iter().find(|a| a.title == t).cloned();
    let first = by("First Light").ok_or("album")?;
    assert_eq!(first.cover, CoverFlag::Ok);
    assert!(!first.cover_v.is_empty());
    assert_eq!(by("Night Trains").ok_or("album")?.cover, CoverFlag::Missing);
    let mix = by("Station Mix").ok_or("album")?;
    assert_eq!(mix.cover, CoverFlag::LowRes, "an embedded 300 px picture");

    // The cover finder's view of it.
    let info = rig.library.cover(mix.id).ok_or("no cover info")?;
    assert_eq!((info.width, info.height), (300, 300));

    let r = http_get(
        rig.web.addr,
        &format!("/api/cover/{}/{THUMB_SMALL}/{}", first.id, first.cover_v),
    )
    .await?;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("content-type").as_deref(), Some("image/jpeg"));
    assert!(
        r.header("cache-control")
            .unwrap_or_default()
            .contains("immutable")
    );
    assert_eq!(&r.body[..2], &[0xFF, 0xD8]);
    // Another album's version, an odd size or a missing album: 404.
    for path in [
        format!("/api/cover/{}/{THUMB_SMALL}/{}", mix.id, first.cover_v),
        format!("/api/cover/{}/17/{}", first.id, first.cover_v),
        format!("/api/cover/{}/{THUMB_SMALL}/x", first.id),
    ] {
        assert_eq!(http_get(rig.web.addr, &path).await?.status, 404, "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn play_queue_and_play_next_use_only_indexed_paths() -> TestResult {
    let rig = Rig::start(FakeMpd::new(demo_library()), temp_dir("play")?).await?;
    rig.wait("built", |s| !s.hash.is_empty()).await?;
    let index = rig.library.index();
    let night = index
        .albums
        .iter()
        .find(|a| a.title == "Night Trains")
        .ok_or("album")?
        .clone();
    let mut ws = connect(&rig.web).await?;

    let err = send(
        &mut ws,
        1,
        Command::LibraryPlay {
            item: LibItem::Album { id: night.id },
            shuffle: false,
            from: Some(night.tracks[2].uri.clone()),
        },
    )
    .await?;
    assert_eq!(err, None);
    wait_queue(&rig.mpd, |q| q.len() == 5).await?;
    assert!(rig.mpd.is_playing());
    let q = rig.mpd.queue_uris();
    assert_eq!(q[0], night.tracks[0].uri);

    // "Next" lands right after the playing track (the third), in order.
    let first = index
        .albums
        .iter()
        .find(|a| a.title == "First Light")
        .ok_or("album")?
        .clone();
    let err = send(
        &mut ws,
        2,
        Command::LibraryQueue {
            item: LibItem::Album { id: first.id },
            next: true,
        },
    )
    .await?;
    assert_eq!(err, None);
    wait_queue(&rig.mpd, |q| q.len() == 10).await?;
    let q = rig.mpd.queue_uris();
    assert_eq!(q[3], first.tracks[0].uri);
    assert_eq!(q[7], first.tracks[4].uri);
    assert_eq!(q[8], night.tracks[3].uri);

    // Append one track at the end.
    let err = send(
        &mut ws,
        3,
        Command::LibraryQueue {
            item: LibItem::Track {
                uri: first.tracks[1].uri.clone(),
            },
            next: false,
        },
    )
    .await?;
    assert_eq!(err, None);
    wait_queue(&rig.mpd, |q| q.len() == 11).await?;

    // Shuffling an artist keeps every track.
    let err = send(
        &mut ws,
        4,
        Command::LibraryPlay {
            item: LibItem::Artist { id: night.artist },
            shuffle: true,
            from: None,
        },
    )
    .await?;
    assert_eq!(err, None);
    wait_queue(&rig.mpd, |q| q.len() == 5).await?;

    // Paths outside the index never reach MPD.
    let before = rig.mpd.commands_seen().len();
    let err = send(
        &mut ws,
        5,
        Command::LibraryQueue {
            item: LibItem::Track {
                uri: "../../etc/passwd".into(),
            },
            next: false,
        },
    )
    .await?;
    assert!(err.is_some());
    assert!(
        !rig.mpd.commands_seen()[before..]
            .iter()
            .any(|c| c.contains("passwd"))
    );

    // "Next" with nothing playing appends.
    send(&mut ws, 6, Command::QueueClear).await?;
    wait_queue(&rig.mpd, <[String]>::is_empty).await?;
    let err = send(
        &mut ws,
        7,
        Command::LibraryQueue {
            item: LibItem::Album { id: first.id },
            next: true,
        },
    )
    .await?;
    assert_eq!(err, None);
    wait_queue(&rig.mpd, |q| q.first() == Some(&first.tracks[0].uri)).await?;
    Ok(())
}

#[tokio::test]
async fn a_database_change_rebuilds_and_a_rescan_asks_mpd() -> TestResult {
    let rig = Rig::start(FakeMpd::new(demo_library()), temp_dir("rescan")?).await?;
    let first = rig.wait("built", |s| !s.hash.is_empty()).await?;
    let mut ws = connect(&rig.web).await?;
    assert_eq!(send(&mut ws, 1, Command::LibraryRescan).await?, None);
    assert!(rig.mpd.commands_seen().iter().any(|c| c == "update"));

    let mut songs = demo_library();
    songs.push(
        FakeSong::new(
            "New/Arrival/01 Hello.flac",
            "Hello",
            "New Band",
            "Arrival",
            100,
        )
        .track(1),
    );
    rig.mpd.set_library(songs);
    let second = rig
        .wait("rebuilt", |s| s.hash != first.hash && s.albums == 4)
        .await?;
    assert_eq!(second.artists, 4);
    // The old hash is gone, the new one is served.
    assert_eq!(
        http_get(rig.web.addr, &format!("/api/library/index/{}", first.hash))
            .await?
            .status,
        404
    );
    let index = rig.index(&second.hash).await?;
    assert!(index.artists.iter().any(|a| a.name == "New Band"));
    Ok(())
}

#[tokio::test]
async fn a_restart_starts_from_the_snapshot_without_reading_mpd_again() -> TestResult {
    let dir = temp_dir("snapshot")?;
    let mpd = FakeMpd::new(demo_library());
    let hash = {
        let mut rig = Rig::start(mpd.clone(), dir.clone()).await?;
        let s = rig
            .wait("covers", |s| !s.hash.is_empty() && s.covers.unchecked == 0)
            .await?;
        // Give the snapshot and the cover list their moment on disk.
        let t0 = Instant::now();
        while !dir.join("state/library.json.gz").exists()
            || !dir.join("state/thumbs/covers.json").exists()
        {
            if t0.elapsed() > Duration::from_secs(5) {
                return Err("nothing saved".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        rig.keep = true;
        s.hash
    };
    let finds = |m: &FakeMpd| {
        m.commands_seen()
            .iter()
            .filter(|c| c.starts_with("find "))
            .count()
    };
    let before = finds(&mpd);
    let rig = Rig::start(mpd.clone(), dir).await?;
    // Served before MPD is even asked, and still current after.
    let s = rig.wait("snapshot", |s| s.hash == hash).await?;
    assert_eq!(s.covers.unchecked, 0, "the covers came back too");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(finds(&mpd), before, "the snapshot was current: no new read");
    assert_eq!(rig.library.status().hash, hash);
    Ok(())
}

#[tokio::test]
async fn a_scale_library_builds_within_budget() -> TestResult {
    // The budget library: 3,000 albums and 40,000 tracks, read from the fake over the socket.
    let rig = Rig::start(
        FakeMpd::new(generated_library(3000, 40_000)),
        temp_dir("scale")?,
    )
    .await?;
    let s = rig.wait("built", |s| !s.hash.is_empty()).await?;
    assert_eq!((s.albums, s.tracks, s.artists), (3000, 40_000, 1000));
    // Release builds take well under a second; unoptimised test builds get more room.
    let budget = if cfg!(debug_assertions) {
        20_000
    } else {
        3_000
    };
    assert!(s.build_ms < budget, "build took {} ms", s.build_ms);
    let copy = rig.library.browser_copy();
    // The browser copy stays small enough for one quick download (gzip).
    assert!(
        copy.gzip.len() < 250_000,
        "browser copy is {} bytes",
        copy.gzip.len()
    );
    println!(
        "scale: build {} ms, browser copy {} bytes json, {} bytes gzip",
        s.build_ms,
        copy.json_len,
        copy.gzip.len()
    );
    Ok(())
}
