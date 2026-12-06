//! The server side of the updater: the release list (cached, checked on a schedule), the
//! downloads and checks before an install, and the helper's progress mirrored to the
//! interface. See [`super`] for the privilege split.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tokio::time::Instant;
use tonearm_proto::setting;
use tonearm_proto::update::{Job, JobAction, Stage, UpdateState, compare};

use super::github::{self, Client, Listed};
use super::verify::{ReleaseFiles, TrustedKey, verify_release};
use super::{
    HelperStatus, MAX_BINARY_BYTES, MAX_SUMS_BYTES, REQUEST_FILE, Request, STAGED_DIR, now_s,
    staged_names, write_atomic,
};
use crate::settings::Settings;

/// The cached release list (in the state directory).
pub const CACHE_FILE: &str = "update-cache.json";
/// A "check now" inside this long after the last one reuses its answer.
pub const CHECK_COOLDOWN: Duration = Duration::from_secs(30);
/// The release list request.
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
/// All four downloads of an install.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// How old a finished job reported by the helper may be and still be shown.
const SHOW_FINISHED_FOR: u64 = 30 * 60;

/// How the updater is set up.
#[derive(Debug, Clone)]
pub struct UpdaterConfig {
    /// Where the cache, the request, the staged release and the helper's status live;
    /// `None` keeps everything in memory and never installs (tests of other parts).
    pub state_dir: Option<PathBuf>,
    /// The release list (`[update] api_url`, GitHub's by default).
    pub api_url: String,
    /// Tests only: connect here whatever the host name.
    pub connect_to: Option<SocketAddr>,
    /// The release key; `None` refuses every install.
    pub key: Option<TrustedKey>,
    /// The running version.
    pub current: String,
    /// Delay before the first scheduled check after a start.
    pub first_check_after: Duration,
    /// How long the helper may take to pick a request up.
    pub helper_timeout: Duration,
    /// How often the helper's status is read while a job runs.
    pub poll_every: Duration,
}

impl UpdaterConfig {
    pub fn new(state_dir: Option<PathBuf>, api_url: String, key: Option<TrustedKey>) -> Self {
        Self {
            state_dir,
            api_url,
            connect_to: None,
            key,
            current: env!("CARGO_PKG_VERSION").to_owned(),
            first_check_after: Duration::from_secs(120),
            helper_timeout: Duration::from_secs(60),
            poll_every: Duration::from_millis(700),
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Cache {
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    checked_at: Option<u64>,
    #[serde(default)]
    listed: Vec<Listed>,
}

struct Inner {
    cache: Cache,
    /// When the last check (scheduled or asked for) started.
    last_check: Option<Instant>,
    /// A request handed to the helper and not yet picked up: when, and for which version.
    waiting_since: Option<(Instant, u64)>,
}

/// The updater. Cheap to share (`Arc`).
pub struct Updater {
    cfg: UpdaterConfig,
    client: Client,
    settings: Arc<Settings>,
    state: watch::Sender<UpdateState>,
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for Updater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Updater").finish_non_exhaustive()
    }
}

impl Updater {
    /// Loads the cache and the helper's status and starts the schedule (needs a runtime).
    pub fn start(cfg: UpdaterConfig, settings: Arc<Settings>) -> Arc<Self> {
        let cache: Cache = cfg
            .state_dir
            .as_ref()
            .and_then(|d| std::fs::read(d.join(CACHE_FILE)).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        let state = UpdateState {
            current: cfg.current.clone(),
            releases: cache.listed.iter().map(|l| l.release.clone()).collect(),
            checked_at: cache.checked_at,
            ..UpdateState::default()
        };
        let (state, _) = watch::channel(state);
        let updater = Arc::new(Self {
            client: Client {
                api_url: cfg.api_url.clone(),
                connect_to: cfg.connect_to,
            },
            cfg,
            settings,
            state,
            inner: Mutex::new(Inner {
                cache,
                last_check: None,
                waiting_since: None,
            }),
        });
        updater.refresh_helper();
        if updater.cfg.state_dir.is_some() {
            tokio::spawn(schedule(Arc::downgrade(&updater)));
        }
        updater
    }

    /// The state for the interface; fires on every change.
    pub fn subscribe(&self) -> watch::Receiver<UpdateState> {
        self.state.subscribe()
    }

    pub fn state(&self) -> UpdateState {
        self.state.borrow().clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn set(&self, f: impl FnOnce(&mut UpdateState)) {
        self.state.send_modify(f);
    }

    fn job_running(&self) -> bool {
        self.state
            .borrow()
            .job
            .as_ref()
            .is_some_and(|j| !j.stage.finished())
    }

    /// "Check now": starts a check unless one ran in the last [`CHECK_COOLDOWN`] (then the
    /// last answer stands) or one is running.
    pub fn check_now(self: &Arc<Self>) {
        {
            let inner = self.lock();
            if inner
                .last_check
                .is_some_and(|t| t.elapsed() < CHECK_COOLDOWN)
            {
                return;
            }
        }
        if self.state.borrow().checking {
            return;
        }
        let me = self.clone();
        tokio::spawn(async move { me.check().await });
    }

    /// Fetches the release list (a `304` keeps the cached one).
    pub async fn check(&self) {
        let etag = {
            let mut inner = self.lock();
            inner.last_check = Some(Instant::now());
            inner.cache.etag.clone()
        };
        self.set(|s| s.checking = true);
        let url = format!("{}?per_page={}", self.cfg.api_url, github::PER_PAGE);
        let mut headers = vec![
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ];
        if let Some(e) = etag.as_deref() {
            headers.push(("If-None-Match", e));
        }
        let result = self
            .client
            .get(
                &url,
                &headers,
                github::MAX_LIST_BYTES,
                LIST_TIMEOUT,
                |_, _| {},
            )
            .await
            .and_then(|f| match f.status {
                304 => Ok(None),
                _ => github::parse_list(&f.body).map(|l| Some((l, f.etag))),
            });
        let now = now_s();
        match result {
            Ok(fresh) => {
                let releases = {
                    let mut inner = self.lock();
                    if let Some((listed, etag)) = fresh {
                        inner.cache.listed = listed;
                        inner.cache.etag = etag;
                    }
                    inner.cache.checked_at = Some(now);
                    self.save_cache(&inner.cache);
                    inner
                        .cache
                        .listed
                        .iter()
                        .map(|l| l.release.clone())
                        .collect()
                };
                self.set(|s| {
                    s.releases = releases;
                    s.checked_at = Some(now);
                    s.checking = false;
                    s.error = None;
                });
                tracing::info!("update check: {}", self.summary());
            }
            Err(e) => {
                tracing::warn!(error = %e, "update check failed");
                self.set(|s| {
                    s.checking = false;
                    s.error = Some(e);
                });
            }
        }
    }

    fn summary(&self) -> String {
        match self.newest_stable() {
            Some(v) => format!("{v} available (running {})", self.cfg.current),
            None => format!("up to date ({})", self.cfg.current),
        }
    }

    /// The newest installable stable release newer than the running version.
    fn newest_stable(&self) -> Option<String> {
        let s = self.state.borrow();
        s.releases
            .iter()
            .filter(|r| !r.prerelease && r.installable)
            .find(|r| compare(&r.version, &self.cfg.current) == Some(std::cmp::Ordering::Greater))
            .map(|r| r.version.clone())
    }

    fn save_cache(&self, cache: &Cache) {
        let Some(dir) = &self.cfg.state_dir else {
            return;
        };
        match serde_json::to_vec(cache) {
            Ok(json) => {
                if let Err(e) = write_atomic(&dir.join(CACHE_FILE), &json, 0o600) {
                    tracing::warn!(error = %e, "cannot keep the release list");
                }
            }
            Err(e) => tracing::warn!(error = %e, "cannot keep the release list"),
        }
    }

    /// Reads the helper's status into the state: whether it is set up, the version kept for a
    /// rollback, and the job it reports.
    pub fn refresh_helper(&self) {
        let Some(dir) = &self.cfg.state_dir else {
            return;
        };
        let status = HelperStatus::read(dir);
        let waiting = self.lock().waiting_since;
        self.set(|s| {
            s.helper = status.is_some();
            s.previous = status.as_ref().and_then(|h| h.previous.clone());
            let Some(job) = status
                .as_ref()
                .and_then(|h| h.job.clone().map(|j| (j, h.at)))
            else {
                return;
            };
            let (job, at) = job;
            // A report older than the request being waited for is the previous job's.
            if let Some((_, asked_at)) = waiting
                && at < asked_at
            {
                return;
            }
            let ours = match &s.job {
                // The server's own steps: the helper has not been asked yet.
                Some(cur) if matches!(cur.stage, Stage::Downloading | Stage::Verifying) => false,
                // Waiting, or the helper's steps: its report about this job replaces them.
                Some(cur) if !cur.stage.finished() => cur.version == job.version,
                // After a restart: show what the helper did, for a while.
                _ => now_s().saturating_sub(at) < SHOW_FINISHED_FOR || !job.stage.finished(),
            };
            if ours && s.job.as_ref() != Some(&job) {
                s.job = Some(job);
            }
        });
        let picked_up = self
            .state
            .borrow()
            .job
            .as_ref()
            .is_some_and(|j| j.stage != Stage::Waiting);
        if picked_up {
            self.lock().waiting_since = None;
        }
    }

    /// Starts installing `version` (from the release list). The error is meant for the user.
    pub fn install(self: &Arc<Self>, version: &str) -> Result<(), String> {
        let Some(dir) = self.cfg.state_dir.clone() else {
            return Err("Installing is not available here".into());
        };
        if self.job_running() {
            return Err("An update is already running".into());
        }
        if version == self.cfg.current {
            return Err(format!("{version} is already installed"));
        }
        let listed = {
            let inner = self.lock();
            inner
                .cache
                .listed
                .iter()
                .find(|l| l.release.version == version)
                .cloned()
        };
        let Some(listed) = listed else {
            return Err(format!(
                "{version} is not in the release list: check for updates first"
            ));
        };
        let Some(assets) = listed.assets else {
            return Err(format!("{version} has no signed files to install"));
        };
        self.set(|s| {
            s.job = Some(Job {
                action: JobAction::Install,
                version: version.to_owned(),
                stage: Stage::Downloading,
                done: 0,
                total: 0,
                message: None,
            });
        });
        let me = self.clone();
        let version = version.to_owned();
        tokio::spawn(async move {
            let result = me.download_and_hand_over(&dir, &version, &assets).await;
            if let Err(message) = result {
                tracing::warn!(%version, %message, "update not installed");
                me.set_stage(Stage::Failed, Some(message));
            }
        });
        Ok(())
    }

    fn set_stage(&self, stage: Stage, message: Option<String>) {
        self.set(|s| {
            if let Some(j) = &mut s.job {
                j.stage = stage;
                j.message = message;
            }
        });
    }

    async fn download_and_hand_over(
        &self,
        dir: &Path,
        version: &str,
        assets: &github::Assets,
    ) -> Result<(), String> {
        let get = |url: String, max: usize| {
            let me = self;
            async move {
                let mut last = 0u64;
                let f = me
                    .client
                    .get(
                        &url,
                        &[("Accept", "application/octet-stream")],
                        max,
                        DOWNLOAD_TIMEOUT,
                        |done, total| {
                            // About every 256 KiB, and at the end.
                            if max == MAX_BINARY_BYTES
                                && (done >= last + 256 * 1024 || (total > 0 && done >= total))
                            {
                                last = done;
                                me.set(|s| {
                                    if let Some(j) = &mut s.job {
                                        j.done = done;
                                        j.total = total;
                                    }
                                });
                            }
                        },
                    )
                    .await
                    .map_err(|e| format!("Download failed: {e}"))?;
                Ok::<_, String>(f.body)
            }
        };
        let sig = super::verify::MAX_SIG_BYTES;
        let files = ReleaseFiles {
            binary_sig: get(assets.binary_sig.clone(), sig).await?,
            sums: get(assets.sums.clone(), MAX_SUMS_BYTES).await?,
            sums_sig: get(assets.sums_sig.clone(), sig).await?,
            binary: get(assets.binary.clone(), MAX_BINARY_BYTES).await?,
        };
        self.set_stage(Stage::Verifying, None);
        let Some(key) = &self.cfg.key else {
            return Err(
                "This installation has no Tonearm release key, so nothing can be verified: re-run the installer"
                    .into(),
            );
        };
        verify_release(key, version, &files)?;
        if HelperStatus::read(dir).is_none() {
            return Err(
                "Downloaded and verified, but the installer helper is not set up on this machine: re-run the installer (see docs/DEPLOYMENT.md)"
                    .into(),
            );
        }
        self.stage(dir, version, &files)
            .map_err(|e| format!("Cannot hand the release to the installer: {e}"))?;
        self.request(dir, Request::Install(version.to_owned()))
    }

    /// Writes the four files to `<state>/update-staged/` for the helper.
    fn stage(&self, dir: &Path, version: &str, files: &ReleaseFiles) -> std::io::Result<()> {
        let staged = dir.join(STAGED_DIR);
        let _ = std::fs::remove_dir_all(&staged);
        let mut b = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt as _;
            b.mode(0o700);
        }
        b.create(&staged)?;
        let [bin, bin_sig, sums, sums_sig] = staged_names(version);
        for (name, data) in [
            (bin, &files.binary),
            (bin_sig, &files.binary_sig),
            (sums, &files.sums),
            (sums_sig, &files.sums_sig),
        ] {
            write_atomic(&staged.join(name), data, 0o600)?;
        }
        Ok(())
    }

    /// Writes the request the helper's path unit waits for, then waits for the pickup.
    fn request(&self, dir: &Path, request: Request) -> Result<(), String> {
        self.lock().waiting_since = Some((Instant::now(), now_s()));
        write_atomic(&dir.join(REQUEST_FILE), request.to_line().as_bytes(), 0o600)
            .map_err(|e| format!("Cannot ask the installer helper: {e}"))?;
        self.set_stage(Stage::Waiting, None);
        Ok(())
    }

    /// Puts back the version the helper kept. The error is meant for the user.
    pub fn rollback(self: &Arc<Self>) -> Result<(), String> {
        let Some(dir) = self.cfg.state_dir.clone() else {
            return Err("Rolling back is not available here".into());
        };
        if self.job_running() {
            return Err("An update is already running".into());
        }
        self.refresh_helper();
        let Some(previous) = self.state.borrow().previous.clone() else {
            return Err("There is no previous version to roll back to".into());
        };
        self.set(|s| {
            s.job = Some(Job {
                action: JobAction::Rollback,
                version: previous,
                stage: Stage::Waiting,
                done: 0,
                total: 0,
                message: None,
            });
        });
        let r = self.request(&dir, Request::Rollback);
        if let Err(e) = &r {
            self.set_stage(Stage::Failed, Some(e.clone()));
        }
        r
    }

    /// One round of the schedule: mirror the helper, give up on a request nobody picked up,
    /// check when due, install by itself when that is on.
    async fn tick(self: &Arc<Self>, check_due_from: Instant) {
        self.refresh_helper();
        let expired = self
            .lock()
            .waiting_since
            .is_some_and(|(t, _)| t.elapsed() > self.cfg.helper_timeout);
        if expired {
            self.lock().waiting_since = None;
            if let Some(dir) = &self.cfg.state_dir {
                let _ = std::fs::remove_file(dir.join(REQUEST_FILE));
            }
            self.set_stage(
                Stage::Failed,
                Some("The installer helper did not start: re-run the installer (tonearm-update.path)".into()),
            );
        }
        if Instant::now() < check_due_from || self.settings.get(setting::UPDATE_CHECK) == "off" {
            return;
        }
        let hours: u64 = self
            .settings
            .get(setting::UPDATE_INTERVAL_H)
            .parse()
            .unwrap_or(24);
        let due = self
            .state
            .borrow()
            .checked_at
            .is_none_or(|t| now_s().saturating_sub(t) >= hours * 3600);
        if !due || self.state.borrow().checking {
            return;
        }
        self.check().await;
        if self.settings.get(setting::UPDATE_AUTO_INSTALL) == "on" {
            self.auto_install();
        }
    }

    /// Installs the newest stable release, unless the helper already failed or rolled it back.
    fn auto_install(self: &Arc<Self>) {
        let Some(version) = self.newest_stable() else {
            return;
        };
        if !self.state.borrow().helper || self.job_running() {
            return;
        }
        // The helper's report of the last job stays until the next one: a version it failed
        // to install or rolled back is not tried again by itself.
        let tried = self
            .cfg
            .state_dir
            .as_deref()
            .and_then(HelperStatus::read)
            .and_then(|h| h.job)
            .is_some_and(|j| {
                j.version == version && matches!(j.stage, Stage::Failed | Stage::RolledBack)
            });
        if tried {
            return;
        }
        tracing::info!(%version, "installing the new release by itself (automatic installs are on)");
        if let Err(e) = self.install(&version) {
            tracing::warn!(error = %e, "automatic install not started");
        }
    }
}

/// The schedule: a tick every `poll_every` while a job runs, else every few seconds.
async fn schedule(updater: std::sync::Weak<Updater>) {
    let Some(first) = updater
        .upgrade()
        .map(|u| Instant::now() + u.cfg.first_check_after)
    else {
        return;
    };
    loop {
        let Some(u) = updater.upgrade() else { return };
        u.tick(first).await;
        let pause = if u.job_running() {
            u.cfg.poll_every
        } else {
            Duration::from_secs(5)
        };
        drop(u);
        tokio::time::sleep(pause).await;
    }
}
