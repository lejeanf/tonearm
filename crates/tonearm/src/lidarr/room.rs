use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};

use tokio::sync::watch;

use super::LidarrError;
use crate::space::Disk;
use crate::util::{lock, now_ms};

const PAUSED: &str = "New downloads are paused: the disk is almost full, and the last 2 GB (5 % of a smaller disk) are kept free. Requests wait, and start by themselves once there is room.";
const REFUSED: &str = "nothing new is downloaded while the disk is almost full: the last 2 GB (5 % of a smaller disk) are kept free. Free some space, then try again";

pub(super) struct Room {
    music: PathBuf,
    given: Option<watch::Receiver<Disk>>,
    paused: Mutex<bool>,
    held_ms: AtomicU64,
}

impl Room {
    pub(super) fn new(music: PathBuf, given: Option<watch::Receiver<Disk>>) -> Self {
        Self {
            music,
            given,
            paused: Mutex::new(false),
            held_ms: AtomicU64::new(now_ms()),
        }
    }

    async fn disk(&self, dir: &Path) -> Option<Disk> {
        if let Some(given) = &self.given {
            return Some(*given.borrow());
        }
        let dir = dir.to_owned();
        tokio::task::spawn_blocking(move || crate::space::disk(&dir))
            .await
            .ok()
            .flatten()
    }

    pub(super) async fn look(&self) -> Result<(), LidarrError> {
        let disk = self.disk(&self.music).await;
        let held = {
            let mut paused = lock(&self.paused);
            *paused = disk.is_some_and(|d| if *paused { !d.is_roomy() } else { d.is_low() });
            *paused
        };
        if held {
            self.held_ms.store(now_ms(), Ordering::Relaxed);
            return Err(LidarrError::Invalid(REFUSED.to_owned()));
        }
        Ok(())
    }

    pub(super) async fn look_at(&self, dir: &Path) -> Result<(), LidarrError> {
        self.look().await?;
        if self.disk(dir).await.is_some_and(Disk::is_low) {
            return Err(LidarrError::Invalid(REFUSED.to_owned()));
        }
        Ok(())
    }

    pub(super) fn paused(&self) -> String {
        if *lock(&self.paused) {
            PAUSED.to_owned()
        } else {
            String::new()
        }
    }

    pub(super) fn held_ms(&self) -> u64 {
        self.held_ms.load(Ordering::Relaxed)
    }
}
