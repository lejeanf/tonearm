use std::path::Path;
use std::sync::Arc;

use tonearm_proto::{Severity, Source};

use super::{Bin, Song};
use crate::duplicates::{ASIDE_DIR, Duplicates};
use crate::engine::activity::NewEntry;
use crate::fileerror::FileError;

const MAX_DEPTH: usize = 16;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub moved: usize,
    pub failed: Vec<String>,
    pub dropped: usize,
    pub waiting: usize,
}

fn wanted(dups: &Duplicates) -> bool {
    dups.music_root().join(ASIDE_DIR).exists() || !dups.old_aside().is_empty()
}

fn walk(dir: &Path, rel: &str, depth: usize, out: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        let Ok(kind) = e.file_type() else { continue };
        let Some(name) = e.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let path = if rel.is_empty() {
            name
        } else {
            format!("{rel}/{name}")
        };
        if kind.is_dir() && depth < MAX_DEPTH {
            walk(&e.path(), &path, depth + 1, out);
        } else if kind.is_file() || kind.is_symlink() {
            out.push(path);
        }
    }
}

fn prune(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for e in entries.flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            prune(&e.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

pub fn migrate_now(bin: &Bin, dups: &Duplicates) -> Report {
    let mut report = Report::default();
    let root = dups.music_root();
    if !root.is_dir() {
        return report;
    }
    let listed = dups.old_aside();
    let mut found = Vec::new();
    walk(&root.join(ASIDE_DIR), "", 0, &mut found);
    for p in &found {
        let e = listed.get(p).cloned().unwrap_or_default();
        let song = Song {
            title: if e.title.is_empty() {
                p.rsplit('/').next().unwrap_or(p).to_owned()
            } else {
                e.title
            },
            artist: e.artist,
            album: e.album,
            bytes: if e.bytes == 0 {
                std::fs::symlink_metadata(root.join(ASIDE_DIR).join(p)).map_or(0, |m| m.len())
            } else {
                e.bytes
            },
            since_ms: if e.since_ms == 0 {
                crate::util::now_ms()
            } else {
                e.since_ms
            },
            from: "duplicates",
        };
        let moved = bin.move_song(&format!("{ASIDE_DIR}/{p}"), p, song, None);
        bin.stepped(p, p, moved.clone().map(|_| true).map_err(String::from));
        match moved {
            Ok(_) => {
                report.moved += 1;
                dups.forget_old_aside(std::slice::from_ref(p));
            }
            Err(why) => {
                tracing::warn!(path = %p, reason = %why, "a set-aside file stays where it is");
                report.failed.push(format!("{p}: {why}"));
            }
        }
    }
    let gone: Vec<String> = listed
        .keys()
        .filter(|p| !found.contains(p))
        .cloned()
        .collect();
    if !gone.is_empty() && !root.join(ASIDE_DIR).is_dir() {
        tracing::warn!(
            count = gone.len(),
            folder = ASIDE_DIR,
            "set-aside entries kept: their folder is not there (the music folder may not be mounted yet); tried again at the next start"
        );
        report.waiting = gone.len();
    } else if !gone.is_empty() {
        tracing::info!(
            count = gone.len(),
            "set-aside entries whose file is gone are dropped"
        );
        report.dropped = gone.len();
        dups.forget_old_aside(&gone);
    }
    bin.flush();
    dups.save_lists();
    prune(&root.join(ASIDE_DIR));
    report
}

const STARTUP_LIMIT: std::time::Duration = std::time::Duration::from_secs(1800);

async fn tell(
    log: &Option<crate::engine::Handle>,
    severity: Severity,
    code: &'static str,
    text: &str,
) {
    if let Some(log) = log {
        log.log(NewEntry::new(severity, Source::Library, code, text))
            .await;
    }
}

pub async fn run(bin: Arc<Bin>, dups: Arc<Duplicates>, log: Option<crate::engine::Handle>) {
    let Ok(running) = bin.begin("Checking the trash", 0) else {
        return;
    };
    bin.unstoppable();
    let done = {
        let _w = dups.writing().lock().await;
        let _t = bin.writing.lock().await;
        let (b, d) = (bin.clone(), dups.clone());
        bin.off_within(STARTUP_LIMIT, move || {
            let started = b.startup();
            let moved = if d.music_root().is_dir() && wanted(&d) {
                migrate_now(&b, &d)
            } else {
                Report::default()
            };
            Ok::<_, FileError>((started, moved))
        })
        .await
    };
    let (started, report) = match done {
        Ok(done) => done,
        Err(why) => {
            bin.failed(why.to_string());
            Default::default()
        }
    };
    bin.set_left_behind(report.failed.len());
    let mut summary = String::new();
    if report.moved > 0 || !report.failed.is_empty() {
        summary = format!("{} set-aside files moved to the trash", report.moved);
        if !report.failed.is_empty() {
            summary.push_str(&format!(", {} could not move", report.failed.len()));
        }
    }
    bin.end_as(summary);
    drop(running);
    let folder = super::TRASH_DIR;
    if started.renamed {
        let text = format!("The trash folder is now {folder}, at the top of the music folder");
        tell(&log, Severity::Info, "library.trash_renamed", &text).await;
    }
    if let Some(why) = &started.problem {
        let text = format!("The old trash folder could not become {folder}: {why}");
        tell(&log, Severity::Warn, "library.trash_rename_failed", &text).await;
    }
    if started.shared {
        if let Some(why) = dups.rescan().await {
            tell(&log, Severity::Warn, "library.trash_hidden", &why).await;
        } else {
            let text = format!("MPD can read {folder}/.mpdignore again and skips the trash folder");
            tell(&log, Severity::Info, "library.trash_hidden", &text).await;
        }
    }
    if started.found > 0 || started.dropped > 0 {
        let text = format!(
            "The trash list follows its folder: {} listed again, {} no longer there",
            started.found, started.dropped
        );
        tell(&log, Severity::Info, "library.trash_checked", &text).await;
    }
    if report.moved > 0 {
        let text = format!("Moved {} set-aside files into the trash", report.moved);
        tell(&log, Severity::Info, "library.trash_migrated", &text).await;
    }
    if let Some(first) = report.failed.first() {
        let text = format!(
            "{} set-aside files stay in {ASIDE_DIR}, tried again at the next start; first: {first}",
            report.failed.len()
        );
        tell(&log, Severity::Warn, "library.trash_migrate_failed", &text).await;
    }
    if report.dropped > 0 {
        let text = format!(
            "{} set-aside entries were dropped: their file was not there any more",
            report.dropped
        );
        tell(&log, Severity::Info, "library.trash_migrate_dropped", &text).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::duplicates::Config;
    use crate::duplicates::store::{Entry, List, Store};

    struct Rig {
        dir: std::path::PathBuf,
        bin: Arc<Bin>,
        dups: Arc<Duplicates>,
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            let dir =
                std::env::temp_dir().join(format!("tonearm-migrate-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(dir.join("state")).unwrap();
            std::fs::create_dir_all(dir.join("music")).unwrap();
            Self::open(dir)
        }

        fn open(dir: std::path::PathBuf) -> Self {
            let bin = Bin::open(dir.join("music"), Some(&dir.join("state")));
            let dups = Duplicates::new(Config {
                library: None,
                music_root: dir.join("music"),
                state_dir: Some(dir.join("state")),
                mpd: None,
                trash: bin.clone(),
                activity: None,
            });
            Self { dir, bin, dups }
        }

        fn root(&self) -> std::path::PathBuf {
            self.dir.join("music")
        }

        fn old(&self, path: &str, listed: bool) {
            let file = self.root().join(ASIDE_DIR).join(path);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(&file, b"audio").unwrap();
            if listed {
                self.list_old(path);
            }
        }

        fn list_old(&self, path: &str) {
            let e = Entry {
                since_ms: 7,
                title: format!("Title of {path}"),
                artist: "Artist".into(),
                album: "Album".into(),
                bytes: 5,
            };
            Store::open(Some(&self.dir.join("state")))
                .add(List::Aside, vec![(path.to_owned(), e)])
                .unwrap();
        }

        fn files(&self) -> (Vec<u8>, Vec<u8>) {
            let read = |n: &str| std::fs::read(self.dir.join("state").join(n)).unwrap_or_default();
            (read(super::super::FILE_NAME), read("duplicates.json"))
        }
    }

    #[test]
    fn set_aside_files_move_with_what_was_known_of_them_and_the_old_folder_goes() {
        let r = Rig::new("move");
        r.list_old("A/1.flac");
        r.old("A/1.flac", false);
        r.old("B/unlisted.flac", false);
        let r = Rig::open(r.dir.clone());
        let report = migrate_now(&r.bin, &r.dups);
        assert_eq!(
            (report.moved, report.failed.len(), report.dropped),
            (2, 0, 0)
        );
        let items = r.bin.list().items;
        let one = items.iter().find(|i| i.path == "A/1.flac").unwrap();
        assert_eq!((one.title.as_str(), one.since_ms), ("Title of A/1.flac", 7));
        assert!(
            items
                .iter()
                .any(|i| i.path == "B/unlisted.flac" && i.title == "unlisted.flac")
        );
        assert!(!r.root().join(ASIDE_DIR).exists());
        assert!(
            Store::open(Some(&r.dir.join("state")))
                .all(List::Aside)
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn a_second_run_changes_nothing() {
        let r = Rig::new("twice");
        r.old("A/1.flac", true);
        let r = Rig::open(r.dir.clone());
        migrate_now(&r.bin, &r.dups);
        let before = r.files();
        let r = Rig::open(r.dir.clone());
        assert!(!wanted(&r.dups));
        assert_eq!(migrate_now(&r.bin, &r.dups), Report::default());
        assert_eq!(r.files(), before, "both lists byte for byte");
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_move_stays_listed_and_moves_at_a_later_start() {
        let r = Rig::new("fail");
        r.old("A/1.flac", true);
        std::fs::create_dir_all(r.root().join(ASIDE_DIR).join("B")).unwrap();
        std::os::unix::fs::symlink("/dev/null", r.root().join(ASIDE_DIR).join("B/2.flac")).unwrap();
        r.list_old("B/2.flac");
        let r = Rig::open(r.dir.clone());
        let report = migrate_now(&r.bin, &r.dups);
        assert_eq!(report.moved, 1);
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(report.failed[0].starts_with("B/2.flac: "), "{report:?}");
        assert!(
            Store::open(Some(&r.dir.join("state")))
                .all(List::Aside)
                .contains_key("B/2.flac")
        );
        assert!(wanted(&r.dups), "tried again at the next start");
        std::fs::remove_file(r.root().join(ASIDE_DIR).join("B/2.flac")).unwrap();
        std::fs::write(r.root().join(ASIDE_DIR).join("B/2.flac"), b"audio").unwrap();
        let r = Rig::open(r.dir.clone());
        assert_eq!(migrate_now(&r.bin, &r.dups).moved, 1);
        assert!(!r.root().join(ASIDE_DIR).exists());
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn entries_wait_while_the_old_folder_is_missing_and_move_once_it_is_back() {
        let r = Rig::new("unmounted");
        r.list_old("A/1.flac");
        r.list_old("A/2.flac");
        let r = Rig::open(r.dir.clone());
        let report = migrate_now(&r.bin, &r.dups);
        assert_eq!(
            (report.dropped, report.waiting),
            (0, 2),
            "an empty mount point drops nothing"
        );
        assert_eq!(
            Store::open(Some(&r.dir.join("state")))
                .all(List::Aside)
                .len(),
            2
        );
        assert!(wanted(&r.dups), "tried again at the next start");
        r.old("A/1.flac", false);
        r.old("A/2.flac", false);
        let r = Rig::open(r.dir.clone());
        assert_eq!(migrate_now(&r.bin, &r.dups).moved, 2);
        let titles: Vec<String> = r.bin.list().items.into_iter().map(|i| i.title).collect();
        assert!(
            titles.contains(&"Title of A/1.flac".to_owned()),
            "{titles:?}"
        );
        assert!(
            Store::open(Some(&r.dir.join("state")))
                .all(List::Aside)
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&r.dir);
    }

    #[test]
    fn an_entry_whose_file_is_gone_is_dropped_but_only_when_its_folder_is_there() {
        let r = Rig::new("gone");
        r.list_old("A/gone.flac");
        std::fs::remove_dir_all(r.root()).unwrap();
        let r = Rig::open(r.dir.clone());
        assert_eq!(
            migrate_now(&r.bin, &r.dups),
            Report::default(),
            "not mounted: nothing"
        );
        assert!(
            Store::open(Some(&r.dir.join("state")))
                .all(List::Aside)
                .contains_key("A/gone.flac")
        );
        std::fs::create_dir_all(r.root()).unwrap();
        let r = Rig::open(r.dir.clone());
        assert_eq!(
            migrate_now(&r.bin, &r.dups).dropped,
            0,
            "an empty mount point"
        );
        std::fs::create_dir_all(r.root().join(ASIDE_DIR)).unwrap();
        let r = Rig::open(r.dir.clone());
        assert_eq!(migrate_now(&r.bin, &r.dups).dropped, 1);
        assert!(
            Store::open(Some(&r.dir.join("state")))
                .all(List::Aside)
                .is_empty()
        );
        let _ = std::fs::remove_dir_all(&r.dir);
    }
}
