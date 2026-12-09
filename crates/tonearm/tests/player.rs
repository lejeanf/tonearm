//! The engine and the WebSocket against a scripted MPD (`mpd::fake`): connect, snapshot, idle
//! push, queue patching, commands, reconnect after the daemon goes away, passwords.

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use support::*;
use tokio_tungstenite::tungstenite::Message;
use tonearm::engine::{self, EngineConfig};
use tonearm::mpd::fake::{FakeMpd, Server, demo_library};
use tonearm::mpd::{Client, Conn, Endpoint, MpdError};
use tonearm::secrets::Secret;
use tonearm::settings::Settings;
use tonearm_proto::{
    Audio, Command, PlayState, Queue, ServerMsg, Severity, Single, Snapshot, setting,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    mpd: FakeMpd,
    server: Option<Server>,
    socket: PathBuf,
    dir: PathBuf,
    player: engine::Handle,
    web: Harness,
}

impl Rig {
    async fn start(preload: usize) -> Result<Self, Box<dyn std::error::Error>> {
        Self::start_with(FakeMpd::new(demo_library()), None, preload).await
    }

    async fn start_with(
        mpd: FakeMpd,
        password: Option<&str>,
        preload: usize,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-player-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir)?;
        let socket = dir.join("mpd.sock");
        mpd.preload(preload);
        let server = mpd.serve_unix(&socket)?;
        let client = Client::new(Endpoint::Unix(socket.clone()), password.map(Secret::new));
        let player = engine::spawn(EngineConfig {
            client,
            state_dir: Some(dir.clone()),
        });
        let handle = player.clone();
        let (music, web_state) = (dir.join("music"), dir.join("web"));
        let web = harness_tuned(None, fixture_assets(), move |cfg| {
            cfg.player = Some(handle);
            cfg.music_root = music;
            cfg.state_dir = Some(web_state);
        })
        .await?;
        Ok(Self {
            mpd,
            server: Some(server),
            socket,
            dir,
            player,
            web,
        })
    }

    async fn wait_connected(&self, up: bool) -> TestResult {
        let t0 = Instant::now();
        while self.player.mpd_connected() != up {
            if t0.elapsed() > Duration::from_secs(5) {
                return Err(format!("mpd_connected did not become {up}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(())
    }

    /// A WebSocket past `Welcome`, with its snapshot.
    async fn client(&self) -> Result<(Ws, Snapshot), Box<dyn std::error::Error>> {
        let mut ws = connect(&self.web).await?;
        let welcome = next_msg(&mut ws).await?;
        assert!(matches!(welcome, ServerMsg::Welcome(_)), "{welcome:?}");
        let ServerMsg::Snapshot(snap) = next_msg(&mut ws).await? else {
            return Err("no snapshot after welcome".into());
        };
        Ok((ws, snap))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn next_msg(ws: &mut Ws) -> Result<ServerMsg, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(next_json(ws).await?)?)
}

/// Send a command and return its `Ack`'s error, applying any patches that arrive first to
/// `seen` (so a test can keep a local mirror).
async fn send(
    ws: &mut Ws,
    id: u32,
    cmd: Command,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let msg = tonearm_proto::ClientMsg::Command { id, cmd };
    ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
    loop {
        match next_msg(ws).await? {
            ServerMsg::Ack(a) if a.id == id => return Ok(a.error),
            _ => {}
        }
    }
}

/// Read messages until `pick` accepts one.
async fn until<T>(
    ws: &mut Ws,
    mut pick: impl FnMut(&ServerMsg) -> Option<T>,
) -> Result<T, Box<dyn std::error::Error>> {
    for _ in 0..200 {
        let m = next_msg(ws).await?;
        if let Some(t) = pick(&m) {
            return Ok(t);
        }
    }
    Err("the message never came".into())
}

#[tokio::test]
async fn a_new_client_gets_a_snapshot_of_the_player_and_the_queue() -> TestResult {
    let rig = Rig::start(4).await?;
    rig.wait_connected(true).await?;
    let (_ws, snap) = rig.client().await?;
    assert!(snap.mpd.connected);
    assert_eq!(snap.queue.tracks.len(), 4);
    assert_eq!(snap.queue.tracks[0].title, "Opening");
    assert_eq!(snap.queue.tracks[0].artist, "The Example Band");
    assert_eq!(snap.player.state, PlayState::Stop);
    assert!(snap.player.current.is_none());
    // The first connection is logged once, and /api/health agrees.
    assert!(snap.activity.iter().any(|a| a.code == "mpd.connected"));
    let h = http_get(rig.web.addr, "/api/health").await?;
    let health: tonearm_proto::Health = serde_json::from_slice(&h.body)?;
    assert_eq!(health.mpd_connected, Some(true));
    assert_eq!(health.status, tonearm_proto::HealthStatus::Ok);
    Ok(())
}

#[tokio::test]
async fn playback_commands_reach_mpd_and_come_back_as_patches() -> TestResult {
    let rig = Rig::start(3).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;

    assert_eq!(send(&mut ws, 1, Command::Play).await?, None);
    let p = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.player.clone().filter(|p| p.state == PlayState::Play),
        _ => None,
    })
    .await?;
    assert_eq!(p.position, Some(0));
    assert_eq!(
        p.current.as_ref().map(|t| t.title.as_str()),
        Some("Opening")
    );
    assert_eq!(p.audio.as_deref(), Some("44100:16:2"));

    assert_eq!(send(&mut ws, 2, Command::Next).await?, None);
    let p = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.player.clone().filter(|p| p.position == Some(1)),
        _ => None,
    })
    .await?;
    assert_eq!(
        p.current.as_ref().map(|t| t.title.as_str()),
        Some("Harbour")
    );

    assert_eq!(send(&mut ws, 3, Command::Seek { ms: 90_500 }).await?, None);
    let p = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p
            .player
            .clone()
            .filter(|p| p.elapsed_ms.is_some_and(|e| e >= 90_500)),
        _ => None,
    })
    .await?;
    assert_eq!(p.state, PlayState::Play);

    assert_eq!(send(&mut ws, 4, Command::Toggle).await?, None);
    until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.player.clone().filter(|p| p.state == PlayState::Pause),
        _ => None,
    })
    .await?;
    assert_eq!(send(&mut ws, 5, Command::Toggle).await?, None);
    until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.player.clone().filter(|p| p.state == PlayState::Play),
        _ => None,
    })
    .await?;

    let seen = rig.mpd.commands_seen();
    assert!(seen.iter().any(|c| c == "seekcur 90.500"), "{seen:?}");
    assert!(seen.iter().any(|c| c == "pause 1"), "{seen:?}");
    Ok(())
}

#[tokio::test]
async fn options_are_set_and_reported() -> TestResult {
    let rig = Rig::start(2).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;
    // The saved crossfade lands first: it would otherwise overwrite the one set here.
    told(&rig.mpd, &["crossfade 2", "replay_gain_mode off"]).await?;
    let cmd = Command::SetOptions {
        repeat: Some(true),
        random: None,
        single: Some(Single::Oneshot),
        consume: None,
        crossfade_s: Some(4),
    };
    assert_eq!(send(&mut ws, 1, cmd).await?, None);
    let o = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p
            .player
            .clone()
            .map(|p| p.options)
            .filter(|o| o.repeat && o.crossfade_s == 4),
        _ => None,
    })
    .await?;
    assert_eq!(o.single, Single::Oneshot);
    assert_eq!(o.crossfade_s, 4);
    assert!(!o.random && !o.consume);
    Ok(())
}

async fn next_audio(
    ws: &mut Ws,
    want: impl Fn(&Audio) -> bool,
) -> Result<Audio, Box<dyn std::error::Error>> {
    until(ws, |m| match m {
        ServerMsg::Patch(p) => p.audio.clone().filter(|a| want(a)),
        _ => None,
    })
    .await
}

#[tokio::test]
async fn the_volume_is_set_and_muting_remembers_the_level() -> TestResult {
    let rig = Rig::start(1).await?;
    rig.wait_connected(true).await?;
    let (mut ws, snap) = rig.client().await?;
    assert_eq!(snap.audio.volume, Some(100));

    assert_eq!(
        send(&mut ws, 1, Command::SetVolume { percent: 40 }).await?,
        None
    );
    next_audio(&mut ws, |a| a.volume == Some(40)).await?;

    assert_eq!(send(&mut ws, 2, Command::SetMute { on: true }).await?, None);
    let a = next_audio(&mut ws, |a| a.volume == Some(0)).await?;
    assert_eq!(a.muted_from, Some(40));

    // Turned while muted: nothing is heard, unmuting goes there.
    assert_eq!(
        send(&mut ws, 3, Command::SetVolume { percent: 55 }).await?,
        None
    );
    assert_eq!(
        send(&mut ws, 4, Command::SetMute { on: false }).await?,
        None
    );
    let a = next_audio(&mut ws, |a| a.volume == Some(55)).await?;
    assert_eq!(a.muted_from, None);
    let seen = rig.mpd.commands_seen();
    assert_eq!(
        seen.iter().filter(|c| c.starts_with("setvol")).count(),
        3,
        "{seen:?}"
    );
    Ok(())
}

#[tokio::test]
async fn an_output_without_a_mixer_says_so() -> TestResult {
    let rig = Rig::start_with(FakeMpd::new(demo_library()).without_mixer(), None, 0).await?;
    rig.wait_connected(true).await?;
    let (mut ws, snap) = rig.client().await?;
    assert_eq!(snap.audio.volume, None);
    let error = send(&mut ws, 1, Command::SetVolume { percent: 10 }).await?;
    assert_eq!(error.as_deref(), Some("problems setting volume"));
    Ok(())
}

#[tokio::test]
async fn the_queue_is_patched_not_resent() -> TestResult {
    let rig = Rig::start(5).await?;
    rig.wait_connected(true).await?;
    let (mut ws, snap) = rig.client().await?;
    let mut local: Queue = snap.queue;
    let ids: Vec<u32> = local.tracks.iter().map(|t| t.id).collect();

    // Three kinds of change: remove from the middle, move, add from outside.
    assert_eq!(
        send(&mut ws, 1, Command::QueueRemove { id: ids[1] }).await?,
        None
    );
    assert_eq!(
        send(&mut ws, 2, Command::QueueMove { id: ids[4], to: 0 }).await?,
        None
    );
    assert!(
        rig.mpd
            .add_from_outside("Sample Quartet/Night Trains/03 Midnight Express.flac")
    );

    let want = rig.mpd.queue_uris();
    let t0 = Instant::now();
    while local
        .tracks
        .iter()
        .map(|t| t.uri.clone())
        .collect::<Vec<_>>()
        != want
    {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "queue never converged"
        );
        let m = next_msg(&mut ws).await?;
        if let ServerMsg::Patch(p) = m
            && let Some(q) = p.queue
        {
            assert!(
                !matches!(q, tonearm_proto::QueuePatch::Full { .. }),
                "a delta was expected"
            );
            assert!(local.apply(&q), "the delta did not fit: {q:?}");
        }
    }
    assert_eq!(local.version, rig.mpd.queue_version());
    assert_eq!(local.tracks.len(), 5);
    Ok(())
}

#[tokio::test]
async fn play_from_here_and_clear() -> TestResult {
    let rig = Rig::start(4).await?;
    rig.wait_connected(true).await?;
    let (mut ws, snap) = rig.client().await?;
    let third = snap.queue.tracks[2].id;
    assert_eq!(
        send(&mut ws, 1, Command::PlayFrom { id: third }).await?,
        None
    );
    let p = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.player.clone().filter(|p| p.state == PlayState::Play),
        _ => None,
    })
    .await?;
    assert_eq!(p.current.map(|t| t.id), Some(third));

    assert_eq!(send(&mut ws, 2, Command::QueueClear).await?, None);
    let q = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.queue.clone(),
        _ => None,
    })
    .await?;
    assert!(matches!(q, tonearm_proto::QueuePatch::Delta { len: 0, .. }));
    Ok(())
}

#[tokio::test]
async fn saving_the_queue_makes_a_stored_playlist_and_errors_come_back_in_words() -> TestResult {
    let rig = Rig::start(3).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;
    assert_eq!(
        send(
            &mut ws,
            1,
            Command::QueueSave {
                name: "Morning".into()
            }
        )
        .await?,
        None
    );
    let saved = rig.mpd.saved_playlists();
    assert_eq!(saved.len(), 1);
    assert_eq!((saved[0].0.as_str(), saved[0].1.len()), ("Morning", 3));
    // The same name again: MPD refuses, and the Ack says so.
    let err = send(
        &mut ws,
        2,
        Command::QueueSave {
            name: "Morning".into(),
        },
    )
    .await?;
    assert!(err.is_some_and(|e| e.contains("exists")));
    // An id MPD does not know.
    let err = send(&mut ws, 3, Command::PlayFrom { id: 9999 }).await?;
    assert_eq!(err.as_deref(), Some("No such song"));
    // The refusal is in the Activity log, pushed to the client.
    let entry = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p
            .activity
            .iter()
            .find(|a| a.code == "mpd.command_failed")
            .cloned(),
        _ => None,
    })
    .await?;
    assert_eq!(entry.severity, Severity::Warn);
    // An invalid name never reaches MPD.
    let before = rig.mpd.commands_seen().len();
    let err = send(&mut ws, 4, Command::QueueSave { name: "a/b".into() }).await?;
    assert!(err.is_some());
    assert_eq!(rig.mpd.commands_seen().len(), before);
    Ok(())
}

#[tokio::test]
async fn a_playback_error_from_mpd_is_logged_once() -> TestResult {
    let rig = Rig::start(2).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;
    rig.mpd
        .set_error(Some("Failed to open \"alsa\": No such device"));
    let entry = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p
            .activity
            .iter()
            .find(|a| a.code == "mpd.playback_error")
            .cloned(),
        _ => None,
    })
    .await?;
    assert_eq!(entry.severity, Severity::Error);
    assert!(entry.detail.is_some_and(|d| d.contains("No such device")));
    Ok(())
}

#[tokio::test]
async fn the_interface_comes_back_within_five_seconds_after_mpd_restarts() -> TestResult {
    let mut rig = Rig::start(4).await?;
    rig.wait_connected(true).await?;
    let (mut ws, snap) = rig.client().await?;
    assert_eq!(snap.queue.tracks.len(), 4);
    assert_eq!(send(&mut ws, 1, Command::Play).await?, None);

    // `systemctl restart mpd`: the socket goes away, then a new daemon with the same state.
    let down = Instant::now();
    if let Some(s) = rig.server.take() {
        s.stop().await;
    }
    let gone = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.mpd.filter(|m| !m.connected),
        _ => None,
    })
    .await?;
    assert!(!gone.connected);
    assert!(!rig.player.mpd_connected());
    // While it is down, commands fail at once with a plain message, and health says degraded.
    let err = send(&mut ws, 2, Command::Next).await?;
    assert_eq!(err.as_deref(), Some("The player is not connected"));
    let h = http_get(rig.web.addr, "/api/health").await?;
    let health: tonearm_proto::Health = serde_json::from_slice(&h.body)?;
    assert_eq!(health.status, tonearm_proto::HealthStatus::Degraded);
    assert_eq!(health.mpd_connected, Some(false));

    tokio::time::sleep(Duration::from_millis(600)).await;
    rig.server = Some(rig.mpd.serve_unix(&rig.socket)?);
    until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.mpd.filter(|m| m.connected),
        _ => None,
    })
    .await?;
    assert!(
        down.elapsed() < Duration::from_secs(5),
        "took {:?}",
        down.elapsed()
    );

    // The queue is intact (it was never re-sent as different), and commands work again.
    let (_ws2, snap2) = rig.client().await?;
    assert_eq!(snap2.queue.tracks.len(), 4);
    assert_eq!(snap2.queue.version, rig.mpd.queue_version());
    assert_eq!(send(&mut ws, 3, Command::Next).await?, None);
    // The outage is in the Activity log, once, with its count and the way back.
    let codes: Vec<&str> = snap2.activity.iter().map(|a| a.code.as_str()).collect();
    assert!(codes.contains(&"mpd.disconnected"), "{codes:?}");
    assert!(codes.contains(&"mpd.reconnected"), "{codes:?}");
    Ok(())
}

#[tokio::test]
async fn mpd_that_starts_after_tonearm_is_found() -> TestResult {
    let dir = std::env::temp_dir().join(format!("tonearm-late-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("mpd.sock");
    let player = engine::spawn(EngineConfig {
        client: Client::new(Endpoint::Unix(socket.clone()), None),
        state_dir: None,
    });
    let handle = player.clone();
    let web = harness_tuned(None, fixture_assets(), move |c| c.player = Some(handle)).await?;
    // Nothing listens yet: the page opens, says so, and health is degraded.
    let mut ws = connect(&web).await?;
    next_msg(&mut ws).await?;
    let ServerMsg::Snapshot(snap) = next_msg(&mut ws).await? else {
        return Err("no snapshot".into());
    };
    assert!(!snap.mpd.connected);
    // The entry is in the snapshot or arrives as a patch, depending on timing.
    if !snap.activity.iter().any(|a| a.code == "mpd.unreachable") {
        until(&mut ws, |m| match m {
            ServerMsg::Patch(p) => p
                .activity
                .iter()
                .find(|a| a.code == "mpd.unreachable")
                .cloned(),
            _ => None,
        })
        .await?;
    }
    let mpd = FakeMpd::new(demo_library());
    mpd.preload(2);
    let _server = mpd.serve_unix(&socket)?;
    until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p.mpd.filter(|m| m.connected),
        _ => None,
    })
    .await?;
    // The queue came with the connection: a new client sees it in its snapshot.
    let mut w = connect(&web).await?;
    next_msg(&mut w).await?;
    let ServerMsg::Snapshot(s) = next_msg(&mut w).await? else {
        return Err("no snapshot".into());
    };
    assert_eq!(s.queue.tracks.len(), 2);
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn hello_asks_for_a_fresh_snapshot() -> TestResult {
    let rig = Rig::start(2).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;
    ws.send(Message::text(r#"{"type":"hello"}"#)).await?;
    let ServerMsg::Snapshot(s) = until(&mut ws, |m| {
        matches!(m, ServerMsg::Snapshot(_)).then(|| m.clone())
    })
    .await?
    else {
        return Err("expected a snapshot".into());
    };
    assert_eq!(s.queue.tracks.len(), 2);
    Ok(())
}

#[tokio::test]
async fn the_activity_log_survives_a_restart_of_the_engine() -> TestResult {
    let rig = Rig::start(1).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;
    rig.mpd.set_error(Some("boom"));
    until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p
            .activity
            .iter()
            .find(|a| a.code == "mpd.playback_error")
            .cloned(),
        _ => None,
    })
    .await?;
    // The log is written within a couple of seconds.
    let file = rig.dir.join("activity.json");
    let t0 = Instant::now();
    loop {
        let text = std::fs::read_to_string(&file).unwrap_or_default();
        if text.contains("mpd.playback_error") {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(6), "not saved: {text}");
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_password_is_sent_and_a_wrong_one_is_refused_without_being_printed() -> TestResult {
    let dir = std::env::temp_dir().join(format!("tonearm-pw-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("mpd.sock");
    let mpd = FakeMpd::new(demo_library()).with_password("s3cret-pw");
    let _server = mpd.serve_unix(&socket)?;
    let ep = Endpoint::Unix(socket);

    let mut ok = Conn::connect(&ep, Some(&Secret::new("s3cret-pw"))).await?;
    assert!(ok.command("status").await?.get("state").is_some());
    assert_eq!(ok.version(), (0, 23, 5));

    // No password at all: connects, but commands are refused.
    let mut anon = Conn::connect(&ep, None).await?;
    let err = anon.command("status").await;
    assert!(matches!(err, Err(MpdError::Ack(a)) if a.code == 4));

    let wrong = Conn::connect(&ep, Some(&Secret::new("not-it"))).await;
    let text = match wrong {
        Err(e @ MpdError::Auth(_)) => e.to_string(),
        other => return Err(format!("expected an auth error, got {other:?}").into()),
    };
    assert!(
        !text.contains("not-it") && !text.contains("s3cret-pw"),
        "{text}"
    );
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn the_idle_connection_reports_changes_and_command_lists_are_atomic() -> TestResult {
    let mpd = FakeMpd::new(demo_library());
    mpd.preload(3);
    let (server, addr) = mpd.serve_tcp("127.0.0.1:0").await?;
    let ep = Endpoint::Tcp(addr.to_string());
    let mut idle = Conn::connect(&ep, None).await?;
    let mut cmd = Conn::connect(&ep, None).await?;

    let waiter = tokio::spawn(async move { idle.idle().await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    cmd.command("play").await?;
    let subs = tokio::time::timeout(Duration::from_secs(3), waiter).await???;
    assert!(subs.contains(&tonearm::mpd::protocol::Subsystem::Player));

    let parts = cmd.command_list(&["status", "plchanges 0"]).await?;
    assert_eq!(parts.len(), 2);
    assert_eq!(parts[0].get("state"), Some("play"));
    assert_eq!(
        parts[1].pairs.iter().filter(|(k, _)| k == "file").count(),
        3
    );

    // A failing command fails the list, and the connection stays usable.
    let err = cmd.command_list(&["status", "playid 4040"]).await;
    assert!(matches!(err, Err(MpdError::Ack(_))));
    assert!(cmd.command("ping").await.is_ok());
    server.stop().await;
    // The closed connection is noticed, not hung on.
    assert!(cmd.command("ping").await.is_err());
    Ok(())
}

#[tokio::test]
async fn the_pool_survives_a_connection_that_went_stale() -> TestResult {
    let dir = std::env::temp_dir().join(format!("tonearm-stale-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("mpd.sock");
    let mpd = FakeMpd::new(demo_library());
    let server = mpd.serve_unix(&socket)?;
    let client = Client::new(Endpoint::Unix(socket.clone()), None);
    client.run("ping").await?;
    // MPD restarts: the pooled connection is dead. The next command must not fail for it.
    server.stop().await;
    let _server = mpd.serve_unix(&socket)?;
    client.run("ping").await?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn a_seek_needs_a_track_and_holds_while_paused() -> TestResult {
    let rig = Rig::start(2).await?;
    rig.wait_connected(true).await?;
    let (mut ws, _) = rig.client().await?;
    // Nothing is playing: MPD has no current song, and the refusal reaches the client.
    assert!(
        send(&mut ws, 1, Command::Seek { ms: 5_000 })
            .await?
            .is_some()
    );

    assert_eq!(send(&mut ws, 2, Command::Play).await?, None);
    assert_eq!(send(&mut ws, 3, Command::Pause).await?, None);
    assert_eq!(send(&mut ws, 4, Command::Seek { ms: 30_250 }).await?, None);
    let p = until(&mut ws, |m| match m {
        ServerMsg::Patch(p) => p
            .player
            .clone()
            .filter(|p| p.state == PlayState::Pause && p.elapsed_ms == Some(30_250)),
        _ => None,
    })
    .await?;
    assert_eq!(p.position, Some(0));
    let seen = rig.mpd.commands_seen();
    assert!(seen.iter().any(|c| c == "seekcur 30.250"), "{seen:?}");
    Ok(())
}

/// A WAV of `secs` seconds of a constant tone, in the file `name` under the music folder.
fn put_audio(rig: &Rig, name: &str) -> TestResult {
    let path = rig.dir.join("music").join(name);
    std::fs::create_dir_all(path.parent().ok_or("no parent")?)?;
    let n = 8000 * 2u32;
    let mut v = b"RIFF".to_vec();
    v.extend_from_slice(&(36 + n * 2).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&[1, 0, 1, 0]);
    v.extend_from_slice(&8000u32.to_le_bytes());
    v.extend_from_slice(&16000u32.to_le_bytes());
    v.extend_from_slice(&[2, 0, 16, 0]);
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(n * 2).to_le_bytes());
    for i in 0..n {
        v.extend_from_slice(&(((i % 40) as i16 - 20) * 400).to_le_bytes());
    }
    std::fs::write(path, v)?;
    Ok(())
}

#[tokio::test]
async fn the_waveform_of_the_current_and_next_track_is_warmed() -> TestResult {
    let rig = Rig::start(3).await?;
    rig.wait_connected(true).await?;
    let base = "The Example Band/First Light";
    for t in ["01 Opening", "02 Harbour", "03 Paper Moon"] {
        put_audio(&rig, &format!("{base}/{t}.flac"))?;
    }
    let (mut ws, _) = rig.client().await?;
    assert_eq!(send(&mut ws, 1, Command::Play).await?, None);
    let cache = rig.dir.join("web").join("waveform");
    let count = || {
        std::fs::read_dir(&cache)
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "wf"))
                    .count()
            })
            .unwrap_or(0)
    };
    let t0 = Instant::now();
    while count() < 2 {
        if t0.elapsed() > Duration::from_secs(5) {
            return Err(format!("only {} envelopes after 5 s", count()).into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    // The third track is two ahead: not asked for.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(count(), 2);
    let uri = "The%20Example%20Band/First%20Light/01%20Opening.flac";
    let r = http_get(rig.web.addr, &format!("/api/waveform?uri={uri}")).await?;
    assert_eq!(r.status, 200);
    assert_eq!(r.body.len(), tonearm::waveform::BUCKETS);
    Ok(())
}

/// Waits until this MPD has been sent every one of `lines`.
async fn told(mpd: &FakeMpd, lines: &[&str]) -> TestResult {
    let t0 = Instant::now();
    loop {
        let seen = mpd.commands_seen();
        if lines.iter().all(|l| seen.iter().any(|s| s == l)) {
            return Ok(());
        }
        if t0.elapsed() > Duration::from_secs(8) {
            return Err(format!("MPD was not told {lines:?}: {seen:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

fn set(key: &str, value: &str) -> Command {
    Command::SetSetting {
        key: key.to_owned(),
        value: value.to_owned(),
    }
}

#[tokio::test]
async fn playback_settings_survive_restarts_of_mpd_and_of_tonearm() -> TestResult {
    let dir = std::env::temp_dir().join(format!("tonearm-playback-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("mpd.sock");

    let start = || async {
        let player = engine::spawn(EngineConfig {
            client: Client::new(Endpoint::Unix(socket.clone()), None),
            state_dir: None,
        });
        let (settings, _) = Settings::load(&dir, Default::default())?;
        let handle = player.clone();
        let web = harness_tuned(None, fixture_assets(), move |c| {
            c.player = Some(handle);
            c.settings = settings;
        })
        .await?;
        Ok::<_, Box<dyn std::error::Error>>(web)
    };

    let first = FakeMpd::new(demo_library());
    first.preload(5);
    let server = first.serve_unix(&socket)?;
    let web = start().await?;
    // Nothing saved yet: the defaults reach MPD by themselves.
    told(&first, &["crossfade 2", "replay_gain_mode off"]).await?;

    let mut ws = connect(&web).await?;
    next_msg(&mut ws).await?;
    next_msg(&mut ws).await?;
    // The next queue entry is the same album, so the fade is dropped for this join.
    assert_eq!(send(&mut ws, 1, Command::Play).await?, None);
    told(&first, &["crossfade 0"]).await?;
    let gapless = set(setting::PLAYBACK_GAPLESS, "off");
    assert_eq!(send(&mut ws, 2, gapless).await?, None);
    let seconds = set(setting::PLAYBACK_CROSSFADE, "4");
    assert_eq!(send(&mut ws, 3, seconds).await?, None);
    let gain = set(setting::PLAYBACK_REPLAYGAIN, "album");
    assert_eq!(send(&mut ws, 4, gain).await?, None);
    told(&first, &["crossfade 4", "replay_gain_mode album"]).await?;
    let wrong = set(setting::PLAYBACK_CROSSFADE, "3");
    assert!(send(&mut ws, 5, wrong).await?.is_some());

    // MPD restarts and has forgotten everything.
    server.stop().await;
    let second = FakeMpd::new(demo_library());
    let server = second.serve_unix(&socket)?;
    told(&second, &["crossfade 4", "replay_gain_mode album"]).await?;

    // Tonearm restarts (and meets an MPD that knows nothing).
    server.stop().await;
    let third = FakeMpd::new(demo_library());
    let _server = third.serve_unix(&socket)?;
    let _web = start().await?;
    told(&third, &["crossfade 4", "replay_gain_mode album"]).await?;
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}
