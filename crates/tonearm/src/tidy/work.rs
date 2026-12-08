//! The changes: tag fixes, renames and their undo. One run at a time, in small batches, each
//! logged before it starts; then one MPD rescan.

use std::collections::{BTreeMap, BTreeSet};
use std::hash::{Hash as _, Hasher as _};
use std::path::PathBuf;
use std::sync::Arc;

use tonearm_proto::tidy::{Change, FixCandidate, Lookup, Work, WorkStatus};

use super::analyze::{Group, spelling_key};
use super::journal::{Batch, Journal, Move, TagEdit};
use super::tags::{self, Field, Values};
use super::{Scan, Tidy, TidyError, count, files, lock, naming, sync, tags_of};
use crate::library::model::parent;

/// Albums in one batch of "Fix all confident ones".
const ALBUMS_PER_BATCH: usize = 10;
/// A rename batch is closed once it has this many files.
const FILES_PER_BATCH: usize = 50;
/// Failures kept for the page.
const MAX_FAILED: usize = 20;

/// One album's renames and covers.
struct Moving {
    label: String,
    moves: Vec<Move>,
}

enum Job {
    /// Tag batches: a label and the changes.
    Tags(Vec<(String, Vec<Change>)>),
    Renames(Vec<Moving>),
    Undo(Box<Batch>),
}

struct Ready {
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
            edits.push((field, vec![c.new.clone()]));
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
    fn ready(&self) -> Result<Ready, TidyError> {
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
            journal: Journal::new(state),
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
                .map(|d| Journal::new(d).recent())
                .unwrap_or_default(),
        }
    }

    /// Writes one suggestion of one album.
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

    /// Writes every confident match.
    pub async fn fix_confident(self: &Arc<Self>) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let s = self.scan().await?;
        let found = lock(&self.found).clone();
        let albums: Vec<(&Group, Vec<Change>)> = s
            .groups
            .iter()
            .filter_map(|g| {
                let f = found.get(&g.id)?;
                (f.state == Lookup::Confident && f.tags == tags_of(g)).then_some(())?;
                let changes = f.candidates.first()?.changes.clone();
                (!changes.is_empty()).then_some((g, changes))
            })
            .collect();
        if albums.is_empty() {
            return Err(refuse("no confident match to write: look up first"));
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

    /// Writes one spelling of an artist over the others.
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

    /// Which albums a rename run takes: the one asked for, or all of them. With Lidarr, an
    /// artist whose folder changes goes in one piece, so Lidarr never loses half of it.
    async fn select(&self, s: &Scan, only: Option<&str>) -> Result<Vec<usize>, TidyError> {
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
            return Ok(chosen);
        };
        let read = naming::lidarr_naming(lidarr.naming().await);
        if !read.set_up {
            return Ok(chosen);
        }
        if let Some(e) = read.error {
            return Err(refuse(format!("{e} Nothing was renamed.")));
        }
        if !read.matches {
            return Err(refuse(
                "Lidarr names files differently: apply the naming to Lidarr first (File names page).",
            ));
        }
        let folders = lidarr
            .artist_folders()
            .await
            .map_err(|e| refuse(format!("{} Nothing was renamed.", e.problem().words())))?;
        let changing: BTreeSet<&str> = plan
            .renames
            .iter()
            .filter(|r| chosen.iter().any(|i| s.groups[*i].id == r.album))
            .filter(|r| top(&r.from) != top(&r.to) && folders.contains(top(&r.from)))
            .map(|r| top(&r.from))
            .collect();
        for folder in changing {
            if let Some(b) = plan.blocked.iter().find(|b| top(&b.folder) == folder) {
                return Err(refuse(format!(
                    "Lidarr manages {folder}, and {} cannot be renamed yet ({}): fix it first.",
                    b.folder, b.reason
                )));
            }
            for (i, g) in s.groups.iter().enumerate() {
                if top(&g.dir) == folder && renameable.contains(g.id.as_str()) {
                    chosen.push(i);
                }
            }
        }
        chosen.sort_unstable();
        chosen.dedup();
        Ok(chosen)
    }

    pub async fn rename(self: &Arc<Self>, album: Option<&str>) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let s = self.scan().await?;
        let chosen = self.select(&s, album).await?;
        let plan = naming::plan(&s.groups);
        let root = ready.root.clone();
        let albums: Vec<Moving> = chosen
            .into_iter()
            .map(|i| {
                let g = &s.groups[i];
                let renames: Vec<(String, String)> = plan
                    .renames
                    .iter()
                    .filter(|r| r.album == g.id)
                    .map(|r| (r.from.clone(), r.to.clone()))
                    .collect();
                let others = files::companions(&root, &renames);
                let track = |(from, to), track| Move {
                    from,
                    to,
                    track,
                    stickers: Vec::new(),
                };
                Moving {
                    label: label_of(g),
                    moves: renames
                        .into_iter()
                        .map(|r| track(r, true))
                        .chain(others.into_iter().map(|r| track(r, false)))
                        .collect(),
                }
            })
            .collect();
        self.start(ready, Job::Renames(albums), "Renaming")
    }

    pub fn undo(self: &Arc<Self>, id: u64) -> Result<(), TidyError> {
        let ready = self.ready()?;
        let batch = ready.journal.load(id).ok_or(TidyError::NotFound)?;
        if batch.undone {
            return Err(refuse("that change is already undone"));
        }
        if let Some(later) = ready.journal.blocker(&batch) {
            return Err(refuse(format!(
                "undo the later change first: {}",
                later.label
            )));
        }
        self.start(ready, Job::Undo(Box::new(batch)), "Undoing")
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
            *status = WorkStatus {
                running: true,
                what: what.to_owned(),
                ..WorkStatus::default()
            };
        }
        let this = self.clone();
        tokio::spawn(async move {
            let failed = this.run(ready, job).await;
            this.forget_scan().await;
            let mut status = lock(&this.status);
            status.running = false;
            status.failed.extend(failed);
            status.failed.truncate(MAX_FAILED);
        });
        Ok(())
    }

    fn progress(&self, done: usize, total: usize) {
        let mut status = lock(&self.status);
        status.done = count(done);
        status.total = count(total);
    }

    fn step(&self) {
        let mut status = lock(&self.status);
        status.done = status.done.saturating_add(1);
    }

    async fn run(&self, ready: Ready, job: Job) -> Vec<String> {
        let Some(client) = self.cfg.mpd.clone() else {
            return vec!["no player".into()];
        };
        // Before any change: a player that watches the folder drops moved songs at once.
        let first = sync::queue(&client).await.unwrap_or_default();
        let mut failed = Vec::new();
        // Batches of an interrupted run get their playlists with this one.
        let earlier = ready.journal.unsynced();
        let mut batches = Vec::new();
        let mut undoing = None;
        let mut undone = false;
        match job {
            Job::Tags(list) => {
                self.progress(0, list.iter().map(|(_, c)| per_file(c).len()).sum());
                for (label, changes) in list {
                    match self.write_tags(&ready, label, &changes, &mut failed).await {
                        Ok(b) => batches.extend(b),
                        Err(e) => {
                            failed.push(e);
                            break;
                        }
                    }
                }
            }
            Job::Renames(albums) => {
                self.progress(0, albums.iter().map(|a| a.moves.len()).sum());
                let mut pending: Vec<Moving> = Vec::new();
                let mut size = 0;
                let total = albums.len();
                for (n, album) in albums.into_iter().enumerate() {
                    size += album.moves.len();
                    pending.push(album);
                    if size >= FILES_PER_BATCH || n + 1 == total {
                        let chunk = std::mem::take(&mut pending);
                        size = 0;
                        match self.move_files(&ready, &client, chunk, &mut failed).await {
                            Ok(b) => batches.extend(b),
                            Err(e) => {
                                failed.push(e);
                                break;
                            }
                        }
                    }
                }
            }
            Job::Undo(mut batch) => {
                self.progress(0, batch.tags.len() + batch.moves.len());
                // Ratings and counts as they are now, not as they were at the rename.
                if let Ok(mut conn) = client.connect().await {
                    for m in batch.moves.iter_mut().filter(|m| m.track) {
                        let now = sync::stickers(&mut conn, &m.to).await;
                        if !now.is_empty() {
                            m.stickers = now;
                        }
                    }
                }
                let before = failed.len();
                self.revert(&ready, &batch, &mut failed).await;
                undone = failed.len() == before;
                undoing = Some(*batch);
            }
        }

        // The later look has the newer playback position, unless songs are already gone.
        let queue = match sync::queue(&client).await {
            Ok(later) if later.keeps(&first) => later,
            _ => first,
        };
        if let Err(e) = sync::rescan(&client).await {
            failed.push(format!("MPD did not rescan: {e}"));
            return failed;
        }
        let mut moved: Vec<sync::Moved> = Vec::new();
        for b in earlier.iter().chain(&batches) {
            if undoing.as_ref().is_some_and(|u| u.id == b.id) {
                continue;
            }
            moved.extend(
                b.moves
                    .iter()
                    .filter(|m| m.track && ready.root.join(&m.to).is_file())
                    .map(|m| (m.from.clone(), m.to.clone(), m.stickers.clone())),
            );
        }
        if let Some(b) = &undoing {
            moved.extend(
                b.moves
                    .iter()
                    .filter(|m| m.track && ready.root.join(&m.from).is_file())
                    .map(|m| (m.to.clone(), m.from.clone(), m.stickers.clone())),
            );
        }
        failed.extend(sync::follow(&client, &moved, &queue).await);

        for mut b in earlier.into_iter().chain(batches) {
            b.synced = true;
            if let Err(e) = ready.journal.save(&b) {
                failed.push(e);
            }
        }
        if let Some(mut b) = undoing {
            b.synced = true;
            b.undone = undone;
            if let Err(e) = ready.journal.save(&b) {
                failed.push(e);
            }
        }
        failed
    }

    async fn write_tags(
        &self,
        ready: &Ready,
        label: String,
        changes: &[Change],
        failed: &mut Vec<String>,
    ) -> Result<Option<Batch>, String> {
        let root = ready.root.clone();
        let wanted: Vec<(String, Values)> = per_file(changes)
            .into_iter()
            .map(|(uri, v)| (uri.to_owned(), v))
            .collect();
        // What is there now goes into the log before the first write.
        let read_root = root.clone();
        let (edits, unreadable) = tokio::task::spawn_blocking(move || {
            let mut edits = Vec::new();
            let mut unreadable = Vec::new();
            for (uri, after) in wanted {
                let fields: Vec<Field> = after.iter().map(|e| e.0).collect();
                match files::file(&read_root, &uri).and_then(|p| tags::read(&p, &fields)) {
                    Ok(before) => edits.push(TagEdit { uri, before, after }),
                    Err(e) => unreadable.push(format!("{uri}: {e}")),
                }
            }
            (edits, unreadable)
        })
        .await
        .map_err(|e| e.to_string())?;
        failed.extend(unreadable);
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
                Err(e) => failed.push(format!("{}: {e}", edit.uri)),
            }
            self.step();
        }
        batch.tags = written;
        ready.keep(batch)
    }

    async fn move_files(
        &self,
        ready: &Ready,
        client: &crate::mpd::Client,
        albums: Vec<Moving>,
        failed: &mut Vec<String>,
    ) -> Result<Option<Batch>, String> {
        let mut conn = client.connect().await.map_err(|e| e.to_string())?;
        let label = match albums.as_slice() {
            [one] => format!("Rename: {}", one.label),
            [first, rest @ ..] => {
                format!("Rename: {} and {} more albums", first.label, rest.len())
            }
            [] => return Err("there is nothing to rename".into()),
        };
        let mut moves = Vec::new();
        for album in albums {
            // An album moves whole or not at all.
            if let Some(m) = album
                .moves
                .iter()
                .find(|m| m.track && files::taken(&ready.root, &m.from, &m.to))
            {
                failed.push(format!(
                    "{}: left alone, {} already exists",
                    album.label, m.to
                ));
                continue;
            }
            for mut m in album.moves {
                if m.track {
                    m.stickers = sync::stickers(&mut conn, &m.from).await;
                }
                moves.push(m);
            }
        }
        let mut batch = Batch {
            id: ready.journal.next_id(),
            label,
            moves,
            ..Batch::default()
        };
        ready.journal.save(&batch)?;
        let mut done = Vec::new();
        let mut left = BTreeSet::new();
        for m in std::mem::take(&mut batch.moves) {
            match files::rename(&ready.root, &m.from, &m.to) {
                Ok(()) => {
                    left.insert(parent(&m.from).to_owned());
                    done.push(m);
                }
                Err(e) => failed.push(e),
            }
            self.step();
            tokio::task::yield_now().await;
        }
        files::prune(&ready.root, &left);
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
        for edit in batch.tags.iter().rev() {
            let root = ready.root.clone();
            let one = edit.clone();
            let done = tokio::task::spawn_blocking(move || {
                files::file(&root, &one.uri).and_then(|p| tags::write(&p, &one.before))
            })
            .await;
            match done {
                Ok(Ok(())) => {}
                Ok(Err(e)) => failed.push(format!("{}: {e}", edit.uri)),
                Err(e) => failed.push(e.to_string()),
            }
            self.step();
        }
        let mut left = BTreeSet::new();
        for m in batch.moves.iter().rev() {
            // A move that never happened (an interrupted run) has nothing to take back.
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
