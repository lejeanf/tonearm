#![cfg(unix)]

mod support;

use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::library::{self, LibraryConfig};
use tonearm::lidarr::{Lidarr, LidarrConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::ratings::Ratings;
use tonearm::settings::{Settings, Values};
use tonearm::trash::{Bin, Config, Song, TRASH_DIR, Trash};
use tonearm_proto::Rating;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::TrashKind;
use tonearm_proto::tidy::WorkStatus;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    library: library::Handle,
    dir: TempDir,
}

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

impl Rig {
    async fn start(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = TempDir::new(&format!("ratings-{tag}"))?;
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
        eventually("the library", Duration::from_secs(10), || {
            library.raw_index().built_ms > 0
        })
        .await?;
        Ok(Self {
            mpd,
            _server: server,
            library,
            dir,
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

    fn trash_and_bin(&self, ratings: &Arc<Ratings>) -> (Arc<Trash>, Arc<Bin>) {
        let bin = Bin::open(self.root(), Some(&self.dir.join("state")));
        (self.build(ratings, Values::new(), None, bin.clone()), bin)
    }

    fn trash_with(&self, ratings: &Arc<Ratings>, values: Values, key: Option<&str>) -> Arc<Trash> {
        let bin = Bin::open(self.root(), Some(&self.dir.join("state")));
        self.build(ratings, values, key, bin)
    }

    fn build(
        &self,
        ratings: &Arc<Ratings>,
        values: Values,
        key: Option<&str>,
        bin: Arc<Bin>,
    ) -> Arc<Trash> {
        let lidarr = Lidarr::start(LidarrConfig {
            settings: Settings::in_memory(values),
            secrets: None,
            state_dir: None,
            library: Some(self.library.clone()),
            music_root: self.root(),
            poll: None,
            disk: None,
            connect_to: None,
            listenbrainz_url: None,
            musicbrainz: tonearm::net::Fetcher::new(None),
            musicbrainz_url: String::new(),
            musicbrainz_mirror: false,
            activity: None,
            duplicates: None,
            arrival_wait: None,
            turn_limits: None,
            import: None,
        });
        if let Some(key) = key {
            lidarr.set_key(key).expect("key");
        }
        Trash::new(Config {
            library: Some(self.library.clone()),
            bin,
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

    async fn rescanned(&self, list: &[(&str, &str, &str, &str)]) -> TestResult {
        self.mpd.set_library(songs(list));
        eventually("the rescan", Duration::from_secs(10), || {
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
async fn an_album_comes_back_and_says_its_rating_was_not_saved() -> TestResult {
    let rig = Rig::start("unsaved").await?;
    let ratings = rig.ratings();
    let trash = rig.trash(&ratings);
    let done = trash.remove(rig.album("Own"), false).await?;
    assert_eq!(done.warnings, [""; 0]);

    let file = rig.dir.join("state/ratings.json");
    std::fs::remove_file(&file)?;
    std::fs::create_dir_all(file.join("in the way"))?;
    let back = trash.restore(done.id).await?;
    assert!(rig.root().join("A/Own/02.flac").exists());
    assert!(
        back.warnings.iter().any(|w| w.contains("rating")),
        "the lost rating was not said: {:?}",
        back.warnings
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

    trash.start_empty().await?;
    assert_eq!(finished(&trash).await?.summary, "1 of 1 deleted");
    assert!(trash.list().items.is_empty());
    assert!(!root.join(TRASH_DIR).join(done.id.to_string()).exists());
    assert!(root.join("B/mixed/two.flac").exists());
    Ok(())
}

async fn set_aside(bin: &Arc<Bin>, path: &str) -> TestResult {
    let (bin, path) = (bin.clone(), path.to_owned());
    tonearm::trash::off(move || {
        let song = Song {
            title: path.clone(),
            artist: "B".into(),
            album: "Two".into(),
            bytes: 5,
            since_ms: 1,
            from: "duplicates",
        };
        bin.move_song(&path, &path, song, None)?;
        bin.flush();
        Ok(())
    })
    .await
    .map_err(|e| e.to_string())?;
    Ok(())
}

async fn finished(trash: &Trash) -> Result<WorkStatus, Box<dyn std::error::Error>> {
    for _ in 0..500 {
        let job = trash.overview().await.job;
        if !job.running {
            return Ok(job);
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    Err("the job never ended".into())
}

#[tokio::test]
async fn albums_and_songs_share_the_list_go_back_together_and_empty_together() -> TestResult {
    let rig = Rig::start("mixed").await?;
    let ratings = rig.ratings();
    let (trash, bin) = rig.trash_and_bin(&ratings);
    let root = rig.root();
    let album = trash.remove(rig.album("One"), false).await?.id;
    set_aside(&bin, "B/mixed/two.flac").await?;
    let list = trash.overview().await;
    assert!(list.writable, "{list:?}");
    let kinds: Vec<(TrashKind, &str)> = list
        .items
        .iter()
        .map(|i| (i.kind, i.path.as_str()))
        .collect();
    assert_eq!(
        kinds,
        [
            (TrashKind::Song, "B/mixed/two.flac"),
            (TrashKind::Album, "")
        ],
        "newest first"
    );
    let song = list.items[0].id;

    let started = trash.restore_many(vec![song, album, 999]).await?;
    assert_eq!((started.total, started.what.as_str()), (3, "Restoring"));
    let job = finished(&trash).await?;
    assert_eq!(job.summary, "2 of 3 restored, 1 failed");
    assert_eq!(job.failed, ["999: not in the trash any more"]);
    assert!(trash.list().job.retry > 0, "what failed can be tried again");
    assert!(root.join("B/mixed/one.flac").exists() && root.join("B/mixed/two.flac").exists());
    assert!(trash.list().items.is_empty());
    assert!(trash.restore_many(Vec::new()).await.is_err());

    trash.remove(rig.album("Own"), false).await?;
    set_aside(&bin, "B/mixed/two.flac").await?;
    let ghost = root.join(TRASH_DIR).join("77/X/y.flac");
    std::fs::create_dir_all(ghost.parent().ok_or("no parent")?)?;
    std::fs::write(&ghost, b"1")?;
    std::fs::write(root.join(TRASH_DIR).join("notes.txt"), b"1")?;
    let ghosts = trash.overview().await.ghosts;
    assert_eq!(ghosts.len(), 2, "{ghosts:?}");

    let started = trash.start_empty().await?;
    assert_eq!(started.total, 3, "two entries and the numbered folder");
    assert_eq!(finished(&trash).await?.summary, "3 of 3 deleted");
    let left: Vec<String> = std::fs::read_dir(root.join(TRASH_DIR))?
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(str::to_owned))
        .collect();
    let mut left = left;
    left.sort();
    assert_eq!(
        left,
        [".ignore", ".mpdignore", "notes.txt"],
        "a file not numbered goes only by its own Delete"
    );
    assert!(trash.list().items.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_single_change_is_refused_while_a_job_runs() -> TestResult {
    let rig = Rig::start("busy").await?;
    let ratings = rig.ratings();
    let (trash, bin) = rig.trash_and_bin(&ratings);
    let id = trash.remove(rig.album("One"), false).await?.id;
    let running = bin.begin("Setting aside", 1)?;
    let why = trash
        .restore(id)
        .await
        .err()
        .ok_or("restored during a job")?;
    assert!(why.contains("wait for it, or stop it"), "{why}");
    assert!(trash.remove(rig.album("Own"), false).await.is_err());
    assert!(trash.start_empty().await.is_err());
    drop(running);
    trash.restore(id).await?;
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

fn numbered_folders(root: &std::path::Path) -> Vec<PathBuf> {
    ["7", "8"]
        .map(|n| root.join(TRASH_DIR).join(n))
        .into_iter()
        .collect()
}

#[test]
fn emptying_stops_at_the_first_listed_item_that_does_not_answer() -> TestResult {
    with_one_blocking_thread(async {
        let rig = Rig::start("stalled-items").await?;
        let ratings = rig.ratings();
        let (trash, bin) = rig.trash_and_bin(&ratings);
        for path in ["A/Own/01.flac", "A/Own/02.flac"] {
            let moving = bin.clone();
            bin.off(move || {
                let song = Song {
                    title: path.to_owned(),
                    artist: "A".to_owned(),
                    album: "Own".to_owned(),
                    bytes: 5,
                    since_ms: 1,
                    from: "duplicates",
                };
                moving.move_song(path, path, song, None)
            })
            .await
            .map_err(String::from)?;
        }
        let busy = bin.writing.lock().await;
        trash.start_empty().await?;
        let release = hold_the_blocking_thread().await;
        drop(busy);
        give_up_waiting_until(|| !bin.job().running).await;
        let job = bin.job();
        drop(release);
        assert_eq!((job.total, job.done, job.errors), (2, 1, 1), "{job:?}");
        Ok(())
    })
}

#[test]
fn emptying_stops_at_the_first_unlisted_folder_that_does_not_answer() -> TestResult {
    with_one_blocking_thread(async {
        let rig = Rig::start("stalled-folders").await?;
        let ratings = rig.ratings();
        let (trash, bin) = rig.trash_and_bin(&ratings);
        let folders = numbered_folders(&rig.root());
        for folder in &folders {
            std::fs::create_dir_all(folder)?;
        }
        let busy = bin.writing.lock().await;
        trash.start_empty().await?;
        let release = hold_the_blocking_thread().await;
        drop(busy);
        give_up_waiting_until(|| !bin.job().running).await;
        let job = bin.job();
        drop(release);
        assert_eq!((job.total, job.done, job.errors), (2, 1, 1), "{job:?}");
        blocking_work_done().await;
        assert!(folders[1].exists(), "the second was never started");
        Ok(())
    })
}

#[tokio::test]
async fn a_preview_names_the_album_and_its_artist() -> TestResult {
    let rig = Rig::start("preview-names").await?;
    let trash = rig.trash(&rig.ratings());
    let preview = trash.preview(rig.album("Own")).await;
    assert_eq!(
        (preview.title.as_str(), preview.artist.as_str()),
        ("Own", "A")
    );
    assert_eq!((preview.files, preview.bytes), (3, 15));
    assert_eq!(preview.blocked, "");
    Ok(())
}

#[tokio::test]
async fn an_unlisted_folder_of_the_trash_is_deleted_for_good() -> TestResult {
    let rig = Rig::start("ghost").await?;
    let trash = rig.trash(&rig.ratings());
    let ghost = rig.root().join(TRASH_DIR).join("left over");
    std::fs::create_dir_all(&ghost)?;
    std::fs::write(ghost.join("a.flac"), b"12345")?;
    trash.delete_ghost("left over".to_owned()).await?;
    assert!(!ghost.exists());
    assert!(trash.delete_ghost("left over".to_owned()).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_restored_item_is_gone_from_the_saved_list() -> TestResult {
    let rig = Rig::start("restore-saved").await?;
    let ratings = rig.ratings();
    let (trash, bin) = rig.trash_and_bin(&ratings);
    let done = trash.remove(rig.album("Own"), false).await?;
    let saved = || Bin::open(rig.root(), Some(&rig.dir.join("state"))).list();
    assert_eq!(saved().items.len(), 1);
    trash.restore(done.id).await?;
    assert!(bin.list().items.is_empty());
    assert!(saved().items.is_empty(), "{:?}", saved().items);
    Ok(())
}
