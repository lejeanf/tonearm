use serde_json::{Value, json};

use crate::TestResult;
use crate::app::{App, LOSSLESS, LOSSY, make_tree, original, spare};
use crate::support::TempDir;

const REFUSED_WHOLE_TODAY: &[&str] = &[];

fn plain_words(job: &Value) -> TestResult {
    for line in job["job"]["failed"].as_array().ok_or("no failed list")? {
        let text = line.as_str().unwrap_or_default();
        if text.contains("os error") {
            return Err(format!("system wording reached the page: {text}").into());
        }
    }
    Ok(())
}

fn hidden(dir: &std::path::Path, under: &str, found: &mut Vec<String>) -> TestResult {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = format!("{under}{name}");
        if entry.file_type()?.is_dir() {
            hidden(&entry.path(), &format!("{path}/"), found)?;
        } else if path.split('/').any(|p| p.starts_with('.'))
            && std::fs::read(entry.path())?.starts_with(b"fLaC")
        {
            found.push(path);
        }
    }
    Ok(())
}

#[tokio::test]
async fn one_bad_item_does_not_stop_the_others() -> TestResult {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = TempDir::new("guard-batch")?;
    make_tree(&dir)?;
    let app = App::start(&dir).await?;
    let mut checked = Vec::new();
    let mut refused = Vec::new();

    let body = json!({ "paths": [LOSSY, "no/such.flac"] }).to_string();
    let r = app.post("/api/duplicates/flag", &body).await?;
    println!("flag with one unknown path: {} {}", r.status, r.text);
    if r.status >= 300 {
        refused.push("/api/duplicates/flag");
        let alone = json!({ "paths": [LOSSY] }).to_string();
        let r = app.post("/api/duplicates/flag", &alone).await?;
        assert_eq!(r.status, 200, "flag: {}", r.text);
    } else {
        let done = r.json()?;
        assert_eq!(done["done"], 1, "flag: {}", r.text);
        let failed = done["failed"].as_array().ok_or("no failed list")?;
        assert!(
            failed.len() == 1 && failed[0].to_string().contains("no/such.flac"),
            "flag does not say which path failed: {}",
            r.text
        );
    }
    checked.push("/api/duplicates/flag");

    let r = app.post("/api/duplicates/unflag", &body).await?;
    assert_eq!(r.status, 200, "unflag: {}", r.text);
    assert_eq!(r.json()?["done"], 1, "unflag: {}", r.text);
    checked.push("/api/duplicates/unflag");

    std::fs::remove_file(app.music.join(spare(2)))?;
    let body = json!({
        "flag": [LOSSY, "no/such.flac"],
        "aside": [spare(1), spare(2), spare(3)],
    });
    let r = app.post("/api/duplicates/fix", &body.to_string()).await?;
    assert_eq!(r.status, 202, "fix: {}", r.text);
    let job = app.job_end().await?;
    println!("fix: {}", job["job"]);
    assert_eq!(job["job"]["total"], 5, "read back by a new request: {job}");
    assert_eq!(job["job"]["errors"], 2, "{job}");
    assert_eq!(
        job["job"]["retry"], 2,
        "what failed can be sent again: {job}"
    );
    plain_words(&job)?;
    for n in [1, 3] {
        assert!(!app.holds(&spare(n)), "{n} did not move");
        assert!(app.holds(&original(n)), "the kept copy {n} moved");
    }
    assert!(app.holds(LOSSLESS) && app.holds(LOSSY));
    let mut unseen = Vec::new();
    hidden(&app.music, "", &mut unseen)?;
    assert!(
        unseen.is_empty(),
        "music moved somewhere hidden: {unseen:?}"
    );
    checked.push("/api/duplicates/fix");

    let trashed = app.trashed().await?;
    assert_eq!(trashed.len(), 2, "{trashed:?}");
    let locked = app.music.join("Downloads/X/One");
    std::fs::create_dir_all(&locked)?;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o555))?;
    let ids: Vec<u64> = trashed.iter().map(|t| t.0).chain([999_999]).collect();
    let body = json!({ "ids": ids }).to_string();
    let r = app.post("/api/trash/restore-many", &body).await?;
    assert_eq!(r.status, 202, "restore: {}", r.text);
    let job = app.job_end().await?;
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755))?;
    println!("restore into a read-only folder: {}", job["job"]);
    assert_eq!(job["job"]["total"], 3, "{job}");
    plain_words(&job)?;
    let root_ignores_permissions = app.holds(&spare(1));
    if !root_ignores_permissions {
        assert_eq!(job["job"]["errors"], 3, "{job}");
    }
    let r = app.post("/api/trash/restore-many", &body).await?;
    assert_eq!(r.status, 202, "restore: {}", r.text);
    let job = app.job_end().await?;
    println!("restore: {}", job["job"]);
    plain_words(&job)?;
    for n in [1, 3] {
        assert!(
            app.holds(&spare(n)),
            "{n} did not come back beside a bad id"
        );
    }
    checked.push("/api/trash/restore-many");

    let change = |file: String, old: &str| json!({ "file": file, "field": "Title", "old": old, "new": "Renamed" });
    let body =
        json!({ "changes": [change(original(1), "Song1"), change("no/such.flac".into(), "x")] });
    let r = app.post("/api/tidy/edit", &body.to_string()).await?;
    println!("tidy edit with one missing file: {} {}", r.status, r.text);
    if r.status >= 300 {
        refused.push("/api/tidy/edit");
    }
    checked.push("/api/tidy/edit");

    println!("batch routes checked with one bad item: {checked:?}");
    assert_eq!(
        refused, REFUSED_WHOLE_TODAY,
        "a batch refused whole for one bad item. One that is fixed leaves REFUSED_WHOLE_TODAY"
    );
    Ok(())
}
