//! Removing an album: its files move to [`TRASH_DIR`] inside the music folder and stay there
//! until the trash is emptied. See docs/ARCHITECTURE.md, "Album trash".

mod bin;
pub mod migrate;
mod plan;

use std::sync::Arc;

use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::{RemovePreview, TrashDone, TrashList};
use tonearm_proto::{Rating, Severity, Source};

use crate::engine::activity::NewEntry;
use crate::library;
use crate::ratings::Ratings;
use crate::tidy::files;

pub use bin::{Bin, FILE_NAME, MAX_ENTRIES, Running, Saved, Song, TRASH_DIR};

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
        if let Some(a) = &self.cfg.activity {
            a.log(NewEntry::new(
                Severity::Info,
                Source::Library,
                code,
                message,
            ))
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
        let _w = self.cfg.bin.writing.lock().await;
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

    /// Puts an album back where it was, with its rating and Lidarr monitoring.
    pub async fn restore(&self, id: u64) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.writing.lock().await;
        let bin = self.cfg.bin.clone();
        let entry = tokio::task::spawn_blocking(move || bin.restore_album(id))
            .await
            .map_err(|_| "The request was interrupted".to_owned())??;
        if entry.kind == bin::Kind::Song {
            self.rescan();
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
        self.rescan();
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

    /// Deletes everything listed in the trash, for good.
    pub async fn empty(&self) -> Result<TrashDone, String> {
        let _w = self.cfg.bin.writing.lock().await;
        let (gone, warnings) = self.cfg.bin.empty().await?;
        if !gone.is_empty() {
            let bytes: u64 = gone.iter().map(|e| e.bytes).sum();
            self.log(
                "library.trash_emptied",
                &format!(
                    "Emptied the trash: {} items, {}",
                    gone.len(),
                    fmt_bytes(bytes)
                ),
            )
            .await;
        }
        Ok(TrashDone { id: 0, warnings })
    }
}
