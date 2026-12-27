mod support;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::settings::{Settings, Values};
use tonearm::update::apply::Helper;
use tonearm::update::verify::TrustedKey;
use tonearm::update::{REQUEST_FILE, STAGED_DIR, Updater, UpdaterConfig, asset_name};
use tonearm_proto::update::{JobAction, Stage, UpdateState};

fn fixtures() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/update")
}

fn key() -> TrustedKey {
    TrustedKey::parse(&std::fs::read_to_string(fixtures().join("test.pub")).unwrap()).unwrap()
}

struct FakeGitHub {
    addr: SocketAddr,
    list_requests: Arc<AtomicUsize>,
    not_modified: Arc<AtomicUsize>,
}

async fn fake_github(releases: Vec<(&'static str, &'static str, Vec<String>)>) -> FakeGitHub {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let base = format!("http://{addr}");
    let mut files: HashMap<String, Vec<u8>> = HashMap::new();
    let list: Vec<serde_json::Value> = releases
        .iter()
        .map(|(v, dir, names)| {
            for n in names {
                if let Ok(bytes) = std::fs::read(fixtures().join(dir).join(n)) {
                    files.insert(format!("/assets/v{v}/{n}"), bytes);
                }
            }
            serde_json::json!({
                "tag_name": format!("v{v}"),
                "prerelease": v.contains('-'),
                "draft": false,
                "published_at": "2026-12-06T10:00:00Z",
                "body": format!("Release {v}"),
                "assets": names.iter().map(|n| serde_json::json!({
                    "name": n,
                    "browser_download_url": format!("{base}/lejeanf/tonearm/releases/download/v{v}/{n}"),
                })).collect::<Vec<_>>(),
            })
        })
        .collect();
    let list = serde_json::to_vec(&list).unwrap();
    let list_requests = Arc::new(AtomicUsize::new(0));
    let not_modified = Arc::new(AtomicUsize::new(0));
    let (lr, nm) = (list_requests.clone(), not_modified.clone());
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let files = files.clone();
            let list = list.clone();
            let (lr, nm) = (lr.clone(), nm.clone());
            tokio::spawn(async move {
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    if n == 0 {
                        return;
                    }
                    head.extend_from_slice(&buf[..n]);
                }
                let head = String::from_utf8_lossy(&head).into_owned();
                let path = head.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let reply = |status: &str, extra: &str, body: &[u8]| {
                    let mut r = format!(
                        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n{extra}\r\n",
                        body.len()
                    )
                    .into_bytes();
                    r.extend_from_slice(body);
                    r
                };
                let out = if path.starts_with("/repos/lejeanf/tonearm/releases") {
                    lr.fetch_add(1, Ordering::SeqCst);
                    if head.to_ascii_lowercase().contains("if-none-match: \"v1\"") {
                        nm.fetch_add(1, Ordering::SeqCst);
                        reply("304 Not Modified", "ETag: \"v1\"\r\n", b"")
                    } else {
                        reply(
                            "200 OK",
                            "ETag: \"v1\"\r\nContent-Type: application/json\r\n",
                            &list,
                        )
                    }
                } else if let Some(rest) = path.strip_prefix("/lejeanf/tonearm/releases/download/")
                {
                    reply("302 Found", &format!("Location: /assets/{rest}\r\n"), b"")
                } else if let Some(bytes) = files.get(&path) {
                    reply(
                        "200 OK",
                        "Content-Type: application/octet-stream\r\n",
                        bytes,
                    )
                } else {
                    reply("404 Not Found", "", b"")
                };
                let _ = s.write_all(&out).await;
            });
        }
    });
    FakeGitHub {
        addr,
        list_requests,
        not_modified,
    }
}

fn release_files(v: &str) -> Vec<String> {
    let b = asset_name(v);
    vec![
        b.clone(),
        format!("{b}.minisig"),
        "SHA256SUMS".into(),
        "SHA256SUMS.minisig".into(),
    ]
}

fn dirs(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("tonearm-update-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    for sub in ["state", "keep", "bin"] {
        std::fs::create_dir_all(d.join(sub)).unwrap();
    }
    std::fs::write(
        d.join("bin/tonearm"),
        "#!/bin/sh\necho \"tonearm 0.1.0 (test fixture)\"\n",
    )
    .unwrap();
    d
}

fn updater(gh: &FakeGitHub, dir: &Path, settings: Arc<Settings>) -> Arc<Updater> {
    let mut cfg = UpdaterConfig::new(
        Some(dir.join("state")),
        format!("http://{}/repos/lejeanf/tonearm/releases", gh.addr),
        Some(key()),
    );
    cfg.current = "0.1.0".into();
    cfg.first_check_after = Duration::from_secs(3600);
    cfg.poll_every = Duration::from_millis(100);
    cfg.helper_timeout = Duration::from_secs(3);
    Updater::start(cfg, settings)
}

async fn fake_service(bin: PathBuf) -> SocketAddr {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = l.accept().await else {
                return;
            };
            let mut buf = [0u8; 1024];
            let _ = s.read(&mut buf).await;
            let text = std::fs::read_to_string(&bin).unwrap_or_default();
            let version = text
                .split("tonearm ")
                .nth(1)
                .and_then(|r| r.split(' ').next())
                .unwrap_or("")
                .to_owned();
            let resp = if text.contains("BROKEN") {
                "HTTP/1.0 503 Down\r\n\r\n".to_owned()
            } else {
                let body = format!(r#"{{"status":"degraded","version":"{version}","uptime_s":1}}"#);
                format!(
                    "HTTP/1.0 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                )
            };
            let _ = s.write_all(resp.as_bytes()).await;
        }
    });
    addr
}

fn helper(dir: &Path, health: SocketAddr, current: &str, break_first_start: bool) -> Helper {
    let bin = dir.join("bin/tonearm");
    let starts = AtomicUsize::new(0);
    Helper {
        bin: bin.clone(),
        keep_dir: dir.join("keep"),
        state_dir: dir.join("state"),
        current: current.into(),
        key: Some(key()),
        health,
        health_timeout: Duration::from_secs(2),
        restart: Box::new(move || {
            if break_first_start && starts.fetch_add(1, Ordering::SeqCst) == 0 {
                let text = std::fs::read_to_string(&bin).unwrap();
                std::fs::write(&bin, format!("{text}# BROKEN\n")).unwrap();
            }
            Ok(())
        }),
    }
}

async fn until(u: &Updater, what: &str, f: impl Fn(&UpdateState) -> bool) -> UpdateState {
    let mut rx = u.subscribe();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let s = rx.borrow_and_update().clone();
        if f(&s) {
            return s;
        }
        u.refresh_helper();
        if tokio::time::timeout_at(deadline, async {
            let _ = tokio::time::timeout(Duration::from_millis(100), rx.changed()).await;
        })
        .await
        .is_err()
        {
            panic!("timed out waiting for {what}: {s:?}");
        }
    }
}

fn stage_of(s: &UpdateState) -> Option<Stage> {
    s.job.as_ref().map(|j| j.stage)
}

#[tokio::test]
async fn the_list_is_fetched_once_then_revalidated_with_its_etag() {
    let gh = fake_github(vec![
        ("0.2.0", "v0.2.0", release_files("0.2.0")),
        ("0.3.0-rc.1", "v0.3.0-rc.1", release_files("0.3.0-rc.1")),
        ("0.1.9", "v0.2.0", vec![asset_name("0.1.9")]),
    ])
    .await;
    let d = dirs("list");
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    u.check().await;
    let s = u.state();
    assert_eq!(s.error, None);
    let versions: Vec<_> = s
        .releases
        .iter()
        .map(|r| (r.version.as_str(), r.installable))
        .collect();
    assert_eq!(
        versions,
        [("0.3.0-rc.1", true), ("0.2.0", true), ("0.1.9", false)]
    );
    assert!(s.releases[0].prerelease && s.checked_at.is_some());
    drop(u);
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    assert_eq!(u.state().releases.len(), 3);
    u.check().await;
    assert_eq!(u.state().releases.len(), 3);
    assert_eq!(gh.list_requests.load(Ordering::SeqCst), 2);
    assert_eq!(gh.not_modified.load(Ordering::SeqCst), 1);
    u.check_now();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(gh.list_requests.load(Ordering::SeqCst), 2);
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn the_notes_of_a_release_are_asked_for_and_not_pushed() {
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("notes");
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    let h = support::harness_tuned(None, support::fixture_assets(), |c| {
        c.updater = Some(u.clone());
    })
    .await
    .unwrap();
    let addr = h.addr;
    let ask = |v: &'static str| async move {
        support::http_get(addr, &format!("/api/updates/notes/{v}")).await
    };
    assert_eq!(ask("0.2.0").await.unwrap().status, 404);
    u.check().await;
    let r = ask("0.2.0").await.unwrap();
    assert_eq!(r.status, 200);
    assert_eq!(
        serde_json::from_slice::<String>(&r.body).unwrap(),
        "Release 0.2.0"
    );
    assert_eq!(ask("9.9.9").await.unwrap().status, 404);
    let pushed = serde_json::to_string(&u.state()).unwrap();
    assert!(!pushed.contains("Release 0.2.0"), "{pushed}");
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn a_list_kept_without_its_notes_is_fetched_whole_again() {
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("oldcache");
    let kept = serde_json::json!({
        "etag": "\"v1\"",
        "checked_at": tonearm::update::now_s(),
        "listed": [{
            "release": {
                "version": "0.2.0",
                "date": "2026-12-06",
                "prerelease": false,
                "notes": "the first words of the no",
                "installable": false,
            },
            "assets": null,
        }],
    });
    std::fs::write(d.join("state/update-cache.json"), kept.to_string()).unwrap();
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    assert_eq!(u.state().releases.len(), 1);
    assert_eq!(
        u.state().checked_at,
        None,
        "the next check does not wait a day"
    );
    u.check().await;
    assert_eq!(
        gh.not_modified.load(Ordering::SeqCst),
        0,
        "the whole list is asked for"
    );
    assert_eq!(u.notes("0.2.0").as_deref(), Some("Release 0.2.0"));
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn install_health_check_and_rollback_end_to_end() {
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("e2e");
    let service = fake_service(d.join("bin/tonearm")).await;
    helper(&d, service, "0.1.0", false).run().await.unwrap();
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    assert!(u.state().helper && u.state().previous.is_none());
    u.check().await;

    u.install("0.2.0").unwrap();
    until(&u, "the hand-over", |s| stage_of(s) == Some(Stage::Waiting)).await;
    let request = std::fs::read_to_string(d.join("state").join(REQUEST_FILE)).unwrap();
    assert_eq!(request, "install 0.2.0\n");
    assert!(
        d.join("state")
            .join(STAGED_DIR)
            .join(asset_name("0.2.0"))
            .is_file()
    );
    assert!(u.install("0.2.0").is_err(), "one job at a time");

    helper(&d, service, "0.1.0", false).run().await.unwrap();
    let s = until(&u, "done", |s| stage_of(s) == Some(Stage::Done)).await;
    assert_eq!(s.previous.as_deref(), Some("0.1.0"));
    assert!(
        std::fs::read_to_string(d.join("bin/tonearm"))
            .unwrap()
            .contains("tonearm 0.2.0")
    );

    let mut cfg = UpdaterConfig::new(
        Some(d.join("state")),
        format!("http://{}/repos/lejeanf/tonearm/releases", gh.addr),
        Some(key()),
    );
    cfg.current = "0.2.0".into();
    cfg.first_check_after = Duration::from_secs(3600);
    let u2 = Updater::start(cfg, Settings::in_memory(Values::new()));
    let s = u2.state();
    assert_eq!(
        stage_of(&s),
        Some(Stage::Done),
        "the last job is shown after the restart"
    );
    u2.rollback().unwrap();
    assert_eq!(
        std::fs::read_to_string(d.join("state").join(REQUEST_FILE)).unwrap(),
        "rollback\n"
    );
    helper(&d, service, "0.2.0", false).run().await.unwrap();
    let s = until(&u2, "rolled back", |s| {
        s.job
            .as_ref()
            .is_some_and(|j| j.action == JobAction::Rollback && j.stage == Stage::Done)
    })
    .await;
    assert_eq!(s.previous.as_deref(), Some("0.2.0"));
    assert!(
        std::fs::read_to_string(d.join("bin/tonearm"))
            .unwrap()
            .contains("tonearm 0.1.0")
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn an_unhealthy_new_version_is_rolled_back_by_the_helper() {
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("unhealthy");
    let service = fake_service(d.join("bin/tonearm")).await;
    helper(&d, service, "0.1.0", false).run().await.unwrap();
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    u.check().await;
    u.install("0.2.0").unwrap();
    until(&u, "the hand-over", |s| stage_of(s) == Some(Stage::Waiting)).await;
    assert!(helper(&d, service, "0.1.0", true).run().await.is_err());
    let s = until(&u, "the rollback", |s| {
        stage_of(s) == Some(Stage::RolledBack)
    })
    .await;
    assert!(s.job.unwrap().message.unwrap().contains("0.1.0 is back"));
    assert_eq!(s.previous, None);
    let bin = std::fs::read_to_string(d.join("bin/tonearm")).unwrap();
    assert!(bin.contains("tonearm 0.1.0") && !bin.contains("BROKEN"));
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn a_bad_or_missing_signature_never_reaches_the_helper() {
    let gh = fake_github(vec![("0.2.0", "other-key", release_files("0.2.0"))]).await;
    let d = dirs("badsig");
    let service = fake_service(d.join("bin/tonearm")).await;
    helper(&d, service, "0.1.0", false).run().await.unwrap();
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    u.check().await;
    u.install("0.2.0").unwrap();
    let s = until(&u, "the refusal", |s| stage_of(s) == Some(Stage::Failed)).await;
    assert!(s.job.unwrap().message.unwrap().contains("release key"));
    assert!(!d.join("state").join(REQUEST_FILE).exists());

    let gh2 = fake_github(vec![("0.2.0", "v0.2.0", vec![asset_name("0.2.0")])]).await;
    let u2 = updater(&gh2, &dirs("badsig2"), Settings::in_memory(Values::new()));
    u2.check().await;
    assert!(!u2.state().releases[0].installable);
    assert!(u2.install("0.2.0").unwrap_err().contains("no signed files"));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::remove_dir_all(dirs("badsig2"));
}

#[tokio::test]
async fn without_the_helper_or_the_key_nothing_is_handed_over() {
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("nohelper");
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    assert!(!u.state().helper);
    u.check().await;
    u.install("0.2.0").unwrap();
    let s = until(&u, "the refusal", |s| stage_of(s) == Some(Stage::Failed)).await;
    assert!(
        s.job
            .unwrap()
            .message
            .unwrap()
            .contains("installer helper is not set up")
    );
    assert!(!d.join("state").join(REQUEST_FILE).exists());
    assert!(u.rollback().unwrap_err().contains("no previous version"));
    assert!(
        u.install("0.1.0")
            .unwrap_err()
            .contains("already installed")
    );
    assert!(
        u.install("9.9.9")
            .unwrap_err()
            .contains("not in the release list")
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn the_helper_not_starting_fails_the_job_and_removes_the_request() {
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("timeout");
    let service = fake_service(d.join("bin/tonearm")).await;
    helper(&d, service, "0.1.0", false).run().await.unwrap();
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    u.check().await;
    u.install("0.2.0").unwrap();
    let s = until(&u, "the timeout", |s| stage_of(s) == Some(Stage::Failed)).await;
    assert!(s.job.unwrap().message.unwrap().contains("did not start"));
    assert!(!d.join("state").join(REQUEST_FILE).exists());
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn automatic_installs_take_the_newest_stable_release_only_once() {
    let gh = fake_github(vec![
        ("0.3.0-rc.1", "v0.3.0-rc.1", release_files("0.3.0-rc.1")),
        ("0.2.0", "v0.2.0", release_files("0.2.0")),
    ])
    .await;
    let d = dirs("auto");
    let service = fake_service(d.join("bin/tonearm")).await;
    helper(&d, service, "0.1.0", false).run().await.unwrap();
    let settings = Settings::in_memory(Values::new());
    settings
        .set(tonearm_proto::setting::UPDATE_AUTO_INSTALL, "on")
        .unwrap();
    let mut cfg = UpdaterConfig::new(
        Some(d.join("state")),
        format!("http://{}/repos/lejeanf/tonearm/releases", gh.addr),
        Some(key()),
    );
    cfg.current = "0.1.0".into();
    cfg.first_check_after = Duration::ZERO;
    cfg.poll_every = Duration::from_millis(100);
    let u = Updater::start(cfg, settings);
    let s = until(&u, "the automatic install", |s| {
        stage_of(s) == Some(Stage::Waiting)
    })
    .await;
    assert_eq!(s.job.unwrap().version, "0.2.0", "never a pre-release");
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test]
async fn update_commands_need_a_paired_device_when_the_token_is_on() {
    use futures_util::SinkExt;
    use tokio_tungstenite::tungstenite::Message;
    let gh = fake_github(vec![("0.2.0", "v0.2.0", release_files("0.2.0"))]).await;
    let d = dirs("ws");
    let u = updater(&gh, &d, Settings::in_memory(Values::new()));
    let token = tonearm::web::admin::AdminToken::parse(&"ab".repeat(32)).unwrap();
    let h = support::harness_tuned(Some(token), support::fixture_assets(), |c| {
        c.updater = Some(u.clone());
    })
    .await
    .unwrap();
    let mut ws = support::connect(&h).await.unwrap();
    let mut got_update = false;
    for _ in 0..8 {
        let m = support::next_json(&mut ws).await.unwrap();
        if m["type"] == "update" {
            assert_eq!(m["current"], "0.1.0");
            got_update = true;
            break;
        }
    }
    assert!(got_update, "the updater state follows the greeting");
    for (id, cmd) in [
        serde_json::json!({"cmd": "update_check"}),
        serde_json::json!({"cmd": "update_install", "version": "0.2.0"}),
        serde_json::json!({"cmd": "update_rollback"}),
    ]
    .into_iter()
    .enumerate()
    {
        let msg = serde_json::json!({"type": "command", "id": id + 1, "cmd": cmd});
        ws.send(Message::Text(msg.to_string().into()))
            .await
            .unwrap();
        let ack = loop {
            let m = support::next_json(&mut ws).await.unwrap();
            if m["type"] == "ack" && m["id"] == id + 1 {
                break m;
            }
        };
        assert!(
            ack["error"].as_str().is_some_and(|e| e.contains("paired")),
            "{cmd}: {ack}"
        );
    }
    assert_eq!(gh.list_requests.load(Ordering::SeqCst), 0);
    let _ = std::fs::remove_dir_all(&d);
}
