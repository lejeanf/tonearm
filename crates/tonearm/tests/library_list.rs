#![allow(dead_code)]

mod support;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use support::*;
use tonearm::library::list::{Config, LibraryList, List, PREFIX, Places, STATE_FILE};
use tonearm::mpd::fake::{FakeMpd, FakeSong};
use tonearm_proto::library::ListStatus;

type Failed = Box<dyn std::error::Error>;
type TestResult = Result<(), Failed>;

const LONG: Duration = Duration::from_secs(10);

fn songs(albums: usize) -> Vec<FakeSong> {
    (0..albums)
        .map(|n| {
            FakeSong::new(
                &format!("Artist {n}/Album/01.flac"),
                "Song",
                &format!("Artist {n}"),
                "Album",
                200,
            )
        })
        .collect()
}

struct Rig {
    mpd: MpdRig,
    web: Harness,
    dir: TempDir,
}

impl Rig {
    async fn start(tag: &str, albums: usize, settle: Duration) -> Result<Self, Failed> {
        let dir = TempDir::new(&format!("list-{tag}"))?;
        for sub in ["nas", "music/Artist 0"] {
            std::fs::create_dir_all(dir.join(sub))?;
        }
        let mpd = mpd_rig(FakeMpd::new(songs(albums)), &dir, None)?;
        eventually("the library", LONG, || mpd.library.index().built_ms > 0).await?;
        let (player, library) = (mpd.player.clone(), mpd.library.clone());
        let (state, nas, music) = (dir.join("state"), dir.join("nas"), dir.join("music"));
        let web = harness_tuned(None, fixture_assets(), move |cfg| {
            cfg.player = Some(player);
            cfg.library = Some(library);
            cfg.state_dir = Some(state);
            cfg.list_dir = Some(nas);
            cfg.music_root = music;
            cfg.list_settle = settle;
        })
        .await?;
        Ok(Self { mpd, web, dir })
    }

    fn lists(&self) -> Vec<PathBuf> {
        let mut found: Vec<PathBuf> = std::fs::read_dir(self.dir.join("nas"))
            .into_iter()
            .flatten()
            .filter_map(|e| Some(e.ok()?.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "json"))
            .collect();
        found.sort();
        found
    }

    fn latest(&self) -> Option<List> {
        read(self.lists().last()?)
    }

    async fn status(&self) -> Result<ListStatus, Failed> {
        let (code, body) = http_json(self.web.addr, "GET", "/api/library-list", None).await?;
        assert_eq!(code, 200, "{body}");
        Ok(serde_json::from_value(body)?)
    }

    async fn save_now(&self) -> TestResult {
        let (code, body) = http_json(self.web.addr, "POST", "/api/library-list/save", None).await?;
        assert_eq!(code, 202, "{body}");
        Ok(())
    }

    async fn warnings(&self) -> Vec<String> {
        let snap = self.mpd.player.subscribe().await.expect("a player").0;
        let all = snap.activity.iter();
        all.filter(|e| e.code.starts_with("library.list"))
            .map(|e| format!("{}: {}", e.code, e.message))
            .collect()
    }
}

fn read(path: &Path) -> Option<List> {
    serde_json::from_slice(&std::fs::read(path).ok()?).ok()
}

#[tokio::test]
async fn the_list_is_saved_by_itself_once_the_library_is_read_and_again_when_it_changes()
-> TestResult {
    let rig = Rig::start("auto", 3, Duration::from_millis(20)).await?;
    eventually("the first list", LONG, || rig.lists().len() == 1).await?;
    let first = rig.latest().ok_or("no list")?;
    assert_eq!(first.album_count, 3);
    let name = rig.lists()[0]
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
    assert!(
        name.starts_with(PREFIX) && name.ends_with(".json"),
        "{name}"
    );
    let kept = read(&rig.dir.join("state").join(STATE_FILE)).ok_or("no kept list")?;
    assert_eq!(kept.albums, first.albums);
    let status = rig.status().await?;
    assert_eq!(status.albums, 3, "{status:?}");
    assert_eq!(status.file.as_deref(), Some(name.as_str()));
    assert_eq!(status.problem, None);
    assert!(status.written_ms.is_some(), "{status:?}");
    assert_eq!(
        status.folder,
        Some(rig.dir.join("nas").display().to_string())
    );
    rig.mpd.mpd.set_library(songs(5));
    rig.mpd.library.rescan().await?;
    eventually("the changed list", LONG, || {
        rig.latest().is_some_and(|l| l.album_count == 5)
    })
    .await?;
    assert_eq!(rig.warnings().await, Vec::<String>::new());
    Ok(())
}

#[tokio::test]
async fn albums_set_aside_are_left_out() -> TestResult {
    let dir = TempDir::new("list-hidden")?;
    for sub in ["nas", "music/Artist 0"] {
        std::fs::create_dir_all(dir.join(sub))?;
    }
    let mpd = mpd_rig(FakeMpd::new(songs(3)), &dir, None)?;
    eventually("the library", LONG, || mpd.library.index().built_ms > 0).await?;
    let hidden = HashSet::from(["Artist 1/Album/01.flac".to_owned()]);
    assert!(mpd.library.set_hidden(Arc::new(hidden)));
    eventually("the hiding", LONG, || mpd.library.index().albums.len() == 2).await?;
    assert_eq!(mpd.library.raw_index().albums.len(), 3);
    let list = LibraryList::start(Config {
        places: Places {
            state: None,
            folder: Some(dir.join("nas")),
            music_root: dir.join("music"),
        },
        library: Some(mpd.library.clone()),
        player: None,
        settle: Duration::from_secs(600),
    });
    assert!(list.write_now());
    eventually("the list", LONG, || list.status().file.is_some()).await?;
    let name = list.status().file.ok_or("no file")?;
    let saved = read(&dir.join("nas").join(name)).ok_or("no list")?;
    let artists: Vec<_> = saved.albums.iter().map(|e| e.artist.as_str()).collect();
    assert_eq!(artists, ["Artist 0", "Artist 2"]);
    Ok(())
}

#[tokio::test]
async fn a_library_that_shrank_is_saved_with_one_warning_and_an_unmounted_folder_says_so()
-> TestResult {
    let rig = Rig::start("warn", 10, Duration::from_secs(600)).await?;
    rig.save_now().await?;
    eventually("the first list", LONG, || rig.lists().len() == 1).await?;
    rig.mpd.mpd.set_library(songs(4));
    rig.mpd.library.rescan().await?;
    eventually("the rescan", LONG, || {
        rig.mpd.library.index().albums.len() == 4
    })
    .await?;
    std::fs::rename(
        rig.lists()[0].clone(),
        rig.dir.join("nas").join(format!("{PREFIX}2000-01-01.json")),
    )?;
    rig.save_now().await?;
    eventually("the smaller list", LONG, || rig.lists().len() == 2).await?;
    let mut status = rig.status().await?;
    for _ in 0..100 {
        if status.shrunk_from.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        status = rig.status().await?;
    }
    assert_eq!(
        (status.albums, status.shrunk_from),
        (4, Some(10)),
        "{status:?}"
    );
    let warnings = rig.warnings().await;
    assert_eq!(warnings.len(), 1, "{warnings:?}");
    assert!(
        warnings[0].starts_with("library.list_shrunk: The library list went from 10 albums to 4"),
        "{warnings:?}"
    );
    let kept = rig.lists();
    std::fs::rename(rig.dir.join("nas"), rig.dir.join("away"))?;
    for _ in 0..2 {
        rig.save_now().await?;
        let mut status = rig.status().await?;
        for _ in 0..100 {
            if status.problem.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            status = rig.status().await?;
        }
        assert!(
            status.problem.is_some_and(|p| p.contains("nas")),
            "the card says why"
        );
    }
    rig.mpd.mpd.set_library(songs(1));
    rig.mpd.library.rescan().await?;
    eventually("the rescan", LONG, || {
        rig.mpd.library.index().albums.len() == 1
    })
    .await?;
    rig.save_now().await?;
    let mut warnings = rig.warnings().await;
    for _ in 0..100 {
        if warnings
            .iter()
            .filter(|w| w.contains("list_shrunk"))
            .count()
            == 2
        {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
        warnings = rig.warnings().await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!rig.dir.join("nas").exists(), "the folder was made");
    let warnings = rig.warnings().await;
    let about: Vec<_> = warnings
        .iter()
        .map(|w| w.split(':').next().unwrap_or_default())
        .collect();
    assert_eq!(
        about,
        [
            "library.list_shrunk",
            "library.list_not_saved",
            "library.list_shrunk"
        ],
        "told once, not at every try: {warnings:?}"
    );
    assert!(
        warnings[1].starts_with("library.list_not_saved: "),
        "{warnings:?}"
    );
    std::fs::rename(rig.dir.join("away"), rig.dir.join("nas"))?;
    assert_eq!(rig.lists(), kept);
    Ok(())
}

#[tokio::test]
async fn saving_now_needs_the_admin_when_one_is_set() -> TestResult {
    let token = tonearm::web::admin::AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let web = harness_tuned(Some(token), fixture_assets(), |_| {}).await?;
    let (code, _) = http_json(web.addr, "POST", "/api/library-list/save", None).await?;
    assert!(code == 401 || code == 403, "{code}");
    let (code, body) = http_json(web.addr, "GET", "/api/library-list", None).await?;
    assert_eq!(code, 200, "{body}");
    Ok(())
}
