//! The one-time move of what Duplicates set aside in [`ASIDE_DIR`] before the shared trash
//! (docs/ARCHITECTURE.md, "Trash"). It runs at each start while something is left to move,
//! so a file that could not move once moves when the cause is gone; nothing is deleted.

use std::path::Path;
use std::sync::Arc;

use tonearm_proto::{Severity, Source};

use super::{Bin, Saved, Song};
use crate::duplicates::{ASIDE_DIR, Duplicates};
use crate::engine::activity::NewEntry;

/// Folders below [`ASIDE_DIR`] looked into at most.
const MAX_DEPTH: usize = 16;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub moved: usize,
    /// "path: reason" for each file that stays in [`ASIDE_DIR`].
    pub failed: Vec<String>,
    /// Listed entries whose file was not there any more.
    pub dropped: usize,
    /// Listed entries kept because the old folder itself is not there (a music folder not
    /// mounted yet is often an empty folder).
    pub waiting: usize,
}

/// Whether there is anything to move: the old folder, or entries listed in the old list.
fn wanted(dups: &Duplicates) -> bool {
    dups.music_root().join(ASIDE_DIR).exists() || !dups.old_aside().is_empty()
}

/// The files under `dir`, relative to it with `/`; links and odd names are left out.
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

/// Removes the empty folders under `dir`, then `dir` itself when it is empty.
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

/// Moves every file of [`ASIDE_DIR`] into the trash, with what the old list knew of it. Each
/// file moves only while it is still in the old folder, so a second run does nothing. The
/// caller holds both locks.
pub fn migrate_now(bin: &Bin, dups: &Duplicates) -> Report {
    let mut report = Report::default();
    let root = dups.music_root();
    if !root.is_dir() {
        return report;
    }
    let listed = dups.old_aside();
    let mut found = Vec::new();
    walk(&root.join(ASIDE_DIR), "", 0, &mut found);
    let flush = || dups.save_lists();
    let mut saved = Saved::new(bin, Some(&flush));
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
                crate::lidarr::now_ms()
            } else {
                e.since_ms
            },
            from: "duplicates",
        };
        let moved = bin.move_song_at(&format!("{ASIDE_DIR}/{p}"), p, song, &mut saved);
        bin.stepped(p, moved.clone());
        match moved {
            Ok(()) => {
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
        saved.changed();
    }
    drop(saved);
    prune(&root.join(ASIDE_DIR));
    report
}

/// Runs [`migrate_now`] as the trash's job when there is anything to move, and says what
/// happened in the activity log.
pub async fn run(bin: Arc<Bin>, dups: Arc<Duplicates>, activity: Option<crate::engine::Handle>) {
    if !dups.music_root().is_dir() || !wanted(&dups) {
        return;
    }
    let Ok(running) = bin.begin("Moving set-aside songs to the trash", 0) else {
        return;
    };
    bin.unstoppable();
    let report = {
        let _w = dups.writing().lock().await;
        let _t = bin.writing.lock().await;
        let (b, d) = (bin.clone(), dups.clone());
        tokio::task::spawn_blocking(move || migrate_now(&b, &d))
            .await
            .unwrap_or_default()
    };
    bin.set_left_behind(report.failed.len());
    bin.summarize("Moved to the trash", None);
    drop(running);
    let Some(log) = activity else { return };
    if report.moved > 0 {
        log.log(NewEntry::new(
            Severity::Info,
            Source::Library,
            "library.trash_migrated",
            &format!("Moved {} set-aside files into the trash", report.moved),
        ))
        .await;
    }
    if let Some(first) = report.failed.first() {
        log.log(NewEntry::new(
            Severity::Warn,
            Source::Library,
            "library.trash_migrate_failed",
            &format!(
                "{} set-aside files stay in {ASIDE_DIR}, tried again at the next start; first: {first}",
                report.failed.len()
            ),
        ))
        .await;
    }
    if report.dropped > 0 {
        log.log(NewEntry::new(
            Severity::Info,
            Source::Library,
            "library.trash_migrate_dropped",
            &format!(
                "{} set-aside entries were dropped: their file was not there any more",
                report.dropped
            ),
        ))
        .await;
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

        /// A file set aside the old way: in the folder, and listed unless `listed` is false.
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
        let items = r.dups.list(List::Aside).items;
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
        let titles: Vec<String> = r
            .dups
            .list(List::Aside)
            .items
            .into_iter()
            .map(|i| i.title)
            .collect();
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
