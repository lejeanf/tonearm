//! Tag fixes, renames and their undo.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash as _, Hasher as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::Ordering;

use tonearm_proto::tidy::{Blocked, Change, FixCandidate, Pick, Work, WorkStatus, grouped};
use tonearm_proto::{Severity, Source};

use super::analyze::{Group, spelling_key};
use super::edit;
use super::journal::{Batch, Journal, Move, TagEdit};
use super::tags::{self, Field, Values};
use super::{Scan, Tidy, TidyError, count, files, lock, naming, sync, tags_of};
use crate::engine::activity::NewEntry;
use crate::library::model::{DbSong, parent};

const ALBUMS_PER_BATCH: usize = 10;
const FILES_PER_BATCH: usize = 50;
const MAX_FAILED: usize = 500;
/// Failures that get a line of their own in the Activity log.
const MAX_LOGGED: usize = 20;
const MAX_NAMED: usize = 5;

/// The files a tag write left alone, by why.
type Skipped = BTreeMap<String, Vec<String>>;

fn skip(skipped: &mut Skipped, uri: &str, why: &str) {
    let why = why
        .strip_prefix(uri)
        .and_then(|w| w.strip_prefix(": "))
        .unwrap_or(why);
    skipped
        .entry(why.to_owned())
        .or_default()
        .push(uri.to_owned());
}

/// One line for each reason, naming the first few of its files.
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
        n => format!("{why} ({} files)", grouped(count(n))),
    }
}

/// How a tag write that left files alone ends.
fn partly(written: usize, skipped: &Skipped) -> String {
    let left: usize = skipped.values().map(Vec::len).sum();
    let n = |n: usize| grouped(count(n));
    let head = format!(
        "{} of {} file{} written; {} skipped",
        n(written),
        n(written + left),
        if written + left == 1 { "" } else { "s" },
        n(left)
    );
    match skipped.keys().collect::<Vec<_>>().as_slice() {
        [why] => format!("{head}: {}", why.trim_end_matches('.')),
        many => format!("{head} for {} reasons, listed below", many.len()),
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

enum Job {
    /// Tag batches: a label and the changes.
    Tags(Vec<(String, Vec<Change>)>),
    /// Albums with their music; covers and the like are added when the run starts.
    Renames(Vec<Moving>, Held),
    /// Newest first.
    Undo(Vec<Batch>),
}

pub(super) struct Ready {
    root: PathBuf,
    journal: Journal,
}

impl Ready {
    /// Logs what a batch did; one that changed nothing is not listed.
    fn keep(&self, batch: Batch) -> Result<Option<Batch>, String> {
        if batch.tags.is_empty() && batch.moves.is_empty() {
            self.journal.forget(batch.id);
            return Ok(None);
        }
        self.journal.save(&batch)?;
        Ok(Some(batch))
    }
}

fn refuse(why: impl Into<String>) -> TidyError {
    TidyError::Refused(why.into())
}

/// The changes of several files as one edit per file.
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

/// The first folder of a path: the artist folder in the convention.
fn top(path: &str) -> &str {
    path.split_once('/').map_or("", |(first, _)| first)
}

impl Tidy {
    pub(super) fn ready(&self) -> Result<Ready, TidyError> {
        let root = self
            .cfg
            .music_root
            .clone()
            .ok_or_else(|| refuse("no music folder is configured"))?;
        files::writable(&root).map_err(refuse)?;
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
            .map_or(Err("no music folder is configured".into()), files::writable)
            .err();
        Work {
            writable: why.is_none(),
            why: why.unwrap_or_default(),
            status: lock(&self.status).clone(),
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
        candidate: u32,
    ) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let fix = self.album(id).await?;
        if fix.version != version {
            return Err(refuse("the album changed since you looked: open it again"));
        }
        let chosen = fix
            .candidates
            .into_iter()
            .nth(candidate as usize)
            .filter(|c| !c.changes.is_empty())
            .ok_or_else(|| refuse("there is nothing to write"))?;
        let words = [fix.album.artist.as_str(), fix.album.title.as_str()];
        let label = match words.iter().all(|w| !w.is_empty()) {
            true => format!("Tags: {} · {}", words[0], words[1]),
            false => format!("Tags: {}", fix.album.folder),
        };
        self.start(
            ready,
            Job::Tags(vec![(label, chosen.changes)]),
            "Writing tags",
        )
    }

    /// Writes the confident matches of the albums picked, as they were shown.
    pub async fn fix_confident(self: &Arc<Self>, picks: &[Pick]) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let s = self.scan().await?;
        let found = lock(&self.found).clone();
        let picked: HashMap<&str, u32> = picks.iter().map(|p| (p.id.as_str(), p.version)).collect();
        let albums: Vec<(&Group, Vec<Change>)> = s
            .groups
            .iter()
            .filter_map(|g| {
                let version = picked.get(g.id.as_str())?;
                let (sure, changes) = Self::certain(g, found.get(&g.id))?;
                (sure.version == *version).then_some((g, changes))
            })
            .collect();
        if albums.is_empty() || albums.len() < picked.len() {
            return Err(refuse(
                "the matches changed since you looked: check the list again",
            ));
        }
        let batches = albums
            .chunks(ALBUMS_PER_BATCH)
            .map(|chunk| {
                let label = match chunk {
                    [(g, _)] => format!("Tags: {}", label_of(g)),
                    [(g, _), rest @ ..] => {
                        format!("Tags: {} and {} more albums", label_of(g), rest.len())
                    }
                    [] => "Tags".to_owned(),
                };
                (label, chunk.iter().flat_map(|(_, c)| c.clone()).collect())
            })
            .collect();
        self.start(ready, Job::Tags(batches), "Writing tags")
    }

    /// Writes what was typed on an album page, if the library still holds what it replaces.
    pub async fn edit(self: &Arc<Self>, changes: Vec<Change>) -> Result<(), TidyError> {
        edit::bounded(&changes)?;
        let ready = self.ready()?;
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
        let checked = edit::checked(changes, |f| known.get(f).map(|(_, s)| edit::row_of(s)))?;
        let label = format!("Edit: {}", label_of(known[checked[0].file.as_str()].0));
        self.start(ready, Job::Tags(vec![(label, checked)]), "Writing tags")
    }

    pub async fn respell(self: &Arc<Self>, name: &str) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let s = self.scan().await?;
        let key = spelling_key(name);
        if !s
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
        let label = format!("Spelling: {name}");
        self.start(ready, Job::Tags(vec![(label, changes)]), "Writing tags")
    }

    /// Which albums a rename run takes: the one asked for, or all of them. With Lidarr, see
    /// [`whole_folders`].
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
        let ready = self.ready()?;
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

    pub fn undo(self: &Arc<Self>, id: u64) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let batch = ready.journal.load(id).ok_or(TidyError::NotFound)?;
        if batch.undone {
            return Err(refuse("that change is already undone"));
        }
        self.start_undo(ready, vec![batch])
    }

    /// Everything one run changed that still stands.
    pub fn undo_run(self: &Arc<Self>, run: u64) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let batches = ready.journal.run_batches(run);
        if run == 0 || batches.is_empty() {
            return Err(TidyError::NotFound);
        }
        self.start_undo(ready, batches)
    }

    fn start_undo(self: &Arc<Self>, ready: Ready, batches: Vec<Batch>) -> Result<(), TidyError> {
        // A single batch of a run is blocked by its later ones like by any other change.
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

    /// Halts the running change after the album it is on.
    pub fn stop(&self) -> Result<(), TidyError> {
        let mut status = lock(&self.status);
        if !status.running || !status.stoppable {
            return Err(refuse("there is nothing to stop"));
        }
        self.stop.store(true, Ordering::SeqCst);
        status.stopping = true;
        Ok(())
    }

    fn stopped(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    fn start(self: &Arc<Self>, ready: Ready, job: Job, what: &str) -> Result<(), TidyError> {
        if self.cfg.mpd.is_none() {
            return Err(TidyError::Unavailable("no player".into()));
        }
        {
            let mut status = lock(&self.status);
            if status.running {
                return Err(TidyError::Busy("another change is running"));
            }
            self.stop.store(false, Ordering::SeqCst);
            *status = WorkStatus {
                running: true,
                stoppable: !matches!(job, Job::Tags(_)),
                what: what.to_owned(),
                ..WorkStatus::default()
            };
        }
        let this = self.clone();
        tokio::spawn(async move {
            let (summary, failed) = this.run(ready, job).await;
            this.forget_scan().await;
            let mut status = lock(&this.status);
            status.running = false;
            status.stoppable = false;
            status.stopping = false;
            status.current.clear();
            status.summary = summary;
            status.failed = failed;
            status.failed.truncate(MAX_FAILED);
        });
        Ok(())
    }

    fn progress(&self, what: &str, total: usize) {
        let mut status = lock(&self.status);
        status.what = what.to_owned();
        status.done = 0;
        status.total = count(total);
        status.current.clear();
    }

    fn step(&self) {
        let mut status = lock(&self.status);
        status.done = status.done.saturating_add(1);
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

    /// Adds to each album the covers and booklets that go with it. All are looked for before
    /// anything moves: two albums sharing a folder then both see all of its music.
    async fn companions(&self, root: &Path, albums: &mut [Moving]) {
        self.progress("Preparing", albums.len());
        for album in albums {
            if self.stopped() {
                return;
            }
            lock(&self.status).current.clone_from(&album.label);
            let root = root.to_path_buf();
            let renames: Vec<(String, String)> = album
                .moves
                .iter()
                .map(|m| (m.from.clone(), m.to.clone()))
                .collect();
            let others = tokio::task::spawn_blocking(move || files::companions(&root, &renames))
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

    /// Renames the albums in batches, and says what that came to.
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
        {
            let mut status = lock(&self.status);
            status.skipped = held.files;
            status.held.clone_from(&held.albums);
        }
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
            let s = lock(&self.status);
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

    async fn run(&self, ready: Ready, job: Job) -> (String, Vec<String>) {
        let mut failed = Vec::new();
        let Some(client) = self.cfg.mpd.clone() else {
            return (String::new(), vec!["no player".into()]);
        };
        let first = sync::queue(&client).await.unwrap_or_default();
        let earlier = ready.journal.unsynced();
        let mut batches = Vec::new();
        // The batches reverted, and whether all of each went back.
        let mut undoing: Vec<(Batch, bool)> = Vec::new();
        let mut report = None;
        match job {
            Job::Tags(list) => {
                self.progress(
                    "Writing tags",
                    list.iter().map(|(_, c)| per_file(c).len()).sum(),
                );
                let about = match list.as_slice() {
                    [(one, _)] => one.clone(),
                    [(first, _), ..] => format!("{first} and more"),
                    [] => String::new(),
                };
                let mut skipped = Skipped::new();
                for (label, changes) in list {
                    match self.write_tags(&ready, label, &changes, &mut skipped).await {
                        Ok(b) => batches.extend(b),
                        Err(e) => {
                            failed.push(e);
                            break;
                        }
                    }
                }
                let written: usize = batches.iter().map(|b| b.tags.len()).sum();
                let s = if written == 1 { "" } else { "s" };
                let summary = if skipped.is_empty() {
                    format!("Wrote tags in {written} file{s}: {about}")
                } else {
                    partly(written, &skipped)
                };
                failed.splice(0..0, skipped_lines(&skipped));
                report = Some(("tidy.tags.written", summary));
            }
            Job::Renames(albums, held) => {
                report = Some(
                    self.rename_all(&ready, &client, albums, held, &mut batches, &mut failed)
                        .await,
                );
            }
            Job::Undo(list) => {
                self.progress(
                    "Undoing",
                    list.iter().map(|b| b.tags.len() + b.moves.len()).sum(),
                );
                let renames = list.iter().any(|b| !b.moves.is_empty());
                let (all, mut done) = (list.len(), 0);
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
                    lock(&self.status).current.clone_from(&batch.label);
                    let before = failed.len();
                    self.revert(&ready, &batch, &mut failed).await;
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
                    report = Some(("tidy.undo.finished", summary));
                }
            }
        }

        {
            let mut status = lock(&self.status);
            status.what = "Updating the library and playlists".into();
            status.done = 0;
            status.total = 0;
            status.current.clear();
            status.stoppable = false;
        }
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

        let Some((code, summary)) = report else {
            return (String::new(), failed);
        };
        let what = match code {
            "tidy.tags.written" => "Problem writing tags",
            "tidy.undo.finished" => "Problem undoing",
            _ => "Problem renaming",
        };
        for why in failed.iter().take(MAX_LOGGED) {
            let message = format!("{what}: {why}");
            self.log(Severity::Warn, "tidy.failed", &message, &[]).await;
        }
        let severity = if failed.is_empty() && lock(&self.status).held.is_empty() {
            Severity::Info
        } else {
            Severity::Warn
        };
        self.log(severity, code, &summary, &failed).await;
        (summary, failed)
    }

    /// Has MPD read the files again, then the playlists, stickers and queue follow.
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
        if let Err(e) = sync::rescan(client).await {
            failed.push(format!("MPD did not rescan: {e}"));
            return;
        }
        let mut moved: Vec<sync::Moved> = Vec::new();
        for b in earlier.iter().chain(&batches) {
            if undoing.iter().any(|(u, _)| u.id == b.id) {
                continue;
            }
            moved.extend(
                b.moves
                    .iter()
                    .filter(|m| m.track && ready.root.join(&m.to).is_file())
                    .map(|m| (m.from.clone(), m.to.clone(), m.stickers.clone())),
            );
        }
        for (b, _) in &undoing {
            moved.extend(
                b.moves
                    .iter()
                    .filter(|m| m.track && ready.root.join(&m.from).is_file())
                    .map(|m| (m.to.clone(), m.from.clone(), m.stickers.clone())),
            );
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
        label: String,
        changes: &[Change],
        skipped: &mut Skipped,
    ) -> Result<Option<Batch>, String> {
        let root = ready.root.clone();
        let wanted: Vec<(String, Values)> = per_file(changes)
            .into_iter()
            .map(|(uri, v)| (uri.to_owned(), v))
            .collect();
        let read_root = root.clone();
        let (edits, unreadable) = tokio::task::spawn_blocking(move || {
            let mut edits = Vec::new();
            let mut unreadable = Vec::new();
            for (uri, after) in wanted {
                let fields: Vec<Field> = after.iter().map(|e| e.0).collect();
                match files::file(&read_root, &uri).and_then(|p| tags::read(&p, &fields)) {
                    Ok(before) => edits.push(TagEdit { uri, before, after }),
                    Err(e) => unreadable.push((uri, e)),
                }
            }
            (edits, unreadable)
        })
        .await
        .map_err(|e| e.to_string())?;
        for (uri, why) in unreadable {
            skip(skipped, &uri, &why);
        }
        let mut batch = Batch {
            id: ready.journal.next_id(),
            label,
            tags: edits,
            ..Batch::default()
        };
        ready.journal.save(&batch)?;
        let mut written = Vec::new();
        for edit in std::mem::take(&mut batch.tags) {
            let root = root.clone();
            let one = edit.clone();
            let done = tokio::task::spawn_blocking(move || {
                files::file(&root, &one.uri).and_then(|p| tags::write(&p, &one.after))
            })
            .await
            .map_err(|e| e.to_string())?;
            match done {
                Ok(()) => written.push(edit),
                Err(e) => skip(skipped, &edit.uri, &e),
            }
            self.step();
        }
        batch.tags = written;
        ready.keep(batch)
    }

    /// One batch: the albums up to where the run is stopped.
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
        let mut kept = Vec::new();
        for mut album in albums {
            if let Some(m) = album
                .moves
                .iter()
                .find(|m| m.track && files::taken(&ready.root, &m.from, &m.to))
            {
                failed.push(format!(
                    "{}: left alone, {} already exists",
                    album.label, m.to
                ));
                let tracks = count(album.tracks());
                let mut status = lock(&self.status);
                status.skipped = status.skipped.saturating_add(tracks);
                status.done = status.done.saturating_add(tracks);
                continue;
            }
            for m in album.moves.iter_mut().filter(|m| m.track) {
                m.stickers = sync::stickers(&mut conn, &m.from).await;
            }
            kept.push(album);
        }
        let labels: Vec<String> = kept.iter().map(|a| a.label.clone()).collect();
        // Written down before anything moves, so an interrupted run can still be undone.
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
            lock(&self.status).current.clone_from(&album.label);
            for m in album.moves {
                let result = files::rename(&ready.root, &m.from, &m.to);
                {
                    let mut status = lock(&self.status);
                    if m.track {
                        status.done = status.done.saturating_add(1);
                        match result {
                            Ok(()) => status.moved = status.moved.saturating_add(1),
                            Err(_) => status.errors = status.errors.saturating_add(1),
                        }
                    }
                }
                match result {
                    Ok(()) => {
                        left.insert(parent(&m.from).to_owned());
                        done.push(m);
                    }
                    Err(e) => failed.push(e),
                }
                tokio::task::yield_now().await;
            }
            albums += 1;
        }
        files::prune(&ready.root, &left);
        batch.label = label(&labels[..albums]);
        batch.albums = count(albums);
        batch.moves = done;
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
        ready.keep(batch)
    }

    async fn revert(&self, ready: &Ready, batch: &Batch, failed: &mut Vec<String>) {
        let mut skipped = Skipped::new();
        for edit in batch.tags.iter().rev() {
            let root = ready.root.clone();
            let one = edit.clone();
            let done = tokio::task::spawn_blocking(move || {
                files::file(&root, &one.uri).and_then(|p| tags::write(&p, &one.before))
            })
            .await;
            match done {
                Ok(Ok(())) => {}
                Ok(Err(e)) => skip(&mut skipped, &edit.uri, &e),
                Err(e) => failed.push(e.to_string()),
            }
            self.step();
        }
        failed.extend(skipped_lines(&skipped));
        let mut left = BTreeSet::new();
        for m in batch.moves.iter().rev() {
            if ready.root.join(&m.to).exists() {
                match files::rename(&ready.root, &m.to, &m.from) {
                    Ok(()) => {
                        left.insert(parent(&m.to).to_owned());
                    }
                    Err(e) => failed.push(e),
                }
            }
            self.step();
        }
        files::prune(&ready.root, &left);
        if let Some(lidarr) = &self.cfg.lidarr
            && !batch.moves.is_empty()
            && let Err(e) = lidarr.restore_folders(&batch.lidarr).await
        {
            failed.push(format!(
                "Lidarr was not told about the undo: {}",
                e.problem().words()
            ));
        }
    }

    /// Of an album's tags and suggestions, to refuse a write on an outdated look.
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

/// Albums a rename of all leaves for later, and how many files that is.
#[derive(Debug, Default)]
struct Held {
    albums: Vec<Blocked>,
    files: u32,
}

/// An artist folder Lidarr manages is renamed in one piece, so Lidarr never loses half of it:
/// its other albums join `chosen`, and while one of them cannot be renamed the whole folder
/// waits (`one` album asked for: refused). A folder that keeps its name, such as one with a
/// stray compilation leaving it, is not held.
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
}

#[cfg(test)]
mod skipped_tests {
    use super::*;

    #[test]
    fn skipped_files_are_counted_and_grouped_by_reason() {
        let mut skipped = Skipped::new();
        for n in 1..=7 {
            skip(
                &mut skipped,
                &format!("a/{n}.mp3"),
                "its layout cannot be rewritten",
            );
        }
        assert_eq!(
            partly(2, &skipped),
            "2 of 9 files written; 7 skipped: its layout cannot be rewritten"
        );
        skip(&mut skipped, "b/1.mp3", "b/1.mp3: the file is not there");
        assert_eq!(
            partly(0, &skipped),
            "0 of 8 files written; 8 skipped for 2 reasons, listed below"
        );
        assert_eq!(
            skipped_lines(&skipped),
            [
                "Its layout cannot be rewritten (7 files): a/1.mp3, a/2.mp3, a/3.mp3, a/4.mp3, a/5.mp3 and 2 more",
                "The file is not there: b/1.mp3",
            ]
        );
    }
}
