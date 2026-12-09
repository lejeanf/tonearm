//! Ratings and the album trash, over a real folder and the fake MPD.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::library::{self, LibraryConfig};
use tonearm::lidarr::{Lidarr, LidarrConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::ratings::Ratings;
use tonearm::settings::{Settings, Values};
use tonearm::trash::{Config, TRASH_DIR, Trash};
use tonearm_proto::Rating;
use tonearm_proto::library::LibItem;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
    library: library::Handle,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// An album in its own folder (with a cover), and two albums sharing one folder.
const SONGS: [(&str, &str, &str, &str); 4] = [
    ("A/Own/01.flac", "A", "Own", "First"),
    ("A/Own/02.flac", "A", "Own", "Second"),
    ("B/mixed/one.flac", "B", "One", "Alpha"),
    ("B/mixed/two.flac", "B", "Two", "Beta"),
];

fn songs(list: &[(&str, &str, &str, &str)]) -> Vec<FakeSong> {
    list.iter()
        .map(|(uri, artist, album, title)| FakeSong::new(uri, title, artist, album, 60))
        .collect()
}

async fn until(what: &str, ok: impl Fn() -> bool) -> TestResult {
    let started = Instant::now();
    while !ok() {
        if started.elapsed() > Duration::from_secs(10) {
            return Err(format!("timed out: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

impl Rig {
    async fn start(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("tonearm-ratings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state"))?;
        for path in SONGS.map(|s| s.0).into_iter().chain(["A/Own/cover.jpg"]) {
            let f = dir.join("music").join(path);
            std::fs::create_dir_all(f.parent().ok_or("no parent")?)?;
            std::fs::write(f, b"12345")?;
        }
        let mpd = FakeMpd::new(songs(&SONGS));
        let socket = dir.join("mpd.sock");
        let server = mpd.serve_unix(&socket)?;
        let library = library::spawn(LibraryConfig {
            client: Client::new(Endpoint::Unix(socket), None),
            state_dir: None,
            music_root: None,
            photos: None,
        });
        until("the library", || library.raw_index().built_ms > 0).await?;
        Ok(Self {
            mpd,
            _server: server,
            dir,
            library,
        })
    }

    fn root(&self) -> PathBuf {
        self.dir.join("music")
    }

    fn ratings(&self) -> Arc<Ratings> {
        Ratings::start(Some(self.library.clone()), Some(self.dir.join("state")))
    }

    fn trash(&self, ratings: &Arc<Ratings>) -> Arc<Trash> {
        self.trash_with(ratings, Values::new(), None)
    }

    fn trash_with(&self, ratings: &Arc<Ratings>, values: Values, key: Option<&str>) -> Arc<Trash> {
        let lidarr = Lidarr::start(LidarrConfig {
            settings: Settings::in_memory(values),
            secrets: None,
            state_dir: None,
            library: Some(self.library.clone()),
            music_root: self.root(),
            poll: None,
            connect_to: None,
            listenbrainz_url: None,
            musicbrainz: tonearm::net::Fetcher::new(None),
            musicbrainz_url: String::new(),
            musicbrainz_mirror: false,
            activity: None,
            duplicates: None,
            arrival_wait: None,
            import: None,
        });
        if let Some(key) = key {
            lidarr.set_key(key).expect("key");
        }
        Trash::new(Config {
            library: Some(self.library.clone()),
            music_root: self.root(),
            state_dir: Some(self.dir.join("state")),
            mpd: None,
            lidarr,
            ratings: ratings.clone(),
            activity: None,
        })
    }

    fn album(&self, title: &str) -> u32 {
        self.library
            .raw_index()
            .albums
            .iter()
            .find(|a| a.title == title)
            .map_or(0, |a| a.id)
    }

    /// What MPD lists after a rescan of what is left.
    async fn rescanned(&self, list: &[(&str, &str, &str, &str)]) -> TestResult {
        self.mpd.set_library(songs(list));
        until("the rescan", || {
            let index = self.library.raw_index();
            list.iter().all(|s| index.track(s.0).is_some())
                && index.albums.iter().map(|a| a.tracks.len()).sum::<usize>() == list.len()
        })
        .await
    }
}

#[tokio::test]
async fn ratings_survive_a_restart_and_follow_a_renamed_file() -> TestResult {
    let rig = Rig::start("keep").await?;
    let ratings = rig.ratings();
    let first = LibItem::Track {
        uri: "A/Own/01.flac".into(),
    };
    ratings.rate(&first, Some(Rating::Like))?;
    ratings.rate(
        &LibItem::Album {
            id: rig.album("One"),
        },
        Some(Rating::Dislike),
    )?;
    assert_eq!(ratings.list().tracks.len(), 1);

    let mut moved = SONGS;
    moved[0].0 = "A/Own/01 - First.flac";
    rig.rescanned(&moved).await?;
    let again = rig.ratings();
    again.refresh();
    let view = again.subscribe().borrow().clone();
    let disliked = format!("-\t{}", rig.album("One"));
    assert_eq!(
        view.lines().collect::<Vec<_>>(),
        ["+A/Own/01 - First.flac", disliked.as_str()]
    );

    again.rate(
        &LibItem::Track {
            uri: "A/Own/01 - First.flac".into(),
        },
        None,
    )?;
    assert!(rig.ratings().list().tracks.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_album_goes_to_the_trash_with_its_folder_and_comes_back() -> TestResult {
    let rig = Rig::start("trash").await?;
    let ratings = rig.ratings();
    let trash = rig.trash(&ratings);
    let own = rig.album("Own");

    let preview = trash.preview(own).await;
    assert_eq!(
        (preview.files, preview.bytes, preview.blocked.as_str()),
        (3, 15, "")
    );
    assert!(!preview.lidarr);

    let done = trash.remove(own, false).await?;
    let root = rig.root();
    assert!(!root.join("A").exists(), "the empty artist folder goes too");
    let kept = root.join(TRASH_DIR).join(done.id.to_string());
    assert!(kept.join("A/Own/cover.jpg").exists());
    assert_eq!(
        std::fs::read_to_string(root.join(TRASH_DIR).join(".mpdignore"))?,
        "*\n"
    );
    assert_eq!(trash.list().items.len(), 1);

    rig.rescanned(&SONGS[2..]).await?;
    ratings.refresh();
    assert!(ratings.taste().album_disliked("A", "Own"));

    trash.restore(done.id).await?;
    assert!(root.join("A/Own/02.flac").exists() && !kept.exists());
    assert!(trash.list().items.is_empty());
    assert!(
        !ratings.taste().album_disliked("A", "Own"),
        "rating put back"
    );
    Ok(())
}

#[tokio::test]
async fn only_its_own_files_leave_a_shared_folder_and_emptying_deletes_them() -> TestResult {
    let rig = Rig::start("shared").await?;
    let ratings = rig.ratings();
    let trash = rig.trash(&ratings);

    let done = trash.remove(rig.album("One"), false).await?;
    let root = rig.root();
    assert!(!root.join("B/mixed/one.flac").exists());
    assert!(root.join("B/mixed/two.flac").exists());

    std::fs::write(root.join("B/mixed/one.flac"), b"new")?;
    assert!(trash.restore(done.id).await.is_err());
    assert_eq!(std::fs::read(root.join("B/mixed/one.flac"))?, b"new");

    trash.empty().await?;
    assert!(trash.list().items.is_empty());
    assert!(!root.join(TRASH_DIR).join(done.id.to_string()).exists());
    assert!(root.join("B/mixed/two.flac").exists());
    Ok(())
}

#[derive(Default)]
struct Lid {
    monitored: bool,
    down: bool,
    puts: Vec<String>,
}

async fn mock_lidarr(state: Arc<std::sync::Mutex<Lid>>) -> std::net::SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let state = state.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let (head, body) = loop {
                    if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        let head = String::from_utf8_lossy(&raw[..i]).into_owned();
                        let len: usize = head
                            .lines()
                            .find_map(|l| {
                                l.to_ascii_lowercase()
                                    .strip_prefix("content-length:")
                                    .map(|v| v.trim().parse().unwrap_or(0))
                            })
                            .unwrap_or(0);
                        if raw.len() >= i + 4 + len {
                            break (
                                head,
                                String::from_utf8_lossy(&raw[i + 4..i + 4 + len]).into_owned(),
                            );
                        }
                    }
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                };
                let mut first = head.lines().next().unwrap_or_default().split_whitespace();
                let (method, target) = (
                    first.next().unwrap_or_default(),
                    first.next().unwrap_or_default(),
                );
                let (status, out) = {
                    let mut l = state.lock().unwrap();
                    if l.down {
                        (500, "{}".to_owned())
                    } else if target.starts_with("/api/v1/artist") {
                        (200, r#"[{"id":7,"artistName":"A"}]"#.to_owned())
                    } else if target.starts_with("/api/v1/album/monitor") && method == "PUT" {
                        l.monitored = body.contains("\"monitored\":true");
                        l.puts.push(body);
                        (200, "[]".to_owned())
                    } else if target.starts_with("/api/v1/album") {
                        (
                            200,
                            format!(r#"[{{"id":21,"title":"Own","monitored":{}}}]"#, l.monitored),
                        )
                    } else {
                        (404, "{}".to_owned())
                    }
                };
                let reply = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                );
                let _ = s.write_all(reply.as_bytes()).await;
            });
        }
    });
    addr
}

fn lidarr_values(addr: std::net::SocketAddr) -> Values {
    Values::from([("lidarr.url".to_owned(), format!("http://{addr}"))])
}

#[tokio::test]
async fn lidarr_is_told_to_stop_and_again_to_monitor_on_restore() -> TestResult {
    let rig = Rig::start("lidarr").await?;
    let state = Arc::new(std::sync::Mutex::new(Lid {
        monitored: true,
        ..Lid::default()
    }));
    let addr = mock_lidarr(state.clone()).await;
    let ratings = rig.ratings();
    let trash = rig.trash_with(
        &ratings,
        lidarr_values(addr),
        Some("0123456789abcdef0123456789abcdef"),
    );
    let own = rig.album("Own");

    assert!(trash.preview(own).await.lidarr);
    let done = trash.remove(own, true).await?;
    assert!(!state.lock().unwrap().monitored);
    assert!(!rig.root().join("A/Own/01.flac").exists());

    trash.restore(done.id).await?;
    assert!(state.lock().unwrap().monitored, "monitored again");
    assert_eq!(state.lock().unwrap().puts.len(), 2);
    Ok(())
}

#[tokio::test]
async fn nothing_moves_when_lidarr_cannot_be_told() -> TestResult {
    let rig = Rig::start("lidarr-down").await?;
    let state = Arc::new(std::sync::Mutex::new(Lid {
        monitored: true,
        down: true,
        ..Lid::default()
    }));
    let addr = mock_lidarr(state).await;
    let ratings = rig.ratings();
    let trash = rig.trash_with(
        &ratings,
        lidarr_values(addr),
        Some("0123456789abcdef0123456789abcdef"),
    );

    let err = trash.remove(rig.album("Own"), true).await.err();
    assert!(err.is_some_and(|e| e.contains("Lidarr")));
    assert!(rig.root().join("A/Own/01.flac").exists());
    assert!(trash.list().items.is_empty());
    assert!(ratings.list().albums.is_empty(), "the rating is as before");
    Ok(())
}

#[tokio::test]
async fn a_damaged_trash_file_is_kept_and_the_trash_starts_empty() -> TestResult {
    let rig = Rig::start("damaged").await?;
    let file = rig.dir.join("state/trash.json");
    std::fs::write(&file, b"{ not json")?;
    let ratings = rig.ratings();
    let trash = rig.trash(&ratings);
    assert!(trash.list().items.is_empty());
    assert_eq!(
        std::fs::read(rig.dir.join("state/trash.json.damaged"))?,
        b"{ not json"
    );

    trash.remove(rig.album("Own"), false).await?;
    assert!(rig.dir.join("state/trash.json.damaged").exists());
    assert!(file.exists());
    Ok(())
}
