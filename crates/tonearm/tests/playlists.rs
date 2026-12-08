//! Playlists (M4) against the fake MPD: the MPD commands themselves, the list pushed to every
//! client, a round trip (create, add, reorder, play, rename, remove, delete), playlists with
//! streams and with files the library does not have, and names that must never reach MPD.

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use support::*;
use tokio_tungstenite::tungstenite::Message;
use tonearm::engine::{self, EngineConfig};
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, Server, demo_library};
use tonearm::mpd::protocol::{parse_files, parse_playlists, parse_songs};
use tonearm::mpd::{Client, Conn, Endpoint, MpdError};
use tonearm_proto::library::LibItem;
use tonearm_proto::playlist::{AddSource, PlaylistList, PlaylistTracks};
use tonearm_proto::{ClientMsg, Command, ServerMsg};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const STREAM: &str = "http://radio.example/stream";

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
    library: library::Handle,
    web: Harness,
}

impl Rig {
    async fn start() -> Result<Self, Box<dyn std::error::Error>> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-pl-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state"))?;
        let mpd = FakeMpd::new(demo_library());
        let socket = dir.join("mpd.sock");
        let server = mpd.serve_unix(&socket)?;
        let client = Client::new(Endpoint::Unix(socket), None);
        let player = engine::spawn(EngineConfig {
            client: client.clone(),
            state_dir: None,
        });
        let library = library::spawn(LibraryConfig {
            client: client.clone(),
            state_dir: Some(dir.join("state")),
            music_root: None,
            photos: None,
        });
        let playlists = tonearm::playlists::spawn(tonearm::playlists::PlaylistsConfig {
            client,
            player: player.clone(),
            library: Some(library.clone()),
        });
        let (p, l, pl) = (player, library.clone(), playlists);
        let web = harness_tuned(None, fixture_assets(), move |cfg| {
            cfg.player = Some(p);
            cfg.library = Some(l);
            cfg.playlists = Some(pl);
        })
        .await?;
        let rig = Self {
            mpd,
            _server: server,
            dir,
            library,
            web,
        };
        // Paths are only accepted when the index knows them.
        let t0 = Instant::now();
        while rig.library.status().hash.is_empty() {
            if t0.elapsed() > Duration::from_secs(20) {
                return Err("the index was never built".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        Ok(rig)
    }

    fn album(&self, title: &str) -> Result<u32, Box<dyn std::error::Error>> {
        self.library
            .index()
            .albums
            .iter()
            .find(|a| a.title == title)
            .map(|a| a.id)
            .ok_or_else(|| format!("no album {title}").into())
    }

    /// A WebSocket past the greeting, with the playlist list the server sent.
    async fn client(&self) -> Result<(Ws, PlaylistList), Box<dyn std::error::Error>> {
        let mut ws = connect(&self.web).await?;
        let list = until(&mut ws, |m| match m {
            ServerMsg::Playlists(l) => Some(l.clone()),
            _ => None,
        })
        .await?;
        Ok((ws, list))
    }

    async fn tracks(
        &self,
        name: &str,
    ) -> Result<(u16, PlaylistTracks), Box<dyn std::error::Error>> {
        let q: String = name
            .bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() {
                    char::from(b).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect();
        let r = http_get(self.web.addr, &format!("/api/playlists/tracks?name={q}")).await?;
        let body = serde_json::from_slice(&r.body).unwrap_or_default();
        Ok((r.status, body))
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

/// Sends a command that must succeed; its note ("" without one).
async fn noted(ws: &mut Ws, id: u32, cmd: Command) -> Result<String, Box<dyn std::error::Error>> {
    let msg = ClientMsg::Command { id, cmd };
    ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
    for _ in 0..500 {
        if let ServerMsg::Ack(a) = next_msg(ws).await?
            && a.id == id
        {
            if let Some(e) = a.error {
                return Err(format!("command {id} refused: {e}").into());
            }
            return Ok(a.note.unwrap_or_default());
        }
    }
    Err("no ack".into())
}

fn track(uri: &str) -> AddSource {
    AddSource::Library {
        item: LibItem::Track { uri: uri.into() },
    }
}

/// Queue a stream on MPD directly (as another client would); its queue id.
async fn queue_stream(rig: &Rig, uri: &str) -> Result<u32, Box<dyn std::error::Error>> {
    let mut c = Conn::connect(&Endpoint::Unix(rig.dir.join("mpd.sock")), None).await?;
    let r = c.command(&format!("addid \"{uri}\"")).await?;
    let id = r
        .pairs
        .iter()
        .find(|(k, _)| k == "Id")
        .and_then(|(_, v)| v.parse().ok())
        .ok_or("no Id")?;
    Ok(id)
}

async fn until<T>(
    ws: &mut Ws,
    mut pick: impl FnMut(&ServerMsg) -> Option<T>,
) -> Result<T, Box<dyn std::error::Error>> {
    for _ in 0..500 {
        let m = next_msg(ws).await?;
        if let Some(t) = pick(&m) {
            return Ok(t);
        }
    }
    Err("the message never came".into())
}

/// The next pushed list in which `ok` holds.
async fn list_where(
    ws: &mut Ws,
    ok: impl Fn(&PlaylistList) -> bool,
) -> Result<PlaylistList, Box<dyn std::error::Error>> {
    until(ws, |m| match m {
        ServerMsg::Playlists(l) if ok(l) => Some(l.clone()),
        _ => None,
    })
    .await
}

async fn wait_until(what: &str, mut ok: impl FnMut() -> bool) -> TestResult {
    let t0 = Instant::now();
    while !ok() {
        if t0.elapsed() > Duration::from_secs(5) {
            return Err(format!("{what}: never happened").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

fn uri_of(rig: &Rig, album: &str, n: usize) -> Result<String, Box<dyn std::error::Error>> {
    let id = rig.album(album)?;
    let index = rig.library.index();
    index
        .album(id)
        .and_then(|a| a.tracks.get(n))
        .map(|t| t.uri.clone())
        .ok_or_else(|| "no such track".into())
}

#[tokio::test]
async fn the_fake_and_the_parsers_speak_the_stored_playlist_commands() -> TestResult {
    let dir = std::env::temp_dir().join(format!("tonearm-plproto-{}", std::process::id()));
    std::fs::create_dir_all(&dir)?;
    let socket = dir.join("mpd.sock");
    let mpd = FakeMpd::new(demo_library());
    mpd.preload(3);
    let _server = mpd.serve_unix(&socket)?;
    let mut c = Conn::connect(&Endpoint::Unix(socket), None).await?;

    // save, listplaylists, listplaylistinfo
    c.command("save \"Queue\"").await?;
    let listed = parse_playlists(&c.command("listplaylists").await?)?;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].name, "Queue");
    assert!(listed[0].modified.is_some_and(|t| t > 0));
    let songs = parse_songs(&c.command("listplaylistinfo \"Queue\"").await?)?;
    assert_eq!(songs.len(), 3);
    assert_eq!(songs[0].title.as_deref(), Some("Opening"));
    assert!(songs[0].duration_ms.is_some_and(|d| d > 0));

    // playlistadd (a file, then a stream), playlistmove, playlistdelete
    let extra = "The Example Band/First Light/05 Closing.flac";
    c.command(&format!("playlistadd \"Queue\" \"{extra}\""))
        .await?;
    c.command(&format!("playlistadd \"Queue\" \"{STREAM}\""))
        .await?;
    let files = parse_files(&c.command("listplaylist \"Queue\"").await?);
    assert_eq!(files.len(), 5);
    c.command("playlistmove \"Queue\" 0 4").await?;
    let files = parse_files(&c.command("listplaylist \"Queue\"").await?);
    assert_eq!(files[4], "The Example Band/First Light/01 Opening.flac");
    assert_eq!(files[3], STREAM);
    c.command("playlistdelete \"Queue\" 3").await?;
    let files = parse_files(&c.command("listplaylist \"Queue\"").await?);
    assert_eq!(files.len(), 4);
    assert!(!files.iter().any(|f| f == STREAM));

    // rename, load, rm
    c.command("rename \"Queue\" \"Kept\"").await?;
    let names: Vec<_> = parse_playlists(&c.command("listplaylists").await?)?
        .into_iter()
        .map(|p| p.name)
        .collect();
    assert_eq!(names, ["Kept"]);
    c.command("clear").await?;
    c.command("load \"Kept\"").await?;
    assert_eq!(mpd.queue_uris().len(), 4);
    c.command("rm \"Kept\"").await?;
    assert!(parse_playlists(&c.command("listplaylists").await?)?.is_empty());

    // What MPD refuses.
    let ack = |e: MpdError| match e {
        MpdError::Ack(a) => (a.code, a.message),
        other => (0, other.to_string()),
    };
    let e = c.command("listplaylistinfo \"Nope\"").await.err().map(ack);
    assert_eq!(e, Some((50, "No such playlist".to_owned())));
    c.command("save \"A\"").await?;
    c.command("save \"B\"").await?;
    let e = c.command("rename \"A\" \"B\"").await.err().map(ack);
    assert_eq!(e.map(|(code, _)| code), Some(56));
    let e = c.command("save \"A\"").await.err().map(ack);
    assert_eq!(e.map(|(code, _)| code), Some(56));
    let e = c
        .command("playlistadd \"A\" \"not/in/library.flac\"")
        .await
        .err()
        .map(ack);
    assert_eq!(e, Some((50, "No such song".to_owned())));
    let e = c.command("playlistdelete \"A\" 99").await.err().map(ack);
    assert!(e.is_some());
    let _ = std::fs::remove_dir_all(&dir);
    Ok(())
}

#[tokio::test]
async fn a_playlist_goes_from_creation_to_deletion_and_every_client_is_told() -> TestResult {
    let rig = Rig::start().await?;
    let (mut a, first) = rig.client().await?;
    let (mut b, _) = rig.client().await?;
    assert!(first.playlists.is_empty());

    // Create: the list reaches both clients, with the playlist empty.
    assert_eq!(
        send(
            &mut a,
            1,
            Command::PlaylistCreate {
                name: "  Road trip ".into()
            }
        )
        .await?,
        None
    );
    let seen = list_where(&mut b, |l| l.playlists.len() == 1).await?;
    assert!(seen.loaded);
    assert_eq!(
        (seen.playlists[0].name.as_str(), seen.playlists[0].tracks),
        ("Road trip", 0)
    );
    // The same name again is refused.
    let err = send(
        &mut a,
        2,
        Command::PlaylistCreate {
            name: "Road trip".into(),
        },
    )
    .await?;
    assert!(err.is_some_and(|e| e.contains("already exists")));

    // Add an album, a track, and a stream from the queue; what is already there is skipped.
    let album = rig.album("First Light")?;
    let night = uri_of(&rig, "Night Trains", 1)?;
    let stream_id = queue_stream(&rig, STREAM).await?;
    let add = |add: AddSource| Command::PlaylistAdd {
        name: "Road trip".into(),
        create: false,
        add,
    };
    let whole = AddSource::Library {
        item: LibItem::Album { id: album },
    };
    assert_eq!(
        noted(&mut a, 3, add(whole.clone())).await?,
        "Added 5 tracks"
    );
    assert_eq!(noted(&mut a, 4, add(track(&night))).await?, "Added 1 track");
    assert_eq!(
        noted(&mut a, 40, add(AddSource::QueueEntry { id: stream_id })).await?,
        "Added 1 track"
    );
    assert_eq!(
        noted(&mut a, 41, add(track(&night))).await?,
        "Already in the playlist"
    );
    assert_eq!(
        noted(&mut a, 42, add(whole)).await?,
        "All 5 are already in the playlist"
    );
    let seen = list_where(&mut b, |l| {
        l.playlists.first().is_some_and(|p| p.tracks == 7)
    })
    .await?;
    assert!(seen.playlists[0].secs > 0);
    assert!(seen.playlists[0].modified > 0);

    // Reorder: the second track of Night Trains goes to the top (the old view is checked).
    let stale = send(
        &mut a,
        5,
        Command::PlaylistMove {
            name: "Road trip".into(),
            from: 5,
            to: 0,
            uri: "someone/else.flac".into(),
        },
    )
    .await?;
    assert!(stale.is_some_and(|e| e.contains("changed")));
    assert_eq!(
        send(
            &mut a,
            6,
            Command::PlaylistMove {
                name: "Road trip".into(),
                from: 5,
                to: 0,
                uri: night.clone(),
            },
        )
        .await?,
        None
    );
    let (status, t) = rig.tracks("Road trip").await?;
    assert_eq!(status, 200);
    assert_eq!(t.tracks.len(), 7);
    assert_eq!(t.tracks[0].uri, night);
    assert_eq!(t.tracks[0].title, "Signal");
    // The index supplies the title, artist, album and the album for the cover.
    assert_eq!(t.tracks[1].title, "Opening");
    assert_eq!(t.tracks[1].artist, "The Example Band");
    assert_eq!(t.tracks[1].album, "First Light");
    assert_eq!(t.tracks[1].album_id, Some(album));
    assert!(t.tracks[1].ms > 0 && !t.tracks[1].missing);
    // A stream is listed as it is.
    assert_eq!(t.tracks[6].uri, STREAM);
    assert!(!t.tracks[6].missing && t.tracks[6].album_id.is_none());

    // Play from the third entry: the queue is the playlist, playing there.
    assert_eq!(
        send(
            &mut a,
            7,
            Command::PlaylistPlay {
                name: "Road trip".into(),
                shuffle: false,
                from: Some(2),
            },
        )
        .await?,
        None
    );
    wait_until("the queue", || rig.mpd.queue_uris().len() == 7).await?;
    assert_eq!(rig.mpd.queue_uris()[0], night);
    assert!(rig.mpd.is_playing());
    // Shuffled play keeps every track.
    assert_eq!(
        send(
            &mut a,
            8,
            Command::PlaylistPlay {
                name: "Road trip".into(),
                shuffle: true,
                from: None,
            },
        )
        .await?,
        None
    );
    let mut queued = rig.mpd.queue_uris();
    assert_eq!(queued.len(), 7);
    queued.sort();
    let mut all: Vec<String> = t.tracks.iter().map(|x| x.uri.clone()).collect();
    all.sort();
    assert_eq!(queued, all);

    // Rename, then remove the stream (the entry is named by what the client saw).
    assert_eq!(
        send(
            &mut a,
            9,
            Command::PlaylistRename {
                name: "Road trip".into(),
                to: "Drive".into()
            },
        )
        .await?,
        None
    );
    let seen = list_where(&mut b, |l| l.playlists.iter().any(|p| p.name == "Drive")).await?;
    assert_eq!(seen.playlists.len(), 1);
    let (status, _) = rig.tracks("Road trip").await?;
    assert_eq!(status, 404);
    assert_eq!(
        send(
            &mut a,
            10,
            Command::PlaylistRemove {
                name: "Drive".into(),
                pos: 6,
                uri: STREAM.into()
            },
        )
        .await?,
        None
    );
    list_where(&mut b, |l| {
        l.playlists.first().is_some_and(|p| p.tracks == 6)
    })
    .await?;
    // Undo puts it back where it was, once.
    let undo = || Command::PlaylistRestore {
        name: "Drive".into(),
    };
    assert_eq!(noted(&mut a, 13, undo()).await?, "");
    let (_, t) = rig.tracks("Drive").await?;
    assert_eq!(t.tracks.len(), 7);
    assert_eq!(t.tracks[6].uri, STREAM);
    let again = send(&mut a, 14, undo()).await?;
    assert!(again.is_some_and(|e| e.contains("nothing to put back")));

    // Delete.
    assert_eq!(
        send(
            &mut a,
            11,
            Command::PlaylistDelete {
                name: "Drive".into()
            }
        )
        .await?,
        None
    );
    list_where(&mut b, |l| l.playlists.is_empty()).await?;
    assert!(rig.mpd.saved_playlists().is_empty());
    // Gone: adding to it is refused instead of making it again.
    let err = send(
        &mut a,
        12,
        Command::PlaylistAdd {
            name: "Drive".into(),
            create: false,
            add: track(&night),
        },
    )
    .await?;
    assert!(err.is_some_and(|e| e.contains("does not exist")));
    assert!(rig.mpd.saved_playlists().is_empty());
    Ok(())
}

#[tokio::test]
async fn the_queue_and_new_playlists_fill_playlists_from_anywhere() -> TestResult {
    let rig = Rig::start().await?;
    rig.mpd.preload(3);
    let (mut ws, _) = rig.client().await?;
    // "Save as playlist" on the queue page, and a playlist made while adding.
    assert_eq!(
        send(
            &mut ws,
            1,
            Command::QueueSave {
                name: "From queue".into()
            }
        )
        .await?,
        None
    );
    let uri = uri_of(&rig, "First Light", 3)?;
    assert_eq!(
        noted(
            &mut ws,
            2,
            Command::PlaylistAdd {
                name: "Fresh".into(),
                create: true,
                add: track(&uri),
            },
        )
        .await?,
        "Added 1 track"
    );
    let list = list_where(&mut ws, |l| l.playlists.len() == 2).await?;
    // Sorted by name; ids are stable per name.
    let names: Vec<_> = list.playlists.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(names, ["Fresh", "From queue"]);
    assert_eq!(list.playlists[1].tracks, 3);
    assert_eq!(
        list.playlists[0].id,
        tonearm_proto::playlist::playlist_id("Fresh")
    );
    // "New playlist" with a taken name is refused.
    let err = send(
        &mut ws,
        3,
        Command::PlaylistAdd {
            name: "Fresh".into(),
            create: true,
            add: track(&uri),
        },
    )
    .await?;
    assert!(err.is_some_and(|e| e.contains("already exists")));
    // The whole queue into a playlist, twice: the second time adds nothing.
    let to_fresh = || Command::PlaylistAdd {
        name: "Fresh".into(),
        create: false,
        add: AddSource::Queue,
    };
    assert_eq!(noted(&mut ws, 30, to_fresh()).await?, "Added 3 tracks");
    assert_eq!(
        noted(&mut ws, 31, to_fresh()).await?,
        "All 3 are already in the playlist"
    );
    list_where(&mut ws, |l| {
        l.playlists.first().is_some_and(|p| p.tracks == 4)
    })
    .await?;
    // Queueing a playlist after the queue, and right after the current track.
    assert_eq!(
        send(
            &mut ws,
            4,
            Command::PlaylistQueue {
                name: "From queue".into(),
                next: false
            }
        )
        .await?,
        None
    );
    wait_until("six queued", || rig.mpd.queue_uris().len() == 6).await?;
    Ok(())
}

#[tokio::test]
async fn missing_files_are_shown_dimmed_kept_and_skipped_when_playing() -> TestResult {
    let rig = Rig::start().await?;
    let good = uri_of(&rig, "First Light", 0)?;
    let radio = "https://radio.example/live.mp3";
    rig.mpd
        .add_stored_playlist("Old mix", &[&good, "gone/File.flac", radio]);
    let (mut ws, _) = rig.client().await?;
    let list = list_where(&mut ws, |l| l.playlists.len() == 1).await?;
    assert_eq!(list.playlists[0].tracks, 3);
    let (_, t) = rig.tracks("Old mix").await?;
    assert_eq!(t.tracks.len(), 3);
    assert_eq!(
        t.tracks.iter().map(|x| x.missing).collect::<Vec<_>>(),
        [false, true, false]
    );
    assert_eq!(t.tracks[1].title, "File");
    // Playing leaves the missing file out; starting at it is refused.
    assert_eq!(
        send(
            &mut ws,
            1,
            Command::PlaylistPlay {
                name: "Old mix".into(),
                shuffle: false,
                from: Some(2)
            },
        )
        .await?,
        None
    );
    wait_until("two queued", || rig.mpd.queue_uris().len() == 2).await?;
    let err = send(
        &mut ws,
        2,
        Command::PlaylistPlay {
            name: "Old mix".into(),
            shuffle: false,
            from: Some(1),
        },
    )
    .await?;
    assert!(err.is_some_and(|e| e.contains("missing")));
    // It can still be taken out.
    assert_eq!(
        send(
            &mut ws,
            3,
            Command::PlaylistRemove {
                name: "Old mix".into(),
                pos: 1,
                uri: "gone/File.flac".into()
            },
        )
        .await?,
        None
    );
    let list = list_where(&mut ws, |l| {
        l.playlists.first().is_some_and(|p| p.tracks == 2)
    })
    .await?;
    assert_eq!(list.playlists[0].name, "Old mix");
    Ok(())
}

#[tokio::test]
async fn bad_names_and_paths_never_reach_mpd() -> TestResult {
    let rig = Rig::start().await?;
    let (mut ws, _) = rig.client().await?;
    let good = uri_of(&rig, "First Light", 0)?;
    let before = rig.mpd.commands_seen().len();
    let long = "x".repeat(101);
    for (id, cmd) in [
        (1, Command::PlaylistCreate { name: "a/b".into() }),
        (2, Command::PlaylistCreate { name: "".into() }),
        (3, Command::PlaylistCreate { name: long }),
        (
            4,
            Command::PlaylistCreate {
                name: ".hidden".into(),
            },
        ),
        (
            5,
            Command::PlaylistAdd {
                name: "../x".into(),
                create: true,
                add: track(&good),
            },
        ),
        (
            6,
            Command::PlaylistAdd {
                name: "Ok".into(),
                create: true,
                add: track("/etc/passwd"),
            },
        ),
        (
            7,
            Command::PlaylistAdd {
                name: "Ok".into(),
                create: true,
                add: track(&format!("{good}\nclear")),
            },
        ),
        (
            8,
            Command::PlaylistAdd {
                name: "Ok".into(),
                create: true,
                add: AddSource::QueueEntry { id: 999 },
            },
        ),
        (
            9,
            Command::PlaylistRename {
                name: "Ok".into(),
                to: "x/y".into(),
            },
        ),
        (10, Command::PlaylistDelete { name: "a/b".into() }),
        (12, Command::PlaylistRestore { name: "Ok".into() }),
        (11, Command::QueueSave { name: "a/b".into() }),
    ] {
        let err = send(&mut ws, id, cmd).await?;
        assert!(err.is_some(), "command {id} was accepted");
    }
    // Not one of them got as far as MPD as an edit (reads of the list may have happened).
    let seen = rig.mpd.commands_seen();
    let edits = [
        "playlistadd",
        "playlistdelete",
        "playlistmove",
        "rename ",
        "rm ",
        "save ",
    ];
    assert!(
        !seen[before..]
            .iter()
            .any(|c| edits.iter().any(|e| c.starts_with(e))),
        "{:?}",
        &seen[before..]
    );
    assert!(rig.mpd.saved_playlists().is_empty());
    Ok(())
}
