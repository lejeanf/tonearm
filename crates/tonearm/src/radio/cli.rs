//! `tonearm import-mympd <file> [--config …] [--dry-run]`: the same import as the web
//! interface, for a headless install. It writes `radios.json` in the state directory with the
//! same atomic replace the server uses, and a running server notices the change.

use std::fmt::Write as _;
use std::path::Path;

use anyhow::{Context, Result, bail};

use super::import;
use super::store::{FILE_NAME, RadioStore};

/// Reads `file`, prints what it holds, and (unless `dry_run`) adds the new stations.
/// Returns the text to print.
pub fn run_import(file: &Path, state_dir: &Path, dry_run: bool) -> Result<String> {
    let bytes = std::fs::read(file).with_context(|| format!("cannot read {}", file.display()))?;
    let name = file
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    let parsed =
        import::parse(&bytes, name).map_err(|e| anyhow::anyhow!("{}: {e}", file.display()))?;
    let store = RadioStore::open(Some(state_dir));
    if let Some(why) = store.blocked() {
        bail!(
            "{FILE_NAME} in {} cannot be used: {why}",
            state_dir.display()
        );
    }
    let preview = import::preview(parsed, &store);
    let mut out = String::new();
    let _ = writeln!(
        out,
        "{} file: {} station(s) found",
        preview.format,
        preview.items.len() + preview.problems.len()
    );
    for item in &preview.items {
        let mark = if item.duplicate {
            "already there"
        } else {
            "new"
        };
        let _ = writeln!(out, "  [{mark}] {}", item.station.name);
    }
    for p in &preview.problems {
        let _ = writeln!(out, "  [skipped] {}: {}", p.label, p.reason);
    }
    let fresh: Vec<_> = preview
        .items
        .iter()
        .filter(|i| !i.duplicate)
        .map(|i| i.station.clone())
        .collect();
    if dry_run {
        let _ = writeln!(
            out,
            "dry run: {} would be added, nothing was written",
            fresh.len()
        );
        return Ok(out);
    }
    if fresh.is_empty() {
        let _ = writeln!(out, "nothing new to add");
        return Ok(out);
    }
    let result = store.add_many(fresh).map_err(|e| anyhow::anyhow!("{e}"))?;
    let _ = writeln!(
        out,
        "added {} station(s) to {}",
        result.added,
        state_dir.join(FILE_NAME).display()
    );
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dir() -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tonearm-cli-{}-{:?}",
            std::process::id(),
            std::thread::current().id()
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn a_dry_run_writes_nothing_and_a_real_run_is_idempotent() {
        let d = dir();
        let file = d.join("webradio_favorites.mpack");
        std::fs::write(&file, super::import::fixtures::mympd_file()).unwrap();
        let state = d.join("state");
        std::fs::create_dir_all(&state).unwrap();

        let out = run_import(&file, &state, true).unwrap();
        assert!(out.contains("[new] Glass Wave"), "{out}");
        assert!(out.contains("[skipped] Broken Local"), "{out}");
        assert!(out.contains("2 would be added"), "{out}");
        assert!(!state.join(FILE_NAME).exists());

        let out = run_import(&file, &state, false).unwrap();
        assert!(out.contains("added 2 station(s)"), "{out}");
        assert_eq!(RadioStore::open(Some(&state)).list().len(), 2);

        let out = run_import(&file, &state, false).unwrap();
        assert!(out.contains("[already there] Glass Wave"), "{out}");
        assert!(out.contains("nothing new"), "{out}");
        assert_eq!(RadioStore::open(Some(&state)).list().len(), 2);
        std::fs::remove_dir_all(d).unwrap();
    }

    #[test]
    fn unreadable_files_and_blocked_stores_are_errors() {
        let d = dir();
        assert!(run_import(&d.join("missing.mpack"), &d, true).is_err());
        let junk = d.join("junk.txt");
        std::fs::write(&junk, "hello").unwrap();
        assert!(run_import(&junk, &d, true).is_err());
        let good = d.join("a.m3u");
        std::fs::write(&good, "https://stream.example.com/a\n").unwrap();
        std::fs::write(d.join(FILE_NAME), "{ broken").unwrap();
        let e = run_import(&good, &d, false).unwrap_err().to_string();
        assert!(e.contains("cannot be used"), "{e}");
        assert_eq!(
            std::fs::read_to_string(d.join(FILE_NAME)).unwrap(),
            "{ broken"
        );
        std::fs::remove_dir_all(d).unwrap();
    }
}
