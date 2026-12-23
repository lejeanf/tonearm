#![cfg(unix)]

mod support;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::duplicates::{self, Duplicates};
use tonearm::library::{self, LibraryConfig};
use tonearm::lidarr::{Lidarr, LidarrConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::ratings::Ratings;
use tonearm::settings::{Settings, Values};
use tonearm::trash::{Bin, Config, TRASH_DIR, Trash};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = "0123456789abcdef0123456789abcdef";
const OWN: &str = "22222222-aaaa-4bbb-8ccc-000000000021";
const OTHER: &str = "22222222-aaaa-4bbb-8ccc-000000000022";
const RELEASE: &str = "55555555-aaaa-4bbb-8ccc-000000000021";
const REMASTER: &str = "55555555-aaaa-4bbb-8ccc-000000000031";
const OTHER_RELEASE: &str = "55555555-aaaa-4bbb-8ccc-000000000022";
const LONG: Duration = Duration::from_secs(10);

const FIRST: &str = "Ada/Own/01.flac";
const SECOND: &str = "Ada/Own/02.flac";
const COPY_FIRST: &str = "Downloads/Ada/Own/01.flac";
const COPY_SECOND: &str = "Downloads/Ada/Own/02.flac";

#[derive(Clone)]
struct Known {
    id: i64,
    mbid: &'static str,
    title: &'static str,
    releases: Vec<&'static str>,
    monitored: bool,
    files: Vec<&'static str>,
}

fn own() -> Known {
    Known {
        id: 21,
        mbid: OWN,
        title: "Own",
        releases: vec![RELEASE, REMASTER],
        monitored: true,
        files: vec![FIRST, SECOND],
    }
}

fn namesake() -> Known {
    Known {
        id: 22,
        mbid: OTHER,
        title: "Own",
        releases: vec![OTHER_RELEASE],
        monitored: true,
        files: Vec::new(),
    }
}

#[derive(Default)]
struct Fake {
    albums: Vec<Known>,
    folder: &'static str,
    broken: bool,
    loses_answers: bool,
    slow: Duration,
    told: Vec<(i64, bool)>,
    asked: usize,
    missing: usize,
}

impl Fake {
    fn artist(&self) -> Value {
        json!({"id": 7, "artistName": "Ada", "foreignArtistId": "11111111-aaaa-4bbb-8ccc-000000000001",
               "monitored": true, "path": format!("/music/{}", self.folder)})
    }

    fn album(&self, a: &Known) -> Value {
        json!({"id": a.id, "title": a.title, "foreignAlbumId": a.mbid, "albumType": "Album",
               "monitored": a.monitored, "artistId": 7, "artist": self.artist(),
               "releases": a.releases.iter().map(|r| json!({"foreignReleaseId": r})).collect::<Vec<_>>(),
               "statistics": {"trackFileCount": a.files.len(), "trackCount": 2 + self.missing, "totalTrackCount": 2 + self.missing}})
    }

    fn answer(&mut self, method: &str, target: &str, body: &str) -> (u16, Value) {
        self.asked += 1;
        if self.broken {
            return (500, json!({"message": "database is locked"}));
        }
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let wants = |key: &str| {
            query
                .split('&')
                .filter_map(|kv| kv.split_once('='))
                .find(|(k, _)| *k == key)
                .and_then(|(_, v)| v.parse::<i64>().ok())
        };
        let path = path.strip_prefix("/api/v1").unwrap_or(path);
        let found = match (method, path) {
            ("GET", "/system/status") => json!({"appName": "Lidarr", "version": "3.0.1.4866"}),
            ("GET", "/rootfolder") => json!([{"id": 1, "path": "/music", "accessible": true}]),
            ("GET", "/artist") => json!([self.artist()]),
            ("GET", "/queue") => {
                json!({"page": 1, "pageSize": 200, "totalRecords": 0, "records": []})
            }
            ("GET", "/album") => self
                .albums
                .iter()
                .filter(|a| wants("artistId") == Some(7) || wants("albumIds") == Some(a.id))
                .map(|a| self.album(a))
                .collect(),
            ("GET", "/trackfile") => self
                .albums
                .iter()
                .filter(|a| wants("artistId") == Some(7) || wants("albumId") == Some(a.id))
                .flat_map(|a| a.files.iter().map(move |f| (a.id, f)))
                .map(|(id, f)| json!({"id": 1, "albumId": id, "path": format!("/music/{f}")}))
                .collect(),
            ("PUT", "/album/monitor") => {
                let body: Value = serde_json::from_str(body).unwrap_or_default();
                let on = body["monitored"].as_bool().unwrap_or(false);
                let ids = body["albumIds"].as_array().cloned().unwrap_or_default();
                for id in ids.iter().filter_map(Value::as_i64) {
                    let Some(a) = self.albums.iter_mut().find(|a| a.id == id) else {
                        return (500, json!({"message": "Expected query to return 1 rows"}));
                    };
                    a.monitored = on;
                    self.told.push((id, on));
                }
                if self.loses_answers {
                    return (500, json!({"message": "timeout"}));
                }
                json!([])
            }
            ("GET", p) if p.starts_with("/album/") => {
                let id = p["/album/".len()..].parse().unwrap_or(0);
                match self.albums.iter().find(|a| a.id == id) {
                    Some(a) => self.album(a),
                    None => return (404, json!({"message": "Album with ID does not exist"})),
                }
            }
            _ => json!([]),
        };
        (200, found)
    }
}

async fn serve_fake_lidarr(fake: Arc<Mutex<Fake>>) -> std::io::Result<std::net::SocketAddr> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let fake = fake.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let request = loop {
                    let text = String::from_utf8_lossy(&raw).into_owned();
                    if let Some((head, body)) = text.split_once("\r\n\r\n") {
                        let length = head
                            .lines()
                            .filter_map(|l| l.split_once(':'))
                            .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                            .and_then(|(_, v)| v.trim().parse().ok())
                            .unwrap_or(0);
                        if body.len() >= length {
                            break (head.to_owned(), body.to_owned());
                        }
                    }
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                };
                let mut first = request.0.split_whitespace();
                let method = first.next().unwrap_or_default();
                let target = first.next().unwrap_or_default();
                let wait = fake.lock().unwrap().slow;
                tokio::time::sleep(wait).await;
                let (status, out) = fake.lock().unwrap().answer(method, target, &request.1);
                let out = out.to_string();
                let answer = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                );
                let _ = s.write_all(answer.as_bytes()).await;
            });
        }
    });
    Ok(addr)
}

struct App {
    trash: Arc<Trash>,
    bin: Arc<Bin>,
    duplicates: Arc<Duplicates>,
    running: Option<tokio::runtime::Runtime>,
}

impl Drop for App {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            running.shutdown_background();
        }
    }
}

struct Rig {
    _mpd: FakeMpd,
    _server: Server,
    library: library::Handle,
    fake: Arc<Mutex<Fake>>,
    addr: std::net::SocketAddr,
    dir: TempDir,
}

type Songs = [(&'static str, &'static str, &'static str)];

const ALBUM: &Songs = &[(FIRST, "Own", RELEASE), (SECOND, "Own", RELEASE)];
const TWO_COPIES: &Songs = &[
    (FIRST, "Own", RELEASE),
    (SECOND, "Own", RELEASE),
    (COPY_FIRST, "Own", RELEASE),
    (COPY_SECOND, "Own", RELEASE),
];

impl Rig {
    async fn start(
        tag: &str,
        songs: &Songs,
        albums: Vec<Known>,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = TempDir::new(&format!("monitoring-{tag}"))?;
        std::fs::create_dir_all(dir.join("state"))?;
        let mut list = Vec::new();
        for (uri, album, release) in songs {
            let no: u8 = if uri.ends_with("01.flac") { 1 } else { 2 };
            let f = dir.join("music").join(uri);
            std::fs::create_dir_all(f.parent().ok_or("no parent")?)?;
            std::fs::write(f, flac_tagged(no, &format!("TITLE=Song {no}")))?;
            let song = FakeSong::new(uri, &format!("Song {no}"), "Ada", album, 200)
                .track(u16::from(no))
                .mb_album(release);
            list.push(song);
        }
        let mpd = FakeMpd::new(list);
        let socket = dir.join("mpd.sock");
        let server = mpd.serve_unix(&socket)?;
        let library = library::spawn(LibraryConfig {
            client: Client::new(Endpoint::Unix(socket), None),
            state_dir: None,
            music_root: None,
            photos: None,
        });
        eventually("the library is built", LONG, || {
            library.raw_index().built_ms != 0
        })
        .await?;
        let fake = Arc::new(Mutex::new(Fake {
            albums,
            folder: "Ada",
            ..Fake::default()
        }));
        let addr = serve_fake_lidarr(fake.clone()).await?;
        Ok(Self {
            _mpd: mpd,
            _server: server,
            library,
            fake,
            addr,
            dir,
        })
    }

    fn root(&self) -> PathBuf {
        self.dir.join("music")
    }

    fn state(&self, file: &str) -> PathBuf {
        self.dir.join("state").join(file)
    }

    fn open(&self) -> Result<App, Box<dyn std::error::Error>> {
        self.open_with(true)
    }

    fn open_with(&self, set_up: bool) -> Result<App, Box<dyn std::error::Error>> {
        let running = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()?;
        let _inside = running.enter();
        let state = self.dir.join("state");
        let mut values = Values::new();
        if set_up {
            values.insert("lidarr.url".into(), format!("http://{}", self.addr));
        }
        let bin = Bin::open(self.root(), Some(&state));
        let lidarr = Lidarr::start(LidarrConfig {
            settings: Settings::in_memory(values),
            secrets: None,
            state_dir: Some(state.clone()),
            library: Some(self.library.clone()),
            music_root: self.root(),
            poll: Some(Duration::from_millis(20)),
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
        if set_up {
            lidarr.set_key(KEY).map_err(|e| e.to_string())?;
        }
        let duplicates = Duplicates::new(duplicates::Config {
            library: Some(self.library.clone()),
            music_root: self.root(),
            state_dir: Some(state.clone()),
            mpd: None,
            trash: bin.clone(),
            activity: None,
        });
        duplicates.use_lidarr(lidarr.clone());
        let trash = Trash::new(Config {
            library: Some(self.library.clone()),
            bin: bin.clone(),
            mpd: None,
            lidarr,
            ratings: Ratings::start(Some(self.library.clone()), Some(state)),
            activity: None,
        });
        Ok(App {
            trash,
            bin,
            duplicates,
            running: Some(running),
        })
    }

    fn album_in(&self, folder: &str) -> u32 {
        self.library
            .raw_index()
            .albums
            .iter()
            .find(|a| a.tracks.iter().any(|t| t.uri.starts_with(folder)))
            .map_or(0, |a| a.id)
    }

    fn monitored(&self, id: i64) -> bool {
        let fake = self.fake.lock().unwrap();
        fake.albums.iter().any(|a| a.id == id && a.monitored)
    }

    fn told(&self) -> Vec<(i64, bool)> {
        self.fake.lock().unwrap().told.clone()
    }

    fn change(&self, how: impl FnOnce(&mut Fake)) {
        how(&mut self.fake.lock().unwrap());
    }

    fn waiting(&self) -> usize {
        let saved = std::fs::read(self.state("lidarr-monitoring.json")).unwrap_or_default();
        let v: Value = serde_json::from_slice(&saved).unwrap_or_default();
        let stops = v["stops"].as_array().cloned().unwrap_or_default();
        let to_send = stops.iter().filter(|s| s["state"] != "stopped").count();
        v["gone"].as_array().map_or(0, Vec::len) + to_send
    }

    async fn settled(&self) -> TestResult {
        eventually("Lidarr is told everything", LONG, || self.waiting() == 0).await
    }

    fn save_request(&self, at_ms: u64, finished: bool) -> TestResult {
        let request = json!([{"id": OWN, "artist": "Ada", "artist_id": "", "title": "Own",
            "album_id": 21, "added": true, "setup": true, "at_ms": at_ms,
            "rescanned": finished, "library_dir": finished.then_some("Ada/Own")}]);
        std::fs::write(self.state("lidarr-requests.json"), request.to_string())?;
        Ok(())
    }

    fn request_removed(&self) -> bool {
        let saved = std::fs::read(self.state("lidarr-requests.json")).unwrap_or_default();
        let v: Value = serde_json::from_slice(&saved).unwrap_or_default();
        v[0]["removed_ms"].is_u64()
    }
}

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

impl App {
    async fn stop(self) {
        drop(self);
        tokio::time::sleep(Duration::from_millis(300)).await;
    }

    async fn preview(&self, album: u32) -> Result<Value, serde_json::Error> {
        serde_json::to_value(self.trash.preview(album).await)
    }

    fn row_waits(&self) -> bool {
        let list = serde_json::to_value(self.trash.list()).unwrap_or_default();
        list["items"][0]["lidarr_waits"] == true
    }

    async fn empty(&self) -> TestResult {
        self.trash.start_empty().await?;
        eventually("the trash is emptied", LONG, || !self.bin.job().running).await?;
        assert!(self.trash.list().items.is_empty());
        Ok(())
    }

    async fn set_aside(&self, paths: &[&str]) -> TestResult {
        self.duplicates.refresh().await;
        let list = paths.iter().map(|p| (*p).to_owned()).collect();
        self.duplicates.set_aside(list).await?;
        eventually("the copies are set aside", LONG, || {
            !self.duplicates.job().running
        })
        .await?;
        let job = self.duplicates.job();
        assert_eq!(job.moved as usize, paths.len(), "{job:?}");
        Ok(())
    }
}

#[tokio::test]
async fn a_removed_album_is_not_monitored_until_it_is_restored() -> TestResult {
    let rig = Rig::start("remove", ALBUM, vec![own()]).await?;
    let app = rig.open()?;
    let album = rig.album_in("Ada/");
    let sheet = app.preview(album).await?;
    assert_eq!(sheet["lidarr"], true, "{sheet}");
    assert_eq!(sheet["warning"], "", "{sheet}");

    let done = app.trash.remove(album, true).await?;
    assert_eq!(rig.told(), [(21, false)]);
    assert!(!app.row_waits());
    app.trash.restore(done.id).await?;
    assert_eq!(rig.told(), [(21, false), (21, true)]);
    assert!(rig.root().join(FIRST).exists());

    app.trash.remove(album, true).await?;
    app.empty().await?;
    app.stop().await;
    let _app = rig.open()?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(!rig.monitored(21), "emptying keeps it off");
    Ok(())
}

#[tokio::test]
async fn an_unticked_box_leaves_lidarr_alone() -> TestResult {
    let rig = Rig::start("unticked", ALBUM, vec![own()]).await?;
    let app = rig.open()?;
    app.trash.remove(rig.album_in("Ada/"), false).await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.told(), []);
    Ok(())
}

#[tokio::test]
async fn restore_leaves_an_album_off_that_was_not_monitored_before() -> TestResult {
    let mut album = own();
    album.monitored = false;
    let rig = Rig::start("was-off", ALBUM, vec![album]).await?;
    let app = rig.open()?;
    let id = rig.album_in("Ada/");
    assert_eq!(app.preview(id).await?["lidarr"], false);
    let done = app.trash.remove(id, true).await?;
    rig.settled().await?;
    app.trash.restore(done.id).await?;
    rig.settled().await?;
    assert_eq!(rig.told(), [], "an album that was off is changed");
    Ok(())
}

#[tokio::test]
async fn lidarr_keeps_monitoring_while_another_copy_or_edition_stays() -> TestResult {
    let same_name: &Songs = &[
        (FIRST, "Own", RELEASE),
        (SECOND, "Own", RELEASE),
        (COPY_FIRST, "Own", ""),
    ];
    let edition: &Songs = &[
        (FIRST, "Own", RELEASE),
        (SECOND, "Own", RELEASE),
        (COPY_FIRST, "Own (Remastered)", REMASTER),
    ];
    for (name, songs) in [("same name", same_name), ("edition", edition)] {
        let rig = Rig::start("other-copy", songs, vec![own()]).await?;
        let app = rig.open()?;
        let id = rig.album_in("Ada/");
        let of_album = rig
            .library
            .raw_index()
            .album(id)
            .map_or(0, |a| a.tracks.len());
        assert_eq!(of_album, 2, "{name}: each folder is its own album");
        let sheet = app.preview(id).await?;
        assert_eq!(sheet["other_copy"], true, "{name}: {sheet}");
        assert_eq!(sheet["lidarr"], false, "{name}: {sheet}");
        app.trash.remove(id, true).await?;
        rig.settled().await?;
        assert_eq!(rig.told(), [], "{name}");
    }
    Ok(())
}

#[tokio::test]
async fn of_two_albums_with_one_name_only_the_removed_one_is_stopped() -> TestResult {
    let mut without_files = own();
    without_files.files = Vec::new();
    for (how, album) in [("files", own()), ("release id", without_files)] {
        let rig = Rig::start("namesake", ALBUM, vec![namesake(), album]).await?;
        let app = rig.open()?;
        let id = rig.album_in("Ada/");
        assert_eq!(app.preview(id).await?["lidarr"], true, "{how}");
        app.trash.remove(id, true).await?;
        assert_eq!(rig.told(), [(21, false)], "{how}");
        assert!(rig.monitored(22), "{how}");
    }
    Ok(())
}

#[tokio::test]
async fn a_removal_that_matches_two_lidarr_albums_stops_neither() -> TestResult {
    let pair = |files: [Vec<&'static str>; 2], releases: [&'static str; 2]| {
        let mut albums = vec![own(), namesake()];
        for ((album, files), release) in albums.iter_mut().zip(files).zip(releases) {
            album.files = files;
            album.releases = vec![release];
        }
        albums
    };
    let same_release = pair([Vec::new(), Vec::new()], [RELEASE, RELEASE]);
    let shared_files = pair([vec![FIRST], vec![SECOND]], [REMASTER, OTHER_RELEASE]);
    for (how, albums) in [("release id", same_release), ("files", shared_files)] {
        let rig = Rig::start("two-match", ALBUM, albums).await?;
        let app = rig.open()?;
        let id = rig.album_in("Ada/");
        let sheet = app.preview(id).await?;
        assert_eq!(sheet["lidarr"], false, "{how}: {sheet}");
        let said = sheet["warning"].as_str().unwrap_or_default();
        assert!(said.contains("cannot tell which album"), "{how}: {sheet}");
        app.trash.remove(id, true).await?;
        rig.settled().await?;
        assert_eq!(rig.told(), [], "{how}: it is not known which one left");
        assert!(rig.monitored(21) && rig.monitored(22), "{how}");
    }
    Ok(())
}

#[tokio::test]
async fn an_album_known_by_name_only_is_left_alone_and_the_page_says_so() -> TestResult {
    let songs: &Songs = &[(FIRST, "Own", ""), (SECOND, "Own", "")];
    let rig = Rig::start("unsure", songs, vec![namesake()]).await?;
    let app = rig.open()?;
    let id = rig.album_in("Ada/");
    let sheet = app.preview(id).await?;
    assert_eq!(sheet["lidarr"], false, "{sheet}");
    let said = sheet["warning"].as_str().unwrap_or_default();
    assert!(said.contains("cannot tell which album"), "{sheet}");
    app.trash.remove(id, true).await?;
    rig.settled().await?;
    assert_eq!(rig.told(), []);
    Ok(())
}

#[tokio::test]
async fn the_album_goes_while_lidarr_is_down_and_lidarr_hears_it_later() -> TestResult {
    let rig = Rig::start("down", ALBUM, vec![own()]).await?;
    rig.change(|f| f.broken = true);
    let app = rig.open()?;
    let id = rig.album_in("Ada/");
    let sheet = app.preview(id).await?;
    let said = sheet["warning"].as_str().unwrap_or_default();
    assert!(said.contains("Lidarr does not answer"), "{sheet}");
    assert_eq!(sheet["lidarr"], true, "the box is offered: {sheet}");
    assert_eq!(sheet["blocked"], "");

    app.trash.remove(id, true).await?;
    assert!(!rig.root().join(FIRST).exists(), "the files move anyway");
    assert!(app.row_waits(), "the row says that Lidarr is not told");
    assert!(rig.monitored(21));
    rig.change(|f| f.broken = false);
    rig.settled().await?;
    assert_eq!(rig.told(), [(21, false)]);
    assert!(!app.row_waits());
    Ok(())
}

#[tokio::test]
async fn a_waiting_stop_survives_a_restart_and_an_emptied_trash() -> TestResult {
    let rig = Rig::start("restart", ALBUM, vec![own()]).await?;
    rig.change(|f| f.broken = true);
    let app = rig.open()?;
    app.trash.remove(rig.album_in("Ada/"), true).await?;
    app.empty().await?;
    app.stop().await;
    assert_eq!(rig.waiting(), 1, "the waiting change is not saved");
    rig.change(|f| f.broken = false);
    let _app = rig.open()?;
    rig.settled().await?;
    assert!(!rig.monitored(21));
    Ok(())
}

#[tokio::test]
async fn a_slow_lidarr_holds_a_removal_for_five_seconds_at_most() -> TestResult {
    let rig = Rig::start("slow", ALBUM, vec![own()]).await?;
    rig.change(|f| f.slow = Duration::from_secs(4));
    let app = rig.open()?;
    let id = rig.album_in("Ada/");
    let started = Instant::now();
    app.trash.remove(id, true).await?;
    let took = started.elapsed();
    assert!(took < Duration::from_secs(8), "held for {took:?}");
    assert!(!rig.root().join(FIRST).exists());
    rig.change(|f| f.slow = Duration::ZERO);
    rig.settled().await?;
    assert!(!rig.monitored(21));
    Ok(())
}

#[tokio::test]
async fn a_stop_whose_answer_was_lost_is_undone_by_restore() -> TestResult {
    let rig = Rig::start("lost", ALBUM, vec![own()]).await?;
    rig.change(|f| f.loses_answers = true);
    let app = rig.open()?;
    let done = app.trash.remove(rig.album_in("Ada/"), true).await?;
    assert!(!rig.monitored(21), "Lidarr did it, but Tonearm never heard");
    rig.change(|f| f.broken = true);
    let back = app.trash.restore(done.id).await?;
    let said = back.warnings.join(" ");
    assert!(
        said.contains("Tonearm keeps trying"),
        "restored, but Lidarr stays off without a word: {said}"
    );
    assert!(rig.root().join(FIRST).exists());
    rig.change(|f| {
        f.broken = false;
        f.loses_answers = false;
    });
    rig.settled().await?;
    assert!(rig.monitored(21), "restored, but Lidarr stays off");
    Ok(())
}

#[tokio::test]
async fn restore_cancels_a_stop_that_still_waits() -> TestResult {
    let rig = Rig::start("cancel", ALBUM, vec![own()]).await?;
    rig.change(|f| f.broken = true);
    let app = rig.open()?;
    let done = app.trash.remove(rig.album_in("Ada/"), true).await?;
    let back = app.trash.restore(done.id).await?;
    assert_eq!(back.warnings, Vec::<String>::new(), "nothing was changed");
    rig.change(|f| f.broken = false);
    rig.settled().await?;
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(rig.told(), []);
    Ok(())
}

#[tokio::test]
async fn a_removed_album_closes_its_older_request() -> TestResult {
    for finished in [false, true] {
        let rig = Rig::start("request", ALBUM, vec![own()]).await?;
        rig.change(|f| f.missing = usize::from(!finished));
        rig.save_request(now() - 60_000, finished)?;
        let app = rig.open()?;
        let id = rig.album_in("Ada/");
        let sheet = app.preview(id).await?;
        assert_eq!(
            sheet["request"], !finished,
            "only an open request is announced: {sheet}"
        );
        assert!(!rig.request_removed());
        app.trash.remove(id, true).await?;
        assert!(rig.request_removed(), "the request stays open");
        assert!(!rig.monitored(21));
    }
    Ok(())
}

#[tokio::test]
async fn a_newer_request_cancels_a_stop_that_still_waits() -> TestResult {
    let rig = Rig::start("newer", ALBUM, vec![own()]).await?;
    rig.change(|f| f.loses_answers = true);
    let app = rig.open()?;
    app.trash.remove(rig.album_in("Ada/"), true).await?;
    rig.change(|f| f.broken = true);
    app.stop().await;
    assert_eq!(rig.waiting(), 1);
    rig.save_request(now() + 1, false)?;
    rig.change(|f| {
        f.broken = false;
        f.loses_answers = false;
    });
    let _app = rig.open()?;
    rig.settled().await?;
    assert!(rig.monitored(21), "the album is wanted again");
    assert!(!rig.request_removed());
    Ok(())
}

#[tokio::test]
async fn setting_aside_every_song_of_lidarrs_copy_stops_it() -> TestResult {
    let mut album = own();
    album.files = vec![COPY_FIRST, COPY_SECOND];
    let rig = Rig::start("aside", TWO_COPIES, vec![namesake(), album]).await?;
    rig.change(|f| f.folder = "Downloads/Ada");
    let app = rig.open()?;

    app.set_aside(&[COPY_FIRST]).await?;
    rig.settled().await?;
    assert_eq!(rig.told(), [], "one song stays in Lidarr's copy");

    app.set_aside(&[COPY_SECOND]).await?;
    rig.settled().await?;
    assert_eq!(rig.told(), [(21, false)]);
    assert!(rig.root().join(FIRST).exists(), "the other copy stays");

    let ids: Vec<u64> = app.trash.list().items.iter().map(|i| i.id).collect();
    assert_eq!(ids.len(), 2);
    app.trash.restore(ids[0]).await?;
    rig.settled().await?;
    assert!(!rig.monitored(21), "one of two songs is back");
    app.trash.restore(ids[1]).await?;
    rig.settled().await?;
    assert_eq!(rig.told(), [(21, false), (21, true)]);
    Ok(())
}

#[tokio::test]
async fn setting_aside_a_copy_lidarr_does_not_own_changes_nothing() -> TestResult {
    let rig = Rig::start("aside-other", TWO_COPIES, vec![own()]).await?;
    let app = rig.open()?;
    app.set_aside(&[COPY_FIRST, COPY_SECOND]).await?;
    rig.settled().await?;
    assert_eq!(rig.told(), []);
    Ok(())
}

#[tokio::test]
async fn an_album_that_left_lidarr_is_given_up() -> TestResult {
    let rig = Rig::start("left", ALBUM, vec![own()]).await?;
    let app = rig.open()?;
    let done = app.trash.remove(rig.album_in("Ada/"), true).await?;
    rig.change(|f| f.albums.clear());
    let back = app.trash.restore(done.id).await?;
    let said = back.warnings.join(" ");
    assert_eq!(said, "", "an album that is gone is asked for ever");
    assert_eq!(rig.waiting(), 0, "an album that is gone is asked for ever");
    Ok(())
}

#[tokio::test]
async fn an_album_removed_by_an_older_version_is_monitored_again_on_restore() -> TestResult {
    let mut album = own();
    album.monitored = false;
    let rig = Rig::start("older", ALBUM, vec![album]).await?;
    let app = rig.open()?;
    let done = app.trash.remove(rig.album_in("Ada/"), false).await?;
    app.stop().await;
    let list = rig.state("trash.json");
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&list)?)?;
    saved["entries"][0]["lidarr"] = json!(21);
    std::fs::write(&list, saved.to_string())?;
    let app = rig.open()?;
    app.trash.restore(done.id).await?;
    assert_eq!(rig.told(), [(21, true)], "the older entry is forgotten");
    Ok(())
}

#[tokio::test]
async fn nothing_is_told_while_the_music_folder_is_away() -> TestResult {
    let rig = Rig::start("away", ALBUM, vec![own()]).await?;
    rig.change(|f| f.broken = true);
    let app = rig.open()?;
    app.trash.remove(rig.album_in("Ada/"), true).await?;
    let away = rig.dir.join("away");
    std::fs::rename(rig.root(), &away)?;
    std::fs::create_dir(rig.root())?;
    rig.change(|f| f.broken = false);
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(rig.told(), [], "an empty folder says nothing about files");
    std::fs::remove_dir(rig.root())?;
    std::fs::rename(&away, rig.root())?;
    assert!(rig.root().join(TRASH_DIR).is_dir());
    rig.settled().await?;
    assert!(!rig.monitored(21));
    Ok(())
}

#[tokio::test]
async fn without_lidarr_nothing_is_asked_shown_or_saved() -> TestResult {
    let rig = Rig::start("none", ALBUM, vec![own()]).await?;
    let app = rig.open_with(false)?;
    let id = rig.album_in("Ada/");
    let sheet = app.preview(id).await?;
    assert_eq!(sheet["lidarr"], false);
    assert_eq!(sheet["warning"], "");
    app.trash.remove(id, true).await?;
    assert!(!app.row_waits());
    assert!(!rig.state("lidarr-monitoring.json").exists());
    assert_eq!(rig.fake.lock().unwrap().asked, 0);
    Ok(())
}
