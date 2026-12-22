mod bin;
pub mod migrate;
pub mod mover;
mod plan;

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::{RemovePreview, TrashDone, TrashList};
use tonearm_proto::tidy::WorkStatus;
use tonearm_proto::{Rating, Severity, Source};

use crate::engine::activity::NewEntry;
use crate::fileerror::FileError;
use crate::library;
use crate::ratings::Ratings;

pub use crate::fsutil::off;
pub use bin::{Bin, FILE_NAME, MAX_ENTRIES, OLD_DIR, Retry, Running, Song, Startup, TRASH_DIR};

const RESTORING: &str = "Restoring";
const EMPTYING: &str = "Emptying the trash";
const SETTLES: std::time::Duration = std::time::Duration::from_secs(10);

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

type Again = Pin<Box<dyn Future<Output = Result<WorkStatus, String>> + Send>>;

pub struct Config {
    pub library: Option<library::Handle>,
    pub bin: Arc<Bin>,
    pub mpd: Option<crate::mpd::Client>,
    pub lidarr: crate::lidarr::Lidarr,
    pub ratings: Arc<Ratings>,
    pub activity: Option<crate::engine::Handle>,
}

pub struct Trash {
    cfg: Config,
}

impl Trash {
    pub fn new(cfg: Config) -> Arc<Self> {
        Arc::new(Self { cfg })
    }

    pub fn list(&self) -> TrashList {
        self.cfg.bin.list()
    }

    pub async fn overview(&self) -> TrashList {
        let bin = self.cfg.bin.clone();
        match off(move || Ok(bin.overview())).await {
            Ok(list) => list,
            Err(why) => TrashList {
                why: why.to_string(),
                ..self.cfg.bin.list()
            },
        }
    }

    pub fn stop(&self) {
        self.cfg.bin.stop();
    }

    pub async fn retry(&self) -> Result<WorkStatus, String> {
        self.cfg.bin.retry().await
    }

    async fn look(&self, album: u32) -> Result<(String, String, plan::Plan), String> {
        let index = self
            .cfg
            .library
            .as_ref()
            .ok_or("The library is not available")?
            .raw_index();
        let bin = self.cfg.bin.clone();
        off(move || {
            let al = index
                .album(album)
                .ok_or("That album is not in the library any more")
                .map_err(|e| FileError::Other(e.to_owned()))?;
            bin.writable().map_err(FileError::Other)?;
            let plan = plan::plan(bin.root(), &index, al).map_err(FileError::Other)?;
            Ok((al.title.clone(), al.artist_name.clone(), plan))
        })
        .await
        .map_err(String::from)
    }

    pub async fn preview(&self, album: u32) -> RemovePreview {
        let (title, artist, plan) = match self.look(album).await {
            Ok(v) => v,
            Err(blocked) => {
                return RemovePreview {
                    blocked,
                    ..RemovePreview::default()
                };
            }
        };
        let (lidarr, warning) = match self.cfg.lidarr.monitored_album(&artist, &title).await {
            Ok(id) => (id.is_some(), String::new()),
            Err(_) => (
                false,
                "Lidarr cannot be reached: if it monitors this album, it may download it again."
                    .to_owned(),
            ),
        };
        RemovePreview {
            title,
            artist,
            files: plan.files,
            bytes: plan.bytes,
            lidarr,
            blocked: String::new(),
            warning,
        }
    }

    async fn log(&self, code: &'static str, message: &str) {
        self.log_with(code, message, Vec::new(), 0).await;
    }

    async fn log_with(&self, code: &'static str, message: &str, items: Vec<String>, total: usize) {
        if let Some(a) = &self.cfg.activity {
            a.log(
                NewEntry::new(Severity::Info, Source::Library, code, message).items(items, total),
            )
            .await;
        }
    }

    fn rescan(&self) {
        let Some(mpd) = self.cfg.mpd.clone() else {
            return;
        };
        let activity = self.cfg.activity.clone();
        tokio::spawn(async move {
            if let Err(e) = crate::tidy::sync::rescan(&mpd).await
                && let Some(a) = activity
            {
                a.log(NewEntry::new(
                    Severity::Warn,
                    Source::Library,
                    "library.rescan_failed",
                    &format!("MPD did not rescan: {e}"),
                ))
                .await;
            }
        });
    }

    pub async fn remove(&self, album: u32, unmonitor: bool) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        let (title, artist, plan) = self.look(album).await?;
        let lidarr = if unmonitor {
            let failed = |e| {
                format!("Lidarr could not be told to stop ({e}). Untick the box to remove anyway.")
            };
            let id = self
                .cfg
                .lidarr
                .monitored_album(&artist, &title)
                .await
                .map_err(failed)?;
            if let Some(id) = id {
                self.cfg
                    .lidarr
                    .set_monitored(id, false)
                    .await
                    .map_err(failed)?;
            }
            id
        } else {
            None
        };
        let before = self.cfg.ratings.album(album);
        if let Err(e) = self
            .cfg
            .ratings
            .rate(&LibItem::Album { id: album }, Some(Rating::Dislike))
        {
            tracing::warn!(error = %e, "cannot mark the removed album");
        }
        let bin = self.cfg.bin.clone();
        let (t, a) = (title.clone(), artist.clone());
        let moved = self
            .cfg
            .bin
            .off(move || {
                bin.move_album(bin::Album {
                    title: &t,
                    artist: &a,
                    files: plan.files,
                    bytes: plan.bytes,
                    units: plan.units,
                    lidarr,
                    rating: before,
                })
            })
            .await;
        let entry = match moved {
            Ok(e) => e,
            Err(why) => {
                if let Err(e) = self.cfg.ratings.set_gone_album(&artist, &title, before) {
                    tracing::warn!(error = %e, "cannot save the album's rating");
                }
                if let Some(id) = lidarr {
                    let _ = self.cfg.lidarr.set_monitored(id, true).await;
                }
                return Err(why.to_string());
            }
        };
        self.rescan();
        self.log(
            "library.album_removed",
            &format!(
                "Moved {artist} \u{2013} {title} to the trash ({} files, {})",
                entry.files,
                fmt_bytes(entry.bytes)
            ),
        )
        .await;
        Ok(TrashDone {
            id: entry.id,
            warnings: Vec::new(),
        })
    }

    pub async fn restore(&self, id: u64) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        let done = self.restore_locked(id).await;
        self.cfg.bin.flush_off().await;
        let done = done.map_err(String::from)?;
        self.rescan();
        Ok(done)
    }

    pub async fn restore_many(self: &Arc<Self>, ids: Vec<u64>) -> Result<WorkStatus, String> {
        if ids.is_empty() {
            return Err("nothing to restore".to_owned());
        }
        let bin = self.cfg.bin.clone();
        let running = bin.begin(RESTORING, ids.len())?;
        let again = self.clone();
        bin.retry_with(Arc::new(move |keys| {
            let me = again.clone();
            me.restore_again(keys.iter().filter_map(|k| k.parse().ok()).collect())
        }));
        let started = bin.job();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.cfg.bin.writing.lock().await;
            let bin = &me.cfg.bin;
            for id in ids {
                let name = bin.entry(id).map_or_else(|| id.to_string(), |e| e.title);
                if bin.stop_asked(&name) {
                    break;
                }
                let r = me.restore_locked(id).await;
                if let Ok(done) = &r {
                    for w in &done.warnings {
                        bin.failed(format!("{name}: {w}"));
                    }
                }
                let gave_up = r == Err(FileError::NoAnswer);
                bin.stepped(
                    &id.to_string(),
                    &name,
                    r.map(|_| true).map_err(String::from),
                );
                if gave_up {
                    break;
                }
            }
            me.finish_job("restored").await;
        });
        Ok(started)
    }

    fn restore_again(self: Arc<Self>, ids: Vec<u64>) -> Again {
        Box::pin(async move { self.restore_many(ids).await })
    }

    fn empty_again(self: Arc<Self>) -> Again {
        Box::pin(async move { self.start_empty().await })
    }

    async fn finish_job(&self, did: &str) {
        self.cfg.bin.flush_off().await;
        if self.cfg.bin.wind_down() > 0 {
            self.rescan();
        }
        self.cfg.bin.summarize(did, None);
    }

    async fn restore_locked(&self, id: u64) -> Result<TrashDone, FileError> {
        let bin = self.cfg.bin.clone();
        let entry = self.cfg.bin.off(move || bin.restore(id)).await?;
        if entry.kind == bin::Kind::Song {
            let line = format!(
                "Restored {} \u{2013} {} from the trash",
                entry.artist, entry.title
            );
            let n = entry.units.len();
            self.log_with("library.song_restored", &line, entry.units, n)
                .await;
            return Ok(TrashDone {
                id,
                warnings: Vec::new(),
            });
        }
        let mut done = TrashDone {
            id,
            warnings: Vec::new(),
        };
        if let Err(e) = self
            .cfg
            .ratings
            .set_gone_album(&entry.artist, &entry.title, entry.rating)
        {
            done.warnings
                .push(format!("The album's rating could not be saved: {e}"));
        }
        if let Some(album) = entry.lidarr
            && let Err(e) = self.cfg.lidarr.set_monitored(album, true).await
        {
            done.warnings
                .push(format!("Lidarr does not monitor it again: {e}"));
        }
        self.log(
            "library.album_restored",
            &format!(
                "Restored {} \u{2013} {} from the trash",
                entry.artist, entry.title
            ),
        )
        .await;
        Ok(done)
    }

    pub async fn start_empty(self: &Arc<Self>) -> Result<WorkStatus, String> {
        let bin = self.cfg.bin.clone();
        let (ids, folders) = {
            let bin = bin.clone();
            off(move || {
                bin.writable().map_err(FileError::Other)?;
                let folders: Vec<(String, u64)> = bin
                    .ghosts()
                    .into_iter()
                    .filter(|g| g.numbered)
                    .map(|g| (g.name, g.bytes))
                    .collect();
                Ok((bin.ids(), folders))
            })
            .await?
        };
        let running = bin.begin(EMPTYING, ids.len() + folders.len())?;
        let again = self.clone();
        bin.retry_with(Arc::new(move |_| {
            let me = again.clone();
            me.empty_again()
        }));
        let started = bin.job();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.cfg.bin.writing.lock().await;
            let bin = &me.cfg.bin;
            let before = bin.disk().await;
            let (mut names, mut bytes, mut gone_folders) = (Vec::new(), 0, 0);
            let mut gave_up = false;
            for id in ids {
                let name = bin.entry(id).map_or_else(|| id.to_string(), |e| e.title);
                if gave_up || bin.stop_asked(&name) {
                    break;
                }
                let b = bin.clone();
                let r = bin.off(move || b.delete(id)).await;
                gave_up = r.as_ref().err() == Some(&FileError::NoAnswer);
                if let Ok(e) = &r {
                    bytes += e.bytes;
                    names.push(e.title.clone());
                }
                bin.stepped(
                    &id.to_string(),
                    &name,
                    r.map(|_| false).map_err(String::from),
                );
            }
            let mut unlisted = 0;
            for (name, size) in folders {
                if gave_up || bin.stop_asked(&name) {
                    break;
                }
                let (b, n) = (bin.clone(), name.clone());
                let r = bin
                    .off(move || b.delete_ghost(&n).map_err(FileError::Other))
                    .await;
                gave_up = r.as_ref().err() == Some(&FileError::NoAnswer);
                if r.is_ok() {
                    gone_folders += 1;
                    unlisted += size;
                }
                bin.stepped(&name, &name, r.map(|()| false).map_err(String::from));
            }
            if !names.is_empty() || gone_folders > 0 {
                let mut line = format!(
                    "Emptied the trash: {}, {}",
                    plural(names.len(), "item"),
                    fmt_bytes(bytes)
                );
                if gone_folders > 0 {
                    line.push_str(&format!(
                        ", and {} not listed",
                        plural(gone_folders, "folder")
                    ));
                }
                let n = names.len();
                me.log_with("library.trash_emptied", &line, names, n).await;
            }
            if let Some(why) = bin.space_not_freed(before, bytes + unlisted, SETTLES).await {
                bin.failed(why.to_owned());
            }
            me.finish_job("deleted").await;
        });
        Ok(started)
    }

    pub async fn delete_ghost(&self, name: String) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        let bin = self.cfg.bin.clone();
        let n = name.clone();
        self.cfg
            .bin
            .off(move || bin.delete_ghost(&n).map_err(FileError::Other))
            .await?;
        self.log(
            "library.trash_ghost_deleted",
            &format!("Deleted {name} from the trash folder, for good"),
        )
        .await;
        Ok(TrashDone::default())
    }
}
