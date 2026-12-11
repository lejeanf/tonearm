//! The duplicate finder against the fake MPD and real files in a temporary music folder:
//! exact copies found by their audio, flagging hides a copy from the library, setting aside
//! moves a file into the hidden folder and back, emptying deletes only what was set aside,
//! and a music folder that cannot be written is only previewed.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use tonearm::duplicates::store::List;
use tonearm::duplicates::{Config, Duplicates};
use tonearm::library::{self, LibraryConfig};
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::trash::{Bin, TRASH_DIR};
use tonearm_proto::duplicates::DupOverview;
use tonearm_proto::tidy::WorkStatus;

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct Rig {
    _mpd: FakeMpd,
    _server: Server,
    dir: PathBuf,
    library: library::Handle,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

impl Rig {
    fn root(&self) -> PathBuf {
        self.dir.join("music")
    }

    fn finder(&self, root: PathBuf) -> Arc<Duplicates> {
        Duplicates::new(Config {
            library: Some(self.library.clone()),
            music_root: root.clone(),
            state_dir: Some(self.dir.join("state")),
            mpd: None,
            trash: Bin::open(root.clone(), Some(&self.dir.join("state"))),
            activity: None,
        })
    }
}

/// A FLAC whose STREAMINFO carries the audio checksum `sum`, with a comment `tag`.
fn flac(sum: u8, tag: &str) -> Vec<u8> {
    let mut v = b"fLaC".to_vec();
    v.extend([0x00, 0, 0, 34]);
    let mut info = [0u8; 34];
    info[18..34].fill(sum);
    v.extend(info);
    v.extend([0x84, 0, 0, u8::try_from(tag.len()).unwrap_or(0)]);
    v.extend(tag.as_bytes());
    v.extend(b"frames");
    v
}

const MAIN: &str = "X/One/01 Song.flac";
const DOWNLOAD: &str = "Downloads/X/One/01 Song.flac";
const HEROES: &str = "Y/Original/01 Heroes.flac";
const REMASTER: &str = "Y/Best Of/05 Heroes.mp3";

async fn start(tag: &str) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!("tonearm-dups-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("state"))?;
    let files: [(&str, Vec<u8>); 6] = [
        (MAIN, flac(1, "TITLE=Song")),
        (DOWNLOAD, flac(1, "TITLE=Song, with other tags")),
        (HEROES, flac(2, "TITLE=Heroes")),
        (REMASTER, b"ID3 not really, other audio".to_vec()),
        ("Z/Studio/01 Tune.flac", flac(3, "")),
        ("Z/Live/01 Tune.flac", flac(4, "")),
    ];
    for (p, bytes) in &files {
        let f = dir.join("music").join(p);
        std::fs::create_dir_all(f.parent().ok_or("no parent")?)?;
        std::fs::write(f, bytes)?;
    }
    let mpd = FakeMpd::new(vec![
        FakeSong::new(MAIN, "Song", "X", "One", 200).track(1),
        FakeSong::new(DOWNLOAD, "Song", "X", "One", 200).track(1),
        FakeSong::new(HEROES, "Heroes", "Y", "Original", 181).track(1),
        FakeSong::new(REMASTER, "Heroes (Remastered 2011)", "Y", "Best Of", 180).track(5),
        FakeSong::new("Z/Studio/01 Tune.flac", "Tune", "Z", "Studio", 240).track(1),
        FakeSong::new("Z/Live/01 Tune.flac", "Tune (Live)", "Z", "Live", 300).track(1),
    ]);
    let socket = dir.join("mpd.sock");
    let server = mpd.serve_unix(&socket)?;
    let library = library::spawn(LibraryConfig {
        client: Client::new(Endpoint::Unix(socket), None),
        state_dir: None,
        music_root: None,
        photos: None,
    });
    let started = Instant::now();
    while library.raw_index().built_ms == 0 {
        if started.elapsed() > Duration::from_secs(10) {
            return Err("the library was not built".into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(Rig {
        _mpd: mpd,
        _server: server,
        dir,
        library,
    })
}

async fn until(what: &str, ok: impl Fn() -> bool) -> TestResult {
    let started = Instant::now();
    while !ok() {
        if started.elapsed() > Duration::from_secs(5) {
            return Err(format!("timed out: {what}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

async fn finished(d: &Duplicates) -> Result<WorkStatus, Box<dyn std::error::Error>> {
    until("the job ends", || !d.job().running).await?;
    Ok(d.job())
}

fn group<'a>(o: &'a DupOverview, title: &str) -> &'a tonearm_proto::duplicates::DupGroup {
    o.groups
        .iter()
        .find(|g| g.title == title)
        .unwrap_or_else(|| panic!("no group {title}: {o:?}"))
}

fn exists(root: &Path, p: &str) -> bool {
    root.join(p).exists()
}

/// Whether `p` is in the trash, under whichever entry folder.
fn in_trash(root: &Path, p: &str) -> bool {
    std::fs::read_dir(root.join(TRASH_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().join(p).exists())
}

/// The entry folders left in the trash.
fn trash_folders(root: &Path) -> usize {
    std::fs::read_dir(root.join(TRASH_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .count()
}

#[tokio::test]
async fn exact_copies_are_set_aside_and_put_back_and_other_copies_are_compared() -> TestResult {
    let rig = start("flow").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    d.refresh().await;
    let o = d.overview().await;
    assert!(o.ready && o.writable && !o.checking, "{o:?}");
    assert_eq!(o.groups.len(), 2, "live and studio are not one song: {o:?}");

    let song = group(&o, "Song");
    assert!(song.all_same(), "only tags differ: {song:?}");
    let spare: Vec<&str> = song
        .copies
        .iter()
        .filter(|c| c.spare)
        .map(|c| c.path.as_str())
        .collect();
    assert_eq!(spare, [DOWNLOAD], "the copy in Downloads goes");
    assert_eq!(o.spares, 1);

    let heroes = group(&o, "Heroes");
    assert!(!heroes.all_same(), "a FLAC and an MP3 are compared by ear");
    assert!(heroes.copies.iter().all(|c| !c.spare && c.same == 0));
    assert_eq!(heroes.copies[heroes.keep].path, HEROES, "lossless is kept");

    assert!(d.flag(vec![HEROES.into(), REMASTER.into()]).await.is_err());
    assert_eq!(d.flag(vec![REMASTER.into()]).await?.done, 1);
    until("the flagged copy leaves the library", || {
        rig.library.index().track(REMASTER).is_none()
    })
    .await?;
    assert!(rig.library.raw_index().track(REMASTER).is_some());
    assert!(exists(&root, REMASTER), "flagging never touches a file");
    assert_eq!(d.list(List::Flagged).items.len(), 1);
    assert_eq!(d.unflag(vec![REMASTER.into()]).await?.done, 1);
    until("an unflagged copy comes back", || {
        rig.library.index().track(REMASTER).is_some()
    })
    .await?;

    assert!(d.set_aside(vec![MAIN.into()]).await.is_err());
    assert!(d.set_aside(vec![REMASTER.into()]).await.is_err());
    let started = d.set_aside(Vec::new()).await?;
    assert!(
        started.running,
        "the answer is a job that started: {started:?}"
    );
    assert_eq!((started.total, started.what.as_str()), (1, "Setting aside"));
    let done = finished(&d).await?;
    assert_eq!((done.moved, done.failed.len()), (1, 0), "{done:?}");
    assert_eq!(done.summary, "Set aside 1 file");
    assert_eq!(
        d.overview().await.job,
        done,
        "the page reads it in the overview"
    );
    assert!(!exists(&root, DOWNLOAD));
    assert!(in_trash(&root, DOWNLOAD));
    assert!(exists(&root, MAIN));
    assert_eq!(d.list(List::Aside).items[0].path, DOWNLOAD);

    d.put_back(vec![DOWNLOAD.into()]).await?;
    assert_eq!(finished(&d).await?.summary, "Put back 1 file");
    assert!(exists(&root, DOWNLOAD));
    assert_eq!(trash_folders(&root), 0, "empty folders go");
    assert!(d.list(List::Aside).items.is_empty());

    d.set_aside(Vec::new()).await?;
    finished(&d).await?;
    let emptied = d.empty().await?;
    assert_eq!(emptied.done, 1);
    assert!(!exists(&root, DOWNLOAD) && trash_folders(&root) == 0);
    assert!(exists(&root, MAIN) && exists(&root, HEROES) && exists(&root, REMASTER));

    d.dismiss(&heroes.id).await?;
    assert!(
        d.overview()
            .await
            .groups
            .iter()
            .all(|g| g.title != "Heroes")
    );
    Ok(())
}

#[tokio::test]
async fn the_earlier_copy_of_a_completed_album_is_set_aside_and_can_be_put_back() -> TestResult {
    let rig = start("replaced").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    assert!(
        d.set_aside_replaced(vec!["Nowhere/01 Gone.flac".into()])
            .await
            .is_err(),
        "only tracks of the library"
    );
    assert!(
        d.set_aside_replaced(vec!["../escape.flac".into()])
            .await
            .is_err()
    );
    let mut bell = d.changes();
    bell.borrow_and_update();
    let done = d.set_aside_replaced(vec![REMASTER.into()]).await?;
    assert_eq!((done.done, done.failed.len()), (1, 0), "{done:?}");
    assert!(
        bell.has_changed()?,
        "setting aside rings, so the counts follow"
    );
    assert!(!exists(&root, REMASTER));
    assert!(in_trash(&root, REMASTER));
    let aside = d.list(List::Aside);
    assert_eq!(aside.items.len(), 1);
    assert_eq!(aside.items[0].path, REMASTER);
    assert_eq!(aside.items[0].title, "Heroes (Remastered 2011)");
    d.put_back(vec![REMASTER.into()]).await?;
    assert_eq!(finished(&d).await?.moved, 1);
    assert!(exists(&root, REMASTER));
    Ok(())
}

#[tokio::test]
async fn a_music_folder_that_cannot_be_written_is_only_previewed() -> TestResult {
    let rig = start("ro").await?;
    let d = rig.finder(rig.dir.join("not-mounted"));
    d.refresh().await;
    let o = d.overview().await;
    assert!(o.ready && !o.writable && !o.why.is_empty(), "{o:?}");
    assert!(d.flag(vec![REMASTER.into()]).await.is_err());
    assert!(d.set_aside(Vec::new()).await.is_err());
    assert!(d.empty().await.is_err());
    assert!(d.dismiss("0123456789abcdef").await.is_err());
    assert!(exists(&rig.root(), DOWNLOAD));
    Ok(())
}

#[tokio::test]
async fn the_count_for_the_music_page_is_the_number_of_songs_listed() -> TestResult {
    let rig = start("count").await?;
    let d = rig.finder(rig.root());
    let mut bell = d.changes();
    assert_eq!(
        d.to_review(),
        0,
        "nothing is known before the library is read"
    );
    d.refresh().await;
    assert!(bell.has_changed()?, "a look through the library rings");
    bell.borrow_and_update();
    let listed = |d: &Arc<Duplicates>| {
        let d = d.clone();
        async move { u32::try_from(d.overview().await.groups.len()).unwrap_or(u32::MAX) }
    };
    assert_eq!((d.to_review(), listed(&d).await), (2, 2));

    d.flag(vec![REMASTER.into()]).await?;
    assert!(bell.has_changed()?, "flagging rings");
    bell.borrow_and_update();
    assert_eq!((d.to_review(), listed(&d).await), (1, 1));
    d.unflag(vec![REMASTER.into()]).await?;
    assert_eq!((d.to_review(), listed(&d).await), (2, 2));

    let heroes = group(&d.overview().await, "Heroes").id.clone();
    bell.borrow_and_update();
    d.dismiss(&heroes).await?;
    assert!(bell.has_changed()?, "\"not duplicates\" rings");
    assert_eq!((d.to_review(), listed(&d).await), (1, 1));

    d.set_aside(Vec::new()).await?;
    finished(&d).await?;
    assert_eq!(
        d.to_review(),
        listed(&d).await,
        "the same before MPD has scanned again"
    );
    Ok(())
}
