//! Artist pictures end to end: a fake Deezer on the loopback address and the fake MPD. The
//! index carries a photo version (or an album as the fallback), the endpoint serves the
//! thumbnails, decisions (hits and misses) are remembered, the setting switches the online part
//! off with no outbound call, and the user can choose the album cover or ask again.

mod support;

use std::io::{Cursor, Read as _};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use tonearm::engine::{self, EngineConfig};
use tonearm::library::{self, LibraryConfig, PhotosConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server, demo_library};
use tonearm::mpd::{Client, Endpoint};
use tonearm::net::Fetcher;
use tonearm::settings::{Settings, Values};
use tonearm_proto::library::{
    ArtistImage, ArtistPictures, CoverFlag, IndexArtist, LibraryIndex, PictureState, THUMB_LARGE,
    THUMB_SMALL,
};
use tonearm_proto::{ClientMsg, Command, ServerMsg, setting};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn photo_png(side: u32) -> Vec<u8> {
    let img = image::RgbImage::from_fn(side, side, |x, y| {
        image::Rgb([(x % 200) as u8, (y % 200) as u8, 40])
    });
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, image::ImageFormat::Png)
        .unwrap();
    out.into_inner()
}

/// A fake Deezer (and its image host): "Sample Quartet" has one exact match and a tribute act,
/// "The Example Band" has no match, "Namesake" two exact matches told apart by their albums,
/// "Twin" two exact matches nothing tells apart. Every request path is logged.
async fn fake_deezer() -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let png = Arc::new(photo_png(800));
    let other = Arc::new(photo_png(900));
    let twin = Arc::new(photo_png(700));
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let (log, png, other, twin) = (log.clone(), png.clone(), other.clone(), twin.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                log.lock().unwrap().push(path.clone());
                let cdn = format!("http://cdn.example.com:{port}");
                let (status, ctype, body): (&str, &str, Vec<u8>) = if path
                    .starts_with("/search/artist")
                    && path.contains("Sample")
                {
                    let v = json!({"data": [
                        {"id": 12, "name": "Sample Quartet Tribute", "picture_xl": format!("{cdn}/other.png")},
                        {"id": 11, "name": "SAMPLE QUARTET", "picture_xl": format!("{cdn}/photo.png")}
                    ]});
                    ("200 OK", "application/json", v.to_string().into_bytes())
                } else if path.starts_with("/search/artist") && path.contains("Namesake") {
                    let v = json!({"data": [
                        {"id": 21, "name": "Namesake", "picture_xl": format!("{cdn}/wrong.png")},
                        {"id": 22, "name": "Namesake", "picture_xl": format!("{cdn}/photo.png")}
                    ]});
                    ("200 OK", "application/json", v.to_string().into_bytes())
                } else if path.starts_with("/search/artist") && path.contains("Twin") {
                    let v = json!({"data": [
                        {"id": 31, "name": "Twin", "picture_xl": format!("{cdn}/twin1.png"), "nb_album": 4, "nb_fan": 900},
                        {"id": 32, "name": "Twin", "picture_xl": format!("{cdn}/twin2.png"), "nb_album": 1, "nb_fan": 12}
                    ]});
                    ("200 OK", "application/json", v.to_string().into_bytes())
                } else if path.starts_with("/artist/31/albums")
                    || path.starts_with("/artist/32/albums")
                {
                    let v = json!({"data": [{"title": "Not In Your Library"}]});
                    ("200 OK", "application/json", v.to_string().into_bytes())
                } else if path.starts_with("/artist/21/albums") {
                    let v = json!({"data": [{"title": "Something Else"}]});
                    ("200 OK", "application/json", v.to_string().into_bytes())
                } else if path.starts_with("/artist/22/albums") {
                    let v = json!({"data": [{"title": "Right One (Deluxe)"}]});
                    ("200 OK", "application/json", v.to_string().into_bytes())
                } else if path.starts_with("/search/artist") {
                    (
                        "200 OK",
                        "application/json",
                        json!({"data": [], "total": 0}).to_string().into_bytes(),
                    )
                } else if path == "/twin2.png" {
                    ("200 OK", "image/png", other.to_vec())
                } else if path == "/twin1.png" {
                    ("200 OK", "image/png", twin.to_vec())
                } else if path == "/photo.png" {
                    ("200 OK", "image/png", png.to_vec())
                } else {
                    ("404 Not Found", "text/plain", b"no".to_vec())
                };
                let head = format!(
                    "HTTP/1.0 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    (addr, seen)
}

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
    library: library::Handle,
    settings: Arc<Settings>,
    web: Harness,
}

static RIGS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

impl Rig {
    async fn start(
        mpd: FakeMpd,
        fake: SocketAddr,
        photos: bool,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let n = RIGS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-artists-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state"))?;
        let socket = dir.join("mpd.sock");
        let server = mpd.serve_unix(&socket)?;
        let client = Client::new(Endpoint::Unix(socket), None);
        let player = engine::spawn(EngineConfig {
            client: client.clone(),
            state_dir: None,
        });
        let settings = Settings::in_memory(Values::new());
        settings.set(setting::ARTIST_PHOTOS, "on")?;
        let port = fake.port();
        let mut cfg = PhotosConfig::new(
            Fetcher::new(Some(fake)),
            tonearm::covers::sources::SourceUrls {
                deezer: format!("http://api.deezer.example.com:{port}"),
                ..Default::default()
            },
            settings.clone(),
        );
        cfg.pace = Duration::ZERO;
        cfg.start_delay = Duration::ZERO;
        let library = library::spawn(LibraryConfig {
            client,
            state_dir: Some(dir.join("state")),
            music_root: None,
            photos: photos.then_some(cfg),
        });
        let (p, l, s) = (player.clone(), library.clone(), settings.clone());
        let web = harness_tuned(None, fixture_assets(), move |c| {
            c.player = Some(p);
            c.library = Some(l);
            c.settings = s;
        })
        .await?;
        Ok(Self {
            mpd,
            _server: server,
            dir,
            library,
            settings,
            web,
        })
    }

    async fn index(&self) -> Result<LibraryIndex, Box<dyn std::error::Error>> {
        let hash = self.library.status().hash;
        let r = http_request(
            self.web.addr,
            "GET",
            &format!("/api/library/index/{hash}"),
            &[("Accept-Encoding", "gzip")],
            None,
        )
        .await?;
        if r.status != 200 {
            return Err(format!("index {hash}: {}", r.status).into());
        }
        let mut json = String::new();
        flate2::read::GzDecoder::new(&r.body[..]).read_to_string(&mut json)?;
        Ok(serde_json::from_str(&json)?)
    }

    /// The index once `ok` holds for it.
    async fn index_where(
        &self,
        what: &str,
        ok: impl Fn(&LibraryIndex) -> bool,
    ) -> Result<LibraryIndex, Box<dyn std::error::Error>> {
        let t0 = Instant::now();
        loop {
            if !self.library.status().hash.is_empty()
                && let Ok(i) = self.index().await
                && ok(&i)
            {
                return Ok(i);
            }
            if t0.elapsed() > Duration::from_secs(20) {
                return Err(format!("{what}: never happened").into());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn artist<'a>(i: &'a LibraryIndex, name: &str) -> &'a IndexArtist {
    i.artists.iter().find(|a| a.name == name).unwrap()
}

fn album_id(i: &LibraryIndex, title: &str) -> u32 {
    i.albums.iter().find(|a| a.title == title).unwrap().id
}

fn searches(seen: &Mutex<Vec<String>>) -> Vec<String> {
    seen.lock()
        .unwrap()
        .iter()
        .filter(|p| p.starts_with("/search/artist"))
        .cloned()
        .collect()
}

async fn send(
    ws: &mut Ws,
    id: u32,
    cmd: Command,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    ws.send(Message::text(serde_json::to_string(&ClientMsg::Command {
        id,
        cmd,
    })?))
    .await?;
    for _ in 0..500 {
        let v: Value = next_json(ws).await?;
        if let Ok(ServerMsg::Ack(a)) = serde_json::from_value(v)
            && a.id == id
        {
            return Ok(a.error);
        }
    }
    Err("no ack".into())
}

#[tokio::test]
async fn photos_are_found_served_remembered_and_switched_off() -> TestResult {
    let (fake, seen) = fake_deezer().await;
    let rig = Rig::start(FakeMpd::new(demo_library()), fake, true).await?;
    let photo_of = |i: &LibraryIndex| !artist(i, "Sample Quartet").photo.is_empty();
    let i = rig
        .index_where("a photo and the covers", |i| {
            photo_of(i) && i.albums.iter().all(|a| a.cover != CoverFlag::Unchecked)
        })
        .await?;
    // Wait for the whole pass: the miss is decided too.
    let state = rig.dir.join("state/thumbs/artist-photos.json");
    let t0 = Instant::now();
    while !state.exists() {
        assert!(t0.elapsed() < Duration::from_secs(10), "no list saved");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // A confident match: exact name (case-insensitive), not the tribute act.
    let quartet = artist(&i, "Sample Quartet");
    assert_eq!(quartet.fallback, None);
    // No match: the artist's newest album with a picture stands in.
    let band = artist(&i, "The Example Band");
    assert_eq!(band.photo, "");
    assert_eq!(band.fallback, Some(album_id(&i, "First Light")));
    // A compilation artist is never looked up, and still gets a cover.
    let various = artist(&i, "Various Artists");
    assert_eq!(various.photo, "");
    assert_eq!(various.fallback, Some(album_id(&i, "Station Mix")));
    let asked = searches(&seen);
    assert_eq!(asked.len(), 2, "{asked:?}");
    assert!(asked.iter().all(|p| !p.contains("Various")), "{asked:?}");

    // The thumbnails: square JPEGs, immutable, same origin.
    for size in [THUMB_SMALL, THUMB_LARGE] {
        let r = http_get(
            rig.web.addr,
            &format!("/api/artist/{}/{size}/{}", quartet.id, quartet.photo),
        )
        .await?;
        assert_eq!(r.status, 200);
        assert_eq!(r.header("content-type").as_deref(), Some("image/jpeg"));
        assert!(
            r.header("cache-control")
                .unwrap_or_default()
                .contains("immutable")
        );
        assert_eq!(
            r.header("x-content-type-options").as_deref(),
            Some("nosniff")
        );
        let img = image::load_from_memory(&r.body)?;
        assert_eq!((img.width(), img.height()), (size, size));
    }
    for path in [
        format!("/api/artist/{}/17/{}", quartet.id, quartet.photo),
        format!("/api/artist/{}/{THUMB_SMALL}/0123456789abcdef", quartet.id),
        format!("/api/artist/{}/{THUMB_SMALL}/{}", band.id, quartet.photo),
        format!("/api/artist/1/{THUMB_SMALL}/{}", quartet.photo),
        format!("/api/artist/{}/{THUMB_SMALL}/..%2F..%2Fetc", quartet.id),
    ] {
        assert_eq!(http_get(rig.web.addr, &path).await?.status, 404, "{path}");
    }

    // Misses are remembered: a rebuild with a new artist asks only about the new one.
    let mut songs = demo_library();
    songs.push(
        FakeSong::new(
            "New/Arrival/01 Hello.flac",
            "Hello",
            "Brand New",
            "Arrival",
            100,
        )
        .track(1),
    );
    rig.mpd.set_library(songs);
    rig.index_where("rebuilt", |i| i.artists.len() == 4).await?;
    let t0 = Instant::now();
    while searches(&seen).len() < 3 {
        assert!(
            t0.elapsed() < Duration::from_secs(10),
            "the new artist was not asked"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    tokio::time::sleep(Duration::from_millis(300)).await;
    let asked = searches(&seen);
    assert_eq!(asked.len(), 3, "{asked:?}");
    assert!(asked[2].contains("Brand"), "{asked:?}");

    // Off: the photos leave the index and the endpoint, and nothing is asked any more.
    rig.settings.set(setting::ARTIST_PHOTOS, "off")?;
    let i = rig.index_where("photos off", |i| !photo_of(i)).await?;
    assert_eq!(
        artist(&i, "Sample Quartet").fallback,
        None,
        "no album picture either"
    );
    let r = http_get(
        rig.web.addr,
        &format!("/api/artist/{}/{THUMB_SMALL}/{}", quartet.id, quartet.photo),
    )
    .await?;
    assert_eq!(r.status, 404);
    let before = seen.lock().unwrap().len();
    let mut songs = demo_library();
    songs.push(FakeSong::new("Other/Disc/01 Hi.flac", "Hi", "Another One", "Disc", 100).track(1));
    rig.mpd.set_library(songs);
    rig.index_where("rebuilt again", |i| {
        i.artists.iter().any(|a| a.name == "Another One")
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(
        seen.lock().unwrap().len(),
        before,
        "no outbound call while off"
    );

    // On again: the cached photo is back at once, only the artist never looked at is asked.
    rig.settings.set(setting::ARTIST_PHOTOS, "on")?;
    rig.index_where("photos on", |i| photo_of(i)).await?;
    let t0 = Instant::now();
    while searches(&seen).len() < 4 {
        assert!(t0.elapsed() < Duration::from_secs(10), "not asked again");
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let asked = searches(&seen);
    assert!(asked[3].contains("Another"), "{asked:?}");
    Ok(())
}

#[tokio::test]
async fn without_the_photo_pass_artists_keep_their_album_covers() -> TestResult {
    let (fake, seen) = fake_deezer().await;
    let rig = Rig::start(FakeMpd::new(demo_library()), fake, false).await?;
    let i = rig
        .index_where("covers", |i| i.albums.iter().any(|a| !a.cover_v.is_empty()))
        .await?;
    assert!(i.artists.iter().all(|a| a.photo.is_empty()));
    assert_eq!(
        artist(&i, "The Example Band").fallback,
        Some(album_id(&i, "First Light"))
    );
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(seen.lock().unwrap().is_empty());
    Ok(())
}

#[tokio::test]
async fn a_namesake_is_chosen_by_its_albums() -> TestResult {
    let (fake, seen) = fake_deezer().await;
    let mut songs = demo_library();
    songs.push(
        FakeSong::new(
            "Namesake/Right One/01 A.flac",
            "A",
            "Namesake",
            "Right One",
            100,
        )
        .track(1),
    );
    let rig = Rig::start(FakeMpd::new(songs), fake, true).await?;
    let i = rig
        .index_where("the namesake's photo", |i| {
            i.artists
                .iter()
                .any(|a| a.name == "Namesake" && !a.photo.is_empty())
        })
        .await?;
    assert!(!artist(&i, "Namesake").photo.is_empty());
    let paths = seen.lock().unwrap().clone();
    assert!(
        paths.iter().any(|p| p.starts_with("/artist/21/albums")),
        "{paths:?}"
    );
    assert!(
        paths.iter().any(|p| p.starts_with("/artist/22/albums")),
        "{paths:?}"
    );
    assert!(!paths.iter().any(|p| p == "/wrong.png"), "{paths:?}");
    Ok(())
}

#[tokio::test]
async fn namesakes_nothing_tells_apart_are_offered_and_the_users_pick_is_kept() -> TestResult {
    let (fake, _seen) = fake_deezer().await;
    let mut songs = demo_library();
    songs.push(FakeSong::new("Twin/Ours/01 A.flac", "A", "Twin", "Ours", 100).track(1));
    let rig = Rig::start(FakeMpd::new(songs), fake, true).await?;
    let pictures = || async {
        let r = http_request(rig.web.addr, "GET", "/api/artists/pictures", &[], None).await?;
        assert_eq!(r.status, 200);
        Ok::<_, Box<dyn std::error::Error>>(serde_json::from_slice::<ArtistPictures>(&r.body)?)
    };
    let t0 = Instant::now();
    let twin = loop {
        let p = pictures().await?;
        if let Some(t) = p
            .artists
            .iter()
            .find(|a| a.name == "Twin" && a.state == PictureState::Choose)
        {
            break t.clone();
        }
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "no choice offered: {p:?}"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    };
    // Both namesakes, best known first, each with its thumbnail served; the index keeps the album.
    assert_eq!(twin.choices.len(), 2);
    assert_eq!(twin.choices[0].label, "4 albums · 900 fans");
    for c in &twin.choices {
        let r = http_request(
            rig.web.addr,
            "GET",
            &format!("/api/artist/{}/{THUMB_SMALL}/{}", twin.id, c.v),
            &[],
            None,
        )
        .await?;
        assert_eq!(r.status, 200, "{}", c.v);
    }
    let i = rig.index().await?;
    assert!(artist(&i, "Twin").photo.is_empty());

    let t0 = Instant::now();
    while pictures().await?.pending > 0 {
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "the pass never ended"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let jpegs = || {
        std::fs::read_dir(rig.dir.join("state/thumbs"))
            .map(|d| {
                d.flatten()
                    .filter(|e| e.path().extension().is_some_and(|x| x == "jpg"))
                    .count()
            })
            .unwrap_or(0)
    };
    let before = jpegs();

    // The user picks the second: it becomes the photo and the row leaves Needs you.
    let mut ws = connect(&rig.web).await?;
    let v = twin.choices[1].v.clone();
    let err = send(
        &mut ws,
        1,
        Command::LibraryArtistImage {
            id: twin.id,
            image: ArtistImage::Pick { v: v.clone() },
        },
    )
    .await?;
    assert_eq!(err, None);
    let i = rig
        .index_where("the picked photo", |i| artist(i, "Twin").photo == v)
        .await?;
    assert_eq!(artist(&i, "Twin").photo, v);
    assert!(!pictures().await?.artists.iter().any(|a| a.name == "Twin"));
    // The namesake not chosen leaves the disk (both sizes); the chosen one stays.
    assert_eq!(jpegs(), before - 2);
    // A version that was never offered is refused.
    let err = send(
        &mut ws,
        2,
        Command::LibraryArtistImage {
            id: twin.id,
            image: ArtistImage::Pick { v: "nope".into() },
        },
    )
    .await?;
    assert!(err.is_some());
    Ok(())
}

#[tokio::test]
async fn the_user_can_pick_the_album_cover_or_ask_for_a_photo_again() -> TestResult {
    let (fake, seen) = fake_deezer().await;
    let rig = Rig::start(FakeMpd::new(demo_library()), fake, true).await?;
    let i = rig
        .index_where("a photo", |i| !artist(i, "Sample Quartet").photo.is_empty())
        .await?;
    let id = artist(&i, "Sample Quartet").id;
    let mut ws = connect(&rig.web).await?;
    let t0 = Instant::now();
    while searches(&seen).len() < 2 {
        assert!(t0.elapsed() < Duration::from_secs(10));
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    // The album cover instead: the photo is gone from the index, and stays gone.
    let err = send(
        &mut ws,
        1,
        Command::LibraryArtistImage {
            id,
            image: ArtistImage::Album,
        },
    )
    .await?;
    assert_eq!(err, None);
    rig.index_where("album chosen", |i| {
        artist(i, "Sample Quartet").photo.is_empty()
    })
    .await?;
    // An artist that does not exist is refused.
    let err = send(
        &mut ws,
        2,
        Command::LibraryArtistImage {
            id: 1,
            image: ArtistImage::Album,
        },
    )
    .await?;
    assert!(err.is_some());

    // Ask again: it looks (again) and the photo comes back at once.
    let before = searches(&seen).len();
    let err = send(
        &mut ws,
        3,
        Command::LibraryArtistImage {
            id,
            image: ArtistImage::Photo,
        },
    )
    .await?;
    assert_eq!(err, None);
    rig.index_where("photo again", |i| {
        !artist(i, "Sample Quartet").photo.is_empty()
    })
    .await?;
    assert_eq!(searches(&seen).len(), before + 1);

    // With photos switched off, asking is refused.
    rig.settings.set(setting::ARTIST_PHOTOS, "off")?;
    let err = send(
        &mut ws,
        4,
        Command::LibraryArtistImage {
            id,
            image: ArtistImage::Photo,
        },
    )
    .await?;
    assert!(err.is_some_and(|e| e.contains("switched off")));
    Ok(())
}
