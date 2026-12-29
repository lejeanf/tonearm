use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use tonearm_proto::lidarr::valid_mbid;
use tonearm_proto::tidy::{
    Blocked, Change, FixCandidate, Link, LogResult, Pick, SetTag, Work, WorkStatus, grouped,
};
use tonearm_proto::{Severity, Source};

use super::analyze::{Group, common, spelling_key};
use super::edit;
use super::journal::{Batch, Journal, Move, TagEdit};
use super::link;
use super::log::Entry;
use super::tags::{self, Field, Values};
use super::{Scan, Tidy, TidyError, count, files, lock, naming, sync, tags_of};
use crate::duplicates::Renames;
use crate::engine::activity::NewEntry;
use crate::fileerror::FileError;
use crate::fsutil::{DEADLINE, WHOLE_FILE, off, off_late, off_within};
use crate::jobs::Join;
use crate::library::model::{DbSong, parent};
use crate::trash::mover;

const ALBUMS_PER_BATCH: usize = 10;
const FILES_PER_BATCH: usize = 50;
const MAX_FAILED: usize = 500;
const MAX_LOGGED: usize = 20;
const MAX_NAMED: usize = 5;
#[cfg(test)]
const STALL: Duration = Duration::from_millis(500);
const WAITING: &str = "Finishing earlier writes";
const ENDING_PATIENCE: Duration = Duration::from_secs(600);

const RETRY_FILE: &str = "tidy-retry.json";

type Skipped = BTreeMap<String, Vec<String>>;
type Batches = Vec<(String, Vec<Change>)>;
type Seen = BTreeMap<String, tags::Stamp>;

#[derive(Default, serde::Serialize, serde::Deserialize)]
pub(super) struct Again {
    interrupted: bool,
    batches: Batches,
    #[serde(default)]
    seen: Seen,
}

impl Again {
    fn files(&self) -> u32 {
        count(self.batches.iter().map(|(_, c)| per_file(c).len()).sum())
    }

    pub(super) fn load(state: Option<&PathBuf>) -> Self {
        state
            .map(|d| crate::fsutil::load_json(&d.join(RETRY_FILE)))
            .unwrap_or_default()
    }

    pub(super) fn status(&self) -> WorkStatus {
        let retry = self.files();
        let summary = match (self.interrupted, retry) {
            (true, n) if n > 0 => format!(
                "The server restarted while tags were being written: {} may not be done",
                tonearm_proto::tidy::plural(n, "track")
            ),
            _ => String::new(),
        };
        WorkStatus {
            retry,
            summary,
            ..WorkStatus::default()
        }
    }
}

#[derive(Default)]
pub(super) struct Merge {
    record: Again,
    written: BTreeSet<String>,
}

pub(super) type TidyJob = crate::jobs::Job<Merge, (String, Vec<Change>)>;

type Line = crate::jobs::Line<Merge, (String, Vec<Change>)>;

impl Line {
    pub(super) fn hides(&self, key: &str) -> bool {
        self.slot.written.contains(key)
    }

    fn record(&self) -> Option<Again> {
        self.queue.is_open().then(|| Again {
            interrupted: true,
            batches: self.slot.record.batches.clone(),
            seen: self.slot.record.seen.clone(),
        })
    }

    fn open(&mut self, batches: &Batches, seen: &Seen) {
        self.slot.record = Again {
            interrupted: true,
            batches: batches.clone(),
            seen: seen.clone(),
        };
        self.queue.open();
    }

    fn next(&mut self, seen: &mut Seen) -> Batches {
        let next = self.queue.take_waiting();
        if !next.is_empty() {
            seen.extend(self.slot.record.seen.clone());
        }
        next
    }

    fn asked(&mut self, keys: impl IntoIterator<Item = String>) {
        self.queue.postpone();
        self.slot.written.extend(keys);
    }

    fn rescanned(&mut self, seen: &BTreeSet<String>) {
        self.slot.written.retain(|k| !seen.contains(k));
    }

    fn followed(&mut self) {
        self.slot.written.clear();
    }

    fn place(&mut self, batches: &Batches, seen: &Seen) -> Place {
        match self.queue.join(batches) {
            Join::Wait(ending) => Place::Wait(ending),
            Join::Start => Place::Start,
            Join::Joined => {
                self.slot.record.batches.extend(batches.iter().cloned());
                self.slot.record.seen.extend(seen.clone());
                Place::Joined(Again {
                    interrupted: true,
                    batches: self.slot.record.batches.clone(),
                    seen: self.slot.record.seen.clone(),
                })
            }
        }
    }
}

enum Place {
    Joined(Again),
    Start,
    Wait(tokio::sync::watch::Receiver<bool>),
}

#[derive(Default)]
struct Outcome {
    skipped: Skipped,
    again: Vec<Change>,
    unanswered: usize,
}

impl Outcome {
    fn skip(&mut self, uri: &str, why: &FileError, changes: &[Change]) {
        self.skipped
            .entry(why.to_string())
            .or_default()
            .push(uri.to_owned());
        if why.worth_retrying() {
            self.again
                .extend(changes.iter().filter(|c| c.file == uri).cloned());
        }
    }
}

fn skipped_lines(skipped: &Skipped) -> Vec<String> {
    skipped
        .iter()
        .map(|(why, uris)| {
            let named = uris[..uris.len().min(MAX_NAMED)].join(", ");
            let more = match uris.len().saturating_sub(MAX_NAMED) {
                0 => String::new(),
                n => format!(" and {} more", grouped(count(n))),
            };
            format!("{}: {named}{more}", sentence(why, uris.len()))
        })
        .collect()
}

fn sentence(why: &str, n: usize) -> String {
    let why = why.trim_end_matches('.');
    let mut first = why.chars();
    let why: String = first
        .next()
        .map(|c| c.to_uppercase().chain(first).collect())
        .unwrap_or_default();
    match n {
        1 => why,
        n => format!("{why} ({} tracks)", grouped(count(n))),
    }
}

fn partly(written: usize, failed: usize, unreached: usize) -> String {
    let n = |n: usize| grouped(count(n));
    let all = written + failed + unreached;
    let mut out = format!(
        "{} of {} track{} fixed, {} failed",
        n(written),
        n(all),
        if all == 1 { "" } else { "s" },
        n(failed)
    );
    if unreached > 0 {
        out.push_str(&format!(", stopped before the other {}", n(unreached)));
    }
    out
}

#[derive(Default)]
struct Units {
    of: HashMap<String, usize>,
    albums: Vec<(String, usize)>,
}

impl Units {
    fn add<'a>(&mut self, label: String, files: impl IntoIterator<Item = &'a str>) {
        let album = self.albums.len();
        let mut n = 0;
        for file in files {
            self.of.insert(file.to_owned(), album);
            n += 1;
        }
        self.albums.push((label, n));
    }

    fn album_of(&self, file: &str) -> &str {
        self.of.get(file).map_or("", |i| self.albums[*i].0.as_str())
    }

    fn finish(&mut self, file: &str) -> bool {
        let Some(album) = self.of.get(file) else {
            return false;
        };
        let left = &mut self.albums[*album].1;
        *left = left.saturating_sub(1);
        *left == 0
    }
}

struct Moving {
    label: String,
    moves: Vec<Move>,
}

impl Moving {
    fn tracks(&self) -> usize {
        self.moves.iter().filter(|m| m.track).count()
    }
}

struct TagWork {
    list: Batches,
    left_out: Vec<String>,
    skipped: Skipped,
    seen: Option<Seen>,
    units: Units,
    together: bool,
}

enum Job {
    Tags(TagWork),
    Renames(Vec<Moving>, Held),
    Undo(Vec<Batch>),
}

impl Job {
    fn tags(
        list: Batches,
        left_out: Vec<String>,
        skipped: Skipped,
        seen: Option<Seen>,
        units: Units,
    ) -> Self {
        Self::Tags(TagWork {
            list,
            left_out,
            skipped,
            seen,
            units,
            together: false,
        })
    }

    fn together(label: &str, albums: Vec<Vec<Change>>, units: Units) -> Self {
        let many = albums.len() > ALBUMS_PER_BATCH;
        let list = albums
            .chunks(ALBUMS_PER_BATCH)
            .map(|chunk| (label.to_owned(), chunk.concat()))
            .collect();
        Self::Tags(TagWork {
            list,
            left_out: Vec::new(),
            skipped: Skipped::new(),
            seen: None,
            units,
            together: many,
        })
    }
}

#[derive(Clone)]
pub(super) struct Ready {
    root: PathBuf,
    journal: Journal,
}

impl Ready {
    fn keep(&self, mut batch: Batch) -> Result<Option<Batch>, String> {
        if batch.tags.is_empty() && batch.moves.is_empty() {
            self.journal.forget(batch.id);
            return Ok(None);
        }
        batch.ended_ms = crate::util::now_ms();
        self.journal.save(&batch)?;
        Ok(Some(batch))
    }
}

fn only_done(steps: &mut [Renames], is_file: impl Fn(&str) -> bool) {
    for i in 0..steps.len() {
        let (step, later) = steps.split_at_mut(i + 1);
        let moves = std::mem::take(&mut step[i].moves);
        let arrives = |path: &str| {
            let after = later.iter().flat_map(|s| &s.moves);
            moves.iter().chain(after).any(|m| m.1 == path)
        };
        let leaves = |path: &str| later.iter().any(|s| s.moves.iter().any(|m| m.0 == path));
        let kept = moves
            .iter()
            .filter(|(from, to)| (is_file(to) || leaves(to)) && (!is_file(from) || arrives(from)))
            .cloned()
            .collect();
        step[i].moves = kept;
    }
}

fn unconfirmed_write(why: FileError) -> FileError {
    match why {
        FileError::NoAnswer => FileError::Other(
            "the music folder did not answer in time; the change may still finish".to_owned(),
        ),
        other => other,
    }
}

fn refuse(why: impl Into<String>) -> TidyError {
    TidyError::Refused(why.into())
}

fn per_file(changes: &[Change]) -> BTreeMap<&str, Values> {
    let mut out: BTreeMap<&str, Values> = BTreeMap::new();
    for c in changes {
        if let Some(field) = Field::from_words(&c.field) {
            let edits = out.entry(c.file.as_str()).or_default();
            edits.retain(|(f, _)| *f != field);
            let value = (!c.new.is_empty()).then(|| c.new.clone());
            edits.push((field, value.into_iter().collect()));
        }
    }
    out
}

fn label_of(g: &Group) -> String {
    match (g.filing_artist(), g.album.as_str()) {
        ("", "") => g.dir.clone(),
        (a, b) => format!("{a} · {b}"),
    }
}

fn label_after(g: &Group, changes: &[Change]) -> String {
    match names_after(g, changes) {
        (a, b) if a.is_empty() && b.is_empty() => g.dir.clone(),
        (a, b) => format!("{a} \u{b7} {b}"),
    }
}

fn names_after(g: &Group, changes: &[Change]) -> (String, String) {
    let new: HashMap<(&str, &str), &str> = changes
        .iter()
        .map(|c| ((c.file.as_str(), c.field.as_str()), c.new.as_str()))
        .collect();
    let most = |field: &str, was: fn(&DbSong) -> &str| {
        common(g.songs.iter().map(|s| {
            let written = new.get(&(s.uri.as_str(), field)).copied();
            written.unwrap_or_else(|| was(s))
        }))
        .0
    };
    let album_artist = most("Album artist", |s| &s.album_artist);
    let artist = match album_artist.is_empty() {
        true => most("Artist", |s| &s.artist),
        false => album_artist,
    };
    (artist, most("Album", |s| &s.album))
}

fn top(path: &str) -> &str {
    path.split_once('/').map_or("", |(first, _)| first)
}

impl Tidy {
    pub(super) async fn ready(&self) -> Result<Ready, TidyError> {
        let root = self
            .cfg
            .music_root
            .clone()
            .ok_or_else(|| refuse("no music folder is configured"))?;
        let probed = root.clone();
        off(move || files::writable(&probed))
            .await
            .map_err(|e: FileError| refuse(e))?;
        let state = self
            .cfg
            .state_dir
            .as_ref()
            .ok_or_else(|| refuse("there is no state folder for the undo log"))?;
        Ok(Ready {
            root,
            journal: Journal::new(state, &self.listed),
        })
    }

    pub fn work(&self) -> Work {
        let why = self
            .cfg
            .music_root
            .as_deref()
            .map_or(Err("no music folder is configured".to_owned()), |root| {
                files::writable(root).map_err(String::from)
            })
            .err();
        Work {
            writable: why.is_none(),
            why: why.unwrap_or_default(),
            status: self.work.status(),
            batches: self
                .cfg
                .state_dir
                .as_ref()
                .map(|d| Journal::new(d, &self.listed).recent())
                .unwrap_or_default(),
        }
    }

    pub async fn fix(
        self: &Arc<Self>,
        id: &str,
        version: &str,
        candidate: Option<u32>,
        edits: &[Change],
    ) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let fix = self.album(id).await?;
        if fix.version != version {
            return Err(refuse("the album changed since you looked: open it again"));
        }
        let s = self.scan().await?;
        let suggested = match candidate {
            Some(i) => fix
                .candidates
                .into_iter()
                .nth(i as usize)
                .map(|c| c.changes)
                .ok_or_else(|| refuse("that suggestion is not there any more"))?,
            None => Vec::new(),
        };
        let group = s.groups.iter().find(|g| g.id == id);
        let rows: HashMap<&str, &DbSong> = group
            .iter()
            .flat_map(|g| &g.songs)
            .map(|s| (s.uri.as_str(), s))
            .collect();
        let changes = edit::over(suggested, edits, |f| rows.get(f).map(|s| edit::row_of(s)))?;
        let names = s
            .groups
            .iter()
            .find(|g| g.id == id)
            .map(|g| names_after(g, &changes));
        let label = match names {
            Some((a, b)) if !a.is_empty() && !b.is_empty() => format!("Tags: {a} · {b}"),
            _ => format!("Tags: {}", fix.album.folder),
        };
        self.start(
            ready,
            Job::tags(
                vec![(label, changes)],
                Vec::new(),
                Skipped::new(),
                None,
                Units::default(),
            ),
            "Writing tags",
        )
    }

    pub async fn fix_confident(self: &Arc<Self>, picks: &[Pick]) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let picked: HashMap<&str, u32> = picks.iter().map(|p| (p.id.as_str(), p.version)).collect();
        let found: HashMap<String, super::Found> = {
            let all = lock(&self.found);
            let asked = picked.keys().filter_map(|id| all.get_key_value(*id));
            asked.map(|(id, f)| (id.clone(), f.clone())).collect()
        };
        let mut left_out = Vec::new();
        let albums: Vec<(&Group, Vec<Change>)> = s
            .groups
            .iter()
            .filter_map(|g| {
                let version = picked.get(g.id.as_str())?;
                let certain = match self.refused.of(g) {
                    Some(_) => None,
                    None => Self::certain(g, found.get(&g.id)),
                };
                match certain {
                    Some((sure, changes)) if sure.version == *version => Some((g, changes)),
                    _ => {
                        left_out.push(format!(
                            "{}: its tags or its match changed since the list was shown, so it was left alone",
                            label_of(g)
                        ));
                        None
                    }
                }
            })
            .collect();
        if albums.is_empty() {
            return Err(refuse(
                "the matches changed since you looked: check the list again",
            ));
        }
        let gone = picked.len() - albums.len() - left_out.len();
        if gone > 0 {
            left_out.push(format!(
                "{} that {} not in the library any more",
                tonearm_proto::tidy::plural(count(gone), "album"),
                if gone == 1 { "is" } else { "are" }
            ));
        }
        let mut units = Units::default();
        for (g, changes) in &albums {
            units.add(label_of(g), per_file(changes).into_keys());
        }
        let batches = albums
            .chunks(ALBUMS_PER_BATCH)
            .map(|chunk| {
                let label = match chunk {
                    [(g, c)] => format!("Tags: {}", label_after(g, c)),
                    [(g, c), rest @ ..] => {
                        format!("Tags: {} and {} more albums", label_after(g, c), rest.len())
                    }
                    [] => "Tags".to_owned(),
                };
                (label, chunk.iter().flat_map(|(_, c)| c.clone()).collect())
            })
            .collect();
        self.start(
            ready,
            Job::tags(batches, left_out, Skipped::new(), None, units),
            "Writing tags",
        )
    }

    pub async fn retry(self: &Arc<Self>) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let (batches, seen) = {
            let mut again = lock(&self.again);
            (std::mem::take(&mut again.batches), again.seen.clone())
        };
        if batches.is_empty() {
            return Err(refuse("there is nothing to try again"));
        }
        let kept = batches.clone();
        self.start(
            ready,
            Job::tags(
                batches,
                Vec::new(),
                Skipped::new(),
                Some(seen),
                Units::default(),
            ),
            "Writing tags",
        )
        .inspect_err(|_| lock(&self.again).batches = kept)
    }

    pub async fn edit(self: &Arc<Self>, changes: Vec<Change>) -> Result<(), TidyError> {
        edit::bounded(&changes)?;
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let known: HashMap<&str, (&Group, &DbSong)> = s
            .groups
            .iter()
            .flat_map(|g| {
                g.songs
                    .iter()
                    .map(move |song| (song.uri.as_str(), (g, song)))
            })
            .collect();
        let edit::Checked { changes, left } =
            edit::checked(changes, |f| known.get(f).map(|(_, s)| edit::row_of(s)))?;
        let of = known[changes[0].file.as_str()].0;
        let label = format!("Edit: {}", label_after(of, &changes));
        let mut left_out = Skipped::new();
        for (file, why) in left {
            left_out.entry(why.to_owned()).or_default().push(file);
        }
        self.start(
            ready,
            Job::tags(
                vec![(label, changes)],
                Vec::new(),
                left_out,
                None,
                Units::default(),
            ),
            "Writing tags",
        )
    }

    pub async fn set(self: &Arc<Self>, ask: &SetTag) -> Result<(), TidyError> {
        if !edit::SETTABLE.contains(&ask.field.as_str()) {
            return Err(refuse("that tag cannot be set on several albums"));
        }
        let new = edit::value(&ask.field, &ask.value)?;
        if new.is_empty() {
            return Err(refuse("type a value first"));
        }
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let asked: BTreeSet<&str> = ask.albums.iter().map(String::as_str).collect();
        let picked = s.groups.iter().filter(|g| asked.contains(g.id.as_str()));
        let mut units = Units::default();
        let mut albums: Vec<Vec<Change>> = Vec::new();
        for g in picked {
            let changes: Vec<Change> = g
                .songs
                .iter()
                .filter_map(|song| {
                    let old = edit::row_of(song).value(&ask.field)?;
                    (old != new).then(|| Change {
                        file: song.uri.clone(),
                        field: ask.field.clone(),
                        old,
                        new: new.clone(),
                    })
                })
                .collect();
            if !changes.is_empty() {
                units.add(label_of(g), changes.iter().map(|c| c.file.as_str()));
                albums.push(changes);
            }
        }
        if albums.is_empty() {
            return Err(refuse("every track of these albums has that value already"));
        }
        let label = format!("{} \u{2192} {new}", ask.field);
        self.start(ready, Job::together(&label, albums, units), "Writing tags")
    }

    pub async fn link(self: &Arc<Self>, links: &[Link]) -> Result<(), TidyError> {
        if links.iter().any(|l| !valid_mbid(&l.id)) {
            return Err(refuse("that is not a MusicBrainz artist id"));
        }
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let asked: HashMap<&str, &str> = links
            .iter()
            .map(|l| (l.key.as_str(), l.id.as_str()))
            .collect();
        let mut units = Units::default();
        let mut albums: Vec<Vec<Change>> = Vec::new();
        let mut names = Vec::new();
        for artist in link::wanting(&s.groups) {
            let Some(id) = asked.get(artist.key.as_str()) else {
                continue;
            };
            for g in &artist.groups {
                let changes = link::changes(g, &artist.name, id);
                if !changes.is_empty() {
                    units.add(label_of(g), per_file(&changes).into_keys());
                    albums.push(changes);
                }
            }
            names.push(artist.name);
        }
        if albums.is_empty() {
            return Err(refuse("these artists have an id already"));
        }
        let label = match names.as_slice() {
            [one] => format!("MusicBrainz id: {one}"),
            many => format!("MusicBrainz ids of {} artists", grouped(count(many.len()))),
        };
        self.start(ready, Job::together(&label, albums, units), "Writing tags")
    }

    pub async fn respell(self: &Arc<Self>, name: &str) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let batch = self.spelling_of(&s, name)?;
        self.merge(ready, vec![batch]).await
    }

    pub async fn respell_all(self: &Arc<Self>, names: &[String]) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let mut keys = BTreeSet::new();
        let batches: Batches = names
            .iter()
            .filter(|n| keys.insert(spelling_key(n)))
            .filter_map(|n| self.spelling_of(&s, n).ok())
            .collect();
        if batches.is_empty() {
            return Err(refuse("there is nothing to write"));
        }
        self.merge(ready, batches).await
    }

    async fn merge(self: &Arc<Self>, ready: Ready, batches: Batches) -> Result<(), TidyError> {
        let (root, planned) = (ready.root.clone(), batches.clone());
        let seen: Seen = off_within(WHOLE_FILE, move || {
            let files = planned.iter().flat_map(|(_, c)| c).map(|c| &c.file);
            Ok(files
                .filter_map(|f| Some((f.clone(), tags::stamp(&files::file(&root, f).ok()?)?)))
                .collect())
        })
        .await
        .map_err(|e: String| refuse(e))?;
        let keys = batches.iter().filter_map(|(_, c)| c.first());
        let keys: Vec<String> = keys.map(|c| spelling_key(&c.new)).collect();
        let files: usize = batches.iter().map(|(_, c)| per_file(c).len()).sum();
        loop {
            let mut ending = {
                let mut merges = self.work.line();
                match merges.place(&batches, &seen) {
                    Place::Wait(ending) => ending,
                    Place::Joined(record) => {
                        self.keep_for_retry(record);
                        self.work.update(|s| s.total += count(files));
                        merges.asked(keys);
                        return Ok(());
                    }
                    Place::Start => {
                        let job = Job::tags(
                            batches.clone(),
                            Vec::new(),
                            Skipped::new(),
                            Some(seen.clone()),
                            Units::default(),
                        );
                        self.start(ready, job, "Writing tags")?;
                        merges.open(&batches, &seen);
                        merges.asked(keys);
                        return Ok(());
                    }
                }
            };
            let ended = ending.wait_for(|ending| !ending);
            if tokio::time::timeout(ENDING_PATIENCE, ended).await.is_err() {
                return Err(refuse("the merge before this one did not end: try again"));
            }
        }
    }

    fn settle(self: &Arc<Self>, ready: Ready) {
        let (turn, delay) = self.work.line().queue.settle();
        let this = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            if this.work.line().queue.settled(turn) && !this.work.status().running {
                this.catch_up(&ready).await;
            }
        });
    }

    async fn catch_up(&self, ready: &Ready) {
        let Some(client) = self.cfg.mpd.clone() else {
            return;
        };
        let journal = ready.journal.clone();
        let Ok(waiting) = off(move || Ok::<_, FileError>(journal.unsynced())).await else {
            return;
        };
        let written = self.work.line().slot.written.clone();
        let first = sync::queue(&client).await.unwrap_or_default();
        let mut failed = Vec::new();
        self.follow(
            ready,
            &client,
            first,
            waiting,
            Vec::new(),
            Vec::new(),
            &mut failed,
        )
        .await;
        self.work.line().rescanned(&written);
        self.forget_scan().await;
        for why in failed.iter().take(MAX_LOGGED) {
            let message = format!("Problem writing tags: {why}");
            self.log(Severity::Warn, "tidy.failed", &message, &[]).await;
        }
    }

    fn spelling_of(&self, s: &Scan, name: &str) -> Result<(String, Vec<Change>), TidyError> {
        let key = spelling_key(name);
        if self.work.line().hides(&key)
            || !s
                .spellings
                .iter()
                .any(|g| g.names.iter().any(|n| n.name == name))
        {
            return Err(refuse("that spelling is not in the list any more"));
        }
        let mut changes = Vec::new();
        for song in s.groups.iter().flat_map(|g| &g.songs) {
            for (field, old) in [
                ("Artist", &song.artist),
                ("Album artist", &song.album_artist),
            ] {
                if old.trim() != name && spelling_key(old) == key {
                    changes.push(Change {
                        file: song.uri.clone(),
                        field: field.to_owned(),
                        old: old.clone(),
                        new: name.to_owned(),
                    });
                }
            }
        }
        if changes.is_empty() {
            return Err(refuse("there is nothing to write"));
        }
        Ok((format!("Spelling: {name}"), changes))
    }

    async fn select(&self, s: &Scan, only: Option<&str>) -> Result<(Vec<usize>, Held), TidyError> {
        let plan = naming::plan(&s.groups);
        let renameable: BTreeSet<&str> = plan.renames.iter().map(|r| r.album.as_str()).collect();
        let mut chosen: Vec<usize> = (0..s.groups.len())
            .filter(|i| {
                let id = s.groups[*i].id.as_str();
                renameable.contains(id) && only.is_none_or(|o| o == id)
            })
            .collect();
        if chosen.is_empty() {
            return Err(refuse("there is nothing to rename"));
        }
        let Some(lidarr) = &self.cfg.lidarr else {
            return Ok((chosen, Held::default()));
        };
        let read = naming::lidarr_naming(lidarr.naming().await);
        if !read.set_up {
            return Ok((chosen, Held::default()));
        }
        if let Some(e) = read.error {
            return Err(refuse(format!("{e} Nothing was renamed.")));
        }
        if !read.matches {
            return Err(refuse(
                "Lidarr names files differently: apply the naming to Lidarr first (top of File names).",
            ));
        }
        let folders = lidarr
            .artist_folders()
            .await
            .map_err(|e| refuse(format!("{} Nothing was renamed.", e.problem().words())))?;
        let held = whole_folders(&s.groups, &plan, &folders, &mut chosen, only.is_some())
            .map_err(refuse)?;
        Ok((chosen, held))
    }

    pub async fn rename(self: &Arc<Self>, album: Option<&str>) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let s = self.scan().await?;
        let (chosen, held) = self.select(&s, album).await?;
        let plan = naming::plan(&s.groups);
        let albums: Vec<Moving> = chosen
            .into_iter()
            .map(|i| {
                let g = &s.groups[i];
                Moving {
                    label: label_of(g),
                    moves: plan
                        .renames
                        .iter()
                        .filter(|r| r.album == g.id)
                        .map(|r| Move {
                            from: r.from.clone(),
                            to: r.to.clone(),
                            track: true,
                            stickers: Vec::new(),
                        })
                        .collect(),
                }
            })
            .collect();
        self.start(ready, Job::Renames(albums, held), "Preparing")
    }

    pub async fn undo(self: &Arc<Self>, id: u64) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let batch = ready.journal.load(id).ok_or(TidyError::NotFound)?;
        if batch.undone {
            return Err(refuse("that change is already undone"));
        }
        self.start_undo(ready, vec![batch])
    }

    pub async fn undo_run(self: &Arc<Self>, run: u64) -> Result<(), TidyError> {
        let ready = self.ready().await?;
        let batches = ready.journal.run_batches(run);
        if run == 0 || batches.is_empty() {
            return Err(TidyError::NotFound);
        }
        self.start_undo(ready, batches)
    }

    fn start_undo(self: &Arc<Self>, ready: Ready, batches: Vec<Batch>) -> Result<(), TidyError> {
        let whole = batches.len() > 1;
        for batch in &batches {
            let mut asked = batch.clone();
            if !whole {
                asked.run = 0;
            }
            if let Some(later) = ready.journal.blocker(&asked) {
                return Err(refuse(format!(
                    "undo the later change first: {}",
                    later.label
                )));
            }
        }
        self.start(ready, Job::Undo(batches), "Undoing")
    }

    pub fn stop(&self) -> Result<(), TidyError> {
        if !self.work.ask_stop() {
            return Err(refuse("there is nothing to stop"));
        }
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.work.stop_asked()
    }

    fn keep_for_retry(&self, again: Again) {
        let Some(state) = &self.cfg.state_dir else {
            *lock(&self.again) = again;
            return;
        };
        let file = state.join(RETRY_FILE);
        let saved = if again.batches.is_empty() {
            std::fs::remove_file(&file).or_else(|e| match e.kind() {
                std::io::ErrorKind::NotFound => Ok(()),
                _ => Err(e),
            })
        } else {
            crate::fsutil::save_json(&file, &again, 0o640)
        };
        if let Err(e) = saved {
            tracing::warn!(error = %e, "cannot keep what is left to write");
        }
        *lock(&self.again) = again;
    }

    fn start(self: &Arc<Self>, ready: Ready, job: Job, what: &str) -> Result<(), TidyError> {
        if self.cfg.mpd.is_none() {
            return Err(TidyError::Unavailable("no player".into()));
        }
        if !self.work.begin(what, true) {
            return Err(TidyError::Busy("another change is running"));
        }
        lock(&self.run_log).start();
        let this = self.clone();
        let what = what.to_owned();
        let kept = self.clone();
        let guard = self
            .work
            .guard(move |s| s.retry = lock(&kept.again).files());
        tokio::spawn(async move {
            let _guard = guard;
            let mut job = job;
            if let Job::Tags(TagWork { list, seen, .. }) = &mut job {
                let (it, root, planned) = (this.clone(), ready.root.clone(), list.clone());
                let known = seen.take();
                *seen = off_within(WHOLE_FILE, move || {
                    let known = known.unwrap_or_else(|| {
                        let files = planned.iter().flat_map(|(_, c)| c).map(|c| &c.file);
                        files
                            .filter_map(|f| {
                                Some((f.clone(), tags::stamp(&files::file(&root, f).ok()?)?))
                            })
                            .collect()
                    });
                    let merges = it.work.line();
                    it.keep_for_retry(merges.record().unwrap_or_else(|| Again {
                        interrupted: true,
                        batches: planned,
                        seen: known.clone(),
                    }));
                    drop(merges);
                    Ok::<_, FileError>(known)
                })
                .await
                .ok();
            }
            this.after_late_writes(&what).await;
            let merging = this.work.line().queue.is_open();
            let (summary, mut failed, again) = this.run(ready.clone(), job, !merging).await;
            if merging {
                this.settle(ready);
            } else {
                this.work.line().followed();
            }
            let it = this.clone();
            let retry = again.files();
            let _ = off(move || {
                it.keep_for_retry(again);
                it.refused.save();
                Ok::<_, FileError>(())
            })
            .await;
            this.forget_scan().await;
            failed.truncate(MAX_FAILED);
            this.work.end(|s| {
                s.summary = summary;
                s.failed = failed;
                s.retry = retry;
            });
        });
        Ok(())
    }

    fn progress(&self, what: &str, total: usize) {
        self.work.update(|s| {
            s.what = what.to_owned();
            s.done = 0;
            s.total = count(total);
            s.current.clear();
            s.current_to.clear();
            s.current_album.clear();
        });
    }

    fn step(&self) {
        self.work.update(|s| s.done = s.done.saturating_add(1));
    }

    fn wrote(&self, units: &mut Units, file: &str, result: LogResult, why: &str) {
        self.line(units.album_of(file), file, "", result, why);
        let album_done = units.finish(file);
        self.work.update(|s| {
            s.done = s.done.saturating_add(1);
            s.albums_done += u32::from(album_done);
        });
    }

    fn line(&self, album: &str, file: &str, to: &str, result: LogResult, why: &str) {
        lock(&self.run_log).push(Entry {
            album,
            file,
            to,
            result,
            why,
        });
    }

    fn at(&self, file: &str, to: &str, album: &str) {
        self.work.update(|s| {
            file.clone_into(&mut s.current);
            to.clone_into(&mut s.current_to);
            album.clone_into(&mut s.current_album);
        });
    }

    async fn log(&self, severity: Severity, code: &'static str, message: &str, why: &[String]) {
        let Some(activity) = &self.cfg.activity else {
            return;
        };
        let mut entry = NewEntry::new(severity, Source::Library, code, message);
        if !why.is_empty() {
            entry = entry.detail(&why[..why.len().min(3)].join(" \u{b7} "));
        }
        activity.log(entry).await;
    }

    async fn companions(&self, root: &Path, albums: &mut [Moving]) {
        self.progress("Preparing", albums.len());
        for album in albums {
            if self.stopped() {
                return;
            }
            self.at(&album.label, "", &album.label);
            let root = root.to_path_buf();
            let renames: Vec<(String, String)> = album
                .moves
                .iter()
                .map(|m| (m.from.clone(), m.to.clone()))
                .collect();
            let others = off(move || Ok::<_, FileError>(files::companions(&root, &renames)))
                .await
                .unwrap_or_default();
            album
                .moves
                .extend(others.into_iter().map(|(from, to)| Move {
                    from,
                    to,
                    track: false,
                    stickers: Vec::new(),
                }));
            self.step();
        }
    }

    async fn rename_all(
        &self,
        ready: &Ready,
        client: &crate::mpd::Client,
        mut albums: Vec<Moving>,
        held: Held,
        batches: &mut Vec<Batch>,
        failed: &mut Vec<String>,
    ) -> (&'static str, String) {
        let total: usize = albums.iter().map(Moving::tracks).sum();
        let about = match albums.as_slice() {
            [one] => one.label.clone(),
            many => format!("{} albums", grouped(count(many.len()))),
        };
        let files = |n: u32| match n {
            1 => "1 file".to_owned(),
            n => format!("{} files", grouped(n)),
        };
        let started = format!("Renaming {}: {about}", files(count(total)));
        self.log(Severity::Info, "tidy.rename.started", &started, &[])
            .await;
        self.companions(&ready.root, &mut albums).await;
        let run = match albums.len() {
            1 => 0,
            _ => ready.journal.next_id(),
        };
        self.progress("Renaming", total);
        self.work.update(|s| {
            s.skipped = held.files;
            s.held.clone_from(&held.albums);
        });
        for b in held.albums.iter().take(MAX_LOGGED) {
            let message = format!(
                "Left alone: {} (managed by Lidarr), because {} cannot be renamed yet ({})",
                top(&b.folder),
                b.folder,
                b.reason
            );
            self.log(Severity::Warn, "tidy.rename.skipped", &message, &[])
                .await;
        }
        let mut pending: Vec<Moving> = Vec::new();
        let mut size = 0;
        let last = albums.len();
        for (n, album) in albums.into_iter().enumerate() {
            if self.stopped() {
                break;
            }
            size += album.moves.len();
            pending.push(album);
            if size >= FILES_PER_BATCH || n + 1 == last {
                let chunk = std::mem::take(&mut pending);
                size = 0;
                match self.move_files(ready, client, run, chunk, failed).await {
                    Ok(b) => batches.extend(b),
                    Err(e) => {
                        failed.push(e);
                        break;
                    }
                }
            }
        }
        let (moved, skipped, errors, done) = {
            let s = self.work.status();
            (s.moved, s.skipped, s.errors, s.done)
        };
        let stopped = self.stopped() && (done as usize) < total;
        let moved = format!("{} of {}", grouped(moved), files(count(total)));
        let mut summary = if stopped {
            format!("Rename stopped: {moved} moved ({about})")
        } else {
            format!("Renamed {moved}: {about}")
        };
        if skipped > 0 {
            summary.push_str(&format!(" \u{b7} {} left alone", grouped(skipped)));
        }
        if errors > 0 {
            summary.push_str(&format!(" \u{b7} {} failed", grouped(errors)));
        }
        let artists: BTreeSet<&str> = held.albums.iter().map(|b| top(&b.folder)).collect();
        match artists.len() {
            0 => {}
            1 => summary.push_str(" \u{b7} 1 artist folder waits for tags"),
            n => summary.push_str(&format!(" \u{b7} {n} artist folders wait for tags")),
        }
        let code = if stopped {
            "tidy.rename.stopped"
        } else {
            "tidy.rename.finished"
        };
        (code, summary)
    }

    async fn run(&self, ready: Ready, job: Job, follow: bool) -> (String, Vec<String>, Again) {
        let mut failed = Vec::new();
        let mut again = Again::default();
        let Some(client) = self.cfg.mpd.clone() else {
            return (String::new(), vec!["no player".into()], again);
        };
        if let Some(duplicates) = self.cfg.duplicates.clone() {
            let settled = off_within(WHOLE_FILE, move || {
                let _ = duplicates.settle_earlier();
                Ok::<_, FileError>(())
            });
            let _ = settled.await;
        }
        let first = sync::queue(&client).await.unwrap_or_default();
        let earlier = ready.journal.unsynced();
        let mut batches = Vec::new();
        let mut undoing: Vec<(Batch, bool)> = Vec::new();
        let report = match job {
            Job::Tags(work) => {
                self.run_tags(&ready, work, &mut again, &mut batches, &mut failed)
                    .await
            }
            Job::Renames(albums, held) => {
                self.rename_all(&ready, &client, albums, held, &mut batches, &mut failed)
                    .await
            }
            Job::Undo(list) => {
                self.run_undo(&ready, &client, list, &mut undoing, &mut failed)
                    .await
            }
        };

        if follow {
            self.work.update(|s| {
                s.what = "Updating the library and playlists".into();
                s.done = 0;
                s.total = 0;
                s.current.clear();
                s.stoppable = false;
            });
            self.follow(
                &ready,
                &client,
                first,
                earlier,
                batches,
                undoing,
                &mut failed,
            )
            .await;
        }

        let (code, summary) = report;
        let what = match code {
            "tidy.tags.written" => "Problem writing tags",
            "tidy.undo.finished" => "Problem undoing",
            _ => "Problem renaming",
        };
        for why in failed.iter().take(MAX_LOGGED) {
            let message = format!("{what}: {why}");
            self.log(Severity::Warn, "tidy.failed", &message, &[]).await;
        }
        let severity = if failed.is_empty() && self.work.status().held.is_empty() {
            Severity::Info
        } else {
            Severity::Warn
        };
        self.log(severity, code, &summary, &failed).await;
        (summary, failed, again)
    }

    async fn run_tags(
        &self,
        ready: &Ready,
        work: TagWork,
        again: &mut Again,
        batches: &mut Vec<Batch>,
        failed: &mut Vec<String>,
    ) -> (&'static str, String) {
        let TagWork {
            list,
            left_out,
            mut skipped,
            seen,
            mut units,
            together,
        } = work;
        let run = match together {
            true => ready.journal.next_id(),
            false => 0,
        };
        let mut seen = seen.unwrap_or_default();
        let mut total: usize = list.iter().map(|(_, c)| per_file(c).len()).sum();
        let albums = units.albums.len();
        self.work.update(|s| s.albums_total = count(albums));
        self.progress("Writing tags", total);
        let name = list.first().map(|(l, _)| l.clone()).unwrap_or_default();
        let mut labels = 0;
        let mut unanswered = 0;
        let gone: usize = skipped.values().map(Vec::len).sum();
        let mut list = std::collections::VecDeque::from(list);
        loop {
            let Some((label, changes)) = list.pop_front() else {
                list.extend(self.work.line().next(&mut seen));
                total += list.iter().map(|(_, c)| per_file(c).len()).sum::<usize>();
                if list.is_empty() {
                    break;
                }
                continue;
            };
            labels += 1;
            if self.stopped() {
                again.batches.push((label, changes));
                continue;
            }
            let mut outcome = Outcome::default();
            match self
                .write_tags(
                    ready,
                    (label.clone(), run),
                    &changes,
                    &seen,
                    &mut units,
                    &mut outcome,
                )
                .await
            {
                Ok(b) => batches.extend(b),
                Err(e) => {
                    failed.push(format!("{label}: {e}"));
                    outcome.again.clone_from(&changes);
                }
            }
            unanswered += outcome.unanswered;
            for (why, uris) in outcome.skipped {
                skipped.entry(why).or_default().extend(uris);
            }
            if !outcome.again.is_empty() {
                again.batches.push((label, outcome.again));
            }
        }
        if !again.batches.is_empty() {
            again.seen = seen;
        }
        let about = match labels {
            0 | 1 => name,
            _ => format!("{name} and more"),
        };
        let written = batches
            .iter()
            .map(|b| b.tags.len())
            .sum::<usize>()
            .saturating_sub(unanswered);
        let left: usize = skipped.values().map(Vec::len).sum();
        let unreached = total.saturating_sub(self.work.status().done as usize);
        let wrote = tonearm_proto::tidy::plural(count(written), "track");
        let mut summary = if left + unreached + failed.len() == 0 {
            match albums {
                0 | 1 => format!("Wrote tags in {wrote}: {about}"),
                n => format!(
                    "Fixed {} \u{b7} {wrote}",
                    tonearm_proto::tidy::plural(count(n), "album")
                ),
            }
        } else {
            partly(written, total + gone - written - unreached, unreached)
        };
        if !left_out.is_empty() {
            summary.push_str(&format!(
                " \u{b7} {} left alone",
                tonearm_proto::tidy::plural(count(left_out.len()), "album")
            ));
        }
        failed.splice(0..0, skipped_lines(&skipped).into_iter().chain(left_out));
        ("tidy.tags.written", summary)
    }

    async fn run_undo(
        &self,
        ready: &Ready,
        client: &crate::mpd::Client,
        list: Vec<Batch>,
        undoing: &mut Vec<(Batch, bool)>,
        failed: &mut Vec<String>,
    ) -> (&'static str, String) {
        self.progress(
            "Undoing",
            list.iter().map(|b| b.tags.len() + b.moves.len()).sum(),
        );
        let renames = list.iter().any(|b| !b.moves.is_empty());
        let (all, mut done) = (list.len(), 0);
        let edited: usize = list.iter().map(|b| b.tags.len()).sum();
        let mut restored = 0;
        let name = list.first().map(|b| b.label.clone()).unwrap_or_default();
        for mut batch in list {
            if self.stopped() {
                break;
            }
            if let Ok(mut conn) = client.connect().await {
                for m in batch.moves.iter_mut().filter(|m| m.track) {
                    let now = sync::stickers(&mut conn, &m.to).await;
                    if !now.is_empty() {
                        m.stickers = now;
                    }
                }
            }
            self.at(&batch.label, "", &batch.label);
            let before = failed.len();
            restored += self.revert(ready, &batch, failed).await;
            undoing.push((batch, failed.len() == before));
            done += 1;
        }
        if renames {
            let summary = if done < all {
                format!("Undo stopped: {done} of {all} groups of albums put back")
            } else if all > 1 {
                format!("Undone: a rename of {all} groups of albums")
            } else {
                format!(
                    "Rename undone: {}",
                    name.strip_prefix("Rename: ").unwrap_or(&name)
                )
            };
            ("tidy.undo.finished", summary)
        } else {
            let of = tonearm_proto::tidy::plural(count(edited), "track");
            let put_back = grouped(count(restored));
            let summary = if done < all {
                format!("Undo stopped: {put_back} of {of} put back")
            } else if restored < edited {
                format!(
                    "{put_back} of {of} put back, {} failed",
                    grouped(count(edited - restored))
                )
            } else {
                format!("Undid the tag changes in {of}")
            };
            ("tidy.undo.finished", summary)
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn follow(
        &self,
        ready: &Ready,
        client: &crate::mpd::Client,
        first: sync::Queue,
        earlier: Vec<Batch>,
        batches: Vec<Batch>,
        undoing: Vec<(Batch, bool)>,
        failed: &mut Vec<String>,
    ) {
        let queue = match sync::queue(client).await {
            Ok(later) if later.keeps(&first) => later,
            _ => first,
        };
        let mut moved: Vec<sync::Moved> = Vec::new();
        let mut steps: Vec<Renames> = Vec::new();
        for b in earlier.iter().chain(&batches) {
            if undoing.iter().any(|(u, _)| u.id == b.id) {
                continue;
            }
            let tracks = b.moves.iter().filter(|m| m.track);
            steps.push(Renames {
                batch: Some(b.id),
                moves: tracks
                    .clone()
                    .map(|m| (m.from.clone(), m.to.clone()))
                    .collect(),
            });
            moved.extend(tracks.map(|m| (m.from.clone(), m.to.clone(), m.stickers.clone())));
        }
        for (b, _) in &undoing {
            let tracks = b.moves.iter().filter(|m| m.track);
            steps.push(Renames {
                batch: None,
                moves: tracks
                    .clone()
                    .map(|m| (m.to.clone(), m.from.clone()))
                    .collect(),
            });
            moved.extend(tracks.map(|m| (m.to.clone(), m.from.clone(), m.stickers.clone())));
        }
        let root = ready.root.clone();
        let duplicates = self.cfg.duplicates.clone();
        let (moved, flags) = off(move || {
            moved.retain(|m| root.join(&m.1).is_file());
            only_done(&mut steps, |path| root.join(path).is_file());
            let flags = duplicates.map_or(Ok(()), |d| d.follow(&steps));
            Ok::<_, FileError>((moved, flags))
        })
        .await
        .unwrap_or_else(|e| (Vec::new(), Err(e.to_string())));
        failed.extend(flags.err());
        if let Err(e) = sync::rescan(client).await {
            failed.push(format!("MPD did not rescan: {e}"));
            return;
        }
        failed.extend(sync::follow(client, &moved, &queue).await);

        let undone_ids: BTreeSet<u64> = undoing.iter().map(|(b, _)| b.id).collect();
        let written = earlier
            .into_iter()
            .chain(batches)
            .filter(|b| !undone_ids.contains(&b.id))
            .map(|b| (b, false));
        for (mut b, undone) in written.chain(undoing) {
            b.synced = true;
            b.undone = undone;
            if let Err(e) = ready.journal.save(&b) {
                failed.push(e);
            }
        }
    }

    async fn write_tags(
        &self,
        ready: &Ready,
        (label, run): (String, u64),
        changes: &[Change],
        seen: &Seen,
        units: &mut Units,
        outcome: &mut Outcome,
    ) -> Result<Option<Batch>, String> {
        let root = ready.root.clone();
        let wanted: Vec<(String, Values)> = per_file(changes)
            .into_iter()
            .map(|(uri, v)| (uri.to_owned(), v))
            .collect();
        let read_root = root.clone();
        let seen = seen.clone();
        let (edits, unreadable, already) = off_within(WHOLE_FILE, move || {
            let mut edits = Vec::new();
            let mut unreadable = Vec::new();
            let mut already = Vec::new();
            for (uri, after) in wanted {
                let fields: Vec<Field> = after.iter().map(|e| e.0).collect();
                let read = files::file(&read_root, &uri).and_then(|p| {
                    let planned = tags::stamp(&p).is_none_or(|now| seen.get(&uri) == Some(&now));
                    match tags::read(&p, &fields) {
                        Ok(before) if planned => Ok(Some(before)),
                        Ok(now) if tags::same_values(&now, &after) => Ok(None),
                        Err(e) if planned => Err(e),
                        _ => Err(FileError::Replanned),
                    }
                });
                match read {
                    Ok(Some(before)) => edits.push(TagEdit { uri, before, after }),
                    Ok(None) => already.push(uri),
                    Err(e) => unreadable.push((uri, e)),
                }
            }
            Ok((edits, unreadable, already))
        })
        .await
        .map_err(|e: String| e)?;
        for uri in already {
            self.wrote(units, &uri, LogResult::Left, "already written");
        }
        for (uri, why) in unreadable {
            outcome.skip(&uri, &why, changes);
            self.refused.note(&uri, &why);
            self.wrote(units, &uri, LogResult::Failed, &why.to_string());
        }
        let journal = ready.journal.clone();
        let mut batch = Batch {
            id: journal.next_id(),
            label,
            run,
            tags: edits,
            ..Batch::default()
        };
        let planned = batch.clone();
        off_within(DEADLINE, move || journal.save(&planned)).await?;
        let mut written = Vec::new();
        for edit in std::mem::take(&mut batch.tags) {
            if self.stopped() {
                outcome
                    .again
                    .extend(changes.iter().filter(|c| c.file == edit.uri).cloned());
                continue;
            }
            self.at(&edit.uri, "", units.album_of(&edit.uri));
            let done = self.write_one(&root, &edit.uri, edit.after.clone()).await;
            if done == Err(FileError::NoAnswer) {
                self.work.ask_stop();
                outcome.unanswered += 1;
                written.push(edit.clone());
            }
            match done {
                Ok(()) => {
                    self.refused.written(&edit.uri);
                    self.wrote(units, &edit.uri, LogResult::Written, "");
                    written.push(edit);
                }
                Err(e) => {
                    let why = unconfirmed_write(e);
                    outcome.skip(&edit.uri, &why, changes);
                    self.refused.note(&edit.uri, &why);
                    self.wrote(units, &edit.uri, LogResult::Failed, &why.to_string());
                }
            }
        }
        batch.tags = written;
        ready.keep(batch)
    }

    async fn changing<T: Send + 'static>(
        &self,
        work: impl FnOnce() -> Result<T, FileError> + Send + 'static,
    ) -> Result<T, FileError> {
        off_late(DEADLINE, &self.late, work).await
    }

    async fn after_late_writes(&self, what: &str) {
        if self.late.count() == 0 {
            return;
        }
        self.work.update(|s| {
            WAITING.clone_into(&mut s.what);
            s.stoppable = false;
        });
        self.late.ended().await;
        self.work.update(|s| {
            what.clone_into(&mut s.what);
            s.stoppable = true;
        });
    }

    async fn write_one(&self, root: &Path, uri: &str, values: Values) -> Result<(), FileError> {
        let (root, uri) = (root.to_path_buf(), uri.to_owned());
        let limit = self.write_limit();
        #[cfg(test)]
        let stall = self.stall.load(std::sync::atomic::Ordering::SeqCst);
        #[cfg(test)]
        let hold = self.hold.clone();
        off_late(limit, &self.late, move || {
            #[cfg(test)]
            if stall {
                std::thread::sleep(STALL);
                while hold.load(std::sync::atomic::Ordering::SeqCst) {
                    std::thread::sleep(STALL / 100);
                }
            }
            files::file(&root, &uri).and_then(|p| tags::write(&p, &values))
        })
        .await
    }

    fn write_limit(&self) -> Duration {
        #[cfg(test)]
        if self.stall.load(std::sync::atomic::Ordering::SeqCst) {
            return STALL / 10;
        }
        WHOLE_FILE
    }

    async fn move_files(
        &self,
        ready: &Ready,
        client: &crate::mpd::Client,
        run: u64,
        albums: Vec<Moving>,
        failed: &mut Vec<String>,
    ) -> Result<Option<Batch>, String> {
        let mut conn = client.connect().await.map_err(|e| e.to_string())?;
        let label = |labels: &[String]| match labels {
            [] => "Rename".to_owned(),
            [one] => format!("Rename: {one}"),
            [first, rest @ ..] => format!("Rename: {first} and {} more albums", rest.len()),
        };
        let kept = self.clash_free(ready, &mut conn, albums, failed).await;
        let labels: Vec<String> = kept.iter().map(|a| a.label.clone()).collect();
        let mut batch = Batch {
            id: ready.journal.next_id(),
            label: label(&labels),
            moves: kept.iter().flat_map(|a| a.moves.clone()).collect(),
            run,
            albums: count(kept.len()),
            ..Batch::default()
        };
        ready.journal.save(&batch)?;
        let mut done = Vec::new();
        let mut left = BTreeSet::new();
        let mut albums = 0;
        for album in kept {
            if self.stopped() {
                break;
            }
            for m in album.moves {
                let (root, from, to) = (ready.root.clone(), m.from.clone(), m.to.clone());
                if m.track {
                    self.at(&m.from, &m.to, &album.label);
                }
                let result = self
                    .changing(move || mover::move_path(&root, &from, &to, None))
                    .await;
                let unanswered = result == Err(FileError::NoAnswer);
                let result = result.map_err(|e| e.to_string());
                if m.track {
                    let (outcome, why) = match &result {
                        Ok(()) => (LogResult::Moved, ""),
                        Err(e) => (LogResult::Failed, e.as_str()),
                    };
                    self.line(&album.label, &m.from, &m.to, outcome, why);
                    self.work.update(|s| {
                        s.done = s.done.saturating_add(1);
                        match result {
                            Ok(()) => s.moved = s.moved.saturating_add(1),
                            Err(_) => s.errors = s.errors.saturating_add(1),
                        }
                    });
                }
                match result {
                    Ok(()) => {
                        left.insert(parent(&m.from).to_owned());
                        done.push(m);
                    }
                    Err(e) => {
                        failed.push(format!("{}: {e}", m.from));
                        if unanswered {
                            done.push(m);
                            self.work.ask_stop();
                            break;
                        }
                    }
                }
            }
            albums += 1;
        }
        let root = ready.root.clone();
        let _ = self
            .changing(move || {
                files::prune(&root, &left);
                Ok(())
            })
            .await;
        batch.label = label(&labels[..albums]);
        batch.albums = count(albums);
        batch.moves = done;
        self.tell_lidarr(ready, &mut batch, failed).await;
        ready.keep(batch)
    }

    async fn clash_free(
        &self,
        ready: &Ready,
        conn: &mut crate::mpd::Conn,
        albums: Vec<Moving>,
        failed: &mut Vec<String>,
    ) -> Vec<Moving> {
        let mut kept = Vec::new();
        for mut album in albums {
            let (root, moves) = (ready.root.clone(), album.moves.clone());
            let clash = off(move || {
                Ok::<_, FileError>(
                    moves
                        .into_iter()
                        .find(|m| m.track && files::taken(&root, &m.from, &m.to))
                        .map(|m| m.to),
                )
            })
            .await
            .unwrap_or_default();
            if let Some(to) = clash {
                failed.push(format!("{}: left alone, {to} already exists", album.label));
                let why = format!("{to} already exists");
                for m in album.moves.iter().filter(|m| m.track) {
                    self.line(&album.label, &m.from, &m.to, LogResult::Left, &why);
                }
                let tracks = count(album.tracks());
                self.work.update(|s| {
                    s.skipped = s.skipped.saturating_add(tracks);
                    s.done = s.done.saturating_add(tracks);
                });
                continue;
            }
            for m in album.moves.iter_mut().filter(|m| m.track) {
                m.stickers = sync::stickers(conn, &m.from).await;
            }
            kept.push(album);
        }
        kept
    }

    async fn tell_lidarr(&self, ready: &Ready, batch: &mut Batch, failed: &mut Vec<String>) {
        if let Some(lidarr) = &self.cfg.lidarr {
            let pairs: Vec<(String, String)> = batch
                .moves
                .iter()
                .filter(|m| m.track)
                .map(|m| (m.from.clone(), m.to.clone()))
                .collect();
            match lidarr.follow_renames(&ready.root, &pairs).await {
                Ok(artists) => batch.lidarr = artists,
                Err(e) => failed.push(format!(
                    "Lidarr was not told about the renames: {}",
                    e.problem().words()
                )),
            }
        }
    }

    async fn revert(&self, ready: &Ready, batch: &Batch, failed: &mut Vec<String>) -> usize {
        let mut restored = 0;
        let mut outcome = Outcome::default();
        for edit in batch.tags.iter().rev() {
            let done = self
                .write_one(&ready.root, &edit.uri, edit.before.clone())
                .await;
            match done {
                Ok(()) => {
                    restored += 1;
                    self.line(&batch.label, &edit.uri, "", LogResult::Written, "");
                }
                Err(e) => {
                    let e = unconfirmed_write(e);
                    outcome.skip(&edit.uri, &e, &[]);
                    self.line(
                        &batch.label,
                        &edit.uri,
                        "",
                        LogResult::Failed,
                        &e.to_string(),
                    );
                }
            }
            self.step();
        }
        failed.extend(skipped_lines(&outcome.skipped));
        let mut left = BTreeSet::new();
        for m in batch.moves.iter().rev() {
            let (root, from, to) = (ready.root.clone(), m.to.clone(), m.from.clone());
            let moved = self
                .changing(move || match root.join(&from).exists() {
                    true => mover::move_path(&root, &from, &to, None).map(|()| true),
                    false => Ok(false),
                })
                .await;
            match moved {
                Ok(true) => {
                    left.insert(parent(&m.to).to_owned());
                    if m.track {
                        self.line(&batch.label, &m.to, &m.from, LogResult::Moved, "");
                    }
                }
                Ok(false) => {}
                Err(e) => {
                    self.line(
                        &batch.label,
                        &m.to,
                        &m.from,
                        LogResult::Failed,
                        &e.to_string(),
                    );
                    failed.push(format!("{}: {e}", m.to));
                }
            }
            self.step();
        }
        let root = ready.root.clone();
        let _ = self
            .changing(move || {
                files::prune(&root, &left);
                Ok(())
            })
            .await;
        if let Some(lidarr) = &self.cfg.lidarr
            && !batch.moves.is_empty()
            && let Err(e) = lidarr.restore_folders(&batch.lidarr).await
        {
            failed.push(format!(
                "Lidarr was not told about the undo: {}",
                e.problem().words()
            ));
        }
        restored
    }

    pub(super) fn version(g: &Group, candidates: &[FixCandidate]) -> String {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        for c in candidates {
            c.label.hash(&mut h);
            for x in &c.changes {
                (&x.file, &x.field, &x.new).hash(&mut h);
            }
        }
        format!("{:08x}-{:016x}", tags_of(g), h.finish())
    }
}

#[derive(Debug, Default)]
struct Held {
    albums: Vec<Blocked>,
    files: u32,
}

fn whole_folders(
    groups: &[Group],
    plan: &naming::Plan,
    managed: &BTreeSet<String>,
    chosen: &mut Vec<usize>,
    one: bool,
) -> Result<Held, String> {
    let renamed: BTreeSet<&str> = plan.renames.iter().map(|r| r.from.as_str()).collect();
    let blocked: BTreeSet<&str> = plan.blocked.iter().map(|b| b.id.as_str()).collect();
    let renameable: BTreeSet<&str> = plan.renames.iter().map(|r| r.album.as_str()).collect();
    let keeps_its_name = |folder: &str| {
        plan.renames
            .iter()
            .any(|r| top(&r.from) == folder && top(&r.to) == folder)
            || groups.iter().any(|g| {
                top(&g.dir) == folder
                    && !blocked.contains(g.id.as_str())
                    && g.songs.iter().any(|s| !renamed.contains(s.uri.as_str()))
            })
    };
    let changing: BTreeSet<&str> = plan
        .renames
        .iter()
        .filter(|r| chosen.iter().any(|i| groups[*i].id == r.album))
        .filter(|r| top(&r.from) != top(&r.to) && managed.contains(top(&r.from)))
        .map(|r| top(&r.from))
        .filter(|f| !keeps_its_name(f))
        .collect();
    let mut held = Held::default();
    for folder in changing {
        let waiting: Vec<&Blocked> = plan
            .blocked
            .iter()
            .filter(|b| top(&b.folder) == folder)
            .collect();
        if let Some(b) = waiting.first() {
            if one {
                return Err(format!(
                    "Lidarr manages {folder}, and {} cannot be renamed yet ({}): fix it first.",
                    b.folder, b.reason
                ));
            }
            chosen.retain(|i| top(&groups[*i].dir) != folder);
            held.files += count(
                plan.renames
                    .iter()
                    .filter(|r| top(&r.from) == folder)
                    .count(),
            );
            held.albums.extend(waiting.into_iter().cloned());
            continue;
        }
        for (i, g) in groups.iter().enumerate() {
            if top(&g.dir) == folder && renameable.contains(g.id.as_str()) {
                chosen.push(i);
            }
        }
    }
    chosen.sort_unstable();
    chosen.dedup();
    Ok(held)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidy::analyze::{analyze, tests::song};

    fn run(songs: Vec<crate::library::model::DbSong>, one: bool) -> (Vec<String>, Vec<String>) {
        let groups = analyze(songs).0;
        let plan = naming::plan(&groups);
        let managed = BTreeSet::from(["Old".to_owned()]);
        let mut chosen: Vec<usize> = (0..groups.len())
            .filter(|i| plan.renames.iter().any(|r| r.album == groups[*i].id))
            .collect();
        match whole_folders(&groups, &plan, &managed, &mut chosen, one) {
            Ok(held) => (
                chosen.iter().map(|i| groups[*i].dir.clone()).collect(),
                held.albums.into_iter().map(|b| b.folder).collect(),
            ),
            Err(e) => (Vec::new(), vec![e]),
        }
    }

    #[test]
    fn a_kept_batch_records_when_it_ended() {
        let dir = crate::testing::TempDir::new("journal-kept");
        let ready = Ready {
            root: dir.to_path_buf(),
            journal: Journal::new(&dir, &super::super::journal::Listed::default()),
        };
        let edit = TagEdit {
            uri: "a".into(),
            before: Values::default(),
            after: Values::default(),
        };
        let batch = Batch {
            id: 5,
            tags: vec![edit],
            ..Batch::default()
        };
        let before = crate::util::now_ms();
        ready.keep(batch).unwrap();
        let held = ready.journal.load(5).unwrap();
        assert!(held.ended_ms >= before, "no end was recorded");
    }

    #[test]
    fn a_name_a_file_only_passed_through_is_kept_and_a_rename_that_failed_is_not() {
        let step = |moves: &[(&str, &str)]| Renames {
            batch: None,
            moves: moves
                .iter()
                .map(|(from, to)| ((*from).to_owned(), (*to).to_owned()))
                .collect(),
        };
        let mut steps = [step(&[("a", "b"), ("x", "failed")]), step(&[("b", "c")])];
        only_done(&mut steps, |path| path == "c");
        assert_eq!(steps, [step(&[("a", "b")]), step(&[("b", "c")])]);
        let mut planned = [
            step(&[("a", "b")]),
            step(&[("d", "b")]),
            step(&[("b", "c")]),
        ];
        only_done(&mut planned, |path| path == "a" || path == "c");
        assert_eq!(planned[0], step(&[]), "a never left its name");
    }

    #[test]
    fn a_blocked_album_holds_its_managed_folder_and_the_rest_is_renamed() {
        let songs = || {
            vec![
                song("Old/First/1.mp3", "New", "First", 1, "One"),
                song("Old/Loose/x.mp3", "New", "Loose", 0, "Two"),
                song("Other/Third/1.mp3", "Other", "Third", 1, "Three"),
            ]
        };
        let (renamed, held) = run(songs(), false);
        assert_eq!(renamed, ["Other/Third"]);
        assert_eq!(held, ["Old/Loose"]);
        assert!(run(songs(), true).1[0].starts_with("Lidarr manages Old"));
    }

    #[test]
    fn a_stray_nested_folder_does_not_hold_an_artist_that_keeps_its_name() {
        let (renamed, held) = run(
            vec![
                song("Old/First/1.mp3", "Old", "First", 1, "One"),
                song("Old/Bach/Hits/1.mp3", "Beach", "Hits", 1, "Two"),
                song("Old/Bach/Mix/x.mp3", "Beach", "Mix", 0, "Three"),
            ],
            false,
        );
        assert_eq!(renamed.len(), 2);
        assert!(held.is_empty());
    }

    #[test]
    fn an_empty_new_value_is_a_tag_to_remove() {
        let change = |field: &str, new: &str| Change {
            file: "A/a.flac".into(),
            field: field.into(),
            old: "x".into(),
            new: new.into(),
        };
        let changes = [change("Genre", ""), change("Title", "T")];
        let edits = per_file(&changes);
        let of = |f: Field| {
            edits["A/a.flac"]
                .iter()
                .find(|e| e.0 == f)
                .map(|e| e.1.clone())
        };
        assert_eq!(of(Field::Genre), Some(Vec::new()));
        assert_eq!(of(Field::Title), Some(vec!["T".to_owned()]));
    }

    #[test]
    fn failed_files_are_counted_and_grouped_by_reason() {
        let change = |file: &str| Change {
            file: file.into(),
            field: "Title".into(),
            old: String::new(),
            new: "T".into(),
        };
        let changes: Vec<Change> = (1..=7).map(|n| change(&format!("a/{n}.mp3"))).collect();
        let mut outcome = Outcome::default();
        for c in &changes {
            outcome.skip(&c.file, &FileError::Unsaved, &changes);
        }
        assert!(outcome.again.is_empty(), "the same file fails the same way");
        outcome.skip("b/1.mp3", &FileError::Missing, &changes);
        outcome.skip("a/1.mp3", &FileError::ReadOnly, &changes);
        assert_eq!(outcome.again, [change("a/1.mp3")], "worth another try");
        assert_eq!(
            skipped_lines(&outcome.skipped),
            [
                "It cannot be written: read-only, or no permission: a/1.mp3",
                "Its layout cannot be rewritten (7 tracks): a/1.mp3, a/2.mp3, a/3.mp3, a/4.mp3, a/5.mp3 and 2 more",
                "The file is not there any more: b/1.mp3",
            ]
        );
        assert_eq!(partly(2, 7, 0), "2 of 9 tracks fixed, 7 failed");
        assert_eq!(
            partly(1, 0, 3),
            "1 of 4 tracks fixed, 0 failed, stopped before the other 3"
        );
    }

    mod jobs {
        use crate::jobs::SETTLE;
        use std::sync::Mutex;
        use std::sync::atomic::{AtomicU32, Ordering};
        use std::time::Duration;

        use super::super::*;
        use crate::mpd::fake::{FakeMpd, FakeSong, Server, titles_library};
        use crate::mpd::{Client, Endpoint};
        use crate::testing::TempDir;
        use crate::tidy::{Config, Tidy};
        use tonearm_proto::tidy::LogResult;

        fn flac() -> Vec<u8> {
            let mut v = b"fLaC".to_vec();
            v.extend([0x80, 0, 0, 34]);
            v.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
            v.extend([0x01, 0xF4, 0x00, 0xF0, 0, 0, 0, 0]);
            v.extend([0; 16]);
            v.extend([0xFF, 0xF8, 0xC4, 0x08]);
            v.extend([0; 64]);
            v
        }

        struct Rig {
            tidy: Arc<Tidy>,
            dir: TempDir,
            fake: FakeMpd,
            _mpd: Server,
        }

        impl Rig {
            fn config(dir: &Path) -> Config {
                Config {
                    mpd: Some(Client::new(Endpoint::Unix(dir.join("mpd.sock")), None)),
                    music_root: Some(dir.join("music")),
                    state_dir: Some(dir.join("state")),
                    http: crate::net::Fetcher::new(None),
                    musicbrainz: String::new(),
                    online: false,
                    lidarr: None,
                    activity: None,
                    duplicates: None,
                }
            }

            fn new(songs: Vec<FakeSong>) -> Self {
                let dir = TempDir::new("jobs");
                for song in &songs {
                    let path = dir.join("music").join(&song.uri);
                    std::fs::create_dir_all(path.parent().expect("parent")).expect("dirs");
                    std::fs::write(path, flac()).expect("file");
                }
                std::fs::create_dir_all(dir.join("state")).expect("state");
                let fake = FakeMpd::new(songs);
                let mpd = fake.serve_unix(&dir.join("mpd.sock")).expect("fake MPD");
                Self {
                    tidy: Tidy::new(Self::config(&dir)),
                    dir,
                    fake,
                    _mpd: mpd,
                }
            }

            fn rescans(&self) -> usize {
                let seen = self.fake.commands_seen();
                seen.iter().filter(|c| c.as_str() == "update").count()
            }

            fn artist(&self, uri: &str) -> String {
                let read = apart(|| tags::read(&self.path(uri), &[Field::Artist])).expect("read");
                read[0].1.join("")
            }

            async fn spellings(&self) -> Vec<String> {
                let groups = self.tidy.overview().await.expect("overview").spellings;
                groups
                    .into_iter()
                    .map(|g| g.names[0].name.clone())
                    .collect()
            }

            fn restarted(&self) -> Arc<Tidy> {
                Tidy::new(Self::config(&self.dir))
            }

            fn path(&self, uri: &str) -> PathBuf {
                self.dir.join("music").join(uri)
            }

            fn title(&self, uri: &str) -> String {
                let read = apart(|| tags::read(&self.path(uri), &[Field::Title])).expect("read");
                read[0].1.join("")
            }

            async fn ended(&self) -> WorkStatus {
                let mut seen = self.tidy.work_status();
                let ended = seen.wait_for(|s| !s.running);
                match tokio::time::timeout(Duration::from_secs(120), ended).await {
                    Ok(Ok(status)) => status.clone(),
                    _ => panic!(
                        "the job never ended: {:?}",
                        apart(|| self.tidy.work()).status
                    ),
                }
            }
        }

        fn songs(n: usize) -> Vec<FakeSong> {
            (1..=n)
                .map(|i| {
                    FakeSong::new(
                        &format!("Band/Record/{i:03}.flac"),
                        "Old",
                        "Band",
                        "Record",
                        60,
                    )
                })
                .collect()
        }

        fn retitle(n: usize) -> Vec<Change> {
            (1..=n)
                .map(|i| Change {
                    file: format!("Band/Record/{i:03}.flac"),
                    field: "Title".into(),
                    old: "Old".into(),
                    new: format!("New {i}"),
                })
                .collect()
        }

        fn apart<T: Send>(work: impl FnOnce() -> T + Send) -> T {
            std::thread::scope(|s| s.spawn(work).join().expect("file work"))
        }

        #[tokio::test]
        async fn a_write_that_does_not_answer_is_given_up_and_can_still_be_undone() {
            let rig = Rig::new(songs(3));
            let uri = &retitle(1)[0].file;
            let was = rig.title(uri);
            rig.tidy.stall.store(true, Ordering::SeqCst);
            rig.tidy.edit(retitle(3)).await.expect("starts");
            let end = rig.ended().await;
            assert_eq!(end.retry, 3, "{:?}", end.failed);
            assert!(
                end.failed[0].contains("did not answer in time"),
                "{:?}",
                end.failed
            );
            assert!(
                end.summary.starts_with("0 of 3 tracks fixed"),
                "{}",
                end.summary
            );
            rig.tidy.stall.store(false, Ordering::SeqCst);
            tokio::time::sleep(STALL * 2).await;
            assert_eq!(rig.title(uri), "New 1", "the write landed late");
            let batch = apart(|| rig.tidy.work()).batches.first().expect("kept").id;
            rig.tidy.undo(batch).await.expect("undoes");
            rig.ended().await;
            assert_eq!(rig.title(uri), was);
        }

        #[tokio::test]
        async fn an_undo_asked_at_once_waits_for_the_write_that_was_given_up() {
            let rig = Rig::new(songs(3));
            let uri = &retitle(1)[0].file;
            let was = rig.title(uri);
            rig.tidy.stall.store(true, Ordering::SeqCst);
            rig.tidy.hold.store(true, Ordering::SeqCst);
            rig.tidy.edit(retitle(3)).await.expect("starts");
            rig.ended().await;
            rig.tidy.stall.store(false, Ordering::SeqCst);
            let said = Arc::new(Mutex::new(Vec::new()));
            let to = said.clone();
            rig.tidy
                .work
                .on_publish(move |s| lock(&to).push((s.what.clone(), s.stoppable)));
            let batch = apart(|| rig.tidy.work()).batches.first().expect("kept").id;
            rig.tidy.undo(batch).await.expect("accepted");
            for _ in 0..1000 {
                if lock(&said).contains(&(WAITING.to_owned(), false)) {
                    break;
                }
                tokio::time::sleep(STALL / 100).await;
            }
            rig.tidy.hold.store(false, Ordering::SeqCst);
            rig.ended().await;
            tokio::time::sleep(STALL * 2).await;
            assert_eq!(rig.title(uri), was, "the late write outlived the undo");
            let said = lock(&said).clone();
            assert!(
                said.contains(&(WAITING.to_owned(), false)),
                "the page is told why nothing moves: {said:?}"
            );
        }

        #[cfg(unix)]
        fn mode(path: &Path, mode: u32) {
            use std::os::unix::fs::PermissionsExt as _;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn a_batch_goes_on_past_a_file_that_fails_and_retry_writes_it() {
            let rig = Rig::new(songs(3));
            mode(&rig.path("Band/Record/002.flac"), 0o444);
            rig.tidy.edit(retitle(3)).await.expect("starts");
            let end = rig.ended().await;
            assert_eq!(end.summary, "2 of 3 tracks fixed, 1 failed");
            assert_eq!(
                end.failed,
                ["It cannot be written: read-only, or no permission: Band/Record/002.flac"]
            );
            assert_eq!(end.retry, 1);
            assert_eq!(rig.title("Band/Record/001.flac"), "New 1");
            assert_eq!(rig.title("Band/Record/002.flac"), "");
            assert_eq!(rig.title("Band/Record/003.flac"), "New 3");

            mode(&rig.path("Band/Record/002.flac"), 0o644);
            rig.tidy.retry().await.expect("retries");
            let end = rig.ended().await;
            assert_eq!(
                end.summary,
                "Wrote tags in 1 track: Edit: Band \u{b7} Record"
            );
            assert_eq!((end.failed.len(), end.retry), (0, 0));
            assert_eq!(rig.title("Band/Record/002.flac"), "New 2");
            assert!(rig.tidy.retry().await.is_err(), "nothing is left to retry");
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn retry_leaves_a_file_alone_that_was_changed_since_the_job_planned_it() {
            let rig = Rig::new(songs(2));
            let path = rig.path("Band/Record/002.flac");
            mode(&path, 0o444);
            rig.tidy.edit(retitle(2)).await.expect("starts");
            assert_eq!(rig.ended().await.retry, 1);

            mode(&path, 0o644);
            apart(|| tags::write(&path, &vec![(Field::Title, vec!["Newer".to_owned()])]))
                .expect("another tool writes the file");
            let tidy = rig.restarted();
            tidy.retry().await.expect("retries");
            let mut state = tidy.work_status();
            let ended = state.wait_for(|s| !s.running);
            let end = tokio::time::timeout(Duration::from_secs(120), ended)
                .await
                .expect("ends")
                .expect("status")
                .clone();
            assert_eq!(end.summary, "0 of 1 track fixed, 1 failed");
            assert_eq!(
                end.failed,
                ["It was changed since this was planned: Band/Record/002.flac"]
            );
            assert_eq!(end.retry, 0);
            assert_eq!(rig.title("Band/Record/002.flac"), "Newer");
        }

        struct LetGo(Arc<std::sync::atomic::AtomicBool>);

        impl Drop for LetGo {
            fn drop(&mut self) {
                self.0.store(false, Ordering::SeqCst);
            }
        }

        #[tokio::test]
        async fn a_tag_job_stops_at_the_first_write_with_no_answer_and_does_not_count_it() {
            let rig = Rig::new(songs(2));
            let second = &retitle(2)[1].file;
            let was = rig.title(second);
            let _let_go = LetGo(rig.tidy.hold.clone());
            rig.tidy.stall.store(true, Ordering::SeqCst);
            rig.tidy.hold.store(true, Ordering::SeqCst);
            rig.tidy.edit(retitle(2)).await.expect("starts");
            let end = rig.ended().await;
            rig.tidy.stall.store(false, Ordering::SeqCst);
            rig.tidy.hold.store(false, Ordering::SeqCst);
            assert_eq!(
                end.summary,
                "0 of 2 tracks fixed, 1 failed, stopped before the other 1"
            );
            assert_eq!(rig.title(second), was);
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn a_file_that_cannot_be_read_says_it_changed_only_when_it_did() {
            let rig = Rig::new(songs(2));
            let path = rig.path("Band/Record/002.flac");
            std::fs::write(rig.path("Band/Record/001.flac"), b"not audio").expect("garbage");
            mode(&path, 0o444);
            rig.tidy.edit(retitle(2)).await.expect("starts");
            let first = rig.ended().await;
            let unread = first
                .failed
                .iter()
                .find(|f| f.ends_with("Band/Record/001.flac"))
                .expect("the unreadable file is named");
            assert!(!unread.starts_with("It was changed"), "{unread}");

            mode(&path, 0o644);
            std::fs::write(&path, b"no longer audio").expect("another tool writes the file");
            let tidy = rig.restarted();
            tidy.retry().await.expect("retries");
            let mut state = tidy.work_status();
            let ended = state.wait_for(|s| !s.running);
            let end = tokio::time::timeout(Duration::from_secs(120), ended)
                .await
                .expect("ends")
                .expect("status")
                .clone();
            assert_eq!(
                end.failed,
                ["It was changed since this was planned: Band/Record/002.flac"]
            );
        }

        #[tokio::test]
        async fn an_edit_goes_on_without_a_file_that_left_the_library_or_changed() {
            let rig = Rig::new(songs(3));
            let mut changes = retitle(3);
            changes[1].old = "Older".into();
            changes.push(Change {
                file: "Band/Record/009.flac".into(),
                field: "Title".into(),
                old: "Old".into(),
                new: "New 9".into(),
            });
            rig.tidy.edit(changes).await.expect("starts for the others");
            let end = rig.ended().await;
            assert_eq!(end.summary, "2 of 4 tracks fixed, 2 failed");
            assert_eq!(
                end.failed,
                [
                    "It is not in the library any more: Band/Record/009.flac",
                    "Its tags changed since you looked: Band/Record/002.flac",
                ]
            );
            assert_eq!(end.retry, 0);
            assert_eq!(rig.title("Band/Record/001.flac"), "New 1");
            assert_eq!(rig.title("Band/Record/002.flac"), "");
            assert_eq!(rig.title("Band/Record/003.flac"), "New 3");
        }

        #[tokio::test]
        async fn music_in_the_trash_or_another_folder_of_tonearm_is_not_listed() {
            let mut library = songs(2);
            for own in ["_Tonearm_Trash/7/Band/Gone", ".tonearm-removed/Band/Gone"] {
                library.push(FakeSong::new(
                    &format!("{own}/001.flac"),
                    "Old",
                    "Band",
                    "Gone",
                    60,
                ));
            }
            let rig = Rig::new(library);
            let seen = rig.tidy.overview().await.expect("overview");
            assert_eq!(seen.tracks, 2);
            let folders: Vec<&str> = seen.albums.iter().map(|a| a.folder.as_str()).collect();
            assert_eq!(folders, ["Band/Record"]);
        }

        #[tokio::test]
        async fn a_file_that_cannot_be_parsed_is_not_offered_for_retry() {
            let rig = Rig::new(songs(2));
            std::fs::write(rig.path("Band/Record/001.flac"), b"fLaC, but not really")
                .expect("break");
            rig.tidy.edit(retitle(2)).await.expect("starts");
            let end = rig.ended().await;
            assert_eq!(end.summary, "1 of 2 tracks fixed, 1 failed");
            assert_eq!(end.retry, 0, "{:?}", end.failed);
            assert_eq!(rig.title("Band/Record/002.flac"), "New 2");
        }

        #[tokio::test]
        async fn a_tag_job_stops_between_files_and_retry_does_the_rest() {
            let rig = Rig::new(songs(120));
            rig.tidy.edit(retitle(120)).await.expect("starts");
            rig.tidy.stop().expect("a tag job can be stopped");
            let end = rig.ended().await;
            let written = (1..=120)
                .filter(|i| {
                    rig.title(&format!("Band/Record/{i:03}.flac"))
                        .starts_with("New")
                })
                .count();
            assert!(written < 120, "stopped before the end");
            assert_eq!(end.retry as usize, 120 - written);
            assert_eq!(
                end.summary,
                format!(
                    "{written} of 120 tracks fixed, 0 failed, stopped before the other {}",
                    120 - written
                )
            );
            rig.tidy.retry().await.expect("retries");
            assert_eq!(rig.ended().await.retry, 0);
            assert_eq!(rig.title("Band/Record/120.flac"), "New 120");
        }

        #[tokio::test]
        async fn damaged_retry_and_suggestion_files_are_kept_aside() {
            let rig = Rig::new(songs(1));
            let state = rig.tidy.cfg.state_dir.clone().expect("state folder");
            let names = ["tidy-retry.json", "tidy-lookups.json"];
            for name in names {
                std::fs::write(state.join(name), "{broken").unwrap();
            }
            assert_eq!(apart(|| rig.restarted().work()).status.retry, 0);
            for name in names {
                assert!(state.join(format!("{name}.damaged")).exists(), "{name}");
            }
        }

        #[tokio::test]
        async fn a_saved_suggestion_that_could_not_be_typed_is_forgotten() {
            let rig = Rig::new(songs(1));
            let state = rig.tidy.cfg.state_dir.clone().expect("state folder");
            let found = |new: &str| {
                crate::tidy::Found::new(
                    1,
                    tonearm_proto::tidy::Lookup::Confident,
                    vec![tonearm_proto::tidy::FixCandidate {
                        source: "search".into(),
                        label: "Record".into(),
                        release: None,
                        confident: true,
                        changes: vec![Change {
                            file: "Band/Record/001.flac".into(),
                            field: "Title".into(),
                            old: String::new(),
                            new: new.into(),
                        }],
                    }],
                    None,
                )
            };
            let saved: std::collections::BTreeMap<&str, crate::tidy::Found> = [
                ("good", found("Song")),
                ("line", found("So\nng")),
                ("hidden", found("So\u{200b}ng")),
                ("long", found(&"x".repeat(301))),
            ]
            .into();
            let json = serde_json::to_vec(&saved).unwrap();
            std::fs::write(state.join("tidy-lookups.json"), json).unwrap();
            let tidy = rig.restarted();
            let kept: Vec<String> = lock(&tidy.found).keys().cloned().collect();
            assert_eq!(kept, ["good"]);
        }

        #[tokio::test]
        async fn what_a_restart_cut_short_is_offered_again() {
            let rig = Rig::new(songs(2));
            let pending = Again {
                interrupted: true,
                batches: vec![("Edit: Band \u{b7} Record".into(), retitle(2))],
                seen: (1..=2)
                    .map(|n| format!("Band/Record/{n:03}.flac"))
                    .filter_map(|f| Some((f.clone(), tags::stamp(&rig.path(&f))?)))
                    .collect(),
            };
            rig.tidy.keep_for_retry(pending);
            let tidy = rig.restarted();
            let status = apart(|| tidy.work()).status;
            assert!(!status.running);
            assert_eq!(status.retry, 2);
            assert_eq!(
                status.summary,
                "The server restarted while tags were being written: 2 tracks may not be done"
            );
            tidy.retry().await.expect("retries");
            let mut seen = tidy.work_status();
            let ended = seen.wait_for(|s| !s.running);
            let _ = tokio::time::timeout(Duration::from_secs(120), ended).await;
            assert_eq!(rig.title("Band/Record/002.flac"), "New 2");
            assert_eq!(
                apart(|| rig.restarted().work()).status.retry,
                0,
                "nothing is kept once done"
            );
            let nothing = Again {
                interrupted: true,
                batches: Vec::new(),
                ..Again::default()
            };
            assert_eq!(nothing.status().summary, "");
        }

        #[tokio::test]
        async fn a_retry_passes_over_a_file_the_cut_off_job_had_already_written() {
            let rig = Rig::new(songs(2));
            let pending = Again {
                interrupted: true,
                batches: vec![("Edit: Band \u{b7} Record".into(), retitle(2))],
                seen: (1..=2)
                    .map(|n| format!("Band/Record/{n:03}.flac"))
                    .filter_map(|f| Some((f.clone(), tags::stamp(&rig.path(&f))?)))
                    .collect(),
            };
            apart(|| {
                tags::write(
                    &rig.path("Band/Record/001.flac"),
                    &vec![(Field::Title, vec!["New 1".to_owned()])],
                )
                .expect("written before the server stopped")
            });
            rig.tidy.keep_for_retry(pending);
            let tidy = rig.restarted();
            tidy.retry().await.expect("retries");
            let mut state = tidy.work_status();
            let ended = state.wait_for(|s| !s.running);
            let end = tokio::time::timeout(Duration::from_secs(120), ended)
                .await
                .expect("ends")
                .expect("status")
                .clone();
            assert_eq!(
                end.summary,
                "Wrote tags in 1 track: Edit: Band \u{b7} Record"
            );
            assert_eq!((end.failed.len(), end.retry), (0, 0), "{:?}", end.failed);
            assert_eq!(rig.title("Band/Record/002.flac"), "New 2");
        }

        #[tokio::test]
        async fn a_retry_list_without_stamps_is_not_written() {
            let rig = Rig::new(songs(1));
            std::fs::write(
                rig.dir.join("state").join(RETRY_FILE),
                serde_json::json!({
                    "interrupted": true,
                    "batches": [["Edit: Band \u{b7} Record", retitle(1)]],
                })
                .to_string(),
            )
            .expect("an older list");
            let tidy = rig.restarted();
            assert_eq!(apart(|| tidy.work()).status.retry, 1);
            tidy.retry().await.expect("retries");
            let mut state = tidy.work_status();
            let ended = state.wait_for(|s| !s.running);
            let end = tokio::time::timeout(Duration::from_secs(120), ended)
                .await
                .expect("ends")
                .expect("status")
                .clone();
            assert_eq!(
                end.failed,
                ["It was changed since this was planned: Band/Record/001.flac"]
            );
            assert_eq!(end.retry, 0);
            assert_eq!(rig.title("Band/Record/001.flac"), "");
        }

        #[tokio::test]
        async fn a_running_job_keeps_what_it_has_to_write_on_disk() {
            let rig = Rig::new(songs(60));
            let kept = Arc::new(AtomicU32::new(0));
            let (to, dir) = (kept.clone(), rig.dir.to_path_buf());
            rig.tidy.work.on_publish(move |s| {
                if s.running {
                    let restarted = Tidy::new(Rig::config(&dir));
                    to.fetch_max(apart(|| restarted.work()).status.retry, Ordering::SeqCst);
                }
            });
            rig.tidy.edit(retitle(60)).await.expect("starts");
            rig.ended().await;
            assert_eq!(
                kept.load(Ordering::SeqCst),
                60,
                "a server that died now would offer the whole job again"
            );
            assert_eq!(apart(|| rig.restarted().work()).status.retry, 0);
        }

        fn filed(album: &str, n: usize) -> Vec<FakeSong> {
            (1..=n)
                .map(|i| {
                    FakeSong::new(
                        &format!("Band/{album}/{i:03}.flac"),
                        &format!("Song {i}"),
                        "Band",
                        album,
                        60,
                    )
                    .album_artist("Band")
                    .track(u16::try_from(i).expect("track"))
                    .date("2014")
                })
                .collect()
        }

        fn named(album: &str, i: usize) -> String {
            format!("Band/2014 - {album}/{i:02} - Song {i}.flac")
        }

        fn record(tidy: &Tidy) -> Arc<Mutex<Vec<WorkStatus>>> {
            let told = Arc::new(Mutex::new(Vec::new()));
            let to = told.clone();
            tidy.work.on_publish(move |s| lock(&to).push(s.clone()));
            told
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn a_rename_onto_a_second_name_of_the_file_leaves_no_temporary_name_and_is_undone() {
            let rig = Rig::new(filed("Tide", 1));
            let (old, new) = (rig.path("Band/Tide/001.flac"), rig.path(&named("Tide", 1)));
            std::fs::create_dir_all(new.parent().expect("parent")).expect("dirs");
            std::fs::hard_link(&old, &new).expect("second name");
            let was = std::fs::read(&old).expect("song");
            let names = |path: &Path| {
                std::fs::read_dir(path.parent().expect("parent")).map_or(0, Iterator::count)
            };
            rig.tidy.rename(None).await.expect("starts");
            rig.ended().await;
            assert_eq!(std::fs::read(&new).expect("renamed"), was);
            assert_eq!(names(&old), 0, "no temporary name stays");
            assert_eq!(names(&new), 1);
            let batch = apart(|| rig.tidy.work()).batches.remove(0).id;
            rig.tidy.undo(batch).await.expect("undoes");
            rig.ended().await;
            assert_eq!(std::fs::read(&old).expect("back"), was);
            assert_eq!(names(&old), 1);
            assert!(!new.exists());
        }

        #[tokio::test]
        async fn a_rename_takes_the_cover_along() {
            let rig = Rig::new(filed("Tide", 2));
            std::fs::write(rig.path("Band/Tide/cover.jpg"), b"cover").expect("cover");
            rig.tidy.rename(None).await.expect("starts");
            rig.ended().await;
            let cover = std::fs::read(rig.path("Band/2014 - Tide/cover.jpg"));
            assert_eq!(cover.expect("moved"), b"cover");
            assert!(!rig.path("Band/Tide").exists());
        }

        fn stall_the_first_move(
            tidy: &Tidy,
        ) -> tokio::sync::mpsc::UnboundedReceiver<std::sync::mpsc::Sender<()>> {
            let (to, stalled) = tokio::sync::mpsc::unbounded_channel();
            let once = std::sync::atomic::AtomicBool::new(false);
            tidy.work.on_publish(move |s| {
                if !s.current_to.is_empty() && !once.swap(true, Ordering::SeqCst) {
                    let (release, held) = std::sync::mpsc::channel::<()>();
                    drop(tokio::task::spawn_blocking(move || held.recv()));
                    let _ = to.send(release);
                }
            });
            stalled
        }

        async fn rename_with_a_stalled_first_move(library: Vec<FakeSong>) -> Rig {
            let rig = Rig::new(library);
            let mut stalled = stall_the_first_move(&rig.tidy);
            rig.tidy.rename(None).await.expect("starts");
            let release = tokio::time::timeout(Duration::from_secs(120), stalled.recv())
                .await
                .expect("a file being renamed")
                .expect("the hook");
            tokio::time::pause();
            tokio::time::advance(DEADLINE + Duration::from_secs(1)).await;
            while rig.tidy.work_status().borrow().errors == 0 {
                tokio::task::yield_now().await;
            }
            tokio::time::resume();
            drop(release);
            rig.ended().await;
            rig
        }

        fn with_one_blocking_thread(work: impl Future<Output = ()>) {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .expect("runtime")
                .block_on(work);
        }

        fn unmoved(rig: &Rig, album: &str, i: usize) {
            let old = format!("Band/{album}/{i:03}.flac");
            assert!(
                rig.path(&old).exists() && !rig.path(&named(album, i)).exists(),
                "nothing after it moves: {old}"
            );
        }

        #[test]
        fn a_move_that_does_not_answer_ends_the_rename_and_can_still_be_undone() {
            with_one_blocking_thread(async {
                let rig = rename_with_a_stalled_first_move(filed("Tide", 2)).await;
                assert!(rig.path(&named("Tide", 1)).exists(), "it landed late");
                unmoved(&rig, "Tide", 2);
                assert_eq!(
                    rig.tidy.work_status().borrow().summary,
                    "Rename stopped: 0 of 2 files moved (Band \u{b7} Tide) \u{b7} 1 failed"
                );
                let batch = apart(|| rig.tidy.work()).batches.remove(0);
                assert_eq!(
                    (batch.label.as_str(), batch.albums, batch.files),
                    ("Rename: Band \u{b7} Tide", 1, 1)
                );
                rig.tidy.undo(batch.id).await.expect("undoes");
                rig.ended().await;
                assert!(rig.path("Band/Tide/001.flac").exists());
                assert!(!rig.path(&named("Tide", 1)).exists());
            });
        }

        #[test]
        fn a_move_that_does_not_answer_leaves_the_next_album_alone() {
            with_one_blocking_thread(async {
                let mut library = filed("Aa", 2);
                library.extend(filed("Bb", 2));
                let rig = rename_with_a_stalled_first_move(library).await;
                unmoved(&rig, "Aa", 2);
                unmoved(&rig, "Bb", 1);
                unmoved(&rig, "Bb", 2);
                let batches = apart(|| rig.tidy.work()).batches;
                assert_eq!(batches.len(), 1);
                assert_eq!(
                    (batches[0].label.as_str(), batches[0].albums),
                    ("Rename: Band \u{b7} Aa", 1)
                );
            });
        }

        #[test]
        fn a_move_that_does_not_answer_starts_no_later_batch() {
            with_one_blocking_thread(async {
                let mut library = filed("Aa", FILES_PER_BATCH);
                library.extend(filed("Bb", 2));
                let rig = rename_with_a_stalled_first_move(library).await;
                unmoved(&rig, "Aa", 2);
                unmoved(&rig, "Bb", 1);
                unmoved(&rig, "Bb", 2);
                assert_eq!(apart(|| rig.tidy.work()).batches.len(), 1);
            });
        }

        #[tokio::test]
        async fn a_move_that_fails_with_an_answer_does_not_stop_the_rename() {
            let rig = Rig::new(filed("Tide", 2));
            let path = rig.path("Band/Tide/001.flac");
            rig.tidy.work.on_publish(move |s| {
                if !s.current_to.is_empty() && s.current.ends_with("001.flac") {
                    let _ = std::fs::remove_file(&path);
                }
            });
            rig.tidy.rename(None).await.expect("starts");
            let end = rig.ended().await;
            assert_eq!((end.moved, end.errors), (1, 1), "{:?}", end.failed);
            assert!(rig.path(&named("Tide", 2)).exists());
        }

        #[tokio::test]
        async fn a_rename_names_the_file_it_is_on_its_new_path_and_its_album() {
            let rig = Rig::new(filed("Tide", 40));
            let told = record(&rig.tidy);
            rig.tidy.rename(None).await.expect("starts");
            rig.ended().await;
            let seen = lock(&told).clone();
            let at = seen
                .iter()
                .find(|s| s.what == "Renaming" && !s.current_to.is_empty())
                .expect("a file being renamed");
            let i: usize = at.current[at.current.len() - 8..at.current.len() - 5]
                .parse()
                .expect("a track file");
            assert_eq!(at.current, format!("Band/Tide/{i:03}.flac"));
            assert_eq!(at.current_to, named("Tide", i));
            assert_eq!(at.current_album, "Band \u{b7} Tide");
            let end = seen.last().expect("end");
            assert_eq!(
                (end.current_to.as_str(), end.current_album.as_str()),
                ("", "")
            );
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn a_file_that_cannot_move_is_in_the_log_with_why_as_soon_as_it_is_counted() {
            let mut library = filed("Aa", 3);
            library.extend(filed("Bb", 30));
            let rig = Rig::new(library);
            mode(&rig.path("Band/Aa"), 0o555);
            rig.tidy.rename(None).await.expect("starts");
            let mut seen = rig.tidy.work_status();
            let failed = seen.wait_for(|s| s.errors > 0);
            tokio::time::timeout(Duration::from_secs(120), failed)
                .await
                .expect("a failure is counted")
                .expect("status");
            let early = rig.tidy.run_log(0);
            rig.ended().await;
            mode(&rig.path("Band/Aa"), 0o755);
            let line = early
                .lines
                .iter()
                .find(|l| l.result == LogResult::Failed)
                .expect("the failed file is already logged");
            assert_eq!(line.album, "Band \u{b7} Aa");
            assert_eq!(line.file, "Band/Aa/001.flac");
            assert_eq!(line.to, named("Aa", 1));
            assert!(!line.why.is_empty());
            assert!(!line.why.contains("001.flac"), "{}", line.why);
            assert!(line.at_ms > 0);

            let all = rig.tidy.run_log(0);
            assert_eq!(all.lines.len(), 33);
            let count = |r| all.lines.iter().filter(|l| l.result == r).count();
            assert_eq!((count(LogResult::Moved), count(LogResult::Failed)), (30, 3));
            assert!(all.lines.windows(2).all(|w| w[0].n < w[1].n));
            let half = all.lines[15].n;
            assert_eq!(rig.tidy.run_log(half).lines, all.lines[16..]);
            assert_eq!(rig.tidy.run_log(half).run, all.run);
        }

        fn spelled(names: &[&str]) -> Vec<FakeSong> {
            let song = |i: usize, name: &str| {
                FakeSong::new(
                    &format!("{name}/Record/{i:03}.flac"),
                    "Song",
                    name,
                    "Record",
                    60,
                )
            };
            let per = |name: &&str| (1..=3).map(|i| song(i, name)).collect::<Vec<_>>();
            names.iter().flat_map(per).collect()
        }

        const TWO_ARTISTS: [&str; 4] = ["Salt & Cedar", "Salt and Cedar", "Nova", "NOVA"];

        #[tokio::test]
        async fn a_merge_started_while_another_writes_queues_and_the_library_rescans_once() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            rig.tidy.respell("Salt & Cedar").await.expect("starts");
            let second = rig.tidy.respell("Nova").await;
            assert_eq!(second, Ok(()), "a merge queues behind the one that writes");
            let ended = rig.ended().await;
            assert_eq!(ended.failed, Vec::<String>::new());
            assert_eq!(rig.artist("Salt and Cedar/Record/002.flac"), "Salt & Cedar");
            assert_eq!(rig.artist("NOVA/Record/003.flac"), "Nova");
            let labels: Vec<String> = apart(|| rig.tidy.work())
                .batches
                .into_iter()
                .map(|b| b.label)
                .collect();
            assert_eq!(
                labels,
                ["Spelling: Nova", "Spelling: Salt & Cedar"],
                "one undo per merge"
            );
            assert_eq!(
                rig.rescans(),
                0,
                "the job ends without waiting for the rescan"
            );
            tokio::time::sleep(SETTLE * 3).await;
            assert_eq!(rig.rescans(), 1, "one rescan after the queue is empty");
        }

        #[test]
        fn a_batch_that_arrives_as_the_job_ends_starts_a_new_job() {
            let batch = |name: &str| vec![(name.to_owned(), Vec::new())];
            let job = TidyJob::default();
            let mut queue = job.line();
            let mut seen = Seen::new();
            assert!(
                matches!(queue.place(&batch("early"), &seen), Place::Start),
                "no job, nothing to join"
            );
            queue.open(&batch("first"), &seen);
            assert!(matches!(
                queue.place(&batch("second"), &seen),
                Place::Joined(_)
            ));
            assert_eq!(
                queue.next(&mut seen),
                batch("second"),
                "a queued batch is handed to the job"
            );
            assert_eq!(queue.next(&mut seen), Batches::new());
            assert!(
                matches!(queue.place(&batch("third"), &seen), Place::Wait(_)),
                "a job that found the queue empty takes no more batches"
            );
        }

        #[tokio::test]
        async fn merges_asked_as_a_job_ends_are_all_written() {
            for pause in [0, 1, 2, 4, 8, 16] {
                let rig = Rig::new(spelled(&TWO_ARTISTS));
                rig.tidy.respell("Salt & Cedar").await.expect("starts");
                tokio::time::sleep(Duration::from_millis(pause)).await;
                let second = rig.tidy.respell("Nova").await;
                assert_eq!(second, Ok(()), "after {pause} ms");
                for _ in 0..200 {
                    if rig.artist("NOVA/Record/003.flac") == "Nova" {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(25)).await;
                }
                assert_eq!(
                    rig.artist("NOVA/Record/003.flac"),
                    "Nova",
                    "after {pause} ms"
                );
                assert_eq!(rig.artist("Salt and Cedar/Record/003.flac"), "Salt & Cedar");
                rig.ended().await;
            }
        }

        #[tokio::test]
        async fn a_merge_during_the_settle_delay_postpones_the_rescan() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            rig.tidy.respell("Salt & Cedar").await.expect("starts");
            rig.ended().await;
            tokio::time::sleep(SETTLE / 2).await;
            rig.tidy
                .respell("Nova")
                .await
                .expect("starts during the delay");
            rig.ended().await;
            tokio::time::sleep(SETTLE * 7 / 10).await;
            assert_eq!(rig.rescans(), 0, "a new merge restarts the settle delay");
            tokio::time::sleep(SETTLE * 2).await;
            assert_eq!(rig.rescans(), 1, "one rescan once the merges have settled");
            rig.tidy
                .respell("Nova")
                .await
                .expect("merges again after the rescan");
            rig.ended().await;
            tokio::time::sleep(SETTLE * 3).await;
            assert_eq!(
                rig.rescans(),
                2,
                "a merge after a rescan is rescanned once more"
            );
        }

        #[tokio::test]
        async fn a_merge_asked_while_the_library_rescans_is_written_and_rescanned_once_more() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            rig.fake.hold_updates(true);
            rig.tidy.respell("Salt & Cedar").await.expect("starts");
            rig.ended().await;
            tokio::time::sleep(SETTLE * 2).await;
            assert_eq!(
                rig.rescans(),
                1,
                "the rescan of the first merge is under way"
            );
            let second = rig.tidy.respell("Nova").await;
            assert_eq!(
                second,
                Ok(()),
                "a merge does not wait for a rescan under way"
            );
            let ended = tokio::time::timeout(SETTLE * 30, rig.ended()).await;
            assert!(
                ended.is_ok(),
                "a merge is written while the library rescans"
            );
            assert_eq!(rig.artist("NOVA/Record/003.flac"), "Nova");
            assert_eq!(rig.rescans(), 1, "the merge ends before any new rescan");
            tokio::time::sleep(SETTLE * 2).await;
            rig.fake.hold_updates(false);
            tokio::time::sleep(SETTLE * 3).await;
            assert_eq!(rig.rescans(), 2, "exactly one more rescan follows");
            let unsynced = Journal::new(&rig.dir.join("state"), &rig.tidy.listed).unsynced();
            assert_eq!(unsynced.len(), 0, "both merges are followed by a rescan");
        }

        #[tokio::test]
        async fn a_merge_asked_while_a_job_takes_long_to_end_waits_for_it() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            {
                let mut queue = rig.tidy.work.line();
                queue.open(&Batches::new(), &Seen::new());
                queue.next(&mut Seen::new());
            }
            assert!(rig.tidy.work.begin("Writing tags", true));
            let tidy = rig.tidy.clone();
            let asked = tokio::spawn(async move { tidy.respell("Nova").await });
            tokio::time::sleep(Duration::from_millis(2600)).await;
            assert!(
                !asked.is_finished(),
                "a merge waits for the job that is ending"
            );
            rig.tidy.work.end(|_| {});
            let asked = asked.await.expect("joins");
            assert_eq!(asked, Ok(()), "a merge waits for the job that is ending");
            rig.ended().await;
            assert_eq!(rig.artist("NOVA/Record/003.flac"), "Nova");
        }

        #[tokio::test]
        async fn stop_gives_up_a_lookup_whose_source_does_not_answer() {
            let rig = Rig::new(filed("Tide", 3));
            let deaf = std::net::TcpListener::bind("127.0.0.1:0").expect("listens");
            let tidy = Tidy::new(Config {
                http: crate::net::Fetcher::new(Some(deaf.local_addr().expect("address"))),
                musicbrainz: "http://musicbrainz.org".into(),
                online: true,
                ..Rig::config(&rig.dir)
            });
            let job = || lock(&tidy.job).clone();
            tidy.start_all().await.expect("starts");
            assert_eq!(job().total, 1, "the album has something to look up");
            for _ in 0..500 {
                if !job().current.is_empty() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(!job().current.is_empty(), "the lookup reaches its album");
            tokio::time::sleep(Duration::from_millis(100)).await;

            let asked = std::time::Instant::now();
            tidy.cancel_all();
            assert!(
                job().stopping || !job().running,
                "Stop is shown as soon as it is asked"
            );
            while job().running && asked.elapsed() < Duration::from_secs(1) {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            assert!(
                !job().running,
                "the lookup in progress is given up, not waited for"
            );
            assert!(!job().stopping, "a lookup that ended is not stopping");
            assert_eq!(job().done, 0, "the album given up counts as not looked up");
            assert!(
                lock(&tidy.found).is_empty(),
                "no half result is kept: {:?}",
                lock(&tidy.found).keys().collect::<Vec<_>>()
            );
            assert_eq!(
                tidy.start_all().await,
                Ok(()),
                "a new lookup starts right after"
            );
            tidy.cancel_all();
        }

        #[tokio::test]
        async fn a_merge_that_joins_a_job_before_its_first_step_stays_in_the_restart_record() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            let scan = rig.tidy.scan().await.expect("scan");
            let joining = vec![rig.tidy.spelling_of(&scan, "Nova").expect("a spelling")];
            let kept = Arc::new(Mutex::new(Vec::new()));
            let (to, dir) = (kept.clone(), rig.dir.to_path_buf());
            rig.tidy.work.on_publish(move |s| {
                if s.running && s.what == "Writing tags" && s.total > 0 {
                    let restarted = Tidy::new(Rig::config(&dir));
                    lock(&to).push(apart(|| restarted.work()).status.retry);
                }
            });
            rig.tidy.respell("Salt & Cedar").await.expect("starts");
            let files = joining.iter().flat_map(|(_, c)| c).map(|c| &c.file);
            let seen: Seen = files
                .filter_map(|f| Some((f.clone(), tags::stamp(&rig.path(f))?)))
                .collect();
            let placed = rig.tidy.work.line().place(&joining, &seen);
            let Place::Joined(record) = placed else {
                panic!("the merge joins the job that started");
            };
            rig.tidy.keep_for_retry(record);
            let ended = rig.ended().await;
            assert_eq!(ended.failed, Vec::<String>::new());
            assert_eq!(rig.artist("NOVA/Record/003.flac"), "Nova");
            let kept = lock(&kept).clone();
            assert!(!kept.is_empty(), "the job published its progress");
            assert_eq!(
                kept.iter().min(),
                Some(&6),
                "a server that died now would forget the merge that joined: {kept:?}"
            );
        }

        #[test]
        fn a_merge_waits_for_each_of_two_jobs_that_end_back_to_back() {
            let (batches, seen) = (Batches::new(), Seen::new());
            let job = TidyJob::default();
            let ending = || {
                job.line().open(&batches, &seen);
                job.line().next(&mut Seen::new());
            };
            let place = || job.line().place(&batches, &seen);
            ending();
            let Place::Wait(first) = place() else {
                panic!("a merge waits for the first job that is ending");
            };
            job.end(|_| {});
            assert!(!*first.borrow(), "the first job ended");
            ending();
            assert!(
                matches!(place(), Place::Wait(_)),
                "a merge waits for the second job that is ending"
            );
            job.end(|_| {});
            assert!(
                matches!(place(), Place::Start),
                "a merge starts a job once none is ending"
            );
            job.line().open(&batches, &seen);
            assert!(
                matches!(place(), Place::Joined(_)),
                "a merge joins the job that writes"
            );
        }

        #[tokio::test]
        async fn a_merged_spelling_leaves_the_list_until_the_library_is_rescanned() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            assert_eq!(rig.spellings().await, ["NOVA", "Salt & Cedar"]);
            rig.tidy.respell("Nova").await.expect("starts");
            assert_eq!(
                rig.spellings().await,
                ["Salt & Cedar"],
                "a merge under way is not offered again"
            );
            let again = rig.tidy.respell("NOVA").await;
            assert_eq!(
                again,
                Err(refuse("that spelling is not in the list any more"))
            );
            rig.ended().await;
            tokio::time::sleep(SETTLE * 3).await;
            assert_eq!(
                rig.spellings().await.len(),
                2,
                "the rescan decides what is left"
            );
        }

        #[tokio::test]
        async fn merge_all_is_one_job_with_one_undo_per_artist() {
            let rig = Rig::new(spelled(&TWO_ARTISTS));
            let names = ["Salt and Cedar", "Nova", "Nobody"].map(str::to_owned);
            rig.tidy.respell_all(&names).await.expect("starts");
            let ended = rig.ended().await;
            assert_eq!(
                apart(|| rig.tidy.work()).batches.len(),
                2,
                "one undo per artist"
            );
            assert_eq!(
                ended.summary,
                "Wrote tags in 6 tracks: Spelling: Salt and Cedar and more"
            );
            assert_eq!(rig.artist("Salt & Cedar/Record/001.flac"), "Salt and Cedar");
            assert_eq!(rig.artist("NOVA/Record/001.flac"), "Nova");
            let none = rig.tidy.respell_all(&["Nobody".to_owned()]).await;
            assert_eq!(none, Err(refuse("there is nothing to write")));
            tokio::time::sleep(SETTLE * 3).await;
            assert_eq!(rig.rescans(), 1, "merge all rescans once");
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn a_tag_write_logs_each_file_and_a_new_run_starts_a_new_log() {
            let rig = Rig::new(songs(3));
            mode(&rig.path("Band/Record/002.flac"), 0o444);
            rig.tidy.edit(retitle(3)).await.expect("starts");
            rig.ended().await;
            let first = rig.tidy.run_log(0);
            let mut told: Vec<(&str, LogResult)> = first
                .lines
                .iter()
                .map(|l| (l.file.as_str(), l.result))
                .collect();
            told.sort_by_key(|t| t.0);
            assert_eq!(
                told,
                [
                    ("Band/Record/001.flac", LogResult::Written),
                    ("Band/Record/002.flac", LogResult::Failed),
                    ("Band/Record/003.flac", LogResult::Written),
                ]
            );
            let why = first
                .lines
                .iter()
                .find(|l| l.result == LogResult::Failed)
                .map(|l| l.why.as_str());
            assert_eq!(
                why,
                Some("it cannot be written: read-only, or no permission")
            );

            mode(&rig.path("Band/Record/002.flac"), 0o644);
            rig.tidy.retry().await.expect("retries");
            rig.ended().await;
            let second = rig.tidy.run_log(0);
            assert_ne!(second.run, first.run);
            assert_eq!(second.lines.len(), 1);
            assert!(second.lines[0].n > first.lines[2].n);
        }

        #[tokio::test]
        async fn a_bulk_fix_counts_the_files_it_writes_and_each_album_when_it_is_done() {
            let garbled = |who: &str, i: usize, title: String| {
                FakeSong::new(
                    &format!("{who}/Record/{i:02}.flac"),
                    &title,
                    who,
                    "Record",
                    200,
                )
                .album_artist(who)
                .track(u16::try_from(i).expect("track"))
            };
            let swapped = |text: &str| -> String {
                text.chars()
                    .filter_map(|c| char::from_u32(u32::from(c) << 8))
                    .collect()
            };
            let mut library: Vec<FakeSong> = ["Beth", "Cora"]
                .iter()
                .flat_map(|who| {
                    (1..=30).map(move |i| garbled(who, i, swapped(&format!("Song {i}"))))
                })
                .collect();
            library.push(garbled("Beth", 31, "Plain".to_owned()));
            let rig = Rig::new(library);
            let listed = rig.tidy.overview().await.expect("overview").albums;
            let picks: Vec<Pick> = listed
                .iter()
                .map(|a| Pick {
                    id: a.id.clone(),
                    version: a.sure.as_ref().expect("certain").version,
                })
                .collect();
            assert_eq!(picks.len(), 2);
            let beth = listed.iter().find(|a| a.artist == "Beth").expect("album");
            let files = beth.sure.as_ref().expect("certain").files;
            assert_eq!(beth.tracks, 31);
            assert_eq!(files, 30, "one track has nothing to change");
            let total: u32 = listed
                .iter()
                .filter_map(|a| a.sure.as_ref())
                .map(|s| s.files)
                .sum();

            let told = record(&rig.tidy);
            rig.tidy.fix_confident(&picks).await.expect("starts");
            rig.ended().await;
            let seen = lock(&told).clone();
            let writing: Vec<&WorkStatus> = seen
                .iter()
                .filter(|s| s.what == "Writing tags" && s.total > 0)
                .collect();
            assert!(
                writing
                    .iter()
                    .all(|s| s.albums_total == 2 && s.total == total),
                "a tag write published without both totals"
            );
            let mut albums: Vec<u32> = seen.iter().map(|s| s.albums_done).collect();
            assert!(albums.is_sorted(), "{albums:?}");
            albums.dedup();
            assert_eq!(albums, [0, 1, 2]);
            assert!(
                writing
                    .iter()
                    .any(|s| s.current_album == "Beth \u{b7} Record")
            );
            let end = seen.last().expect("end");
            assert_eq!(end.summary, format!("Fixed 2 albums \u{b7} {total} tracks"));
        }

        #[cfg(unix)]
        #[tokio::test]
        async fn undoing_a_tag_change_ends_by_saying_how_many_tracks_it_put_back() {
            let rig = Rig::new(songs(3));
            let undo = async || {
                let id = apart(|| rig.tidy.work()).batches[0].id;
                rig.tidy.undo(id).await.expect("undoes");
                rig.ended().await
            };
            rig.tidy.edit(retitle(3)).await.expect("starts");
            rig.ended().await;
            let end = undo().await;
            assert_eq!(end.summary, "Undid the tag changes in 3 tracks");
            assert_eq!(rig.title("Band/Record/001.flac"), "");

            rig.tidy.edit(retitle(3)).await.expect("starts");
            rig.ended().await;
            mode(&rig.path("Band/Record/002.flac"), 0o444);
            let end = undo().await;
            assert_eq!(end.summary, "2 of 3 tracks put back, 1 failed");
            assert_eq!(
                end.failed,
                ["It cannot be written: read-only, or no permission: Band/Record/002.flac"]
            );
        }

        #[tokio::test]
        async fn the_bulk_fix_leaves_out_an_album_that_changed_and_writes_the_others() {
            let mut library = titles_library();
            library.extend(["One", "Two"].iter().enumerate().map(|(i, t)| {
                let n = i + 1;
                FakeSong::new(
                    &format!("Beth/Unknown Album/{n:02}.flac"),
                    &format!("{n:02} - BETH - {t}"),
                    "Beth",
                    "Unknown Album",
                    200,
                )
            }));
            let rig = Rig::new(library);
            let listed = rig.tidy.overview().await.expect("overview").albums;
            let mut picks: Vec<Pick> = listed
                .iter()
                .map(|a| Pick {
                    id: a.id.clone(),
                    version: a.sure.as_ref().expect("certain").version,
                })
                .collect();
            assert_eq!(picks.len(), 2);
            let stale = listed
                .iter()
                .position(|a| a.artist == "Beth")
                .expect("album");
            picks[stale].version ^= 1;
            rig.tidy
                .fix_confident(&picks)
                .await
                .expect("starts for the album that still holds");
            let end = rig.ended().await;
            assert_eq!(rig.title("Adem/Unknown Album/01.flac"), "Warning Call");
            assert_eq!(rig.title("Beth/Unknown Album/01.flac"), "");
            assert!(
                end.summary.ends_with("1 album left alone"),
                "{}",
                end.summary
            );
            assert_eq!(end.failed.len(), 1, "{:?}", end.failed);
            assert!(end.failed[0].starts_with("Beth"), "{:?}", end.failed);
        }
    }
}
