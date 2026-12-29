use std::collections::{BTreeMap, BTreeSet};

use serde_json::json;

use crate::TestResult;
use crate::app::{App, Error, LOSSLESS, LOSSY, make_tree, original, spare};
use crate::routes::table;
use crate::support::TempDir;
use crate::traced;

const CHILD: &str = "off_thread::child";

const ON_THE_REQUEST_THREAD_TODAY: &[&str] = &[];

const NOT_RUN: &[&str] = &[
    "/api/admin/pair",
    "/api/admin/unpair",
    "/api/covers/album/{id}/mark",
    "/api/covers/album/{id}/save",
    "/api/covers/album/{id}/search",
    "/api/covers/album/{id}/undo",
    "/api/covers/album/{id}/upload",
    "/api/covers/album/{id}/url",
    "/api/covers/bulk",
    "/api/covers/keys",
    "/api/host/folder",
    "/api/host/output",
    "/api/host/refresh",
    "/api/host/test",
    "/api/library-list/save",
    "/api/lidarr/artist/{id}/add",
    "/api/lidarr/blocklist",
    "/api/lidarr/discover/add-artists",
    "/api/lidarr/dismiss",
    "/api/lidarr/grab",
    "/api/lidarr/key",
    "/api/lidarr/link",
    "/api/lidarr/request",
    "/api/lidarr/retry",
    "/api/lidarr/slskd-key",
    "/api/lidarr/test",
    "/api/podcasts/download",
    "/api/podcasts/keys",
    "/api/podcasts/play",
    "/api/podcasts/remove-download",
    "/api/podcasts/subscribe",
    "/api/podcasts/unsubscribe",
    "/api/radio/import/commit",
    "/api/radio/import/mympd",
    "/api/tidy/album/{id}/apply",
    "/api/tidy/album/{id}/search",
    "/api/tidy/artists/link",
    "/api/tidy/artists/lookup",
    "/api/tidy/batch/{id}/undo",
    "/api/tidy/lidarr/apply",
    "/api/tidy/lookup",
    "/api/tidy/run/{id}/undo",
    "/api/tidy/set",
    "/api/tidy/spelling",
    "/api/tidy/spellings",
    "/api/tidy/stop",
];

struct Script<'a> {
    app: &'a App,
    dir: &'a std::path::Path,
}

impl Script<'_> {
    async fn step(&self, method: &str, path: &str, body: Option<String>) -> Result<String, Error> {
        traced::mark(self.dir, &format!("{method} {path}"))?;
        let r = self.app.send(method, path, body.as_deref()).await?;
        println!("{method} {path} -> {}", r.status);
        self.app.job_end().await?;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        Ok(r.text)
    }

    async fn get(&self, path: &str) -> Result<String, Error> {
        self.step("GET", path, None).await
    }

    async fn post(&self, path: &str, body: serde_json::Value) -> Result<String, Error> {
        self.step("POST", path, Some(body.to_string())).await
    }
}

async fn scenario(dir: &std::path::Path) -> Result<(), Error> {
    let app = App::start(dir).await?;
    let s = Script { app: &app, dir };
    let thread = std::fs::read_link("/proc/thread-self")?;
    let thread = thread.file_name().ok_or("no thread id")?.to_string_lossy();
    traced::mark(dir, &format!("thread-{thread}"))?;
    s.get("/api/duplicates").await?;
    s.get("/api/duplicates/flagged").await?;
    s.get("/api/trash").await?;
    s.get("/api/covers").await?;
    s.get("/api/tidy").await?;
    s.get("/api/tidy/work").await?;
    s.get("/api/tidy/log?after=0").await?;
    s.get("/api/tidy/batches?before=1").await?;
    s.get("/api/tidy/batch/1").await?;
    s.get("/api/tidy/names").await?;
    s.post(
        "/api/tidy/tags",
        json!({ "files": [original(1), LOSSLESS] }),
    )
    .await?;
    s.post("/api/duplicates/flag", json!({ "paths": [LOSSY] }))
        .await?;
    s.post("/api/duplicates/unflag", json!({ "paths": [LOSSY] }))
        .await?;
    s.post(
        "/api/duplicates/dismiss",
        json!({ "id": "0123456789abcdef" }),
    )
    .await?;
    s.post(
        "/api/duplicates/fix",
        json!({ "flag": [], "aside": [spare(1)] }),
    )
    .await?;
    s.step("POST", "/api/duplicates/set-aside", None).await?;
    s.step("POST", "/api/trash/retry", None).await?;
    let ids: Vec<u64> = app.trashed().await?.iter().map(|t| t.0).collect();
    let first = *ids.first().ok_or("nothing was set aside")?;
    s.post("/api/trash/restore", json!({ "id": first })).await?;
    let rest: Vec<u64> = ids[1..].to_vec();
    s.post("/api/trash/restore-many", json!({ "ids": rest }))
        .await?;
    s.post("/api/duplicates/fix", json!({ "aside": [spare(2)] }))
        .await?;
    s.step("POST", "/api/trash/empty", None).await?;
    s.step("POST", "/api/trash/stop", None).await?;
    s.post("/api/trash/ghost/delete", json!({ "name": "999" }))
        .await?;
    s.get("/api/trash/preview/1").await?;
    s.post("/api/trash/remove", json!({ "album": 1 })).await?;
    s.post(
        "/api/tidy/apply-confident",
        json!({ "albums": [{ "id": "0123456789abcdef", "version": 1 }] }),
    )
    .await?;
    s.post("/api/tidy/rename", json!({})).await?;
    s.post(
        "/api/tidy/edit",
        json!({ "changes": [
            { "file": original(3), "field": "Title", "old": "Song3", "new": "Renamed" }
        ] }),
    )
    .await?;
    s.post("/api/tidy/retry", json!({})).await?;
    traced::mark(dir, "end")?;
    Ok(())
}

#[test]
#[ignore = "run under strace by the guard below"]
fn child() -> TestResult {
    let Some(dir) = traced::child_dir() else {
        return Ok(());
    };
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?
        .block_on(scenario(&dir))
}

#[test]
fn no_request_does_file_work_on_the_thread_that_answers_it() -> TestResult {
    let dir = TempDir::new("guard-thread")?;
    make_tree(&dir)?;
    let log = dir.join("strace.log");
    let log_arg = log.to_string_lossy().into_owned();
    let out = traced::run(CHILD, &dir, &["-e", "trace=%file", "-o", &log_arg])?;
    let said = traced::words(&out);
    assert!(out.status.success(), "the traced run failed:\n{said}");

    let music = format!("{}/", dir.join("music").display());
    let marks = format!("{}/", dir.join("marks").display());
    let mut request_thread = None::<String>;
    let mut step = None::<String>;
    let mut here = BTreeMap::<String, BTreeSet<String>>::new();
    let mut elsewhere = BTreeMap::<String, usize>::new();
    for line in std::fs::read_to_string(&log)?.lines() {
        let Some((tid, call)) = line.split_once(' ') else {
            continue;
        };
        if let Some(mark) = call.split(&marks).nth(1) {
            let name = mark.split('"').next().unwrap_or_default();
            let name = name.split_once('.').map_or(name, |n| n.1);
            match name.strip_prefix("thread-") {
                Some(t) => request_thread = Some(t.to_owned()),
                None if name == "end" => step = None,
                None => step = Some(name.to_owned()),
            }
            continue;
        }
        let Some(step) = &step else { continue };
        if !call.contains(&music) {
            continue;
        }
        if request_thread.as_deref() == Some(tid) {
            let what = call.trim_start().replace(&music, "");
            here.entry(step.clone()).or_default().insert(what);
        } else {
            *elsewhere.entry(step.clone()).or_default() += 1;
        }
    }
    assert!(
        request_thread.is_some(),
        "no thread mark in the trace:\n{said}"
    );
    let total: usize = elsewhere.values().sum();
    println!("file calls in the music folder away from the request thread: {total}");
    for (step, n) in &elsewhere {
        println!("  {step}: {n}");
    }
    for (step, calls) in &here {
        println!("ON THE REQUEST THREAD, {step}:");
        for call in calls.iter().take(6) {
            println!("    {call}");
        }
    }
    let fixed = "POST _api_duplicates_fix";
    assert!(
        elsewhere.get(fixed).is_some_and(|n| *n > 0),
        "the trace saw no file work at all for {fixed}: {said}"
    );

    let listed: BTreeSet<String> = table().iter().map(|(p, _)| p.replace('/', "_")).collect();
    let skipped: BTreeSet<String> = NOT_RUN.iter().map(|p| p.replace('/', "_")).collect();
    let trace = std::fs::read_dir(dir.join("marks"))?
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.split_once(".POST ").map(|n| n.1.to_owned())
        })
        .collect::<BTreeSet<_>>();
    let unrun: Vec<&String> = listed
        .iter()
        .filter(|p| !trace.contains(*p) && !skipped.contains(*p))
        .collect();
    assert!(
        unrun.is_empty(),
        "add a step to the scenario, or the route to NOT_RUN: {unrun:?}"
    );

    let found: Vec<&str> = here.keys().map(String::as_str).collect();
    assert_eq!(
        found, ON_THE_REQUEST_THREAD_TODAY,
        "requests that touch the music folder on the thread that answers requests. Move the \
         work to spawn_blocking; one that is fixed leaves ON_THE_REQUEST_THREAD_TODAY"
    );
    Ok(())
}
