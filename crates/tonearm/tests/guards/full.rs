use std::path::Path;
use std::process::Command;

use serde_json::{Value, json};

use crate::TestResult;
use crate::app::{App, Error, LOSSLESS, LOSSY, files_of, make_tree_of, original, spare};
use crate::support::TempDir;
use crate::traced::{DIR, child_dir, words};

const MANY: usize = 100;

fn small_disks(child: &str) -> TestResult {
    let dir = TempDir::new("guard-full")?;
    let exe = std::env::current_exe()?;
    let script = format!(
        "mkdir -p {d}/music {d}/state && mount -t tmpfs -o size=16m,nr_inodes=4000 none {d}/music \
         && mount -t tmpfs -o size=16m,nr_inodes=4000 none {d}/state && exec {exe} {child} \
         --exact --ignored --nocapture --test-threads=1",
        d = dir.display(),
        exe = exe.display(),
    );
    let ways: [&[&str]; 2] = [&["unshare", "-Urm"], &["sudo", "-n", "-E", "unshare", "-m"]];
    let mut last = String::new();
    for way in ways {
        let can = Command::new(way[0])
            .args(&way[1..])
            .args(["sh", "-c", "mount -t tmpfs none /mnt"])
            .output();
        if !can.as_ref().is_ok_and(|o| o.status.success()) {
            last = can.map_or_else(|e| e.to_string(), |o| words(&o));
            continue;
        }
        let out = Command::new(way[0])
            .args(&way[1..])
            .args(["sh", "-c", &script])
            .env(DIR, &*dir)
            .output()?;
        println!("{}", words(&out));
        assert!(out.status.success(), "{child} failed: {}", words(&out));
        assert!(
            words(&out).contains("1 passed"),
            "{child} did not run: {}",
            words(&out)
        );
        return Ok(());
    }
    Err(format!("this guard needs a small disk of its own (unshare, or sudo): {last}").into())
}

fn fill(dir: &Path) -> TestResult {
    use std::io::Write as _;
    std::fs::create_dir_all(dir.join("filler"))?;
    let mut file = std::fs::File::create(dir.join("filler/bytes"))?;
    let block = [7u8; 4096];
    while file.write_all(&block).is_ok() {}
    let mut n = 0;
    while std::fs::File::create(dir.join(format!("filler/{n}"))).is_ok() {
        n += 1;
    }
    let e = std::fs::File::create(dir.join("one-more"))
        .err()
        .ok_or("the disk is not full")?;
    assert_eq!(e.kind(), std::io::ErrorKind::StorageFull, "{e}");
    println!("filled {} with {n} files", dir.display());
    Ok(())
}

fn lost(app: &App, count: usize) -> Vec<String> {
    files_of(count)
        .into_iter()
        .filter(|(p, bytes)| std::fs::read(app.music.join(p)).ok().as_ref() != Some(bytes))
        .map(|f| f.0)
        .collect()
}

fn leftovers(dir: &Path, found: &mut Vec<String>) -> TestResult {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with(".tonearm-") && name != ".tonearm-info.json" || name.ends_with(".tmp") {
            found.push(entry.path().display().to_string());
        }
        if entry.file_type()?.is_dir() {
            leftovers(&entry.path(), found)?;
        }
    }
    Ok(())
}

fn clean(dir: &Path) -> TestResult {
    let mut found = Vec::new();
    leftovers(dir, &mut found)?;
    assert!(found.is_empty(), "left behind: {found:?}");
    Ok(())
}

async fn fix(app: &App, flag: Vec<String>, aside: Vec<String>) -> Result<Value, Error> {
    let body = json!({ "flag": flag, "aside": aside }).to_string();
    let r = app.post("/api/duplicates/fix", &body).await?;
    assert_eq!(r.status, 202, "fix was refused whole: {}", r.text);
    let job = app.job_end().await?;
    println!("fix: {}", job["job"]);
    Ok(job)
}

async fn overview(app: &App) -> Result<Value, Error> {
    app.get("/api/duplicates").await?.json()
}

async fn music_disk(dir: &Path) -> TestResult {
    make_tree_of(dir, MANY)?;
    let app = App::start_of(dir, MANY).await?;
    fix(&app, Vec::new(), vec![spare(1)]).await?;
    std::fs::create_dir_all(app.music.join("_Tonearm_Trash/900/Old"))?;
    let old = app.music.join("_Tonearm_Trash/900/Old/1.flac");
    std::fs::write(&old, vec![1u8; 2 << 20])?;
    std::fs::hard_link(&old, app.music.join("held.flac"))?;
    fill(&app.music)?;

    let o = overview(&app).await?;
    assert_eq!(
        o["writable"], true,
        "a full disk is not read-only: {}",
        o["why"]
    );
    let blocked = o["aside_blocked"].as_str().unwrap_or_default();
    assert!(blocked.contains("full"), "the page does not say why: {o}");
    assert!(
        o["trash_bytes"].as_u64() > Some(0),
        "nor what the trash frees"
    );
    let t = app.get("/api/trash").await?.json()?;
    assert_eq!(t["writable"], true, "the trash cannot be emptied: {t}");

    let job = fix(&app, vec![LOSSY.to_owned()], Vec::new()).await?;
    assert_eq!(
        job["job"]["errors"], 0,
        "one flag needs no new space: {job}"
    );
    let flags: Vec<String> = (2..=MANY).map(original).collect();
    let job = fix(&app, flags, Vec::new()).await?;
    assert_eq!(job["job"]["done"], MANY - 1, "{job}");
    assert_eq!(job["job"]["errors"], 0, "nor do a hundred: {job}");
    let r = app
        .post(
            "/api/duplicates/unflag",
            &json!({ "paths": (2..=MANY).map(original).collect::<Vec<_>>() }).to_string(),
        )
        .await?;
    assert_eq!(r.json()?["done"], MANY - 1, "{}", r.text);

    let aside: Vec<String> = (2..=MANY).map(spare).collect();
    let job = fix(&app, Vec::new(), aside.clone()).await?;
    assert_eq!(job["job"]["errors"], MANY - 1, "{job}");
    assert!(
        job["job"]["failed"].to_string().contains("disk is full"),
        "{job}"
    );
    assert_eq!(lost(&app, MANY), [spare(1)], "a refused move lost a file");
    clean(&app.music)?;

    app.finish("/api/trash/empty", None).await?;
    let t = app.get("/api/trash").await?.json()?;
    assert!(
        t["job"]["failed"]
            .to_string()
            .contains("hardly more free space"),
        "nothing says the space did not come back: {t}"
    );
    assert_eq!(t["items"].as_array().map(Vec::len), Some(0), "{t}");
    assert_eq!(t["ghosts"].as_array().map(Vec::len), Some(0), "{t}");
    std::fs::remove_dir_all(app.music.join("filler"))?;
    let job = fix(&app, Vec::new(), aside).await?;
    assert_eq!(job["job"]["errors"], 0, "{job}");
    assert_eq!(app.trashed().await?.len(), MANY - 1);
    assert!(app.holds(LOSSLESS) && (1..=MANY).all(|n| app.holds(&original(n))));
    Ok(())
}

async fn state_disk(dir: &Path) -> TestResult {
    make_tree_of(dir, 3)?;
    let app = App::start_of(dir, 3).await?;
    fill(&dir.join("state"))?;
    let body = json!({ "paths": [LOSSY] }).to_string();
    let r = app.post("/api/duplicates/flag", &body).await?;
    assert!(
        r.status >= 400 && r.text.contains("full"),
        "a flag that is not on disk was called done: {} {}",
        r.status,
        r.text
    );
    let job = fix(&app, vec![LOSSY.to_owned()], vec![spare(1)]).await?;
    assert!(job["job"]["failed"].to_string().contains(LOSSY), "{job}");
    let seen = overview(&app).await?["groups"].as_array().map(Vec::len);
    drop(app);
    let again = App::start_of(dir, 3).await?;
    let after = overview(&again).await?["groups"].as_array().map(Vec::len);
    assert!(again.holds(LOSSY));
    assert_eq!(
        again.trashed().await?.len(),
        1,
        "the trash lists what is in it"
    );
    assert_eq!(
        (seen, after),
        (Some(4), Some(4)),
        "the page hid a copy whose flag a restart loses"
    );
    clean(&dir.join("state"))?;
    Ok(())
}

fn block_on(work: impl Future<Output = TestResult>) -> TestResult {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?
        .block_on(work)
}

#[test]
#[ignore = "run on a small disk by the guard below"]
fn music_child() -> TestResult {
    child_dir().map_or(Ok(()), |dir| block_on(music_disk(&dir)))
}

#[test]
#[ignore = "run on a small disk by the guard below"]
fn state_child() -> TestResult {
    child_dir().map_or(Ok(()), |dir| block_on(state_disk(&dir)))
}

#[test]
fn a_full_music_disk_still_flags_and_empties_the_trash() -> TestResult {
    small_disks("full::music_child")
}

#[test]
fn a_full_state_disk_never_calls_a_flag_done_that_is_not_saved() -> TestResult {
    small_disks("full::state_child")
}
