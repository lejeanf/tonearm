use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::Value;
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::web::admin::AdminToken;

use crate::support::{Harness, fixture_assets, flac_tagged, harness_tuned, http_request_within};

pub type Error = Box<dyn std::error::Error>;

pub const SONGS: usize = 3;
const PATIENCE: Duration = Duration::from_secs(60);

pub fn original(n: usize) -> String {
    format!("X/One/0{n} Song{n}.flac")
}

pub fn spare(n: usize) -> String {
    format!("Downloads/X/One/0{n} Song{n}.flac")
}

pub const LOSSLESS: &str = "Y/Original/01 Heroes.flac";
pub const LOSSY: &str = "Y/Best Of/05 Heroes.mp3";

pub fn files() -> Vec<(String, Vec<u8>)> {
    files_of(SONGS)
}

pub fn files_of(count: usize) -> Vec<(String, Vec<u8>)> {
    let mut all = Vec::new();
    for n in 1..=count {
        let sum = u8::try_from(n).unwrap_or(0);
        all.push((original(n), flac_tagged(sum, &format!("TITLE=Song{n}"))));
        all.push((
            spare(n),
            flac_tagged(sum, &format!("TITLE=Song{n}, other tags")),
        ));
    }
    all.push((LOSSLESS.to_owned(), flac_tagged(250, "TITLE=Heroes")));
    all.push((LOSSY.to_owned(), b"ID3 not really, other audio".to_vec()));
    all
}

pub fn make_tree(dir: &Path) -> Result<(), Error> {
    make_tree_of(dir, SONGS)
}

pub fn make_tree_of(dir: &Path, count: usize) -> Result<(), Error> {
    std::fs::create_dir_all(dir.join("state"))?;
    for (path, bytes) in files_of(count) {
        let file = dir.join("music").join(path);
        std::fs::create_dir_all(file.parent().ok_or("no parent")?)?;
        std::fs::write(file, bytes)?;
    }
    Ok(())
}

fn songs(count: usize) -> Vec<FakeSong> {
    let mut all = Vec::new();
    for n in 1..=count {
        let no = u16::try_from(n).unwrap_or(0);
        for path in [original(n), spare(n)] {
            all.push(FakeSong::new(&path, &format!("Song{n}"), "X", "One", 200).track(no));
        }
    }
    all.push(FakeSong::new(LOSSLESS, "Heroes", "Y", "Original", 181).track(1));
    all.push(FakeSong::new(LOSSY, "Heroes (Remastered 2011)", "Y", "Best Of", 180).track(5));
    all
}

pub struct App {
    pub harness: Harness,
    pub music: PathBuf,
    cookie: String,
    _mpd: FakeMpd,
    _server: Server,
}

pub struct Answer {
    pub status: u16,
    pub text: String,
}

impl Answer {
    pub fn json(&self) -> Result<Value, Error> {
        serde_json::from_str(&self.text).map_err(|e| format!("{e}: {}", self.text).into())
    }
}

impl App {
    pub async fn start(dir: &Path) -> Result<Self, Error> {
        Self::start_of(dir, SONGS).await
    }

    pub async fn start_of(dir: &Path, count: usize) -> Result<Self, Error> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let mpd = FakeMpd::new(songs(count));
        let socket = dir.join(format!("mpd-{}-{n}.sock", std::process::id()));
        let _ = std::fs::remove_file(&socket);
        let server = mpd.serve_unix(&socket)?;
        let client = Client::new(Endpoint::Unix(socket), None);
        let library = library::spawn(LibraryConfig {
            client: client.clone(),
            state_dir: None,
            music_root: None,
            photos: None,
        });
        let started = Instant::now();
        while library.raw_index().built_ms == 0 {
            if started.elapsed() > PATIENCE {
                return Err("the library was not built".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let music = dir.join("music");
        let state = dir.join("state");
        let secret = "7c".repeat(32);
        let harness = harness_tuned(AdminToken::parse(&secret), fixture_assets(), |c| {
            c.library = Some(library);
            c.mpd = Some(client);
            c.music_root = music.clone();
            c.state_dir = Some(state);
            c.cover_sources = false;
            c.request_timeout = PATIENCE;
        })
        .await?;
        let app = Self {
            harness,
            music,
            cookie: format!("tonearm_admin={secret}"),
            _mpd: mpd,
            _server: server,
        };
        app.looked().await?;
        app.job_end().await?;
        Ok(app)
    }

    pub async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
    ) -> Result<Answer, Error> {
        let mut headers = vec![("Cookie", self.cookie.as_str())];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let r = http_request_within(
            PATIENCE,
            self.harness.addr,
            method,
            path,
            &headers,
            body.map(str::as_bytes),
        )
        .await?;
        Ok(Answer {
            status: r.status,
            text: String::from_utf8_lossy(&r.body).into_owned(),
        })
    }

    pub async fn get(&self, path: &str) -> Result<Answer, Error> {
        self.send("GET", path, None).await
    }

    pub async fn post(&self, path: &str, body: &str) -> Result<Answer, Error> {
        self.send("POST", path, Some(body)).await
    }

    pub async fn finish(&self, path: &str, body: Option<&str>) -> Result<(), Error> {
        let r = self.send("POST", path, body).await?;
        if r.status >= 300 {
            return Err(format!("POST {path} was refused: {} {}", r.status, r.text).into());
        }
        self.job_end().await?;
        Ok(())
    }

    async fn looked(&self) -> Result<(), Error> {
        let started = Instant::now();
        loop {
            let o = self.get("/api/duplicates").await?.json()?;
            if o["ready"] == true && o["checking"] == false {
                return Ok(());
            }
            if started.elapsed() > PATIENCE {
                return Err(format!("duplicates were never looked for: {o}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn job_end(&self) -> Result<Value, Error> {
        let started = Instant::now();
        loop {
            let j = self.get("/api/trash/job").await?.json()?;
            if j["job"]["running"] == false {
                return Ok(j);
            }
            if started.elapsed() > PATIENCE {
                return Err(format!("the job never ended: {j}").into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    pub async fn trashed(&self) -> Result<Vec<(u64, String)>, Error> {
        let list = self.get("/api/trash").await?.json()?;
        let items = list["items"].as_array().ok_or("no items")?;
        items
            .iter()
            .map(|i| {
                let id = i["id"].as_u64().ok_or("an item without an id")?;
                let path = i["path"].as_str().unwrap_or_default().to_owned();
                Ok((id, path))
            })
            .collect()
    }

    pub fn holds(&self, path: &str) -> bool {
        self.music.join(path).exists()
    }
}
