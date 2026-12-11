//! The trash: removed albums and the songs Duplicates set aside move to [`TRASH_DIR`] inside
//! the music folder and stay there until the trash is emptied. See docs/ARCHITECTURE.md,
//! "Trash".

mod bin;
pub mod migrate;
mod plan;

use std::sync::Arc;

use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::{RemovePreview, TrashDone, TrashList};
use tonearm_proto::tidy::WorkStatus;
use tonearm_proto::{Rating, Severity, Source};

/// The jobs the trash starts; their ends are told on its page, not in Duplicates.
pub const JOBS: [&str; 2] = ["Restoring", "Emptying the trash"];

use crate::engine::activity::NewEntry;
use crate::library;
use crate::ratings::Ratings;
use crate::tidy::files;

pub use bin::{Bin, FILE_NAME, MAX_ENTRIES, Running, Saved, Song, TRASH_DIR};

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

impl Trash {
    pub fn new(cfg: Config) -> Arc<Self> {
        Arc::new(Self { cfg })
    }

    /// What is listed, newest first.
    pub fn list(&self) -> TrashList {
        self.cfg.bin.list()
    }

    /// Restores (several at once) or emptyings take this many entries at most.
    pub const MAX_PER_REQUEST: usize = 200;

    /// The list with what is not listed, the job and whether anything can change.
    pub async fn overview(&self) -> TrashList {
        let bin = self.cfg.bin.clone();
        tokio::task::spawn_blocking(move || bin.overview())
            .await
            .unwrap_or_default()
    }

    /// Asks the running job to stop after the item it is on.
    pub fn stop(&self) {
        self.cfg.bin.stop();
    }

    /// The album's name and what would move.
    async fn look(&self, album: u32) -> Result<(String, String, plan::Plan), String> {
        let index = self
            .cfg
            .library
            .as_ref()
            .ok_or("The library is not available")?
            .raw_index();
        let root = self.cfg.bin.root().to_path_buf();
        tokio::task::spawn_blocking(move || {
            let al = index
                .album(album)
                .ok_or("That album is not in the library any more")?;
            files::writable(&root)?;
            let plan = plan::plan(&root, &index, al)?;
            Ok((al.title.clone(), al.artist_name.clone(), plan))
        })
        .await
        .map_err(|_| "The request was interrupted".to_owned())?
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

    /// An entry with the files it is about: `items` may be the first of `total`.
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

    /// Moves the album to the trash and marks it disliked. `unmonitor`: tell Lidarr first,
    /// and remove nothing if that fails.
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
        let moved = self.cfg.bin.move_album(bin::Album {
            title: &title,
            artist: &artist,
            files: plan.files,
            bytes: plan.bytes,
            units: plan.units,
            lidarr,
            rating: before,
        });
        let entry = match moved {
            Ok(e) => e,
            Err(why) => {
                self.cfg.ratings.set_gone_album(&artist, &title, before);
                if let Some(id) = lidarr {
                    let _ = self.cfg.lidarr.set_monitored(id, true).await;
                }
                return Err(why);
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

    /// Puts an entry back where it was: an album with its rating and Lidarr monitoring.
    pub async fn restore(&self, id: u64) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        let done = self.restore_locked(id).await?;
        self.rescan();
        Ok(done)
    }

    /// Starts putting back several entries, one at a time. Answers with the job as started.
    pub async fn restore_many(self: &Arc<Self>, ids: Vec<u64>) -> Result<WorkStatus, String> {
        if ids.is_empty() || ids.len() > Self::MAX_PER_REQUEST {
            return Err(format!(
                "send between 1 and {} items at a time",
                Self::MAX_PER_REQUEST
            ));
        }
        let bin = self.cfg.bin.clone();
        let running = bin.begin(JOBS[0], ids.len())?;
        let started = bin.job();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.cfg.bin.writing.lock().await;
            for id in ids {
                let name = me
                    .cfg
                    .bin
                    .entry(id)
                    .map_or_else(|| id.to_string(), |e| e.title);
                if me.cfg.bin.stop_asked(&name) {
                    break;
                }
                let r = me.restore_locked(id).await;
                if let Ok(done) = &r {
                    for w in &done.warnings {
                        me.cfg.bin.failed(format!("{name}: {w}"));
                    }
                }
                me.cfg.bin.stepped(&name, r.map(|_| ()));
            }
            if me.cfg.bin.wind_down() > 0 {
                me.rescan();
            }
            me.cfg.bin.summarize_as("Restored", ("item", "items"), None);
        });
        Ok(started)
    }

    async fn restore_locked(&self, id: u64) -> Result<TrashDone, String> {
        let bin = self.cfg.bin.clone();
        let entry = tokio::task::spawn_blocking(move || bin.restore_album(id))
            .await
            .map_err(|_| "The request was interrupted".to_owned())??;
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
        self.cfg
            .ratings
            .set_gone_album(&entry.artist, &entry.title, entry.rating);
        let mut done = TrashDone {
            id,
            warnings: Vec::new(),
        };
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

    /// Deletes for good everything in the trash but the unlisted items not numbered.
    pub async fn empty(&self) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        self.empty_locked(false).await
    }

    async fn empty_locked(&self, stepping: bool) -> Result<TrashDone, String> {
        let (gone, folders, warnings) = self.cfg.bin.empty(stepping).await?;
        if !gone.is_empty() || folders > 0 {
            let bytes: u64 = gone.iter().map(|e| e.bytes).sum();
            let mut line = format!(
                "Emptied the trash: {}, {}",
                plural(gone.len(), "item"),
                fmt_bytes(bytes)
            );
            if folders > 0 {
                line.push_str(&format!(", and {} not listed", plural(folders, "folder")));
            }
            let names: Vec<String> = gone.iter().map(|e| e.title.clone()).collect();
            let n = names.len();
            self.log_with("library.trash_emptied", &line, names, n)
                .await;
        }
        Ok(TrashDone { id: 0, warnings })
    }

    /// Starts [`Self::empty`] as the job. Answers with the job as started.
    pub async fn start_empty(self: &Arc<Self>) -> Result<WorkStatus, String> {
        let bin = self.cfg.bin.clone();
        let total = tokio::task::spawn_blocking({
            let bin = bin.clone();
            move || bin.to_empty()
        })
        .await
        .map_err(|_| "The request was interrupted".to_owned())?;
        let running = bin.begin(JOBS[1], total)?;
        let started = bin.job();
        let me = self.clone();
        tokio::spawn(async move {
            let _running = running;
            let _w = me.cfg.bin.writing.lock().await;
            if let Err(why) = me.empty_locked(true).await {
                me.cfg.bin.failed(why);
            }
            me.cfg.bin.wind_down();
            me.cfg.bin.summarize_as("Deleted", ("item", "items"), None);
        });
        Ok(started)
    }

    /// Puts the files of an unlisted numbered folder back where they were.
    pub async fn restore_ghost(&self, name: String) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        let bin = self.cfg.bin.clone();
        let n = {
            let name = name.clone();
            tokio::task::spawn_blocking(move || bin.restore_ghost(&name))
                .await
                .map_err(|_| "The request was interrupted".to_owned())??
        };
        self.rescan();
        self.log(
            "library.trash_ghost_restored",
            &format!(
                "Put back {} from the trash folder {name}",
                plural(n, "file")
            ),
        )
        .await;
        Ok(TrashDone::default())
    }

    /// Deletes an unlisted item of the trash folder for good.
    pub async fn delete_ghost(&self, name: String) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.single().await?;
        let bin = self.cfg.bin.clone();
        {
            let name = name.clone();
            tokio::task::spawn_blocking(move || bin.delete_ghost(&name))
                .await
                .map_err(|_| "The request was interrupted".to_owned())??;
        }
        self.log(
            "library.trash_ghost_deleted",
            &format!("Deleted {name} from the trash folder, for good"),
        )
        .await;
        Ok(TrashDone::default())
    }
}
