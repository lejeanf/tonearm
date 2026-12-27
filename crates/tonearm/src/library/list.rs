use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tonearm_proto::library::ListStatus;
use tonearm_proto::{Severity, Source};

use super::model::Index;
use crate::engine::activity::NewEntry;

pub const STATE_FILE: &str = "library-list.json";
pub const PREFIX: &str = "tonearm-library-list-";
const FORMAT: u32 = 1;
const SHRUNK_BELOW_PERCENT: u64 = 80;
pub const KEEP: usize = 90;
pub const SETTLE: Duration = Duration::from_secs(60);
const AGAIN: Duration = Duration::from_secs(3600);

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub artist: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub artist_mbid: String,
    pub album: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub year: Option<u16>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub release_mbid: String,
    pub tracks: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub format: String,
    pub folder: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct List {
    pub format: u32,
    pub written: String,
    pub tonearm: String,
    pub artist_count: u32,
    pub album_count: u32,
    pub track_count: u32,
    pub albums: Vec<Entry>,
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

impl List {
    pub fn of(index: &Index, written: &str) -> Self {
        let mut albums: Vec<Entry> = index
            .albums
            .iter()
            .map(|al| Entry {
                artist: al.artist_name.clone(),
                artist_mbid: index
                    .artist(al.artist)
                    .map(|a| a.mb.clone())
                    .unwrap_or_default(),
                album: al.title.clone(),
                year: al.year,
                release_mbid: al.mb_album.clone(),
                tracks: count(al.tracks.len()),
                format: al.format.clone(),
                folder: al.dir.clone(),
            })
            .collect();
        albums.sort_by(|a, b| {
            let key = |e: &Entry| (e.artist.to_lowercase(), e.album.to_lowercase());
            key(a).cmp(&key(b)).then_with(|| a.folder.cmp(&b.folder))
        });
        Self {
            format: FORMAT,
            written: written.to_owned(),
            tonearm: env!("CARGO_PKG_VERSION").to_owned(),
            artist_count: count(index.artists.len()),
            album_count: count(albums.len()),
            track_count: count(index.track_count()),
            albums,
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct Places {
    pub state: Option<PathBuf>,
    pub folder: Option<PathBuf>,
    pub music_root: PathBuf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refused {
    NoMusic,
    Empty,
}

impl Refused {
    pub fn why(&self) -> &'static str {
        match self {
            Self::NoMusic => "The music folder is missing or empty, so the list was left as it is",
            Self::Empty => "The library is empty, so the list was left as it is",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Written {
    pub albums: u32,
    pub file: Option<String>,
    pub saved: bool,
    pub shrunk_from: Option<u32>,
    pub problem: Option<String>,
}

fn read(path: &Path) -> Option<List> {
    let file = std::fs::File::open(path).ok()?;
    serde_json::from_reader(std::io::BufReader::new(file)).ok()
}

fn has_music(root: &Path) -> bool {
    std::fs::read_dir(root).is_ok_and(|mut entries| entries.next().is_some())
}

fn dated(name: &str) -> Option<(&str, u32)> {
    let rest = name.strip_prefix(PREFIX)?.strip_suffix(".json")?;
    let (day, nth) = rest.split_at_checked(10)?;
    let a_day = day.bytes().enumerate().all(|(i, b)| match i {
        4 | 7 => b == b'-',
        _ => b.is_ascii_digit(),
    });
    let nth = match nth.strip_prefix('-') {
        None if nth.is_empty() => 1,
        Some(n) if n.bytes().all(|b| b.is_ascii_digit()) && !n.starts_with('0') => {
            n.parse().ok().filter(|n| *n > 1)?
        }
        _ => return None,
    };
    a_day.then_some((day, nth))
}

fn named(day: &str, nth: u32) -> String {
    match nth {
        1 => format!("{PREFIX}{day}.json"),
        n => format!("{PREFIX}{day}-{n}.json"),
    }
}

fn lists(folder: &Path) -> std::io::Result<Vec<String>> {
    let mut names: Vec<String> = std::fs::read_dir(folder)?
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| dated(n).is_some())
        .collect();
    names.sort_by(|a, b| dated(a).cmp(&dated(b)));
    Ok(names)
}

pub fn latest(folder: &Path) -> std::io::Result<Option<String>> {
    Ok(lists(folder)?.pop())
}

fn size(path: &Path) -> Option<u64> {
    let meta = std::fs::symlink_metadata(path).ok()?;
    meta.is_file().then_some(meta.len())
}

pub fn prune(folder: &Path, keep: usize) -> usize {
    let Ok(names) = lists(folder) else {
        return 0;
    };
    let Some(newest) = names.last().and_then(|n| size(&folder.join(n))) else {
        return 0;
    };
    let old = &names[..names.len().saturating_sub(keep.max(1))];
    old.iter()
        .map(|name| folder.join(name))
        .filter(|path| size(path).is_some_and(|s| s <= newest))
        .filter(|path| std::fs::remove_file(path).is_ok())
        .count()
}

fn shrunk(now: u32, before: u32) -> bool {
    u64::from(now) * 100 < u64::from(before) * SHRUNK_BELOW_PERCENT
}

fn into_folder(
    folder: &Path,
    list: &List,
    day: &str,
) -> Result<(String, bool, Option<u32>), String> {
    let cannot = |e: std::io::Error| {
        format!(
            "The backup folder is not available ({}): {e}",
            folder.display()
        )
    };
    let names = lists(folder).map_err(cannot)?;
    let last = names.last();
    let before = last.and_then(|name| read(&folder.join(name)));
    if let (Some(name), Some(b)) = (last, &before)
        && b.albums == list.albums
    {
        return Ok((name.clone(), false, None));
    }
    let of_the_day = names
        .iter()
        .rev()
        .find_map(|n| Some((n, dated(n).filter(|(d, _)| *d == day)?.1)));
    let name = match of_the_day {
        None => named(day, 1),
        Some((kept, nth)) => {
            let there = if last == Some(kept) {
                before.as_ref().map(|b| b.albums.len())
            } else {
                read(&folder.join(kept)).map(|k| k.albums.len())
            };
            let fewer = there.is_none_or(|n| shrunk(count(list.albums.len()), count(n)));
            named(day, if fewer { nth.saturating_add(1) } else { nth })
        }
    };
    crate::fsutil::save_json(&folder.join(&name), list, 0o644).map_err(cannot)?;
    prune(folder, KEEP);
    Ok((name, true, before.map(|b| count(b.albums.len()))))
}

pub fn write(places: &Places, index: &Index, day: &str, written: &str) -> Result<Written, Refused> {
    if !has_music(&places.music_root) {
        return Err(Refused::NoMusic);
    }
    let list = List::of(index, written);
    if list.albums.is_empty() {
        return Err(Refused::Empty);
    }
    let mut done = Written {
        albums: list.album_count,
        ..Written::default()
    };
    let mut before = None;
    if let Some(state) = &places.state {
        let path = state.join(STATE_FILE);
        let kept = read(&path);
        if kept.as_ref().is_none_or(|k| k.albums != list.albums) {
            before = kept.map(|k| count(k.albums.len()));
            match crate::fsutil::save_json(&path, &list, 0o600) {
                Ok(()) => done.saved = true,
                Err(e) => done.problem = Some(format!("{}: {e}", path.display())),
            }
        }
    }
    if let Some(folder) = &places.folder {
        match into_folder(folder, &list, day) {
            Ok((name, saved, there)) => {
                done.file = Some(name);
                done.saved |= saved;
                before = before.or(there);
            }
            Err(e) => done.problem = Some(e),
        }
    }
    done.shrunk_from = before.filter(|b| shrunk(done.albums, *b));
    Ok(done)
}

pub struct Config {
    pub places: Places,
    pub library: Option<super::Handle>,
    pub player: Option<crate::engine::Handle>,
    pub settle: Duration,
}

#[derive(Clone)]
pub struct LibraryList {
    status: Arc<watch::Sender<ListStatus>>,
    tx: Option<mpsc::Sender<()>>,
}

fn now_ms() -> u64 {
    u64::try_from(jiff::Timestamp::now().as_millisecond()).unwrap_or(0)
}

fn kept(places: &Places) -> ListStatus {
    let list = places
        .state
        .as_ref()
        .and_then(|s| read(&s.join(STATE_FILE)));
    let written_ms = list
        .as_ref()
        .and_then(|l| l.written.parse::<jiff::Timestamp>().ok())
        .and_then(|t| u64::try_from(t.as_millisecond()).ok());
    ListStatus {
        folder: places.folder.as_ref().map(|f| f.display().to_string()),
        file: places
            .folder
            .as_ref()
            .and_then(|f| latest(f).ok().flatten()),
        written_ms,
        albums: list.map_or(0, |l| l.album_count),
        problem: None,
        shrunk_from: None,
    }
}

impl LibraryList {
    pub fn start(cfg: Config) -> Self {
        let first = ListStatus {
            folder: cfg.places.folder.as_ref().map(|f| f.display().to_string()),
            ..ListStatus::default()
        };
        let status = Arc::new(watch::channel(first).0);
        let Some(library) = cfg.library else {
            return Self { status, tx: None };
        };
        let (tx, rx) = mpsc::channel(1);
        let keeper = Keeper {
            places: cfg.places,
            library,
            player: cfg.player,
            status: status.clone(),
            settle: cfg.settle,
            told: None,
        };
        tokio::spawn(keeper.run(rx));
        Self {
            status,
            tx: Some(tx),
        }
    }

    pub fn status(&self) -> ListStatus {
        self.status.borrow().clone()
    }

    pub fn write_now(&self) -> bool {
        self.tx.as_ref().is_some_and(|tx| {
            !matches!(tx.try_send(()), Err(mpsc::error::TrySendError::Closed(())))
        })
    }
}

struct Keeper {
    places: Places,
    library: super::Handle,
    player: Option<crate::engine::Handle>,
    status: Arc<watch::Sender<ListStatus>>,
    settle: Duration,
    told: Option<String>,
}

impl Keeper {
    async fn run(mut self, mut asked: mpsc::Receiver<()>) {
        let places = self.places.clone();
        if let Ok(first) = crate::fsutil::off(move || Ok(kept(&places))).await {
            self.status.send_replace(first);
        }
        let mut library = self.library.subscribe();
        let ready = |s: &tonearm_proto::library::LibraryStatus| !s.scanning && s.built_ms > 0;
        let mut seen = String::new();
        let mut due = ready(&library.borrow_and_update()).then(|| Instant::now() + self.settle);
        loop {
            let wait = due.unwrap_or_else(|| Instant::now() + AGAIN);
            tokio::select! {
                changed = library.changed() => {
                    if changed.is_err() {
                        return;
                    }
                    let now = library.borrow_and_update();
                    if ready(&now) && now.hash != seen {
                        due = Some(Instant::now() + self.settle);
                    }
                    continue;
                }
                ask = asked.recv() => {
                    if ask.is_none() {
                        return;
                    }
                }
                () = tokio::time::sleep_until(wait), if due.is_some() => {}
            }
            let now = library.borrow().clone();
            if !ready(&now) {
                due = None;
                continue;
            }
            seen = now.hash;
            due = (!self.save().await).then(|| Instant::now() + AGAIN);
        }
    }

    async fn save(&mut self) -> bool {
        let (places, index) = (self.places.clone(), self.library.index());
        let today = jiff::Timestamp::now()
            .to_zoned_datetime(jiff::tz::TimeZone::system())
            .date();
        let day = format!(
            "{:04}-{:02}-{:02}",
            today.year(),
            today.month(),
            today.day()
        );
        let written = jiff::Timestamp::now().to_string();
        let done = crate::fsutil::off(move || Ok(write(&places, &index, &day, &written))).await;
        let (problem, shrunk) = match &done {
            Ok(Ok(w)) => (w.problem.clone(), w.shrunk_from.map(|b| (b, w.albums))),
            Ok(Err(refused)) => (Some(refused.why().to_owned()), None),
            Err(e) => (Some(e.to_string()), None),
        };
        self.status.send_modify(|s| {
            if let Ok(Ok(w)) = &done {
                s.albums = w.albums;
                s.shrunk_from = w.shrunk_from;
                if w.file.is_some() {
                    s.file.clone_from(&w.file);
                }
                if w.saved {
                    s.written_ms = Some(now_ms());
                }
            }
            s.problem.clone_from(&problem);
        });
        if let Some((before, now)) = shrunk {
            let text = format!(
                "The library list went from {before} albums to {now}. It was saved; the lists before it are kept"
            );
            self.tell("library.list_shrunk", &text).await;
        }
        if problem != self.told {
            if let Some(p) = &problem {
                self.tell(
                    "library.list_not_saved",
                    &format!("The library list was not saved. {p}"),
                )
                .await;
            }
            self.told.clone_from(&problem);
        }
        problem.is_none()
    }

    async fn tell(&self, code: &'static str, text: &str) {
        tracing::warn!("{text}");
        if let Some(player) = &self.player {
            player
                .log(NewEntry::new(Severity::Warn, Source::Library, code, text))
                .await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::DbSong;
    use crate::testing::TempDir;

    const DAY: &str = "2026-12-26";
    const WHEN: &str = "2026-12-26T10:00:00Z";

    fn song(artist: &str, album: &str, track: u16) -> DbSong {
        DbSong {
            uri: format!("{artist}/{album}/{track:02}.flac"),
            title: format!("Song {track}"),
            artist: artist.to_owned(),
            album_artist: artist.to_owned(),
            album: album.to_owned(),
            track,
            ..DbSong::default()
        }
    }

    fn library(albums: usize) -> Index {
        let songs = (0..albums).flat_map(|n| {
            let (artist, album) = (format!("Artist {}", n / 2), format!("Album {n}"));
            (1..=2).map(move |t| song(&artist, &album, t))
        });
        Index::build(songs.collect(), 1, 1)
    }

    struct Rig {
        dir: TempDir,
        places: Places,
    }

    impl Rig {
        fn new(tag: &str) -> Self {
            let dir = TempDir::new(tag);
            for sub in ["state", "nas", "music/Artist 0"] {
                std::fs::create_dir_all(dir.join(sub)).unwrap();
            }
            let places = Places {
                state: Some(dir.join("state")),
                folder: Some(dir.join("nas")),
                music_root: dir.join("music"),
            };
            Self { dir, places }
        }

        fn on_the_nas(&self) -> Vec<(String, Vec<u8>)> {
            let mut all: Vec<_> = std::fs::read_dir(self.dir.join("nas"))
                .unwrap()
                .map(|e| e.unwrap())
                .map(|e| {
                    let name = e.file_name().into_string().unwrap();
                    (name, std::fs::read(e.path()).unwrap())
                })
                .collect();
            all.sort();
            all
        }

        fn on_the_nas_names(&self) -> Vec<String> {
            std::fs::read_dir(self.dir.join("nas"))
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .collect()
        }

        fn kept(&self) -> Vec<u8> {
            std::fs::read(self.dir.join("state").join(STATE_FILE)).unwrap_or_default()
        }
    }

    #[test]
    fn the_list_names_every_album_with_what_requests_it_again() {
        let mut tagged = song("Beth", "Record", 1);
        tagged.mb_album = "11111111-1111-4111-8111-111111111111".into();
        tagged.mb_album_artist = "22222222-2222-4222-8222-222222222222".into();
        tagged.year = Some(2001);
        tagged.format = "44100:16:2".into();
        let index = Index::build(
            vec![song("adam", "Zed", 1), tagged, song("Beth", "Plain", 1)],
            1,
            1,
        );
        let list = List::of(&index, WHEN);
        let named: Vec<_> = list
            .albums
            .iter()
            .map(|e| (e.artist.as_str(), e.album.as_str(), e.folder.as_str()))
            .collect();
        assert_eq!(
            named,
            [
                ("adam", "Zed", "adam/Zed"),
                ("Beth", "Plain", "Beth/Plain"),
                ("Beth", "Record", "Beth/Record"),
            ]
        );
        let record = &list.albums[2];
        assert_eq!(record.release_mbid, "11111111-1111-4111-8111-111111111111");
        assert_eq!(record.artist_mbid, "22222222-2222-4222-8222-222222222222");
        assert_eq!((record.year, record.tracks), (Some(2001), 1));
        assert_eq!(
            (
                list.format,
                list.artist_count,
                list.album_count,
                list.track_count
            ),
            (1, 2, 3, 3)
        );
        let text = serde_json::to_string(&list).unwrap();
        assert_eq!(serde_json::from_str::<List>(&text).unwrap(), list);
    }

    #[test]
    fn a_list_written_by_format_one_still_reads() {
        let stored = r#"{"format":1,"written":"2026-12-26T10:00:00Z","tonearm":"1.0.2",
            "artist_count":1,"album_count":1,"track_count":9,"albums":[
            {"artist":"Beth","album":"Record","tracks":9,"folder":"Beth/Record"}]}"#;
        let list: List = serde_json::from_str(stored).unwrap();
        assert_eq!(list.albums[0].album, "Record");
        assert_eq!(list.albums[0].release_mbid, "");
        assert_eq!(list.albums[0].year, None);
    }

    #[test]
    fn a_first_list_is_saved_in_both_places_under_the_day() {
        let rig = Rig::new("list-first");
        let done = write(&rig.places, &library(4), DAY, WHEN).unwrap();
        assert_eq!(
            done,
            Written {
                albums: 4,
                file: Some(format!("{PREFIX}{DAY}.json")),
                saved: true,
                shrunk_from: None,
                problem: None,
            }
        );
        let files = rig.on_the_nas();
        assert_eq!(files.len(), 1, "{files:?}");
        assert_eq!(files[0].0, "tonearm-library-list-2026-12-26.json");
        let there: List = serde_json::from_slice(&files[0].1).unwrap();
        assert_eq!(there, List::of(&library(4), WHEN));
        assert_eq!(serde_json::from_slice::<List>(&rig.kept()).unwrap(), there);
    }

    #[test]
    fn the_same_library_on_a_later_day_adds_no_file() {
        let rig = Rig::new("list-same");
        write(&rig.places, &library(4), DAY, WHEN).unwrap();
        let (nas, state) = (rig.on_the_nas(), rig.kept());
        let done = write(
            &rig.places,
            &library(4),
            "2026-12-27",
            "2026-12-27T05:00:00Z",
        )
        .unwrap();
        assert!(!done.saved, "{done:?}");
        assert_eq!(
            done.file.as_deref(),
            Some("tonearm-library-list-2026-12-26.json")
        );
        assert_eq!(rig.on_the_nas(), nas);
        assert_eq!(rig.kept(), state);
    }

    #[test]
    fn a_changed_library_adds_a_dated_file_and_keeps_the_ones_before() {
        let rig = Rig::new("list-changed");
        write(&rig.places, &library(4), DAY, WHEN).unwrap();
        let first = rig.on_the_nas();
        let done = write(&rig.places, &library(5), "2026-12-28", WHEN).unwrap();
        assert!(done.saved && done.shrunk_from.is_none(), "{done:?}");
        let now = rig.on_the_nas();
        let names: Vec<_> = now.iter().map(|f| f.0.as_str()).collect();
        assert_eq!(
            names,
            [
                "tonearm-library-list-2026-12-26.json",
                "tonearm-library-list-2026-12-28.json"
            ]
        );
        assert_eq!(now[0], first[0], "the earlier list is as it was");
        let latest: List = serde_json::from_slice(&now[1].1).unwrap();
        assert_eq!(latest.album_count, 5);
    }

    #[test]
    fn a_list_that_shrank_on_the_day_of_a_good_one_is_saved_beside_it() {
        let rig = Rig::new("list-same-day");
        write(&rig.places, &library(10), DAY, WHEN).unwrap();
        let good = rig.on_the_nas();
        let done = write(&rig.places, &library(4), DAY, WHEN).unwrap();
        assert_eq!((done.saved, done.shrunk_from), (true, Some(10)));
        assert_eq!(
            done.file.as_deref(),
            Some("tonearm-library-list-2026-12-26-2.json")
        );
        let now = rig.on_the_nas();
        assert_eq!(now.len(), 2, "the good list and the shrunk one");
        assert!(now.contains(&good[0]), "the good list is as it was");
        assert_eq!(
            latest(&rig.dir.join("nas")).unwrap().as_deref(),
            Some("tonearm-library-list-2026-12-26-2.json"),
            "the second list of a day is the later one"
        );

        let done = write(&rig.places, &library(1), DAY, WHEN).unwrap();
        assert_eq!(
            done.file.as_deref(),
            Some("tonearm-library-list-2026-12-26-3.json"),
            "a shrink never replaces a list"
        );
        let done = write(&rig.places, &library(10), DAY, WHEN).unwrap();
        assert_eq!(
            (done.file.as_deref(), done.shrunk_from),
            (Some("tonearm-library-list-2026-12-26-3.json"), None),
            "a list that did not shrink replaces the latest of its day"
        );
        let done = write(&rig.places, &library(9), "2026-12-27", WHEN).unwrap();
        assert_eq!(
            done.file.as_deref(),
            Some("tonearm-library-list-2026-12-27.json")
        );
        assert_eq!(rig.on_the_nas().len(), 4);
        assert!(rig.on_the_nas().contains(&good[0]));
    }

    #[test]
    fn a_list_of_the_day_that_cannot_be_read_is_not_replaced() {
        let rig = Rig::new("list-unread");
        let torn = rig.dir.join("nas").join(named(DAY, 1));
        std::fs::write(&torn, "{").unwrap();
        let done = write(&rig.places, &library(3), DAY, WHEN).unwrap();
        assert_eq!(
            done.file.as_deref(),
            Some("tonearm-library-list-2026-12-26-2.json")
        );
        assert_eq!(std::fs::read(&torn).unwrap(), b"{");
    }

    #[test]
    fn a_shrink_is_measured_against_the_list_of_its_day_when_a_later_one_exists() {
        let rig = Rig::new("list-later-day");
        let nas = rig.dir.join("nas");
        write(&rig.places, &library(10), DAY, WHEN).unwrap();
        let today = std::fs::read(nas.join(named(DAY, 1))).unwrap();
        write(&rig.places, &library(5), "2026-12-28", WHEN).unwrap();
        let done = write(&rig.places, &library(6), DAY, WHEN).unwrap();
        assert_eq!(
            done.file.as_deref(),
            Some("tonearm-library-list-2026-12-26-2.json"),
            "6 albums against the 10 of the day is a shrink"
        );
        assert_eq!(std::fs::read(nas.join(named(DAY, 1))).unwrap(), today);
        assert_eq!(read(&nas.join(named(DAY, 2))).unwrap().album_count, 6);
        assert_eq!(rig.on_the_nas().len(), 3);
    }

    #[test]
    fn only_a_date_and_a_count_from_two_name_a_list() {
        let key = dated;
        assert_eq!(
            key("tonearm-library-list-2026-12-26.json"),
            Some(("2026-12-26", 1))
        );
        assert_eq!(
            key("tonearm-library-list-2026-12-26-2.json"),
            Some(("2026-12-26", 2))
        );
        assert_eq!(
            key("tonearm-library-list-2026-12-26-10.json"),
            Some(("2026-12-26", 10))
        );
        for other in [
            "tonearm-library-list-2026-12-26-1.json",
            "tonearm-library-list-2026-12-26-0.json",
            "tonearm-library-list-2026-12-26-02.json",
            "tonearm-library-list-2026-12-26-.json",
            "tonearm-library-list-2026-12-26-2x.json",
            "tonearm-library-list-2026-12-26-+2.json",
            "tonearm-library-list-2026-12-26x.json",
            "tonearm-library-list-2026-12-26.bak.json",
            "tonearm-library-list-2026-12-262.json",
            "tonearm-library-list-2026-12-26-99999999999.json",
            "tonearm-library-list-2026-12-2.json",
            "tonearm-library-list-2026x12-26.json",
            "tonearm-library-list-2026-12-26.json.tmp",
            "library-list-2026-12-26.json",
        ] {
            assert_eq!(key(other), None, "{other}");
        }
        let dir = TempDir::new("list-order");
        for name in [
            "tonearm-library-list-2026-12-26-10.json",
            "tonearm-library-list-2026-12-26.json",
            "tonearm-library-list-2026-12-27.json",
            "tonearm-library-list-2026-12-26-9.json",
        ] {
            std::fs::write(dir.join(name), "{}").unwrap();
        }
        assert_eq!(
            lists(&dir).unwrap(),
            [
                "tonearm-library-list-2026-12-26.json",
                "tonearm-library-list-2026-12-26-9.json",
                "tonearm-library-list-2026-12-26-10.json",
                "tonearm-library-list-2026-12-27.json",
            ]
        );
    }

    #[test]
    fn a_list_that_shrank_is_saved_and_says_from_how_many() {
        let rig = Rig::new("list-shrunk");
        write(&rig.places, &library(10), DAY, WHEN).unwrap();
        let done = write(&rig.places, &library(8), "2026-12-27", WHEN).unwrap();
        assert_eq!(
            (done.saved, done.shrunk_from),
            (true, None),
            "8 of 10 is no alarm"
        );
        let done = write(&rig.places, &library(6), "2026-12-28", WHEN).unwrap();
        assert_eq!((done.saved, done.shrunk_from), (true, Some(8)));
        assert_eq!(rig.on_the_nas().len(), 3);
        assert!(shrunk(79, 100) && !shrunk(80, 100) && !shrunk(0, 0));
    }

    #[test]
    fn an_empty_library_or_a_missing_music_folder_leaves_every_list_as_it_is() {
        let rig = Rig::new("list-guards");
        write(&rig.places, &library(4), DAY, WHEN).unwrap();
        let (nas, state) = (rig.on_the_nas(), rig.kept());
        let later = "2026-12-27";
        assert_eq!(
            write(&rig.places, &Index::default(), later, WHEN),
            Err(Refused::Empty)
        );
        std::fs::remove_dir(rig.dir.join("music/Artist 0")).unwrap();
        assert_eq!(
            write(&rig.places, &library(3), later, WHEN),
            Err(Refused::NoMusic),
            "an empty music folder"
        );
        std::fs::remove_dir(rig.dir.join("music")).unwrap();
        assert_eq!(
            write(&rig.places, &library(3), later, WHEN),
            Err(Refused::NoMusic),
            "no music folder"
        );
        assert_eq!(rig.on_the_nas(), nas);
        assert_eq!(rig.kept(), state);
    }

    #[test]
    fn a_folder_that_is_not_there_is_not_made_and_the_copy_beside_the_state_is_still_saved() {
        let rig = Rig::new("list-unmounted");
        std::fs::remove_dir(rig.dir.join("nas")).unwrap();
        let done = write(&rig.places, &library(4), DAY, WHEN).unwrap();
        assert!(done.saved && done.file.is_none(), "{done:?}");
        let problem = done.problem.expect("a problem");
        assert!(problem.contains("nas"), "{problem}");
        assert!(!rig.dir.join("nas").exists(), "the folder was made");
        assert_eq!(
            serde_json::from_slice::<List>(&rig.kept())
                .unwrap()
                .album_count,
            4
        );
        std::fs::create_dir(rig.dir.join("nas")).unwrap();
        let done = write(&rig.places, &library(4), DAY, WHEN).unwrap();
        assert_eq!((done.saved, done.problem), (true, None), "once it is back");
        assert_eq!(rig.on_the_nas().len(), 1);
    }

    #[test]
    fn a_save_that_fails_leaves_the_list_of_that_day_and_no_other_file() {
        let rig = Rig::new("list-failed");
        write(&rig.places, &library(4), DAY, WHEN).unwrap();
        let nas = rig.on_the_nas();
        let folder = rig.dir.join("nas");
        let closed = |mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        closed(0o555);
        let done = write(&rig.places, &library(5), "2026-12-27", WHEN).unwrap();
        closed(0o755);
        assert!(done.problem.is_some(), "{done:?}");
        assert_eq!(rig.on_the_nas(), nas);
    }

    #[test]
    fn other_files_in_the_folder_are_neither_read_as_lists_nor_touched() {
        let rig = Rig::new("list-others");
        let nas = rig.dir.join("nas");
        std::fs::write(nas.join("zz-notes.json"), b"{}").unwrap();
        std::fs::write(nas.join("tonearm-library-list-2030-01-01.txt"), b"no").unwrap();
        std::fs::write(nas.join("tonearm-library-list-2030-01-01.json.bak"), b"no").unwrap();
        std::fs::write(nas.join("tonearm-library-list-latest.json"), b"no").unwrap();
        assert_eq!(latest(&nas).unwrap(), None);
        write(&rig.places, &library(2), DAY, WHEN).unwrap();
        assert_eq!(
            latest(&nas).unwrap().as_deref(),
            Some("tonearm-library-list-2026-12-26.json")
        );
        assert_eq!(std::fs::read(nas.join("zz-notes.json")).unwrap(), b"{}");
        assert_eq!(rig.on_the_nas().len(), 5);
        assert_eq!(prune(&nas, 0), 0, "the newest list is never removed");
        assert_eq!(rig.on_the_nas().len(), 5);
    }

    #[test]
    fn only_the_oldest_lists_past_the_kept_ones_go_and_never_a_bigger_one() {
        let rig = Rig::new("list-pruned");
        let nas = rig.dir.join("nas");
        let name = |day: u32| format!("{PREFIX}2026-11-{day:02}.json");
        for day in 1..=6 {
            std::fs::write(nas.join(name(day)), vec![b'x'; 10]).unwrap();
        }
        std::fs::write(nas.join(name(2)), vec![b'x'; 11]).unwrap();
        std::fs::write(nas.join("notes.txt"), b"mine").unwrap();
        std::fs::create_dir(nas.join(format!("{PREFIX}2026-10-01.json"))).unwrap();
        let strays = [
            format!("{PREFIX}2026-09-01x.json"),
            format!("{PREFIX}2026-09-02.bak.json"),
        ];
        for stray in &strays {
            std::fs::write(nas.join(stray), b"mine").unwrap();
        }
        let ours = lists(&nas).unwrap();
        assert!(strays.iter().all(|s| !ours.contains(s)), "{ours:?}");
        assert_eq!(prune(&nas, 6), 0);
        assert_eq!(prune(&nas, 7), 0);
        assert_eq!(prune(&nas, 3), 2);
        let mut left: Vec<_> = rig.on_the_nas_names();
        left.sort();
        assert_eq!(
            left,
            [
                "notes.txt".to_owned(),
                strays[0].clone(),
                strays[1].clone(),
                format!("{PREFIX}2026-10-01.json"),
                name(2),
                name(4),
                name(5),
                name(6),
            ]
        );
        assert_eq!(prune(&nas, 3), 0, "the bigger list stays however old");
    }

    #[test]
    fn a_save_keeps_the_ninety_newest_lists() {
        let rig = Rig::new("list-kept");
        let nas = rig.dir.join("nas");
        write(&rig.places, &library(2), "2020-01-01", WHEN).unwrap();
        let first = std::fs::read(nas.join(format!("{PREFIX}2020-01-01.json"))).unwrap();
        for n in 0..KEEP {
            let day = format!("2021-{:02}-{:02}", 1 + n / 28, 1 + n % 28);
            std::fs::write(nas.join(format!("{PREFIX}{day}.json")), &first).unwrap();
        }
        assert_eq!(rig.on_the_nas_names().len(), KEEP + 1);
        let done = write(&rig.places, &library(3), "2026-12-26", WHEN).unwrap();
        assert!(done.saved, "{done:?}");
        let left = rig.on_the_nas_names();
        assert_eq!(left.len(), KEEP, "{left:?}");
        assert!(!left.contains(&format!("{PREFIX}2020-01-01.json")));
        assert!(!left.contains(&format!("{PREFIX}2021-01-01.json")));
        assert!(left.contains(&format!("{PREFIX}2021-01-02.json")));
        assert!(left.contains(&format!("{PREFIX}2026-12-26.json")));
    }
}
