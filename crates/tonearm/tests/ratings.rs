//! Ratings and the album trash, over a real folder and the fake MPD.
#![cfg(unix)]

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tonearm::library::{self, LibraryConfig};
use tonearm::lidarr::{Lidarr, LidarrConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::ratings::Ratings;
use tonearm::settings::{Settings, Values};
use tonearm::trash::{Config, TRASH_DIR, Trash};
use tonearm_proto::Rating;
use tonearm_proto::library::LibItem;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
    library: library::Handle,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// An album in its own folder (with a cover), and two albums sharing one folder.
const SONGS: [(&str, &str, &str, &str); 4] = [
    ("A/Own/01.flac", "A", "Own", "First"),
    ("A/Own/02.flac", "A", "Own", "Second"),
    ("B/mixed/one.flac", "B", "One", "Alpha"),
    ("B/mixed/two.flac", "B", "Two", "Beta"),
];

fn songs(list: &[(&str, &str, &str, &str)]) -> Vec<FakeSong> {
    list.iter()
        .map(|(uri, artist, album, title)| FakeSong::new(uri, title, artist, album, 60))
        .collect()
}

async fn until(what: &str, ok: impl Fn() -> bool) -> TestResult {
    let started = Instant::now();
    while !ok() {
        if started.elapsed() > Duration::from_secs(10) {
            return Err(format!("timed out: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

impl Rig {
    async fn start(tag: &str) -> Result<Self, Box<dyn std::error::Error>> {
        let dir =
            std::env::temp_dir().join(format!("tonearm-ratings-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("state"))?;
        for path in SONGS.map(|s| s.0).into_iter().chain(["A/Own/cover.jpg"]) {
            let f = dir.join("music").join(path);
            std::fs::create_dir_all(f.parent().ok_or("no parent")?)?;
            std::fs::write(f, b"12345")?;
        }
        let mpd = FakeMpd::new(songs(&SONGS));
        let socket = dir.join("mpd.sock");
        let server = mpd.serve_unix(&socket)?;
        let library = library::spawn(LibraryConfig {
            client: Client::new(Endpoint::Unix(socket), None),
            state_dir: None,
            music_root: None,
            photos: None,
        });
        until("the library", || library.raw_index().built_ms > 0).await?;
        Ok(Self {
            mpd,
            _server: server,
            dir,
            library,
        })
    }

    fn root(&self) -> PathBuf {
        self.dir.join("music")
    }

    fn ratings(&self) -> Arc<Ratings> {
        Ratings::start(Some(self.library.clone()), Some(self.dir.join("state")))
    }

    fn trash(&self, ratings: &Arc<Ratings>) -> Arc<Trash> {
        let lidarr = Lidarr::start(LidarrConfig {
            settings: Settings::in_memory(Values::new()),
            secrets: None,
            state_dir: None,
            library: Some(self.library.clone()),
            music_root: self.root(),
            poll: None,
            connect_to: None,
            listenbrainz_url: None,
            musicbrainz: tonearm::net::Fetcher::new(None),
            musicbrainz_url: String::new(),
            musicbrainz_mirror: false,
            activity: None,
            import: None,
        });
        Trash::new(Config {
            library: Some(self.library.clone()),
            music_root: self.root(),
            state_dir: Some(self.dir.join("state")),
            mpd: None,
            lidarr,
            ratings: ratings.clone(),
            activity: None,
        })
    }

    fn album(&self, title: &str) -> u32 {
        self.library
            .raw_index()
            .albums
            .iter()
            .find(|a| a.title == title)
            .map_or(0, |a| a.id)
    }

    /// What MPD lists after a rescan of what is left.
    async fn rescanned(&self, list: &[(&str, &str, &str, &str)]) -> TestResult {
        self.mpd.set_library(songs(list));
        until("the rescan", || {
            let index = self.library.raw_index();
            list.iter().all(|s| index.track(s.0).is_some())
                && index.albums.iter().map(|a| a.tracks.len()).sum::<usize>() == list.len()
        })
        .await
    }
}

#[tokio::test]
async fn ratings_survive_a_restart_and_follow_a_renamed_file() -> TestResult {
    let rig = Rig::start("keep").await?;
    let ratings = rig.ratings();
    let first = LibItem::Track {
        uri: "A/Own/01.flac".into(),
    };
    ratings.rate(&first, Some(Rating::Like))?;
    ratings.rate(
        &LibItem::Album {
            id: rig.album("One"),
        },
        Some(Rating::Dislike),
    )?;
    assert_eq!(ratings.list().tracks.len(), 1);

    let mut moved = SONGS;
    moved[0].0 = "A/Own/01 - First.flac";
    rig.rescanned(&moved).await?;
    let again = rig.ratings();
    again.refresh();
    let view = again.subscribe().borrow().clone();
    let disliked = format!("-\t{}", rig.album("One"));
    assert_eq!(
        view.lines().collect::<Vec<_>>(),
        ["+A/Own/01 - First.flac", disliked.as_str()]
    );

    again.rate(
        &LibItem::Track {
            uri: "A/Own/01 - First.flac".into(),
        },
        None,
    )?;
    assert!(rig.ratings().list().tracks.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_album_goes_to_the_trash_with_its_folder_and_comes_back() -> TestResult {
    let rig = Rig::start("trash").await?;
    let ratings = rig.ratings();
    let trash = rig.trash(&ratings);
    let own = rig.album("Own");

    let preview = trash.preview(own).await;
    assert_eq!(
        (preview.files, preview.bytes, preview.blocked.as_str()),
        (3, 15, "")
    );
    assert!(!preview.lidarr);

    let done = trash.remove(own, false).await?;
    let root = rig.root();
    assert!(!root.join("A").exists(), "the empty artist folder goes too");
    let kept = root.join(TRASH_DIR).join(done.id.to_string());
    assert!(kept.join("A/Own/cover.jpg").exists());
    assert_eq!(
        std::fs::read_to_string(root.join(TRASH_DIR).join(".mpdignore"))?,
        "*\n"
    );
    assert_eq!(trash.list().items.len(), 1);

    rig.rescanned(&SONGS[2..]).await?;
    ratings.refresh();
    assert!(ratings.taste().album_disliked("A", "Own"));

    trash.restore(done.id).await?;
    assert!(root.join("A/Own/02.flac").exists() && !kept.exists());
    assert!(trash.list().items.is_empty());
    assert!(
        !ratings.taste().album_disliked("A", "Own"),
        "rating put back"
    );
    Ok(())
}

#[tokio::test]
async fn only_its_own_files_leave_a_shared_folder_and_emptying_deletes_them() -> TestResult {
    let rig = Rig::start("shared").await?;
    let ratings = rig.ratings();
    let trash = rig.trash(&ratings);

    let done = trash.remove(rig.album("One"), false).await?;
    let root = rig.root();
    assert!(!root.join("B/mixed/one.flac").exists());
    assert!(root.join("B/mixed/two.flac").exists());

    // Something is there again: the restore leaves both alone.
    std::fs::write(root.join("B/mixed/one.flac"), b"new")?;
    assert!(trash.restore(done.id).await.is_err());
    assert_eq!(std::fs::read(root.join("B/mixed/one.flac"))?, b"new");

    trash.empty().await?;
    assert!(trash.list().items.is_empty());
    assert!(!root.join(TRASH_DIR).join(done.id.to_string()).exists());
    assert!(root.join("B/mixed/two.flac").exists());
    Ok(())
}
