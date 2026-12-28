use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{Duration, Instant, SystemTime};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use tokio::process::{Child, Command};

use super::door::Door;
use super::sound::{self, Sounds};
use crate::mpd::conn::Endpoint;
use crate::secrets::Secret;
use crate::util::now_ms;

pub const REQUEST: &str = "listen-request";
pub const RUNNING: &str = "listen-running";
pub const STATUS: &str = "listen-status.json";
const FOLDER: &str = "blissify";
const LOG: &str = "last-run.log";
const CONFIG: &str = "config.json";
const SONGS: &str = "songs.db";
const DOOR: &str = "mpd";
const LOG_SHOWN: usize = 300;
const EXPORT_EVERY: Duration = Duration::from_secs(600);
const ALIVE_EVERY: Duration = Duration::from_secs(20);
pub const DEAD_AFTER: Duration = Duration::from_secs(180);
const TO_END: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Status {
    pub at_ms: u64,
    #[serde(default)]
    pub done_for: Option<u64>,
    #[serde(default)]
    pub error: Option<String>,
}

pub struct Helper {
    pub program: PathBuf,
    pub state_dir: PathBuf,
    pub music_root: PathBuf,
    pub mpd: Endpoint,
    pub password: Option<Secret>,
    pub look_every: Duration,
}

#[derive(Debug, PartialEq, Eq)]
enum Ended {
    Whole,
    Stopped,
    Failed(String),
}

fn last_words(log: &Path) -> String {
    let text = std::fs::read(log).unwrap_or_default();
    let text = String::from_utf8_lossy(&text);
    let mut lines = text.split(['\n', '\r']).map(str::trim);
    let last = lines.rfind(|l| !l.is_empty());
    crate::util::clip(last.unwrap_or("it gave no reason"), LOG_SHOWN)
}

impl Helper {
    fn at(&self, name: &str) -> PathBuf {
        self.state_dir.join(name)
    }

    fn folder(&self) -> PathBuf {
        self.at(FOLDER)
    }

    fn is_known(&self) -> bool {
        #[derive(Default, Deserialize)]
        #[serde(default)]
        struct Known {
            mpd_base_path: Option<PathBuf>,
        }
        let known: Known = crate::fsutil::load_json(&self.folder().join(CONFIG));
        let here = known.mpd_base_path.as_ref() == Some(&self.music_root);
        here && self.folder().join(SONGS).is_file()
    }

    fn forget(&self) -> std::io::Result<()> {
        for name in [CONFIG, SONGS, "songs.db-wal", "songs.db-shm"] {
            match std::fs::remove_file(self.folder().join(name)) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e),
                _ => {}
            }
        }
        Ok(())
    }

    fn command(&self, args: &[&str]) -> Command {
        let mut c = Command::new(&self.program);
        c.args(args)
            .arg("-c")
            .arg(self.folder().join(CONFIG))
            .env_clear()
            .env("HOME", self.folder())
            .env("MPD_HOST", self.folder().join(DOOR))
            .stdin(Stdio::null())
            .kill_on_drop(true);
        c
    }

    fn start(&self) -> Result<Child> {
        let folder = self.folder();
        let mut c = if self.is_known() {
            self.command(&["update", "--number-cores", "1"])
        } else {
            self.forget().context("cannot start over")?;
            let mut c = self.command(&["init", "--number-cores", "1"]);
            c.arg("-d").arg(folder.join(SONGS));
            c.arg(&self.music_root);
            c
        };
        let log = File::create(folder.join(LOG)).context("cannot write the log")?;
        c.stdout(Stdio::null()).stderr(log);
        c.spawn()
            .with_context(|| format!("cannot start {}", self.program.display()))
    }

    async fn export(&self) -> Result<usize> {
        let out = self
            .command(&["list-db", "--detailed"])
            .stderr(Stdio::null())
            .output()
            .await?;
        if !out.status.success() {
            bail!("blissify could not list its songs");
        }
        let sounds = Sounds::listed(&String::from_utf8_lossy(&out.stdout), &self.music_root);
        crate::fsutil::save_json(&self.at(sound::FILE_NAME), &sounds, 0o600)?;
        Ok(sounds.len())
    }

    fn still_wanted(&self) -> bool {
        self.at(RUNNING).exists()
    }

    fn alive(&self) {
        if let Ok(f) = File::options().write(true).open(self.at(RUNNING)) {
            let _ = f.set_modified(SystemTime::now());
        }
    }

    async fn watch(&self, child: &mut Child) -> Result<Ended> {
        let (mut exported, mut told) = (Instant::now(), Instant::now());
        loop {
            tokio::select! {
                done = child.wait() => {
                    let done = done?;
                    return Ok(if done.success() {
                        Ended::Whole
                    } else {
                        let words = last_words(&self.folder().join(LOG));
                        Ended::Failed(format!("blissify stopped ({done}): {words}"))
                    });
                }
                () = tokio::time::sleep(self.look_every) => {}
            }
            if !self.still_wanted() {
                end(child).await;
                return Ok(Ended::Stopped);
            }
            if told.elapsed() >= ALIVE_EVERY {
                told = Instant::now();
                self.alive();
            }
            if exported.elapsed() >= EXPORT_EVERY {
                exported = Instant::now();
                if let Err(e) = self.export().await {
                    tracing::warn!("sounds not read yet: {e:#}");
                }
            }
        }
    }

    async fn listen(&self) -> Result<Ended> {
        std::fs::create_dir_all(self.folder()).context("cannot create the folder")?;
        let door = self.folder().join(DOOR);
        let _door = Door::open(door, self.mpd.clone(), self.password.clone()).await?;
        let mut child = self.start()?;
        let ended = self.watch(&mut child).await?;
        let songs = self.export().await;
        match (songs, ended) {
            (Ok(n), ended) => {
                tracing::info!(songs = n, ?ended, "listened");
                Ok(ended)
            }
            (Err(e), Ended::Whole) => Err(e),
            (Err(_), ended) => Ok(ended),
        }
    }

    pub async fn run(&self) -> Result<()> {
        let (request, running) = (self.at(REQUEST), self.at(RUNNING));
        let Ok(asked) = std::fs::read_to_string(&request) else {
            return Ok(());
        };
        std::fs::rename(&request, &running).context("cannot take the request")?;
        let mut status = Status::default();
        match self.listen().await {
            Ok(Ended::Whole) => status.done_for = asked.trim().parse().ok(),
            Ok(Ended::Stopped) => {}
            Ok(Ended::Failed(why)) => status.error = Some(why),
            Err(e) => status.error = Some(format!("{e:#}")),
        }
        if let Some(why) = &status.error {
            tracing::error!("{why}");
        }
        status.at_ms = now_ms();
        crate::fsutil::save_json(&self.at(STATUS), &status, 0o600)?;
        let _ = std::fs::remove_file(&running);
        Ok(())
    }
}

async fn end(child: &mut Child) {
    #[cfg(unix)]
    if let Some(pid) = child.id().and_then(|p| i32::try_from(p).ok()) {
        // SAFETY: the child was started here and has not been waited for, so the id is its own.
        unsafe { libc::kill(pid, libc::SIGTERM) };
    }
    if tokio::time::timeout(TO_END, child.wait()).await.is_err() {
        let _ = child.kill().await;
    }
}
