use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::process::ExitStatusExt as _;
use std::path::Path;

use serde_json::json;

use crate::TestResult;
use crate::app::{App, Error, SONGS, files, make_tree, spare};
use crate::support::TempDir;
use crate::traced;

const CHILD: &str = "crash::child";
const CHANGES: &str =
    "rename,renameat,renameat2,link,linkat,unlink,unlinkat,rmdir,mkdir,mkdirat,write";
const MOST: usize = 400;

async fn scenario(dir: &Path) -> Result<(), Error> {
    let app = App::start(dir).await?;
    let aside: Vec<String> = (1..=SONGS).map(spare).collect();
    let fix = json!({ "aside": aside }).to_string();
    traced::mark(dir, "setting-aside")?;
    app.finish("/api/duplicates/fix", Some(&fix)).await?;
    traced::mark(dir, "restoring")?;
    let ids: Vec<u64> = app.trashed().await?.iter().map(|t| t.0).collect();
    let body = json!({ "ids": ids }).to_string();
    app.finish("/api/trash/restore-many", Some(&body)).await?;
    traced::mark(dir, "setting-aside-again")?;
    app.finish("/api/duplicates/fix", Some(&fix)).await?;
    traced::mark(dir, "emptying")?;
    app.finish("/api/trash/empty", None).await?;
    Ok(())
}

#[test]
#[ignore = "run under strace by the guard below"]
fn child() -> TestResult {
    let Some(dir) = traced::child_dir() else {
        return Ok(());
    };
    tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()?
        .block_on(scenario(&dir))
}

fn everything(dir: &Path, under: &str, out: &mut BTreeMap<Vec<u8>, Vec<String>>) -> TestResult {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Ok(());
    };
    for entry in entries {
        let entry = entry?;
        let path = format!("{under}{}", entry.file_name().to_string_lossy());
        if entry.file_type()?.is_dir() {
            everything(&entry.path(), &format!("{path}/"), out)?;
        } else {
            out.entry(std::fs::read(entry.path())?)
                .or_default()
                .push(path);
        }
    }
    Ok(())
}

fn reached(dir: &Path) -> Result<BTreeSet<String>, Error> {
    let Ok(marks) = std::fs::read_dir(dir.join("marks")) else {
        return Ok(BTreeSet::new());
    };
    Ok(marks
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            name.split_once('.').map(|n| n.1.to_owned())
        })
        .collect())
}

fn busiest_thread(log: &str, call: &str) -> usize {
    let start = format!("{call}(");
    let mut threads = BTreeMap::<&str, usize>::new();
    for line in log.lines() {
        if let Some((thread, rest)) = line.split_once(' ')
            && rest.trim_start().starts_with(&start)
        {
            *threads.entry(thread).or_default() += 1;
        }
    }
    threads.values().copied().max().unwrap_or(0)
}

async fn recovers(dir: &Path, emptying: bool, at: &str) -> Result<usize, Error> {
    let app = App::start(dir).await?;
    let listed = app.trashed().await?;
    let mut found = BTreeMap::new();
    everything(&app.music, "", &mut found)?;
    for (path, bytes) in files() {
        let places = found.get(&bytes).cloned().unwrap_or_default();
        if places.is_empty() {
            assert!(
                emptying && path.starts_with("Downloads/"),
                "{at}: {path} is gone"
            );
            continue;
        }
        assert_eq!(places.len(), 1, "{at}: {path} is in {places:?}");
        let place = &places[0];
        assert!(
            !place.split('/').any(|p| p.starts_with('.')),
            "{at}: {path} is hidden at {place}"
        );
        if place != &path {
            assert!(
                listed.iter().any(|(_, p)| p == &path),
                "{at}: {path} is at {place} and the trash does not list it: {listed:?}"
            );
        }
    }
    if !listed.is_empty() {
        let ids: Vec<u64> = listed.iter().map(|t| t.0).collect();
        let body = json!({ "ids": ids }).to_string();
        app.finish("/api/trash/restore-many", Some(&body)).await?;
    }
    for (path, bytes) in files() {
        let there = std::fs::read(app.music.join(&path)).ok();
        let emptied = emptying && path.starts_with("Downloads/") && there.is_none();
        assert!(
            emptied || there.as_ref() == Some(&bytes),
            "{at}: {path} did not come back with its bytes"
        );
    }
    Ok(listed.len())
}

fn phase_of(reached: &BTreeSet<String>) -> &'static str {
    [
        "emptying",
        "setting-aside-again",
        "restoring",
        "setting-aside",
    ]
    .into_iter()
    .find(|p| reached.contains(*p))
    .unwrap_or("before")
}

enum Run {
    Whole(usize),
    Killed(TempDir),
}

fn killed_at(call: &str, n: usize) -> Result<Run, String> {
    let words = |e: &dyn std::fmt::Display| format!("{call} {n}: {e}");
    let dir = TempDir::new("guard-crash").map_err(|e| words(&e))?;
    make_tree(&dir).map_err(|e| words(&e))?;
    let trace = format!("trace={CHANGES}");
    let inject = format!("inject={call}:signal=SIGKILL:when={n}");
    let log = dir.join("strace.log");
    let log_arg = log.to_string_lossy().into_owned();
    let out = traced::run(CHILD, &dir, &["-o", &log_arg, "-e", &trace, "-e", &inject])
        .map_err(|e| words(&e))?;
    if out.status.success() {
        let log = std::fs::read_to_string(&log).map_err(|e| words(&e))?;
        return Ok(Run::Whole(busiest_thread(&log, call)));
    }
    if out.status.signal() != Some(9) {
        return Err(words(&format!(
            "the run failed on its own:\n{}",
            traced::words(&out)
        )));
    }
    Ok(Run::Killed(dir))
}

#[tokio::test(flavor = "multi_thread")]
async fn a_kill_at_any_step_loses_nothing_and_leaves_nothing_unlisted() -> TestResult {
    let at_once = std::thread::available_parallelism().map_or(4, std::num::NonZero::get);
    let mut kills = 0;
    let mut phases = BTreeMap::<&str, usize>::new();
    let mut with_items = 0;
    let mut per_call = Vec::new();
    for call in CHANGES.split(',') {
        let mut first = 1;
        let mut killed = 0;
        let needed = loop {
            assert!(first < MOST, "the scenario never finished");
            let runs: Vec<_> = (first..first + at_once)
                .map(|n| tokio::task::spawn_blocking(move || killed_at(call, n)))
                .collect();
            let mut whole = None;
            for (n, run) in (first..).zip(runs) {
                let dir = match run.await?? {
                    Run::Whole(busiest) => {
                        whole.get_or_insert(busiest);
                        continue;
                    }
                    Run::Killed(dir) => dir,
                };
                let reached = reached(&dir)?;
                let phase = phase_of(&reached);
                *phases.entry(phase).or_default() += 1;
                let at = format!("killed at {call} number {n}, while {phase}");
                if recovers(&dir, reached.contains("emptying"), &at).await? > 0 {
                    with_items += 1;
                }
                killed += 1;
            }
            if let Some(needed) = whole {
                break needed;
            }
            first += at_once;
        };
        assert!(
            killed >= needed,
            "{call}: a whole run makes {needed}, only {killed} were the point of a kill"
        );
        kills += killed;
        per_call.push(format!("{call} {killed}"));
    }
    println!("killed at {kills} points ({})", per_call.join(", "));
    println!("phases: {phases:?}; {with_items} kills left items in the trash");
    for phase in [
        "setting-aside",
        "restoring",
        "setting-aside-again",
        "emptying",
    ] {
        assert!(
            phases.get(phase).is_some_and(|n| *n >= SONGS),
            "too few kills while {phase}: {phases:?}"
        );
    }
    Ok(())
}
