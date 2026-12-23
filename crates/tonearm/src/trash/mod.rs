mod bin;
pub mod migrate;
pub mod mover;
mod plan;

use std::sync::Arc;

use tokio::sync::watch;

use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::{RemovePreview, TrashDone, TrashList};
use tonearm_proto::tidy::WorkStatus;
use tonearm_proto::{Rating, Severity, Source};

use crate::engine::activity::NewEntry;
use crate::fileerror::FileError;
use crate::library;
use crate::lidarr::monitoring::{Leaving, Removal};
use crate::ratings::Ratings;

pub use crate::fsutil::off;
pub use bin::{
    Bin, FILE_NAME, MAX_ENTRIES, OLD_DIR, Preparing, Running, Song, Startup, Steps, TRASH_DIR, Task,
};

const RESTORING: &str = "Restoring";
const EMPTYING: &str = "Emptying the trash";
const ANSWERS: std::time::Duration = std::time::Duration::from_secs(5);
const LATER: &str =
    "Lidarr does not answer. The album can still be removed; Tonearm tells Lidarr later.";
const UNSURE: &str = "Tonearm cannot tell which album this is in Lidarr. If Lidarr monitors it, it may download it again.";
const NOT_YET: &str = "Lidarr does not monitor it again yet: Tonearm keeps trying";
const SETTLES: std::time::Duration = std::time::Duration::from_secs(10);

fn plural(n: usize, one: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {one}s")
    }
}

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

struct Restore {
    trash: Arc<Trash>,
    ids: Vec<u64>,
}

impl Task for Restore {
    fn prepare(self: Arc<Self>, again: Option<Vec<String>>) -> Preparing {
        let ids: Vec<u64> = match again {
            Some(keys) => keys.iter().filter_map(|k| k.parse().ok()).collect(),
            None => self.ids.clone(),
        };
        let trash = self.trash.clone();
        Box::pin(async move {
            if ids.is_empty() {
                return Err("nothing to restore".to_owned());
            }
            let total = ids.len();
            let steps: Steps = Box::pin(async move { trash.restore_all(ids).await });
            Ok((RESTORING, total, steps))
        })
    }
}

struct Empty(Arc<Trash>);

impl Task for Empty {
    fn prepare(self: Arc<Self>, _: Option<Vec<String>>) -> Preparing {
        let trash = self.0.clone();
        Box::pin(async move {
            let bin = trash.cfg.bin.clone();
            let (ids, folders) = off(move || {
                bin.writable().map_err(FileError::Other)?;
                let folders: Vec<(String, u64)> = bin
                    .ghosts()
                    .into_iter()
                    .filter(|g| g.numbered)
                    .map(|g| (g.name, g.bytes))
                    .collect();
                Ok((bin.ids(), folders))
            })
            .await?;
            let total = ids.len() + folders.len();
            let steps: Steps = Box::pin(async move { trash.empty(ids, folders).await });
            Ok((EMPTYING, total, steps))
        })
    }
}

impl Trash {
    pub fn new(cfg: Config) -> Arc<Self> {
        cfg.lidarr.use_trash(cfg.bin.clone());
        Arc::new(Self { cfg })
    }

    pub fn list(&self) -> TrashList {
        self.mark_waiting(self.cfg.bin.list())
    }

    fn mark_waiting(&self, mut list: TrashList) -> TrashList {
        let waits = self.cfg.lidarr.not_told_to_stop();
        if !waits.is_empty() {
            let ids = self.cfg.bin.holding(&waits);
            for i in &mut list.items {
                i.lidarr_waits = ids.contains(&i.id);
            }
        }
        list
    }

    pub async fn overview(&self) -> TrashList {
        let bin = self.cfg.bin.clone();
        match off(move || Ok(bin.overview())).await {
            Ok(list) => self.mark_waiting(list),
            Err(why) => TrashList {
                why: why.to_string(),
                ..self.list()
            },
        }
    }

    pub fn job_status(&self) -> watch::Receiver<WorkStatus> {
        self.cfg.bin.job_status()
    }

    pub fn stop(&self) {
        self.cfg.bin.stop();
    }

    pub async fn retry(&self) -> Result<WorkStatus, String> {
        self.cfg.bin.retry().await
    }

    async fn look(&self, album: u32) -> Result<(Leaving, plan::Plan), String> {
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
            let leaving = Leaving {
                artist: al.artist_name.clone(),
                title: al.title.clone(),
                release: al.mb_album.clone(),
                paths: plan.own.clone(),
            };
            Ok((leaving, plan))
        })
        .await
        .map_err(String::from)
    }

    pub async fn preview(&self, album: u32) -> RemovePreview {
        let (leaving, plan) = match self.look(album).await {
            Ok(v) => v,
            Err(blocked) => {
                return RemovePreview {
                    blocked,
                    ..RemovePreview::default()
                };
            }
        };
        let (title, artist) = (leaving.title.clone(), leaving.artist.clone());
        let asked = tokio::time::timeout(ANSWERS, self.cfg.lidarr.removal(leaving)).await;
        let (removal, warning) = match asked {
            Ok(Ok(r)) if r.unsure => (r, UNSURE),
            Ok(Ok(r)) => (r, ""),
            Ok(Err(_)) | Err(_) => {
                let later = Removal {
                    monitored: true,
                    ..Removal::default()
                };
                (later, LATER)
            }
        };
        RemovePreview {
            title,
            artist,
            files: plan.files,
            bytes: plan.bytes,
            lidarr: removal.monitored,
            blocked: String::new(),
            warning: warning.to_owned(),
            other_copy: removal.other_copy,
            request: removal.request,
        }
    }

    async fn monitored_again(&self) -> bool {
        self.cfg.lidarr.tell(ANSWERS).await || !self.cfg.lidarr.has_to_monitor_again()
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
        let alone = self.cfg.bin.single().await?;
        let (leaving, plan) = self.look(album).await?;
        let (title, artist) = (leaving.title.clone(), leaving.artist.clone());
        let telling = if unmonitor {
            self.cfg.lidarr.album_leaving(leaving)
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
                if let Some(id) = telling {
                    self.cfg.lidarr.album_left(id, why == FileError::NoAnswer);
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
        if let Some(id) = telling {
            self.cfg.lidarr.album_left(id, true);
            drop(alone);
            self.cfg.lidarr.tell(ANSWERS).await;
        }
        Ok(TrashDone {
            id: entry.id,
            warnings: Vec::new(),
        })
    }

    pub async fn restore(&self, id: u64) -> Result<TrashDone, String> {
        let alone = self.cfg.bin.single().await?;
        let done = self.restore_locked(id).await;
        self.cfg.bin.flush_off().await;
        let (mut done, again) = done.map_err(String::from)?;
        self.rescan();
        drop(alone);
        if again && !self.monitored_again().await {
            done.warnings.push(NOT_YET.to_owned());
        }
        Ok(done)
    }

    pub async fn restore_many(self: &Arc<Self>, ids: Vec<u64>) -> Result<WorkStatus, String> {
        let trash = self.clone();
        self.cfg
            .bin
            .run_job(Arc::new(Restore { trash, ids }), None)
            .await
    }

    async fn restore_all(&self, ids: Vec<u64>) {
        let _w = self.cfg.bin.writing.lock().await;
        let bin = &self.cfg.bin;
        let mut again = false;
        for id in ids {
            let name = bin.entry(id).map_or_else(|| id.to_string(), |e| e.title);
            if bin.stop_asked(&name) {
                break;
            }
            let r = self.restore_locked(id).await;
            if let Ok((done, monitors)) = &r {
                again |= monitors;
                for w in &done.warnings {
                    bin.failed(format!("{name}: {w}"));
                }
            }
            let gave_up = r.as_ref().err() == Some(&FileError::NoAnswer);
            bin.stepped(&id.to_string(), &name, r.map(|_| true));
            if gave_up {
                break;
            }
        }
        if again && !self.monitored_again().await {
            bin.failed(NOT_YET.to_owned());
        }
        self.finish_job("restored").await;
    }

    async fn finish_job(&self, did: &str) {
        self.cfg.bin.flush_off().await;
        if self.cfg.bin.wind_down() > 0 {
            self.rescan();
        }
        self.cfg.bin.ending(did, None);
        self.cfg.bin.end();
    }

    async fn restore_locked(&self, id: u64) -> Result<(TrashDone, bool), FileError> {
        let bin = self.cfg.bin.clone();
        let entry = self.cfg.bin.off(move || bin.restore(id)).await?;
        let mut again = self.cfg.lidarr.came_back(&entry.units);
        if entry.kind == bin::Kind::Song {
            let line = format!(
                "Restored {} \u{2013} {} from the trash",
                entry.artist, entry.title
            );
            let n = entry.units.len();
            self.log_with("library.song_restored", &line, entry.units, n)
                .await;
            let done = TrashDone {
                id,
                warnings: Vec::new(),
            };
            return Ok((done, again));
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
        if let Some(album) = entry.lidarr {
            self.cfg.lidarr.monitor_again(album);
            again = true;
        }
        self.log(
            "library.album_restored",
            &format!(
                "Restored {} \u{2013} {} from the trash",
                entry.artist, entry.title
            ),
        )
        .await;
        Ok((done, again))
    }

    pub async fn start_empty(self: &Arc<Self>) -> Result<WorkStatus, String> {
        self.cfg
            .bin
            .run_job(Arc::new(Empty(self.clone())), None)
            .await
    }

    async fn empty(&self, ids: Vec<u64>, folders: Vec<(String, u64)>) {
        let _w = self.cfg.bin.writing.lock().await;
        let bin = &self.cfg.bin;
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
            bin.stepped(&id.to_string(), &name, r.map(|_| false));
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
            bin.stepped(&name, &name, r.map(|()| false));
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
            self.log_with("library.trash_emptied", &line, names, n)
                .await;
        }
        if let Some(why) = bin.space_not_freed(before, bytes + unlisted, SETTLES).await {
            bin.failed(why.to_owned());
        }
        self.finish_job("deleted").await;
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
