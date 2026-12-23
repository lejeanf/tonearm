mod support;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::task::Poll;
use std::time::{Duration, Instant};

use support::{
    blocking_work_done, flac_tagged, give_up_waiting_until, hold_the_blocking_thread, in_trash,
    with_one_blocking_thread,
};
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
        self.finder_and_bin(root).0
    }

    fn finder_and_bin(&self, root: PathBuf) -> (Arc<Duplicates>, Arc<Bin>) {
        let bin = Bin::open(root.clone(), Some(&self.dir.join("state")));
        let d = Duplicates::new(Config {
            library: Some(self.library.clone()),
            music_root: root,
            state_dir: Some(self.dir.join("state")),
            mpd: None,
            trash: bin.clone(),
            activity: None,
        });
        (d, bin)
    }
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
        (MAIN, flac_tagged(1, "TITLE=Song")),
        (DOWNLOAD, flac_tagged(1, "TITLE=Song, with other tags")),
        (HEROES, flac_tagged(2, "TITLE=Heroes")),
        (REMASTER, b"ID3 not really, other audio".to_vec()),
        ("Z/Studio/01 Tune.flac", flac_tagged(3, "")),
        ("Z/Live/01 Tune.flac", flac_tagged(4, "")),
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

fn open_again(rig: &Rig) -> Arc<Bin> {
    Bin::open(rig.root(), Some(&rig.dir.join("state")))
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

fn trash_folders(root: &Path) -> usize {
    std::fs::read_dir(root.join(TRASH_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .count()
}

#[tokio::test]
async fn exact_copies_are_set_aside_and_other_copies_are_compared() -> TestResult {
    let rig = start("flow").await?;
    let root = rig.root();
    let (d, bin) = rig.finder_and_bin(root.clone());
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

    let both = d.flag(vec![HEROES.into(), REMASTER.into()]).await?;
    assert_eq!((both.done, both.failed.len()), (0, 2), "{both:?}");
    assert!(both.failed[0].contains("keep at least one copy"));
    assert_eq!(d.flag(vec![REMASTER.into()]).await?.done, 1);
    until("the flagged copy leaves the library", || {
        rig.library.index().track(REMASTER).is_none()
    })
    .await?;
    assert!(rig.library.raw_index().track(REMASTER).is_some());
    assert!(exists(&root, REMASTER), "flagging never touches a file");
    assert_eq!(d.flagged().items.len(), 1);
    assert_eq!(d.unflag(vec![REMASTER.into()]).await?.done, 1);
    until("an unflagged copy comes back", || {
        rig.library.index().track(REMASTER).is_some()
    })
    .await?;

    let started = d.set_aside(Vec::new()).await?;
    assert!(
        started.running,
        "the answer is a job that started: {started:?}"
    );
    assert_eq!((started.total, started.what.as_str()), (1, "Setting aside"));
    let done = finished(&d).await?;
    assert_eq!((done.moved, done.failed.len()), (1, 0), "{done:?}");
    assert_eq!(done.summary, "1 of 1 set aside");
    assert_eq!(
        d.overview().await.job,
        done,
        "the page reads it in the overview"
    );
    assert!(!exists(&root, DOWNLOAD));
    assert!(in_trash(&root, DOWNLOAD));
    assert!(exists(&root, MAIN));
    assert_eq!(bin.list().items[0].path, DOWNLOAD);
    assert!(exists(&root, HEROES) && exists(&root, REMASTER));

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
async fn the_earlier_copy_of_a_completed_album_is_set_aside() -> TestResult {
    let rig = start("replaced").await?;
    let root = rig.root();
    let (d, bin) = rig.finder_and_bin(root.clone());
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
    let aside = bin.list().items;
    assert_eq!(aside.len(), 1);
    assert_eq!(aside[0].path, REMASTER);
    assert_eq!(aside[0].title, "Heroes (Remastered 2011)");
    assert_eq!(open_again(&rig).list().items.len(), 1, "the list is saved");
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

const VISIBLE_TRASH: &str = "_Tonearm_Trash";

fn files_under(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        if e.file_type().is_ok_and(|t| t.is_dir()) {
            files_under(&e.path(), out);
        } else {
            out.push(e.path());
        }
    }
}

#[tokio::test]
async fn a_set_aside_file_is_on_disk_in_the_visible_trash_folder_with_its_bytes() -> TestResult {
    let rig = start("on-disk").await?;
    let root = rig.root();
    let before = std::fs::read(root.join(DOWNLOAD))?;
    let d = rig.finder(root.clone());
    d.refresh().await;
    d.set_aside(Vec::new()).await?;
    assert_eq!(finished(&d).await?.moved, 1);
    assert!(!root.join(DOWNLOAD).exists(), "gone from its place");
    let mut found = Vec::new();
    files_under(&root.join(VISIBLE_TRASH), &mut found);
    let moved: Vec<&PathBuf> = found.iter().filter(|f| f.ends_with(DOWNLOAD)).collect();
    assert_eq!(moved.len(), 1, "once, under {VISIBLE_TRASH}: {found:?}");
    assert_eq!(std::fs::read(moved[0])?, before, "the same bytes");
    assert!(
        !root.join(".tonearm-trash").exists(),
        "no hidden trash folder"
    );
    Ok(())
}

#[tokio::test]
async fn a_batch_goes_on_past_what_cannot_be_set_aside_and_says_why() -> TestResult {
    let rig = start("batch").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    d.refresh().await;
    d.set_aside(vec![REMASTER.into(), DOWNLOAD.into(), MAIN.into()])
        .await?;
    let job = finished(&d).await?;
    assert_eq!((job.total, job.moved, job.errors), (3, 1, 2), "{job:?}");
    assert_eq!(job.summary, "1 of 3 set aside, 2 failed");
    assert!(!root.join(DOWNLOAD).exists(), "the good one moved");
    assert!(root.join(REMASTER).exists() && root.join(MAIN).exists());
    assert!(
        job.failed.iter().any(|f| f.starts_with(REMASTER)),
        "{job:?}"
    );
    Ok(())
}

#[tokio::test]
async fn flagging_goes_on_past_a_file_it_cannot_flag_and_says_why() -> TestResult {
    let rig = start("flag-some").await?;
    let d = rig.finder(rig.root());
    d.refresh().await;
    let done = d
        .flag(vec!["Nowhere/1.flac".into(), REMASTER.into()])
        .await?;
    assert_eq!(done.done, 1, "{done:?}");
    assert_eq!(done.failed, ["Nowhere/1.flac: not a copy to review"]);
    assert!(d.flagged().items.iter().any(|f| f.path == REMASTER));
    assert!(d.flag(vec!["../out.flac".into()]).await.is_err());
    Ok(())
}

#[tokio::test]
async fn a_batch_of_more_than_200_copies_is_taken() -> TestResult {
    let rig = start("many").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    d.refresh().await;
    let mut paths: Vec<String> = (0..300).map(|i| format!("Gone/{i}.flac")).collect();
    paths.push(DOWNLOAD.into());
    d.set_aside(paths).await?;
    let job = finished(&d).await?;
    assert_eq!((job.total, job.moved, job.errors), (301, 1, 300), "{job:?}");
    assert!(!root.join(DOWNLOAD).exists());
    Ok(())
}

#[tokio::test]
async fn fix_flags_and_sets_aside_in_one_job_and_what_failed_can_be_tried_again() -> TestResult {
    let rig = start("fix").await?;
    let root = rig.root();
    let (d, bin) = rig.finder_and_bin(root.clone());
    d.refresh().await;
    std::fs::rename(root.join(MAIN), root.join("held.flac"))?;
    let started = d
        .fix(
            vec![REMASTER.into(), "Nowhere/1.flac".into()],
            vec![DOWNLOAD.into()],
        )
        .await?;
    assert_eq!((started.total, started.what.as_str()), (3, "Fixing"));
    let job = finished(&d).await?;
    assert_eq!(job.summary, "1 of 3 fixed, 2 failed");
    assert_eq!(
        job.failed,
        [
            "Nowhere/1.flac: not a copy to review",
            "Downloads/X/One/01 Song.flac: not an exact copy of one that is kept"
        ]
    );
    assert!(exists(&root, DOWNLOAD), "never the last copy");
    assert_eq!(d.flagged().items.len(), 1, "the good one was flagged");
    let o = d.overview().await;
    assert!(o.job.retry > 0, "{o:?}");

    std::fs::rename(root.join("held.flac"), root.join(MAIN))?;
    let again = bin.retry().await?;
    assert_eq!(again.total, 2, "only what failed");
    let job = finished(&d).await?;
    assert_eq!(job.summary, "1 of 2 fixed, 1 failed");
    assert!(!exists(&root, DOWNLOAD) && in_trash(&root, DOWNLOAD));
    assert!(exists(&root, MAIN));
    Ok(())
}

#[tokio::test]
async fn a_copy_edited_since_it_was_compared_stays_where_it_is() -> TestResult {
    let rig = start("edited").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    d.refresh().await;
    std::fs::write(root.join(DOWNLOAD), b"not the audio that was compared")?;
    d.set_aside(vec![DOWNLOAD.into()]).await?;
    let job = finished(&d).await?;
    assert_eq!((job.moved, job.errors), (0, 1), "{job:?}");
    assert_eq!(
        job.failed,
        ["Downloads/X/One/01 Song.flac: not an exact copy of one that is kept"]
    );
    assert!(exists(&root, DOWNLOAD));
    assert!(!root.join(VISIBLE_TRASH).exists() || trash_folders(&root) == 0);
    Ok(())
}

#[tokio::test]
async fn a_fix_that_would_leave_a_song_without_a_copy_is_refused_for_that_song_only() -> TestResult
{
    let rig = start("keep-one").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    d.refresh().await;
    d.fix(vec![HEROES.into(), REMASTER.into()], vec![DOWNLOAD.into()])
        .await?;
    let job = finished(&d).await?;
    assert_eq!(job.summary, "1 of 3 fixed, 2 failed");
    assert!(d.flagged().items.is_empty(), "neither copy of Heroes");
    assert!(in_trash(&root, DOWNLOAD), "the other song was fixed");
    Ok(())
}

#[tokio::test]
async fn a_path_that_leaves_the_music_folder_is_refused_and_nothing_moves() -> TestResult {
    let rig = start("outside").await?;
    let root = rig.root();
    let d = rig.finder(root.clone());
    d.refresh().await;
    let outside = rig.dir.join("outside.flac");
    std::fs::write(&outside, b"mine")?;
    let absolute = outside.to_str().ok_or("not text")?.to_owned();
    for bad in ["../outside.flac", &absolute] {
        d.set_aside(vec![bad.to_owned()]).await?;
        let job = finished(&d).await?;
        assert_eq!((job.moved, job.errors), (0, 1), "{job:?}");
        assert_eq!(
            job.failed,
            [format!("{bad}: not a path in the music folder")]
        );
        assert_eq!(std::fs::read(&outside)?, b"mine");
    }
    assert_eq!(trash_folders(&root), 0);
    Ok(())
}

#[test]
fn replaced_copies_are_set_aside_no_further_than_the_first_that_does_not_answer() -> TestResult {
    with_one_blocking_thread(async {
        let rig = start("stalled").await?;
        let root = rig.root();
        let (d, bin) = rig.finder_and_bin(root.clone());
        let busy = bin.writing.lock().await;
        let finder = d.clone();
        let mut run = Box::pin(async move {
            finder
                .set_aside_replaced(vec![REMASTER.into(), HEROES.into()])
                .await
        });
        let first = std::future::poll_fn(|cx| Poll::Ready(run.as_mut().poll(cx))).await;
        assert!(
            first.is_pending(),
            "asked whether the folder can be written"
        );
        let release = hold_the_blocking_thread().await;
        let run = tokio::spawn(run);
        drop(busy);
        give_up_waiting_until(|| run.is_finished()).await;
        drop(release);
        let done = run.await??;
        assert_eq!(done.done, 0, "{done:?}");
        assert_eq!(
            done.failed,
            [format!(
                "{REMASTER}: the music folder did not answer in time; the change may still finish: check the trash"
            )]
        );
        blocking_work_done().await;
        assert!(exists(&root, HEROES), "the second was never started");
        Ok(())
    })
}
