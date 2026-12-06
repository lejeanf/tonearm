//! The root installer helper: `tonearm update-apply`, run by `tonearm-update.service` (see
//! the module docs of [`super`]). Without a request it only (re)writes the status file, which
//! is how the installer tells the server that the helper is set up.
//!
//! An install: read the staged release without following links, check it against the
//! helper's own key, keep the running binary aside, swap the new one in with a rename,
//! restart the service, wait for `/api/health` to report the new version, and on failure put
//! the kept binary back and restart again. A rollback swaps the kept previous binary in the
//! same way. The previous binary only changes after a healthy switch, so a failed install
//! never loses the version to roll back to.

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use tonearm_proto::update::{Job, JobAction, Stage, Version};
use tonearm_proto::{Health, HealthStatus};

use super::verify::{ReleaseFiles, TrustedKey, verify_release};
use super::{
    HelperStatus, MAX_BINARY_BYTES, MAX_SUMS_BYTES, REQUEST_FILE, Request, STAGED_DIR, STATUS_FILE,
    now_s, read_limited, staged_names, write_atomic,
};
use crate::net::http as net;

/// The helper's own directory: the kept binary and its version (root only).
pub const KEEP_DIR: &str = "/var/lib/tonearm-update";
/// The installed server binary.
pub const BIN: &str = "/usr/local/bin/tonearm";
const PREVIOUS: &str = "tonearm.previous";
const PREVIOUS_VERSION: &str = "previous-version";
/// The running binary while a switch is checked.
const ASIDE: &str = "tonearm.aside";
/// How long the new version has to answer healthy.
pub const HEALTH_TIMEOUT: Duration = Duration::from_secs(60);

/// What the helper works on.
pub struct Helper {
    /// The installed binary (`/usr/local/bin/tonearm`).
    pub bin: PathBuf,
    /// Root-only: the kept binary.
    pub keep_dir: PathBuf,
    /// The server's state directory: request, staged files, status.
    pub state_dir: PathBuf,
    /// The version of the installed binary (this helper's own).
    pub current: String,
    /// The release key; `None` refuses every install (a rollback needs none).
    pub key: Option<TrustedKey>,
    /// `/api/health` of the service.
    pub health: SocketAddr,
    pub health_timeout: Duration,
    /// Restarts the service (`systemctl restart tonearm.service`).
    pub restart: Box<dyn Fn() -> Result<(), String> + Send + Sync>,
}

/// The health address for a bind address: a wildcard bind is reached through loopback.
pub fn health_addr(bind: SocketAddr) -> SocketAddr {
    let ip = match bind.ip() {
        std::net::IpAddr::V4(v4) if v4.is_unspecified() => std::net::Ipv4Addr::LOCALHOST.into(),
        std::net::IpAddr::V6(v6) if v6.is_unspecified() => std::net::Ipv6Addr::LOCALHOST.into(),
        ip => ip,
    };
    SocketAddr::new(ip, bind.port())
}

/// `systemctl restart tonearm.service`.
pub fn systemctl_restart() -> Result<(), String> {
    let status = std::process::Command::new("systemctl")
        .args(["restart", "--no-block", "tonearm.service"])
        .status()
        .map_err(|e| format!("cannot run systemctl: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("systemctl restart failed ({status})"))
    }
}

impl Helper {
    /// Runs the pending request, if any, and always leaves a fresh status file. The exit
    /// status of `tonearm update-apply` is the `Err` (logged to the journal).
    pub async fn run(&self) -> Result<(), String> {
        let request_path = self.state_dir.join(REQUEST_FILE);
        let raw = match read_limited(&request_path, 256) {
            Ok(r) => Some(r),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(Vec::new()),
        };
        // Gone before anything else: whatever happens, the path unit does not fire again.
        let _ = std::fs::remove_file(&request_path);
        let Some(raw) = raw else {
            self.write_status(None)?;
            return Ok(());
        };
        let Some(request) = Request::parse(&raw) else {
            let job = Job {
                action: JobAction::Install,
                version: String::new(),
                stage: Stage::Failed,
                done: 0,
                total: 0,
                message: Some("The installer helper got a request it does not understand".into()),
            };
            self.write_status(Some(job))?;
            return Err("invalid request".into());
        };
        let result = match &request {
            Request::Install(v) => self.install(v).await,
            Request::Rollback => self.rollback().await,
        };
        // The staged files are not needed any more (and are large).
        let _ = std::fs::remove_dir_all(self.state_dir.join(STAGED_DIR));
        result
    }

    fn previous(&self) -> Option<String> {
        if !self.keep_dir.join(PREVIOUS).is_file() {
            return None;
        }
        let text = std::fs::read_to_string(self.keep_dir.join(PREVIOUS_VERSION)).ok()?;
        let v = text.trim();
        Version::parse(v).is_some().then(|| v.to_owned())
    }

    fn write_status(&self, job: Option<Job>) -> Result<(), String> {
        let status = HelperStatus {
            helper: 1,
            previous: self.previous(),
            job,
            at: now_s(),
        };
        let json = serde_json::to_vec_pretty(&status).map_err(|e| e.to_string())?;
        write_atomic(&self.state_dir.join(STATUS_FILE), &json, 0o644)
            .map_err(|e| format!("cannot write the status: {e}"))
    }

    fn step(&self, action: JobAction, version: &str, stage: Stage, message: Option<String>) {
        let job = Job {
            action,
            version: version.to_owned(),
            stage,
            done: 0,
            total: 0,
            message,
        };
        if let Err(e) = self.write_status(Some(job)) {
            tracing::warn!(%e, "cannot report the update step");
        }
    }

    fn fail(&self, action: JobAction, version: &str, message: String) -> Result<(), String> {
        self.step(action, version, Stage::Failed, Some(message.clone()));
        Err(message)
    }

    async fn install(&self, version: &str) -> Result<(), String> {
        let action = JobAction::Install;
        self.step(action, version, Stage::Installing, None);
        if version == self.current {
            return self.fail(action, version, format!("{version} is already installed"));
        }
        let Some(key) = &self.key else {
            return self.fail(
                action,
                version,
                "This machine has no Tonearm release key: re-run the installer".into(),
            );
        };
        let files = match self.read_staged(version) {
            Ok(f) => f,
            Err(e) => return self.fail(action, version, e),
        };
        if let Err(e) = verify_release(key, version, &files) {
            return self.fail(action, version, format!("Not installed: {e}"));
        }
        self.switch(action, version, &files.binary).await
    }

    async fn rollback(&self) -> Result<(), String> {
        let action = JobAction::Rollback;
        let Some(version) = self.previous() else {
            return self.fail(
                action,
                "",
                "There is no previous version to roll back to".into(),
            );
        };
        self.step(action, &version, Stage::Installing, None);
        let binary = match read_limited(&self.keep_dir.join(PREVIOUS), MAX_BINARY_BYTES) {
            Ok(b) => b,
            Err(e) => {
                return self.fail(
                    action,
                    &version,
                    format!("cannot read the previous version: {e}"),
                );
            }
        };
        self.switch(action, &version, &binary).await
    }

    fn read_staged(&self, version: &str) -> Result<ReleaseFiles, String> {
        let dir = self.state_dir.join(STAGED_DIR);
        // The directory itself must not be a link to somewhere else.
        match std::fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            _ => return Err("the downloaded release is missing".into()),
        }
        let [bin, bin_sig, sums, sums_sig] = staged_names(version);
        let read = |name: &str, max: usize| {
            read_limited(&dir.join(name), max).map_err(|e| {
                if e.kind() == std::io::ErrorKind::NotFound {
                    format!("{name} is missing from the downloaded release")
                } else {
                    format!("cannot read {name}: {e}")
                }
            })
        };
        Ok(ReleaseFiles {
            binary: read(&bin, MAX_BINARY_BYTES)?,
            binary_sig: read(&bin_sig, super::verify::MAX_SIG_BYTES)?,
            sums: read(&sums, MAX_SUMS_BYTES)?,
            sums_sig: read(&sums_sig, super::verify::MAX_SIG_BYTES)?,
        })
    }

    /// Puts `binary` in place, restarts, checks health; rolls back on failure. On success the
    /// version that ran before becomes the one to roll back to (after a rollback, the two
    /// swap places).
    async fn switch(&self, action: JobAction, version: &str, binary: &[u8]) -> Result<(), String> {
        let running = match read_limited(&self.bin, MAX_BINARY_BYTES) {
            Ok(b) => b,
            Err(e) => {
                return self.fail(
                    action,
                    version,
                    format!("cannot read the installed binary: {e}"),
                );
            }
        };
        if let Err(e) = write_atomic(&self.keep_dir.join(ASIDE), &running, 0o700) {
            return self.fail(
                action,
                version,
                format!("cannot keep the installed binary: {e}"),
            );
        }
        if let Err(e) = self.put_binary(binary) {
            return self.fail(action, version, format!("cannot replace the binary: {e}"));
        }
        self.step(action, version, Stage::Restarting, None);
        let healthy = match (self.restart)() {
            Ok(()) => {
                self.step(action, version, Stage::HealthCheck, None);
                self.wait_healthy(version).await
            }
            Err(e) => Err(e),
        };
        match healthy {
            Ok(()) => {
                if let Err(e) = self.keep_aside_as_previous(&self.current) {
                    tracing::warn!(%e, "the new version runs, but the previous one was not kept");
                }
                self.step(action, version, Stage::Done, None);
                Ok(())
            }
            Err(why) => {
                tracing::warn!(%why, version, "the new version is unhealthy: rolling back");
                if let Err(e) = self.put_binary(&running) {
                    return self.fail(
                        action,
                        version,
                        format!("{why}; putting the previous binary back failed too: {e}"),
                    );
                }
                let _ = std::fs::remove_file(self.keep_dir.join(ASIDE));
                let restarted = (self.restart)();
                let back = match restarted {
                    Ok(()) => self.wait_healthy(&self.current).await,
                    Err(e) => Err(e),
                };
                let message = match back {
                    Ok(()) => format!(
                        "{version} did not start correctly ({why}); {} is back",
                        self.current
                    ),
                    Err(e) => format!(
                        "{version} did not start correctly ({why}); {} was put back but is not healthy either ({e})",
                        self.current
                    ),
                };
                self.step(action, version, Stage::RolledBack, Some(message.clone()));
                Err(message)
            }
        }
    }

    /// The aside copy becomes the previous binary, labelled `version`.
    fn keep_aside_as_previous(&self, version: &str) -> Result<(), String> {
        std::fs::rename(self.keep_dir.join(ASIDE), self.keep_dir.join(PREVIOUS))
            .map_err(|e| e.to_string())?;
        write_atomic(
            &self.keep_dir.join(PREVIOUS_VERSION),
            format!("{version}\n").as_bytes(),
            0o600,
        )
        .map_err(|e| e.to_string())
    }

    /// Atomic replace: a new file next to the binary, then a rename over it (a running
    /// executable cannot be written, but it can be replaced).
    fn put_binary(&self, bytes: &[u8]) -> std::io::Result<()> {
        write_atomic(&self.bin, bytes, 0o755)
    }

    /// Polls `/api/health` until it reports `version`, healthy or degraded (MPD may be away).
    async fn wait_healthy(&self, version: &str) -> Result<(), String> {
        let deadline = tokio::time::Instant::now() + self.health_timeout;
        let mut last = "no answer".to_owned();
        while tokio::time::Instant::now() < deadline {
            match self.health_once().await {
                Ok(h)
                    if h.version == version
                        && matches!(h.status, HealthStatus::Ok | HealthStatus::Degraded) =>
                {
                    return Ok(());
                }
                Ok(h) => last = format!("version {} answered", h.version),
                Err(e) => last = e,
            }
            tokio::time::sleep(Duration::from_millis(500)).await;
        }
        Err(format!(
            "no healthy answer within {} s: {last}",
            self.health_timeout.as_secs()
        ))
    }

    async fn health_once(&self) -> Result<Health, String> {
        let target = net::Target::parse(&format!("http://{}/api/health", self.health))?;
        let fetch = async {
            let (head, body) = net::get(self.health, &target, net::Version::Http10, &[]).await?;
            if head.status != 200 {
                return Err(format!("HTTP {}", head.status));
            }
            let bytes = body.read(64 * 1024, |_| {}).await?;
            serde_json::from_slice::<Health>(&bytes).map_err(|e| e.to_string())
        };
        tokio::time::timeout(Duration::from_secs(3), fetch)
            .await
            .map_err(|_| "timed out".to_owned())?
    }
}

/// Root-only directory for the kept binary, created if missing.
pub fn ensure_keep_dir(dir: &Path) -> std::io::Result<()> {
    let mut b = std::fs::DirBuilder::new();
    b.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        b.mode(0o700);
    }
    b.create(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::update::verify::tests::test_key;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    struct Env {
        dir: PathBuf,
        helper: Helper,
        restarts: Arc<AtomicUsize>,
        /// The version the fake service reports: whatever `bin` holds says it.
        _server: tokio::task::JoinHandle<()>,
    }

    /// A fake service whose `/api/health` reports the version written in the installed
    /// "binary" (a fixture script `echo "tonearm X (test fixture)"`, or `bad` for a version
    /// that never answers healthy).
    async fn env(tag: &str) -> Env {
        let dir = std::env::temp_dir().join(format!("tonearm-apply-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for d in ["bin", "keep", "state"] {
            std::fs::create_dir_all(dir.join(d)).unwrap();
        }
        let bin = dir.join("bin/tonearm");
        std::fs::write(&bin, "#!/bin/sh\necho \"tonearm 0.1.0 (test fixture)\"\n").unwrap();
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let served = bin.clone();
        let server = tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = l.accept().await else {
                    return;
                };
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf).await;
                let text = std::fs::read_to_string(&served).unwrap_or_default();
                let version = text
                    .split("tonearm ")
                    .nth(1)
                    .and_then(|r| r.split(' ').next())
                    .unwrap_or("")
                    .to_owned();
                let resp = if text.contains("BROKEN") {
                    "HTTP/1.0 500 Oops\r\n\r\n".to_owned()
                } else {
                    let body = format!(r#"{{"status":"ok","version":"{version}","uptime_s":1}}"#);
                    format!(
                        "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                };
                let _ = s.write_all(resp.as_bytes()).await;
            }
        });
        let restarts = Arc::new(AtomicUsize::new(0));
        let r = restarts.clone();
        let helper = Helper {
            bin,
            keep_dir: dir.join("keep"),
            state_dir: dir.join("state"),
            current: "0.1.0".into(),
            key: Some(test_key()),
            health: addr,
            health_timeout: Duration::from_secs(2),
            restart: Box::new(move || {
                r.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        };
        Env {
            dir,
            helper,
            restarts,
            _server: server,
        }
    }

    fn stage(env: &Env, fixture: &str, version: &str) {
        let d = env.helper.state_dir.join(STAGED_DIR);
        std::fs::create_dir_all(&d).unwrap();
        for name in staged_names(version) {
            std::fs::copy(
                crate::update::verify::tests::fixtures()
                    .join(fixture)
                    .join(&name),
                d.join(&name),
            )
            .unwrap();
        }
        std::fs::write(
            env.helper.state_dir.join(REQUEST_FILE),
            Request::Install(version.into()).to_line(),
        )
        .unwrap();
    }

    fn status(env: &Env) -> HelperStatus {
        HelperStatus::read(&env.helper.state_dir).unwrap()
    }

    fn installed(env: &Env) -> String {
        std::fs::read_to_string(&env.helper.bin).unwrap()
    }

    #[tokio::test]
    async fn without_a_request_it_only_reports_that_it_is_there() {
        let e = env("idle").await;
        e.helper.run().await.unwrap();
        let s = status(&e);
        assert_eq!((s.helper, s.previous, s.job), (1, None, None));
        assert_eq!(e.restarts.load(Ordering::SeqCst), 0);
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[tokio::test]
    async fn a_good_release_is_installed_and_the_old_one_kept() {
        let e = env("good").await;
        stage(&e, "v0.2.0", "0.2.0");
        e.helper.run().await.unwrap();
        assert!(installed(&e).contains("tonearm 0.2.0"));
        let s = status(&e);
        assert_eq!(s.previous.as_deref(), Some("0.1.0"));
        let job = s.job.unwrap();
        assert_eq!((job.stage, job.version.as_str()), (Stage::Done, "0.2.0"));
        assert_eq!(e.restarts.load(Ordering::SeqCst), 1);
        assert!(!e.helper.state_dir.join(REQUEST_FILE).exists());
        assert!(!e.helper.state_dir.join(STAGED_DIR).exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = std::fs::metadata(&e.helper.bin)
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o755);
        }
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[tokio::test]
    async fn a_bad_or_missing_signature_installs_nothing() {
        // Signed by another key.
        let e = env("badsig").await;
        stage(&e, "other-key", "0.2.0");
        let err = e.helper.run().await.unwrap_err();
        assert!(err.contains("release key"), "{err}");
        assert!(installed(&e).contains("tonearm 0.1.0"));
        assert_eq!(status(&e).job.unwrap().stage, Stage::Failed);
        assert_eq!(e.restarts.load(Ordering::SeqCst), 0);
        // A signature file missing.
        stage(&e, "v0.2.0", "0.2.0");
        std::fs::remove_file(
            e.helper
                .state_dir
                .join(STAGED_DIR)
                .join(format!("{}.minisig", crate::update::asset_name("0.2.0"))),
        )
        .unwrap();
        let err = e.helper.run().await.unwrap_err();
        assert!(err.contains("missing"), "{err}");
        // A changed binary (the server side was compromised, say).
        stage(&e, "v0.2.0", "0.2.0");
        let bin = e
            .helper
            .state_dir
            .join(STAGED_DIR)
            .join(crate::update::asset_name("0.2.0"));
        std::fs::write(&bin, "#!/bin/sh\nevil\n").unwrap();
        assert!(e.helper.run().await.is_err());
        assert!(installed(&e).contains("tonearm 0.1.0"));
        assert_eq!(status(&e).previous, None);
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[tokio::test]
    async fn no_key_means_no_install() {
        let mut e = env("nokey").await;
        e.helper.key = None;
        stage(&e, "v0.2.0", "0.2.0");
        assert!(e.helper.run().await.unwrap_err().contains("release key"));
        assert!(installed(&e).contains("tonearm 0.1.0"));
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[tokio::test]
    async fn an_unhealthy_version_is_rolled_back_automatically() {
        let e = env("unhealthy").await;
        // The fake service answers 500 while a binary containing BROKEN is installed; patch
        // the staged release after verification by making the restart break it.
        let bin = e.helper.bin.clone();
        let restarts = e.restarts.clone();
        let helper = Helper {
            restart: Box::new(move || {
                // First restart: the new version "crashes" (the file stays signed content in
                // the real flow; here the fake service reads BROKEN). Second: the old one.
                if restarts.fetch_add(1, Ordering::SeqCst) == 0 {
                    let text = std::fs::read_to_string(&bin).unwrap();
                    std::fs::write(&bin, format!("{text}# BROKEN\n")).unwrap();
                }
                Ok(())
            }),
            ..e.helper
        };
        let e = Env { helper, ..e };
        stage(&e, "v0.2.0", "0.2.0");
        let err = e.helper.run().await.unwrap_err();
        assert!(err.contains("0.1.0 is back"), "{err}");
        assert!(installed(&e).contains("tonearm 0.1.0"));
        assert!(!installed(&e).contains("BROKEN"));
        let s = status(&e);
        assert_eq!(s.job.unwrap().stage, Stage::RolledBack);
        assert_eq!(
            s.previous, None,
            "a failed install keeps no previous version"
        );
        assert_eq!(e.restarts.load(Ordering::SeqCst), 2);
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[tokio::test]
    async fn a_rollback_swaps_the_two_versions() {
        let e = env("rollback").await;
        // Nothing to roll back to yet.
        std::fs::write(e.helper.state_dir.join(REQUEST_FILE), "rollback\n").unwrap();
        assert!(e.helper.run().await.is_err());
        // Install 0.2.0 (0.1.0 kept), then run the 0.2.0 helper's rollback.
        stage(&e, "v0.2.0", "0.2.0");
        e.helper.run().await.unwrap();
        let helper = Helper {
            current: "0.2.0".into(),
            ..e.helper
        };
        let e = Env { helper, ..e };
        std::fs::write(e.helper.state_dir.join(REQUEST_FILE), "rollback\n").unwrap();
        e.helper.run().await.unwrap();
        assert!(installed(&e).contains("tonearm 0.1.0"));
        let s = status(&e);
        assert_eq!(s.previous.as_deref(), Some("0.2.0"));
        let job = s.job.unwrap();
        assert_eq!(
            (job.action, job.stage, job.version.as_str()),
            (JobAction::Rollback, Stage::Done, "0.1.0")
        );
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[tokio::test]
    async fn a_garbled_request_is_refused_and_removed() {
        let e = env("garbled").await;
        std::fs::write(
            e.helper.state_dir.join(REQUEST_FILE),
            "install ../../x; reboot",
        )
        .unwrap();
        assert!(e.helper.run().await.is_err());
        assert!(!e.helper.state_dir.join(REQUEST_FILE).exists());
        assert_eq!(status(&e).job.unwrap().stage, Stage::Failed);
        assert!(installed(&e).contains("tonearm 0.1.0"));
        let _ = std::fs::remove_dir_all(&e.dir);
    }

    #[test]
    fn a_wildcard_bind_is_checked_through_loopback() {
        assert_eq!(
            health_addr("0.0.0.0:8080".parse().unwrap()),
            "127.0.0.1:8080".parse().unwrap()
        );
        assert_eq!(
            health_addr("[::]:8080".parse().unwrap()),
            "[::1]:8080".parse().unwrap()
        );
        assert_eq!(
            health_addr("192.0.2.5:9000".parse().unwrap()),
            "192.0.2.5:9000".parse().unwrap()
        );
    }
}
