//! Playlists (M4): MPD's stored playlists, end to end.
//!
//! - The list (name, track count, length, last change) is read from MPD on connect and on
//!   every `stored_playlist` event, and published on a watch channel: each WebSocket sends it
//!   to its client, so a change made anywhere shows up everywhere.
//! - One playlist's tracks are read on request ([`Handle::tracks`]) and matched with the
//!   library index (title, artist, album, cover); files the index does not know are marked
//!   missing, never dropped.
//! - Edits and play commands ([`Handle::run`]) become MPD command lines in [`plan`]. After an
//!   edit the list is read again before the `Ack` is sent, so a client that navigates on
//!   success finds the new state. An add skips tracks already in the playlist and says so; the
//!   last removed entry can be put back for a minute (Undo).
//! - [`Handle::play`] plays a playlist by name, for automations.

pub mod plan;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use tokio::sync::watch;
use tonearm_proto::Command;
use tonearm_proto::library::fold;
use tonearm_proto::playlist::{
    AddSource, PlaylistInfo, PlaylistList, PlaylistTrack, PlaylistTracks, is_stream, playlist_id,
};

use crate::engine;
use crate::library;
use crate::library::model::Index;
use crate::mpd::protocol::Subsystem;
use crate::mpd::protocol::{
    Response, Song, StoredPlaylist, parse_files, parse_playlists, parse_songs, quote,
    title_from_uri,
};
use crate::mpd::{Client, IdleEvent, Lease, MpdError, spawn_idle};

/// Most playlists listed (each costs one MPD command).
const MAX_PLAYLISTS: usize = 1000;
/// `listplaylistinfo` commands sent in one command list.
const CHUNK: usize = 50;
/// Reads of the list tried before it waits for the next event.
const READ_TRIES: u32 = 3;
const READ_RETRY: Duration = Duration::from_millis(500);
/// How long a removed entry can be put back.
const UNDO_FOR: Duration = Duration::from_secs(60);

/// Why a playlist's tracks could not be read.
#[derive(Debug, PartialEq, Eq)]
pub enum TracksError {
    NotFound,
    Unavailable(String),
}

/// The last entry taken out of a playlist, for Undo.
struct Removed {
    name: String,
    pos: u32,
    uri: String,
    at: Instant,
}

struct Shared {
    list: watch::Sender<PlaylistList>,
    /// One read of the list at a time, so an older read cannot overwrite a newer one.
    reading: tokio::sync::Mutex<()>,
    removed: Mutex<Option<Removed>>,
}

pub struct PlaylistsConfig {
    pub client: Client,
    /// Plays and queues playlists.
    pub player: engine::Handle,
    /// Paths are checked against its index; `None` in tests that need no library.
    pub library: Option<library::Handle>,
}

#[derive(Clone)]
pub struct Handle {
    shared: Arc<Shared>,
    client: Client,
    player: engine::Handle,
    library: Option<library::Handle>,
}

impl std::fmt::Debug for Handle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("playlists::Handle").finish_non_exhaustive()
    }
}

/// Start following MPD's stored playlists on a connection of its own.
pub fn spawn(cfg: PlaylistsConfig) -> Handle {
    let (list, _) = watch::channel(PlaylistList::default());
    let client = cfg.client;
    let handle = Handle {
        shared: Arc::new(Shared {
            list,
            reading: tokio::sync::Mutex::new(()),
            removed: Mutex::new(None),
        }),
        client: client.clone(),
        player: cfg.player,
        library: cfg.library,
    };
    let me = handle.clone();
    tokio::spawn(async move {
        let mut idle = spawn_idle(client);
        while let Some(ev) = idle.recv().await {
            let wanted = match ev {
                IdleEvent::Connected => true,
                IdleEvent::Changed(subs) => subs.contains(&Subsystem::StoredPlaylist),
                IdleEvent::Disconnected(_) | IdleEvent::Unreachable(_) => false,
            };
            if !wanted {
                continue;
            }
            for attempt in 1..=READ_TRIES {
                match me.refresh().await {
                    Ok(()) => break,
                    Err(e) => {
                        tracing::warn!(error = %e, attempt, "cannot read the stored playlists");
                        tokio::time::sleep(READ_RETRY).await;
                    }
                }
            }
        }
    });
    handle
}

/// Names in the order they are listed: case-insensitive, then exact.
fn sorted(mut v: Vec<StoredPlaylist>) -> Vec<StoredPlaylist> {
    v.sort_by(|a, b| (fold(&a.name), &a.name).cmp(&(fold(&b.name), &b.name)));
    v
}

/// Count and total length of the tracks one `listplaylistinfo` returned.
fn summary(songs: &[Song]) -> (u32, u32) {
    let ms: u64 = songs
        .iter()
        .filter_map(|s| s.duration_ms)
        .map(u64::from)
        .sum();
    (
        u32::try_from(songs.len()).unwrap_or(u32::MAX),
        u32::try_from(ms / 1000).unwrap_or(u32::MAX),
    )
}

/// Ids by name, bumped past a clash so each is unique.
fn assign_ids(names: &[&str]) -> Vec<u32> {
    let mut used = std::collections::HashSet::new();
    names
        .iter()
        .map(|n| {
            let mut id = playlist_id(n);
            while !used.insert(id) {
                id = id.wrapping_add(1);
            }
            id
        })
        .collect()
}

async fn read_list(client: &Client) -> Result<Vec<PlaylistInfo>, MpdError> {
    let mut lease = client.lease().await;
    let stored = sorted(parse_playlists(&lease.command("listplaylists").await?)?);
    let stored: Vec<StoredPlaylist> = stored.into_iter().take(MAX_PLAYLISTS).collect();
    let names: Vec<&str> = stored.iter().map(|p| p.name.as_str()).collect();
    let ids = assign_ids(&names);
    let mut out = Vec::with_capacity(stored.len());
    for (chunk, ids) in stored.chunks(CHUNK).zip(ids.chunks(CHUNK)) {
        let lines: Vec<String> = chunk
            .iter()
            .map(|p| quote(&p.name).map(|q| format!("listplaylistinfo {q}")))
            .collect::<Result<_, _>>()
            .map_err(MpdError::from)?;
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        let replies: Vec<Option<Response>> = match lease.command_list(&refs).await {
            Ok(r) => r.into_iter().map(Some).collect(),
            // One playlist vanished between the two reads: ask one by one and skip it.
            Err(MpdError::Ack(_)) => single_replies(&mut lease, &refs).await?,
            Err(e) => return Err(e),
        };
        for ((p, id), reply) in chunk.iter().zip(ids).zip(replies) {
            let Some(reply) = reply else { continue };
            let (tracks, secs) = summary(&parse_songs(&reply)?);
            out.push(PlaylistInfo {
                id: *id,
                name: p.name.clone(),
                tracks,
                secs,
                modified: p.modified.unwrap_or(0),
            });
        }
    }
    Ok(out)
}

/// The commands one at a time; a refused one gives `None`.
async fn single_replies(
    lease: &mut Lease,
    lines: &[&str],
) -> Result<Vec<Option<Response>>, MpdError> {
    let mut out = Vec::with_capacity(lines.len());
    for l in lines {
        match lease.command(l).await {
            Ok(r) => out.push(Some(r)),
            Err(MpdError::Ack(_)) => out.push(None),
            Err(e) => return Err(e),
        }
    }
    Ok(out)
}

/// One entry as the interface shows it: from the index when it knows the file, else from
/// what MPD said. A file with no tags and no length that the index lacks is gone.
fn to_track(song: &Song, index: &Index) -> PlaylistTrack {
    if let Some((al, t)) = index.track(&song.uri) {
        return PlaylistTrack {
            uri: song.uri.clone(),
            title: t.title.clone(),
            artist: if t.artist.is_empty() {
                al.artist_name.clone()
            } else {
                t.artist.clone()
            },
            album: al.title.clone(),
            ms: t.ms,
            album_id: Some(al.id),
            missing: false,
        };
    }
    let known = song.title.is_some()
        || song.artist.is_some()
        || song.album.is_some()
        || song.duration_ms.is_some();
    PlaylistTrack {
        uri: song.uri.clone(),
        title: song
            .title
            .clone()
            .or_else(|| song.name.clone())
            .unwrap_or_else(|| title_from_uri(&song.uri)),
        artist: song.artist.clone().unwrap_or_default(),
        album: song.album.clone().unwrap_or_default(),
        ms: song.duration_ms.unwrap_or(0),
        album_id: None,
        missing: !is_stream(&song.uri) && !known,
    }
}

fn user(e: MpdError) -> String {
    engine::user_message(&e)
}

fn no_such_playlist(e: &MpdError) -> bool {
    matches!(e, MpdError::Ack(a) if a.code == 50)
}

fn seed() -> u64 {
    let mut b = [0u8; 8];
    let _ = getrandom::fill(&mut b);
    u64::from_le_bytes(b)
}

impl Handle {
    pub fn subscribe(&self) -> watch::Receiver<PlaylistList> {
        self.shared.list.subscribe()
    }

    pub fn current(&self) -> PlaylistList {
        self.shared.list.borrow().clone()
    }

    /// Read the list from MPD and publish it (the revision moves even when nothing differs).
    pub async fn refresh(&self) -> Result<(), MpdError> {
        let _one_at_a_time = self.shared.reading.lock().await;
        let playlists = read_list(&self.client).await?;
        self.shared.list.send_modify(|l| {
            l.loaded = true;
            l.rev = l.rev.wrapping_add(1);
            l.playlists = playlists;
        });
        Ok(())
    }

    /// The tracks of one playlist, matched against `index`.
    pub async fn tracks(&self, name: &str, index: &Index) -> Result<PlaylistTracks, TracksError> {
        let line = format!(
            "listplaylistinfo {}",
            quote(name).map_err(|_| TracksError::NotFound)?
        );
        let reply = self.client.run(&line).await.map_err(|e| {
            if no_such_playlist(&e) {
                TracksError::NotFound
            } else {
                TracksError::Unavailable(engine::user_message(&e))
            }
        })?;
        let songs = parse_songs(&reply).map_err(|e| TracksError::Unavailable(e.to_string()))?;
        Ok(PlaylistTracks {
            name: name.to_owned(),
            tracks: songs.iter().map(|s| to_track(s, index)).collect(),
        })
    }

    async fn names(lease: &mut Lease) -> Result<Vec<String>, MpdError> {
        Ok(parse_playlists(&lease.command("listplaylists").await?)?
            .into_iter()
            .map(|p| p.name)
            .collect())
    }

    /// The library index paths are checked against (empty without a library).
    pub fn index(&self) -> Arc<Index> {
        self.library
            .as_ref()
            .map(library::Handle::index)
            .unwrap_or_default()
    }

    /// Replace the queue with the playlist `name` and play it, shuffled or from the entry at
    /// `from`. Refused, with the queue untouched, when the playlist is missing or has nothing
    /// playable. The error text is for the user.
    pub async fn play(&self, name: &str, shuffle: bool, from: Option<u32>) -> Result<(), String> {
        let tracks = self.tracks_of(name, &self.index()).await?;
        let lines = plan::play_lines(&tracks, shuffle, from, seed())?;
        self.player.run_list(&lines).await.map_err(user)
    }

    /// Run a playlist command; `Ok` may carry a note for the user. The error text is for the
    /// user.
    pub async fn run(&self, cmd: &Command) -> Result<Option<String>, String> {
        let (edited, note) = self.run_inner(cmd, &self.index()).await?;
        if edited && let Err(e) = self.refresh().await {
            tracing::warn!(error = %e, "cannot read the stored playlists after an edit");
        }
        Ok(note)
    }

    /// Whether the command changed a stored playlist, and the note.
    async fn run_inner(
        &self,
        cmd: &Command,
        index: &Index,
    ) -> Result<(bool, Option<String>), String> {
        let done = |edited: bool| Ok((edited, None));
        match cmd {
            Command::PlaylistCreate { name } => {
                let name = plan::new_name(name)?;
                let seed_uri = index
                    .albums
                    .iter()
                    .find_map(|a| a.tracks.first())
                    .map(|t| t.uri.clone())
                    .ok_or("Add music to the library before making a playlist")?;
                let lines = plan::create_lines(&name, &seed_uri)?;
                let mut lease = self.client.lease().await;
                if Self::names(&mut lease).await.map_err(user)?.contains(&name) {
                    return Err("A playlist with that name already exists".into());
                }
                self.send(&mut lease, &lines).await?;
                done(true)
            }
            Command::PlaylistAdd { name, create, add } => {
                let name = if *create {
                    plan::new_name(name)?
                } else {
                    plan::existing_name(name)?.to_owned()
                };
                let wanted = match add {
                    AddSource::Library { item } => plan::library_uris(index, item)?,
                    AddSource::Queue | AddSource::QueueEntry { .. } => Vec::new(),
                };
                let mut lease = self.client.lease().await;
                let wanted = match add {
                    AddSource::Library { .. } => wanted,
                    AddSource::Queue => Self::queue_uris(&mut lease, "playlistinfo").await?,
                    AddSource::QueueEntry { id } => {
                        Self::queue_uris(&mut lease, &format!("playlistid {id}")).await?
                    }
                };
                let exists = Self::names(&mut lease).await.map_err(user)?.contains(&name);
                let existing = match (*create, exists) {
                    (true, true) => return Err("A playlist with that name already exists".into()),
                    (false, false) => return Err("That playlist does not exist any more".into()),
                    (true, false) => Vec::new(),
                    (false, true) => Self::entries(&mut lease, &name).await?,
                };
                let (new, skipped) = plan::fresh(&existing, wanted)?;
                if !new.is_empty() {
                    self.send(&mut lease, &plan::add_lines(&name, &new)?)
                        .await?;
                }
                Ok((!new.is_empty(), Some(plan::add_note(new.len(), skipped))))
            }
            Command::PlaylistRename { name, to } => {
                let name = plan::existing_name(name)?;
                let to = plan::new_name(to)?;
                let line = plan::rename_line(name, &to)?;
                let mut lease = self.client.lease().await;
                let names = Self::names(&mut lease).await.map_err(user)?;
                if !names.iter().any(|n| n == name) {
                    return Err("That playlist does not exist any more".into());
                }
                if names.contains(&to) {
                    return Err("A playlist with that name already exists".into());
                }
                self.send(&mut lease, &[line]).await?;
                done(true)
            }
            Command::PlaylistDelete { name } => {
                let line = plan::delete_line(plan::existing_name(name)?)?;
                let mut lease = self.client.lease().await;
                self.send(&mut lease, &[line]).await?;
                done(true)
            }
            Command::PlaylistRemove { name, pos, uri } => {
                let name = plan::existing_name(name)?;
                let line = plan::remove_line(name, *pos)?;
                let mut lease = self.client.lease().await;
                Self::check_entry(&mut lease, name, *pos, uri).await?;
                self.send(&mut lease, &[line]).await?;
                *self.removed() = Some(Removed {
                    name: name.to_owned(),
                    pos: *pos,
                    uri: uri.clone(),
                    at: Instant::now(),
                });
                done(true)
            }
            Command::PlaylistRestore { name } => {
                let name = plan::existing_name(name)?;
                let r = self
                    .removed()
                    .take_if(|r| r.name == name && r.at.elapsed() < UNDO_FOR)
                    .ok_or("There is nothing to put back")?;
                let mut lease = self.client.lease().await;
                let len = Self::entries(&mut lease, name).await?.len();
                let pos = (usize::try_from(r.pos).unwrap_or(usize::MAX) < len).then_some(r.pos);
                self.send(&mut lease, &[plan::restore_line(name, &r.uri, pos)?])
                    .await?;
                done(true)
            }
            Command::PlaylistMove {
                name,
                from,
                to,
                uri,
            } => {
                let name = plan::existing_name(name)?;
                let line = plan::move_line(name, *from, *to)?;
                let mut lease = self.client.lease().await;
                Self::check_entry(&mut lease, name, *from, uri).await?;
                self.send(&mut lease, &[line]).await?;
                done(true)
            }
            Command::PlaylistPlay {
                name,
                shuffle,
                from,
            } => {
                self.play(name, *shuffle, *from).await?;
                done(false)
            }
            Command::PlaylistQueue { name, next } => {
                let tracks = self.tracks_of(name, index).await?;
                let lines = plan::queue_lines(&tracks, *next)?;
                match self.player.run_list(&lines).await {
                    Ok(()) => {}
                    // Nothing is playing (or MPD is older than 0.23.3): "next" is the end.
                    Err(MpdError::Ack(_)) if *next => self
                        .player
                        .run_list(&plan::queue_lines(&tracks, false)?)
                        .await
                        .map_err(user)?,
                    Err(e) => return Err(user(e)),
                }
                done(false)
            }
            _ => Err("Not a playlist command".to_owned()),
        }
    }

    fn removed(&self) -> std::sync::MutexGuard<'_, Option<Removed>> {
        self.shared
            .removed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// The paths in a stored playlist.
    async fn entries(lease: &mut Lease, name: &str) -> Result<Vec<String>, String> {
        let q = quote(name).map_err(|_| "Invalid text".to_owned())?;
        lease
            .command(&format!("listplaylist {q}"))
            .await
            .map(|r| parse_files(&r))
            .map_err(|e| {
                if no_such_playlist(&e) {
                    "That playlist does not exist any more".to_owned()
                } else {
                    engine::user_message(&e)
                }
            })
    }

    /// Paths of queue entries (`playlistinfo`, or `playlistid N` for one).
    async fn queue_uris(lease: &mut Lease, line: &str) -> Result<Vec<String>, String> {
        let reply = lease.command(line).await.map_err(|e| match e {
            MpdError::Ack(_) => "That track is not in the queue any more".to_owned(),
            e => engine::user_message(&e),
        })?;
        let songs = parse_songs(&reply).map_err(|e| e.to_string())?;
        if songs.is_empty() {
            return Err("The queue is empty".to_owned());
        }
        Ok(songs.into_iter().map(|s| s.uri).collect())
    }

    async fn tracks_of(&self, name: &str, index: &Index) -> Result<Vec<PlaylistTrack>, String> {
        let name = plan::existing_name(name)?;
        match self.tracks(name, index).await {
            Ok(t) => Ok(t.tracks),
            Err(TracksError::NotFound) => Err("That playlist does not exist any more".into()),
            Err(TracksError::Unavailable(e)) => Err(e),
        }
    }

    async fn send(&self, lease: &mut Lease, lines: &[String]) -> Result<(), String> {
        let refs: Vec<&str> = lines.iter().map(String::as_str).collect();
        lease
            .command_list(&refs)
            .await
            .map(|_| ())
            .map_err(|e| match &e {
                MpdError::Ack(a) if a.code == 50 => "That playlist does not exist any more".into(),
                _ => engine::user_message(&e),
            })
    }

    /// The entry at `pos` must still be `uri` (the client may be looking at an old copy).
    async fn check_entry(lease: &mut Lease, name: &str, pos: u32, uri: &str) -> Result<(), String> {
        let files = Self::entries(lease, name).await?;
        if files.get(pos as usize).map(String::as_str) == Some(uri) {
            Ok(())
        } else {
            Err("The playlist changed. Look again and retry".to_owned())
        }
    }
}
