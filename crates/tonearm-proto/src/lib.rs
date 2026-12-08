//! Wire types shared by the Tonearm server and its web interface.
//!
//! JSON over one WebSocket (`/ws`): the server sends `Welcome`, then a
//! `Snapshot`, then `Patch`es; the client sends `Command`s answered by `Ack`s.
//! M0 carried the handshake and health; M1 adds the player (`Snapshot`, `Patch`, the
//! playback and queue commands) and the Activity log; the room (Monitors and Headphones) and
//! the settings have their own messages. M2 adds the library ([`library`]).

pub mod library;
pub mod playlist;
pub mod validate;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

// Radio favourites: the station record and the import bodies live in their own file.
pub mod radio;
pub use radio::{
    FilterValue, ImportCommit, ImportItem, ImportPreview, ImportProblem, ImportResult,
    RadioFilters, RadioHit, RadioList, RadioSearch, Station, StationDraft, looks_like_url,
};

// The updater: releases, install and rollback progress, SemVer precedence.
pub mod update;
pub use update::UpdateState;
// The cover finder (M7): its own file, so it merges cleanly with the other groups.
pub mod covers;
pub use covers::{CoverSearch, CoverStatus};
// Automations (M9): devices, rules, dry runs.
pub mod automation;
pub use automation::{AutomationReply, AutomationState, Readings};
// Requests through Lidarr (M8).
pub mod lidarr;
pub mod tidy;
pub use lidarr::LidarrState;

/// Bumped on any incompatible change to the messages below. The interface
/// shows a warning when the server reports a different protocol version (from M1 it reloads).
pub const PROTOCOL_VERSION: u32 = 1;

/// Server → client messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    /// First message on every connection.
    Welcome(Welcome),
    /// Reply to a [`ClientMsg::Command`].
    Ack(Ack),
    // --- radio favourites (feat/radio-favourites) ---
    /// The whole favourites list: sent after `Welcome` and after every change.
    Radios(RadioList),
    // --- end radio favourites ---
    // --- M1: player ---
    /// The whole player state, sent after `Welcome` and on [`ClientMsg::Hello`].
    Snapshot(Snapshot),
    /// A partial update of the snapshot.
    Patch(Patch),
    /// The room audio (Monitors and Headphones): sent after `Welcome` and on every change.
    Room(RoomState),
    /// The room's output meters, only while this client asked for them with
    /// [`Command::RoomMeters`] (about 15 a second, and only when they change).
    RoomMeters(RoomMeters),
    /// The settings in force (no secrets): sent after `Welcome` and on every change.
    Settings(Settings),
    /// The updater (releases, the install in progress): sent after `Welcome` and on change.
    Update(UpdateState),
    /// The music library (M2): sent after `Welcome` and whenever the index or a scan changes.
    Library(library::LibraryStatus),
    /// The stored playlists (M4): sent after `Welcome` and on every MPD `stored_playlist` change.
    Playlists(playlist::PlaylistList),
    /// Cover finder counts and the bulk job: sent after `Welcome` and on every change.
    CoverStatus(CoverStatus),
    /// Candidates for one album, as they are found.
    CoverSearch(CoverSearch),
    // --- M9: automations ---
    /// Devices, rules and last runs: sent after `Welcome` and on every change.
    Automations(AutomationState),
    /// Live device readings: sent after `Welcome` (with history) and on every change.
    Readings(Readings),
    /// The payload of an automation command, sent just before its `Ack`.
    AutomationReply(AutomationReply),
    /// Requests followed through Lidarr: sent after `Welcome` and on every change.
    Lidarr(LidarrState),
}

/// Client → server messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Command {
        id: u32,
        cmd: Command,
    },
    // --- M1: player ---
    /// Ask for a fresh `Snapshot` (after a gap in the patches).
    Hello,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    /// Server version (SemVer, from Cargo).
    pub version: String,
    pub protocol: u32,
    /// True when an admin token is configured and this connection is paired.
    pub admin: bool,
    /// What a beta build was made from (`scripts/beta-deploy.sh`); absent on releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beta: Option<String>,
    /// Build hash of the interface the server embeds: a page built otherwise reloads.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ui_build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Round-trip check used by the interface and the tests.
    Ping,
    // --- radio favourites (feat/radio-favourites) ---
    /// Add the station from the confirmation sheet.
    RadioAdd {
        station: Box<StationDraft>,
    },
    /// Move a favourite up (`delta` < 0) or down (> 0) by that many places.
    RadioMove {
        id: u32,
        delta: i32,
    },
    RadioRemove {
        id: u32,
    },
    /// Play a favourite. Needs the player (M1): answered with an error until then.
    RadioPlay {
        id: u32,
    },
    // --- end radio favourites ---

    // --- M1: player commands (handled by the engine) ---
    /// Start playing, or resume when paused.
    Play,
    Pause,
    /// Play when paused or stopped, pause when playing.
    Toggle,
    Next,
    Previous,
    /// Jump to a time in the current track.
    Seek {
        ms: u32,
    },
    /// Play the queue entry with this song id ("play from here").
    PlayFrom {
        id: u32,
    },
    /// Move the queue entry with this song id to a 0-based position.
    QueueMove {
        id: u32,
        to: u32,
    },
    QueueRemove {
        id: u32,
    },
    QueueClear,
    /// Save the queue as a stored playlist.
    QueueSave {
        name: String,
    },
    /// Change playback options; only the given ones change.
    SetOptions {
        #[serde(default)]
        repeat: Option<bool>,
        #[serde(default)]
        random: Option<bool>,
        #[serde(default)]
        single: Option<Single>,
        #[serde(default)]
        consume: Option<bool>,
        #[serde(default)]
        crossfade_s: Option<u32>,
    },
    // --- end of the M1 player commands ---
    /// Set a room channel's level, in whole dB. Knob drags may send many: the server keeps
    /// the last value of a burst and acknowledges each with the real outcome.
    RoomSet {
        channel: RoomChannel,
        db: i32,
    },
    /// Switch a room channel on or off (a fade, run by the room controller).
    RoomPower {
        channel: RoomChannel,
        on: bool,
    },
    /// While a channel is off: the level its next On fades back to (a drag on the off knob).
    RoomReturnLevel {
        channel: RoomChannel,
        db: i32,
    },
    /// Start or stop the room's level meters for this connection. Meters are streamed only
    /// to connections that asked, and stop when the connection ends.
    RoomMeters {
        on: bool,
    },
    /// Change one setting; applied and saved at once. The `Ack` tells whether it was accepted.
    SetSetting {
        key: String,
        value: String,
    },
    /// Look for new releases now (at most one check every 30 s; a click inside that window
    /// gets the last answer).
    UpdateCheck,
    /// Download, check and install this release (newer or older than the running one).
    UpdateInstall {
        version: String,
    },
    /// Put back the version the installer helper kept.
    UpdateRollback,
    // --- M2: library ---
    /// Replace the queue with an artist, an album or a track and play it. `from` (a track of
    /// the album) starts there; `shuffle` plays in random order.
    LibraryPlay {
        item: library::LibItem,
        #[serde(default)]
        shuffle: bool,
        #[serde(default)]
        from: Option<String>,
    },
    /// Add to the end of the queue, or right after the current track (`next`).
    LibraryQueue {
        item: library::LibItem,
        #[serde(default)]
        next: bool,
    },
    /// Ask MPD to rescan the music folder (the index follows when it is done).
    LibraryRescan,
    // --- M9: automations (admin actions when the admin token is on) ---
    /// Add (`id` 0) or change a device. `password`: `None` keeps the saved one, `Some("")`
    /// removes it. Answered with [`AutomationReply::Saved`].
    DeviceSave {
        device: automation::Device,
        #[serde(default)]
        password: Option<automation::Password>,
    },
    DeviceRemove {
        id: u32,
    },
    /// Read a device once, before saving it. `device`: an existing device whose saved password
    /// is used when `password` is `None`. Answered with [`AutomationReply::Tested`].
    DeviceTest {
        addr: String,
        #[serde(default)]
        channel: u8,
        #[serde(default)]
        password: Option<automation::Password>,
        #[serde(default)]
        device: Option<u32>,
    },
    /// Add (`id` 0) or replace a rule. Answered with [`AutomationReply::Saved`].
    RuleSave {
        rule: automation::Rule,
    },
    RuleRemove {
        id: u32,
    },
    RuleEnable {
        id: u32,
        on: bool,
    },
    /// What the rule (saved or not) would do if its trigger fired now. Answered with
    /// [`AutomationReply::DryRun`]; nothing is changed.
    RuleDryRun {
        rule: automation::Rule,
    },
    // --- M4: playlists ---
    /// Make an empty playlist (needs at least one track in the library).
    PlaylistCreate {
        name: String,
    },
    /// Append to a playlist. Tracks already in it are skipped (the `Ack` note says so).
    /// `create` makes a new playlist (refused when the name is taken); without it the
    /// playlist must exist.
    PlaylistAdd {
        name: String,
        #[serde(default)]
        create: bool,
        add: playlist::AddSource,
    },
    PlaylistRename {
        name: String,
        to: String,
    },
    PlaylistDelete {
        name: String,
    },
    /// Remove the entry at `pos`; `uri` is what the client saw there (refused when the
    /// playlist changed meanwhile).
    PlaylistRemove {
        name: String,
        pos: u32,
        uri: String,
    },
    /// Put back the entry this playlist last lost to `PlaylistRemove` (Undo, for a minute).
    PlaylistRestore {
        name: String,
    },
    /// Move the entry at `from` (named by `uri`, as in `PlaylistRemove`) to `to`.
    PlaylistMove {
        name: String,
        from: u32,
        to: u32,
        uri: String,
    },
    /// Replace the queue with the playlist and play it, shuffled or from the entry at `from`.
    PlaylistPlay {
        name: String,
        #[serde(default)]
        shuffle: bool,
        #[serde(default)]
        from: Option<u32>,
    },
    /// Add the playlist to the end of the queue, or right after the current track.
    PlaylistQueue {
        name: String,
        #[serde(default)]
        next: bool,
    },
    /// Change what an artist's picture is: an album cover, or a photo looked for again.
    LibraryArtistImage {
        id: u32,
        image: library::ArtistImage,
    },
}

/// Settings keys the server knows (see `SetSetting`).
pub mod setting {
    /// Address of the room controller: `http://host[:port]`, or empty for none.
    pub const ROOM_CUEMIX_URL: &str = "room.cuemix_url";
    /// Check for new releases on a schedule: `on` (default) or `off`.
    pub const UPDATE_CHECK: &str = "update.check";
    /// Hours between checks: `6`, `12`, `24` (default) or `168`.
    pub const UPDATE_INTERVAL_H: &str = "update.interval_h";
    /// Install new stable releases by itself: `on` or `off` (default).
    pub const UPDATE_AUTO_INSTALL: &str = "update.auto_install";
    /// Look for artist photos (Lidarr's posters, and fanart.tv with a key): `on` (default) or
    /// `off` (album covers only).
    pub const ARTIST_PHOTOS: &str = "library.artist_photos";
    /// The values [`UPDATE_INTERVAL_H`] accepts.
    pub const UPDATE_INTERVALS: [&str; 4] = ["6", "12", "24", "168"];
    /// Address of the Lidarr server (`http://host:8686`, optionally with a URL base), or empty.
    pub const LIDARR_URL: &str = "lidarr.url";
    /// The root folder new artists go to, as Lidarr names it; empty = the first one.
    pub const LIDARR_ROOT_FOLDER: &str = "lidarr.root_folder";
    /// Lidarr quality profile id; empty = the first one.
    pub const LIDARR_QUALITY_PROFILE: &str = "lidarr.quality_profile";
    /// Lidarr metadata profile id; empty = the first one.
    pub const LIDARR_METADATA_PROFILE: &str = "lidarr.metadata_profile";
    /// Suggest similar artists from ListenBrainz (sends MusicBrainz artist ids): `on`
    /// (default) or `off`.
    pub const DISCOVER_SIMILAR: &str = "discover.similar";
    /// Suggest related artists (band members, side projects, collaborations) from
    /// MusicBrainz (sends MusicBrainz artist ids): `on` (default) or `off`.
    pub const DISCOVER_RELATED: &str = "discover.related";
}

/// The two room outputs. The JSON names are the room controller's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomChannel {
    /// Monitors (speakers).
    Main,
    Phones,
}

/// A fade in progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomFade {
    In,
    Out,
}

/// One room output, as the room controller reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomLevel {
    /// Level in whole dB (-100 is silence).
    pub db: i32,
    /// Above the minimum, or fading in.
    pub on: bool,
    pub fading: Option<RoomFade>,
    /// While off (or fading out): the whole dB the next On fades back to.
    #[serde(default)]
    pub return_db: Option<i32>,
}

impl Default for RoomLevel {
    fn default() -> Self {
        Self {
            db: -100,
            on: false,
            fading: None,
            return_db: None,
        }
    }
}

/// The room audio as the interface shows it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoomState {
    /// An address is set; without one the room card invites the user to connect.
    pub configured: bool,
    /// The link to the room controller is up and its state is current.
    pub connected: bool,
    /// Version the room controller reports, when known.
    #[serde(default)]
    pub cuemix_version: Option<String>,
    /// Why the link is down (for the user), when it is.
    #[serde(default)]
    pub error: Option<String>,
    pub main: RoomLevel,
    pub phones: RoomLevel,
}

/// What an output meter reads when nothing passes (see [`RoomMeters`]).
pub const METER_SILENCE: u8 = 255;

/// The room's output levels: one byte per channel, the room controller's own unit: the level
/// is `-byte / 2` dBFS, and 255 ([`METER_SILENCE`]) means silence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMeters {
    /// Monitors, left and right.
    pub main: [u8; 2],
    pub phones: [u8; 2],
}

impl Default for RoomMeters {
    fn default() -> Self {
        Self {
            main: [METER_SILENCE; 2],
            phones: [METER_SILENCE; 2],
        }
    }
}

impl RoomMeters {
    /// A byte as dBFS (`None`: silence).
    pub fn db(byte: u8) -> Option<f32> {
        (byte != METER_SILENCE).then(|| -f32::from(byte) / 2.0)
    }
}

/// The settings in force, key to value (see [`setting`]). Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Settings {
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ack {
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
    /// On success, a short message for the user ("Added 9 tracks, 3 were already there").
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
}

/// `GET /api/health`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub status: HealthStatus,
    pub version: String,
    pub uptime_s: u64,
    /// Whether the connection to MPD is up (M1); absent when the player is not running.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpd_connected: Option<bool>,
    /// What a beta build was made from; absent on releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beta: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
}

// ===================================================================== M1: player ===
// Kept in one block so it merges cleanly with the other message groups.

/// One entry of the queue (or the current song).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    /// MPD's song id: stable while the track stays in the queue (positions shift).
    pub id: u32,
    /// Path relative to the music root, or a stream URL.
    pub uri: String,
    /// The `Title` tag, else the file name.
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The `Name` tag: for a stream, the station's own name. Empty when absent.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration_ms: Option<u32>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlayState {
    Play,
    Pause,
    #[default]
    Stop,
}

/// MPD's `single` mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Single {
    #[default]
    Off,
    On,
    /// Stop after this track, once.
    Oneshot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Options {
    pub repeat: bool,
    pub random: bool,
    pub single: Single,
    pub consume: bool,
    pub crossfade_s: u32,
}

/// Playback state. The elapsed time is the value at the moment the server read it; the
/// interface extrapolates while `state` is `play`, and is corrected by the next event.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Player {
    pub state: PlayState,
    /// The current track (a queue entry), if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Track>,
    /// 0-based position of the current track in the queue.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u32>,
    pub options: Options,
    /// Audio format MPD reports while playing, e.g. `44100:16:2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Queue {
    /// MPD's playlist version: every change bumps it.
    pub version: u32,
    pub tracks: Vec<Track>,
}

/// Connection to the player daemon.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MpdState {
    pub connected: bool,
}

/// What `Snapshot` carries; the room and library groups of later milestones join it.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub player: Player,
    pub queue: Queue,
    pub mpd: MpdState,
    /// The latest Activity entries, oldest first.
    pub activity: Vec<ActivityEntry>,
}

/// A change to the queue. A `Delta` applies only to the version `from`; a client that holds
/// another version asks for a fresh snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueuePatch {
    Full {
        queue: Queue,
    },
    Delta {
        from: u32,
        to: u32,
        /// The queue's length after the change (shorter than before: the tail is cut).
        len: u32,
        /// Entries that are new or moved, with their positions.
        changes: Vec<(u32, Track)>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Patch {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub player: Option<Player>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub queue: Option<QueuePatch>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpd: Option<MpdState>,
    /// New or updated (merged) Activity entries, matched by `id`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<ActivityEntry>,
}

impl Patch {
    pub fn is_empty(&self) -> bool {
        self.player.is_none()
            && self.queue.is_none()
            && self.mpd.is_none()
            && self.activity.is_empty()
    }
}

impl Queue {
    /// Applies a patch; false when it does not fit this queue's version (ask for a snapshot).
    pub fn apply(&mut self, patch: &QueuePatch) -> bool {
        match patch {
            QueuePatch::Full { queue } => {
                *self = queue.clone();
                true
            }
            QueuePatch::Delta {
                from,
                to,
                len,
                changes,
            } => {
                if *from != self.version {
                    return false;
                }
                let len = *len as usize;
                if len > MAX_QUEUE_LEN || changes.iter().any(|(p, _)| *p as usize >= len) {
                    return false;
                }
                self.tracks.truncate(len);
                // Positions past the old end must all be named: they cannot be guessed.
                for i in self.tracks.len()..len {
                    match changes.iter().find(|(p, _)| *p as usize == i) {
                        Some((_, t)) => self.tracks.push(t.clone()),
                        None => return false,
                    }
                }
                for (pos, track) in changes {
                    self.tracks[*pos as usize] = track.clone();
                }
                self.version = *to;
                true
            }
        }
    }
}

/// MPD allows a million queue entries; the interface and the engine stop well before.
pub const MAX_QUEUE_LEN: usize = 100_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    Info,
    Warn,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Source {
    Mpd,
    Library,
    Cover,
    Radio,
    Lidarr,
    Cuemix,
    Shelly,
    Automation,
    Update,
    System,
}

/// An Activity log entry (PLAN Appendix A).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub id: u64,
    /// Unix time of the latest occurrence, in milliseconds.
    pub ts_ms: u64,
    pub severity: Severity,
    pub source: Source,
    /// Stable code, e.g. `mpd.disconnected`.
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    pub retriable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// How many times in a row this happened (identical consecutive entries merge).
    pub count: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_round_trips_with_a_type_tag() {
        let msg = ServerMsg::Welcome(Welcome {
            version: "0.0.0".into(),
            protocol: PROTOCOL_VERSION,
            admin: false,
            beta: None,
            ui_build: None,
        });
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.starts_with(r#"{"type":"welcome""#), "{json}");
        assert!(
            !json.contains("beta"),
            "a release says nothing about betas: {json}"
        );
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);
    }

    #[test]
    fn welcome_carries_the_beta_build() {
        let msg = ServerMsg::Welcome(Welcome {
            version: "0.0.0".into(),
            protocol: PROTOCOL_VERSION,
            admin: false,
            beta: Some("main@abc1234 + claude/x@def5678".into()),
            ui_build: Some("0123456789abcdef".into()),
        });
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);
    }

    #[test]
    fn command_ping_parses() {
        let msg: ClientMsg =
            serde_json::from_str(r#"{"type":"command","id":7,"cmd":{"cmd":"ping"}}"#).unwrap();
        assert_eq!(
            msg,
            ClientMsg::Command {
                id: 7,
                cmd: Command::Ping
            }
        );
    }

    #[test]
    fn radio_messages_round_trip() {
        let draft = StationDraft {
            name: "Glass Wave".into(),
            streams: vec!["https://stream.example.com/glass".into()],
            bitrate: 128,
            tags: vec!["jazz".into()],
            ..StationDraft::default()
        };
        let cmd: ClientMsg = serde_json::from_str(
            r#"{"type":"command","id":3,"cmd":{"cmd":"radio_add","station":{"name":"Glass Wave","streams":["https://stream.example.com/glass"],"bitrate":128,"tags":["jazz"]}}}"#,
        )
        .unwrap();
        assert_eq!(
            cmd,
            ClientMsg::Command {
                id: 3,
                cmd: Command::RadioAdd {
                    station: Box::new(draft.clone())
                }
            }
        );
        let msg = ServerMsg::Radios(RadioList {
            stations: vec![Station {
                id: 7,
                station: draft,
            }],
        });
        let json = serde_json::to_string(&msg).unwrap();
        // Flattened: the id sits next to the station's own fields; empty ones are left out.
        assert_eq!(
            json,
            r#"{"type":"radios","stations":[{"id":7,"name":"Glass Wave","streams":["https://stream.example.com/glass"],"bitrate":128,"tags":["jazz"]}]}"#
        );
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);
    }

    #[test]
    fn room_messages_round_trip_with_the_documented_shape() {
        let room = ServerMsg::Room(RoomState {
            configured: true,
            connected: true,
            cuemix_version: Some("0.10.0".into()),
            error: None,
            main: RoomLevel {
                db: -18,
                on: true,
                fading: Some(RoomFade::In),
                return_db: None,
            },
            phones: RoomLevel::default(),
        });
        let json = serde_json::to_string(&room).unwrap();
        assert!(
            json.starts_with(r#"{"type":"room","configured":true"#),
            "{json}"
        );
        assert!(json.contains(r#""fading":"in""#), "{json}");
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), room);
    }

    #[test]
    fn meter_messages_round_trip_and_the_command_parses() {
        let msg = ServerMsg::RoomMeters(RoomMeters {
            main: [26, 255],
            phones: [0, 80],
        });
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            json,
            r#"{"type":"room_meters","main":[26,255],"phones":[0,80]}"#
        );
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);
        assert_eq!(
            serde_json::from_str::<Command>(r#"{"cmd":"room_meters","on":true}"#).unwrap(),
            Command::RoomMeters { on: true }
        );
        assert_eq!(RoomMeters::db(26), Some(-13.0));
        assert_eq!(RoomMeters::db(METER_SILENCE), None);
        assert_eq!(RoomMeters::default().main, [METER_SILENCE; 2]);
    }

    #[test]
    fn room_and_setting_commands_parse() {
        for (text, want) in [
            (
                r#"{"cmd":"room_set","channel":"main","db":-12}"#,
                Command::RoomSet {
                    channel: RoomChannel::Main,
                    db: -12,
                },
            ),
            (
                r#"{"cmd":"room_power","channel":"phones","on":false}"#,
                Command::RoomPower {
                    channel: RoomChannel::Phones,
                    on: false,
                },
            ),
            (
                r#"{"cmd":"room_return_level","channel":"main","db":-30}"#,
                Command::RoomReturnLevel {
                    channel: RoomChannel::Main,
                    db: -30,
                },
            ),
            (
                r#"{"cmd":"set_setting","key":"room.cuemix_url","value":"http://192.0.2.9:8080"}"#,
                Command::SetSetting {
                    key: setting::ROOM_CUEMIX_URL.into(),
                    value: "http://192.0.2.9:8080".into(),
                },
            ),
        ] {
            assert_eq!(
                serde_json::from_str::<Command>(text).unwrap(),
                want,
                "{text}"
            );
        }
        // A fractional or out-of-type level is not a command.
        assert!(
            serde_json::from_str::<Command>(r#"{"cmd":"room_set","channel":"main","db":-1.5}"#)
                .is_err()
        );
        assert!(
            serde_json::from_str::<Command>(r#"{"cmd":"room_set","channel":"lfe","db":-1}"#)
                .is_err()
        );
    }

    #[test]
    fn unknown_fields_and_types_are_rejected_cleanly() {
        assert!(serde_json::from_str::<ClientMsg>(r#"{"type":"nope"}"#).is_err());
    }

    // ----------------------------------------------------------------- M1: player ---

    fn track(id: u32) -> Track {
        Track {
            id,
            uri: format!("a/{id}.flac"),
            title: format!("T{id}"),
            artist: "A".into(),
            album: "B".into(),
            name: String::new(),
            duration_ms: None,
        }
    }

    #[test]
    fn player_commands_parse_with_their_fields() {
        let c: ClientMsg =
            serde_json::from_str(r#"{"type":"command","id":3,"cmd":{"cmd":"seek","ms":61500}}"#)
                .unwrap();
        assert_eq!(
            c,
            ClientMsg::Command {
                id: 3,
                cmd: Command::Seek { ms: 61_500 }
            }
        );
        let c: ClientMsg = serde_json::from_str(
            r#"{"type":"command","id":4,"cmd":{"cmd":"set_options","single":"oneshot","repeat":true}}"#,
        )
        .unwrap();
        assert!(matches!(
            c,
            ClientMsg::Command {
                cmd: Command::SetOptions {
                    repeat: Some(true),
                    single: Some(Single::Oneshot),
                    random: None,
                    ..
                },
                ..
            }
        ));
        assert!(
            serde_json::from_str::<ClientMsg>(r#"{"type":"command","id":1,"cmd":{"cmd":"seek"}}"#)
                .is_err()
        );
        assert_eq!(
            serde_json::from_str::<ClientMsg>(r#"{"type":"hello"}"#).unwrap(),
            ClientMsg::Hello
        );
    }

    #[test]
    fn snapshots_and_patches_round_trip_and_stay_small() {
        let snap = Snapshot {
            player: Player {
                state: PlayState::Play,
                current: Some(track(2)),
                position: Some(1),
                elapsed_ms: Some(1500),
                ..Player::default()
            },
            queue: Queue {
                version: 4,
                tracks: vec![track(1), track(2)],
            },
            mpd: MpdState { connected: true },
            activity: vec![],
        };
        let json = serde_json::to_string(&ServerMsg::Snapshot(snap.clone())).unwrap();
        assert!(json.starts_with(r#"{"type":"snapshot""#), "{json}");
        assert_eq!(
            serde_json::from_str::<ServerMsg>(&json).unwrap(),
            ServerMsg::Snapshot(snap)
        );
        // A patch names only what changed.
        let patch = Patch {
            mpd: Some(MpdState { connected: false }),
            ..Patch::default()
        };
        let json = serde_json::to_string(&ServerMsg::Patch(patch)).unwrap();
        assert_eq!(json, r#"{"type":"patch","mpd":{"connected":false}}"#);
        assert!(Patch::default().is_empty());
    }

    #[test]
    fn a_queue_delta_applies_to_its_version_only() {
        let mut q = Queue {
            version: 5,
            tracks: vec![track(1), track(2), track(3)],
        };
        // Remove id 2: 3 moves up, the tail is cut.
        let del = QueuePatch::Delta {
            from: 5,
            to: 6,
            len: 2,
            changes: vec![(1, track(3))],
        };
        assert!(q.apply(&del));
        assert_eq!((q.version, q.tracks.len()), (6, 2));
        assert_eq!(q.tracks[1].id, 3);
        // The same delta again no longer fits.
        assert!(!q.apply(&del));
        // Append.
        let add = QueuePatch::Delta {
            from: 6,
            to: 7,
            len: 3,
            changes: vec![(2, track(9))],
        };
        assert!(q.apply(&add));
        assert_eq!(q.tracks.iter().map(|t| t.id).collect::<Vec<_>>(), [1, 3, 9]);
    }

    #[test]
    fn a_queue_delta_that_cannot_be_right_is_refused() {
        let base = Queue {
            version: 1,
            tracks: vec![track(1)],
        };
        for bad in [
            // Grows without naming the new position.
            QueuePatch::Delta {
                from: 1,
                to: 2,
                len: 3,
                changes: vec![(1, track(2))],
            },
            // Names a position beyond the new length.
            QueuePatch::Delta {
                from: 1,
                to: 2,
                len: 1,
                changes: vec![(5, track(2))],
            },
            // Absurd length.
            QueuePatch::Delta {
                from: 1,
                to: 2,
                len: u32::MAX,
                changes: vec![],
            },
        ] {
            let mut q = base.clone();
            assert!(!q.apply(&bad), "{bad:?}");
        }
        let mut q = base;
        assert!(q.apply(&QueuePatch::Full {
            queue: Queue {
                version: 9,
                tracks: vec![]
            }
        }));
        assert_eq!(q.version, 9);
    }

    #[test]
    fn health_without_the_player_keeps_the_old_shape() {
        let h = Health {
            status: HealthStatus::Ok,
            version: "1.0.0".into(),
            uptime_s: 1,
            mpd_connected: None,
            beta: None,
        };
        assert_eq!(
            serde_json::to_string(&h).unwrap(),
            r#"{"status":"ok","version":"1.0.0","uptime_s":1}"#
        );
        // An M0 answer still parses.
        let old: Health =
            serde_json::from_str(r#"{"status":"ok","version":"0.0.0","uptime_s":2}"#).unwrap();
        assert_eq!(old.mpd_connected, None);
    }
}
