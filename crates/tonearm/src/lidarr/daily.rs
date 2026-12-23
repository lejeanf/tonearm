use std::future::Future;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::util::lock;

pub(super) struct Daily<T> {
    file: Option<PathBuf>,
    slot: Mutex<Option<T>>,
    busy: AtomicBool,
}

impl<T: Default + DeserializeOwned> Daily<T> {
    pub(super) fn new(file: Option<PathBuf>) -> Self {
        Self {
            file,
            slot: Mutex::new(None),
            busy: AtomicBool::new(false),
        }
    }

    pub(super) fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        f(lock(&self.slot).get_or_insert_with(|| {
            self.file
                .as_deref()
                .map(crate::fsutil::load_json)
                .unwrap_or_default()
        }))
    }

    pub(super) fn get_or_refresh<F>(
        self: &Arc<Self>,
        stale: impl FnOnce(&T) -> bool,
        make: impl FnOnce() -> F,
    ) -> T
    where
        T: Clone + Serialize + Send + 'static,
        F: Future<Output = Option<T>> + Send + 'static,
    {
        let (held, due) = self.with(|v| (v.clone(), stale(v)));
        if due
            && self
                .busy
                .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
                .is_ok()
        {
            let daily = self.clone();
            let made = make();
            tokio::spawn(async move {
                if let Some(v) = made.await {
                    if let Some(file) = &daily.file {
                        let _ = crate::fsutil::save_json(file, &v, 0o644);
                    }
                    *lock(&daily.slot) = Some(v);
                }
                daily.busy.store(false, Ordering::SeqCst);
            });
        }
        held
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    async fn settled(daily: &Daily<u32>) {
        while daily.busy.load(Ordering::SeqCst) {
            tokio::task::yield_now().await;
        }
    }

    fn refresh(daily: &Arc<Daily<u32>>, to: Option<u32>) -> u32 {
        daily.get_or_refresh(|_| true, move || async move { to })
    }

    #[tokio::test]
    async fn the_file_is_replaced_whole_never_rewritten_in_place() {
        let dir = TempDir::new("daily-atomic");
        let file = dir.join("c.json");
        std::fs::write(&file, "1").unwrap();
        std::fs::hard_link(&file, dir.join("before.json")).unwrap();
        let daily = Arc::new(Daily::new(Some(file.clone())));
        assert_eq!(refresh(&daily, Some(2)), 1);
        settled(&daily).await;
        assert_eq!(daily.with(|v| *v), 2);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "2");
        assert_eq!(
            std::fs::read_to_string(dir.join("before.json")).unwrap(),
            "1"
        );
    }

    #[tokio::test]
    async fn a_failed_write_still_serves_the_new_value() {
        let dir = TempDir::new("daily-blocked");
        std::fs::write(dir.join("not-a-folder"), "kept").unwrap();
        let daily = Arc::new(Daily::new(Some(dir.join("not-a-folder/c.json"))));
        refresh(&daily, Some(7));
        settled(&daily).await;
        assert_eq!(daily.with(|v| *v), 7);
        assert_eq!(
            std::fs::read_to_string(dir.join("not-a-folder")).unwrap(),
            "kept"
        );
    }

    #[tokio::test]
    async fn one_refresh_runs_at_a_time_and_only_when_stale() {
        let daily: Arc<Daily<u32>> = Arc::new(Daily::new(None));
        let fresh = daily.get_or_refresh(|_| false, || async { Some(1) });
        assert_eq!((fresh, daily.busy.load(Ordering::SeqCst)), (0, false));
        let (release, held) = tokio::sync::oneshot::channel::<()>();
        daily.get_or_refresh(
            |_| true,
            || async move {
                let _ = held.await;
                Some(3)
            },
        );
        refresh(&daily, Some(4));
        release.send(()).unwrap();
        settled(&daily).await;
        assert_eq!(daily.with(|v| *v), 3);
        refresh(&daily, None);
        settled(&daily).await;
        assert_eq!(daily.with(|v| *v), 3);
        refresh(&daily, Some(5));
        settled(&daily).await;
        assert_eq!(daily.with(|v| *v), 5);
    }
}
