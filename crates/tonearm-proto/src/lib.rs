//! Wire types: JSON over one WebSocket (`/ws`), shared by the server and the web interface.

pub mod album_check;
pub mod host;
pub mod library;
pub mod playlist;
pub mod ratings;
pub mod validate;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub mod radio;
pub use radio::{
    FilterValue, ImportCommit, ImportItem, ImportPreview, ImportProblem, ImportResult,
    RadioFilters, RadioHit, RadioList, RadioSearch, Station, StationDraft, looks_like_url,
};
pub use ratings::Rating;

pub mod unstick;
pub mod update;
pub use update::UpdateState;
pub mod covers;
pub mod duplicates;
pub use covers::{CoverSearch, CoverStatus};
pub mod automation;
pub use automation::{AutomationReply, AutomationState, Readings};
pub mod lidarr;
pub mod tidy;
pub use lidarr::LidarrState;

/// Bump on any incompatible message change; the interface warns on a mismatch.
pub const PROTOCOL_VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome(Welcome),
    Ack(Ack),
    /// Sent after `Welcome` and after every change.
    Radios(RadioList),
    /// Sent after `Welcome` and on [`ClientMsg::Hello`].
    Snapshot(Snapshot),
    Patch(Patch),
    /// Sent after `Welcome` and on every change.
    Room(RoomState),
    /// Only while this client asked ([`Command::RoomMeters`]), when they change.
    RoomMeters(RoomMeters),
    /// Sent after `Welcome` and on every change.
    Headphones(HeadphonesState),
    /// No secrets. Sent after `Welcome` and on every change.
    Settings(Settings),
    /// Sent after `Welcome` and on change.
    Update(UpdateState),
    /// Sent after `Welcome` and whenever the index or a scan changes.
    Library(library::LibraryStatus),
    /// Sent after `Welcome` and on every MPD `stored_playlist` change.
    Playlists(playlist::PlaylistList),
    /// Sent after `Welcome` and on every change.
    CoverStatus(CoverStatus),
    CoverSearch(CoverSearch),
    /// Sent after `Welcome` and on every change.
    Automations(AutomationState),
    /// Sent after `Welcome` (with history) and on every change.
    Readings(Readings),
    /// Sent just before the command's `Ack`.
    AutomationReply(AutomationReply),
    /// Sent after `Welcome` and on every change.
    Lidarr(LidarrState),
    /// Sent after `Welcome` and on every change.
    Fixes(library::FixCounts),
    /// Every rating that matches the library now, one line each: `+` (liked) or `-`, then a
    /// track's path, or a tab and an album id. One string, so that it adds little to the
    /// interface's first load. Sent after `Welcome` when there are any, and on every change.
    Ratings {
        list: String,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Command { id: u32, cmd: Command },
    Hello,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    pub version: String,
    pub protocol: u32,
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
    Ping,
    RadioAdd {
        station: Box<StationDraft>,
    },
    /// `delta` < 0 moves up.
    RadioMove {
        id: u32,
        delta: i32,
    },
    RadioRemove {
        id: u32,
    },
    RadioPlay {
        id: u32,
    },

    Play,
    Pause,
    Toggle,
    Next,
    Previous,
    Seek {
        ms: u32,
    },
    PlayFrom {
        id: u32,
    },
    /// 0-based target position.
    QueueMove {
        id: u32,
        to: u32,
    },
    QueueRemove {
        id: u32,
    },
    QueueClear,
    QueueSave {
        name: String,
    },
    /// Only the given options change.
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
    /// Whole dB. The server keeps the last value of a burst and acknowledges each.
    RoomSet {
        channel: RoomChannel,
        db: i32,
    },
    RoomPower {
        channel: RoomChannel,
        on: bool,
    },
    RoomReturnLevel {
        channel: RoomChannel,
        db: i32,
    },
    /// Meters for this connection only; they stop when it ends.
    RoomMeters {
        on: bool,
    },
    /// MPD's volume, 0..=100. While muted it sets the level unmuting returns to.
    SetVolume {
        percent: u8,
    },
    SetMute {
        on: bool,
    },
    /// The second sound card's own volume, 0..=100. While muted it sets the level unmuting
    /// returns to.
    HeadphonesSet {
        percent: u8,
    },
    HeadphonesMute {
        on: bool,
    },
    SetSetting {
        key: String,
        value: String,
    },
    /// At most one check every 30 s; a click inside that window gets the last answer.
    UpdateCheck,
    UpdateInstall {
        version: String,
    },
    UpdateRollback,
    /// `from` (a track of the album) starts there.
    LibraryPlay {
        item: library::LibItem,
        #[serde(default)]
        shuffle: bool,
        #[serde(default)]
        from: Option<String>,
    },
    LibraryQueue {
        item: library::LibItem,
        #[serde(default)]
        next: bool,
    },
    LibraryRescan,
    /// A track or an album; `None` clears the rating.
    Rate {
        item: library::LibItem,
        #[serde(default)]
        rating: Option<Rating>,
    },
    // `DeviceSave` to `RuleDryRun` are admin actions when the admin token is on.
    /// `id` 0 adds. `password`: `None` keeps the saved one, `Some("")` removes it.
    DeviceSave {
        device: automation::Device,
        #[serde(default)]
        password: Option<automation::Password>,
    },
    DeviceRemove {
        id: u32,
    },
    /// `device`: whose saved password to use when `password` is `None`.
    DeviceTest {
        addr: String,
        #[serde(default)]
        channel: u8,
        #[serde(default)]
        password: Option<automation::Password>,
        #[serde(default)]
        device: Option<u32>,
    },
    /// `id` 0 adds.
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
    /// The rule need not be saved; nothing is changed.
    RuleDryRun {
        rule: automation::Rule,
    },
    /// Needs at least one track in the library.
    PlaylistCreate {
        name: String,
    },
    /// Tracks already present are skipped. `create` refuses a taken name; without it the playlist must exist.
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
    /// `uri` is what the client saw at `pos`: refused when the playlist changed meanwhile.
    PlaylistRemove {
        name: String,
        pos: u32,
        uri: String,
    },
    /// Undo of the last `PlaylistRemove`, for a minute.
    PlaylistRestore {
        name: String,
    },
    PlaylistMove {
        name: String,
        from: u32,
        to: u32,
        uri: String,
    },
    PlaylistPlay {
        name: String,
        #[serde(default)]
        shuffle: bool,
        #[serde(default)]
        from: Option<u32>,
    },
    PlaylistQueue {
        name: String,
        #[serde(default)]
        next: bool,
    },
    LibraryArtistImage {
        id: u32,
        image: library::ArtistImage,
    },
}

pub mod setting {
    /// `http://host[:port]`, or empty for none.
    pub const ROOM_CUEMIX_URL: &str = "room.cuemix_url";
    /// `on` (default) or `off`: whether the room card has its Headphones box.
    pub const ROOM_HEADPHONES: &str = "room.headphones";
    /// `on` (default) or `off`.
    pub const UPDATE_CHECK: &str = "update.check";
    /// Hours: `6`, `12`, `24` (default) or `168`.
    pub const UPDATE_INTERVAL_H: &str = "update.interval_h";
    /// Install new stable releases by itself: `on` or `off` (default).
    pub const UPDATE_AUTO_INSTALL: &str = "update.auto_install";
    /// Look for artist photos (Lidarr's posters, and fanart.tv with a key): `on` (default) or
    /// `off` (album covers only).
    pub const ARTIST_PHOTOS: &str = "library.artist_photos";
    pub const UPDATE_INTERVALS: [&str; 4] = ["6", "12", "24", "168"];
    /// Seconds, one of [`CROSSFADES`]; `2` by default.
    pub const PLAYBACK_CROSSFADE: &str = "playback.crossfade";
    pub const CROSSFADES: [&str; 4] = ["0", "2", "4", "8"];
    /// One of [`REPLAYGAINS`]; `off` by default.
    pub const PLAYBACK_REPLAYGAIN: &str = "playback.replaygain";
    pub const REPLAYGAINS: [&str; 3] = ["off", "track", "album"];
    /// `on` (default): no crossfade between the tracks of an album.
    pub const PLAYBACK_GAPLESS: &str = "playback.gapless_albums";
    /// `http://host:8686`, optionally with a URL base, or empty.
    /// slskd's address, to show what Soulseek is doing; empty: off.
    pub const SLSKD_URL: &str = "slskd.url";
    /// slskd's download folder as Lidarr sees it, for a Soulseek folder the user gives.
    pub const SLSKD_DOWNLOADS: &str = "slskd.downloads_folder";
    pub const LIDARR_URL: &str = "lidarr.url";
    /// As Lidarr names it; empty = the first one.
    pub const LIDARR_ROOT_FOLDER: &str = "lidarr.root_folder";
    /// Empty = the first one.
    pub const LIDARR_QUALITY_PROFILE: &str = "lidarr.quality_profile";
    /// Empty = the first one.
    pub const LIDARR_METADATA_PROFILE: &str = "lidarr.metadata_profile";
    /// Suggest similar artists from ListenBrainz (sends MusicBrainz artist ids): `on`
    /// (default) or `off`.
    pub const DISCOVER_SIMILAR: &str = "discover.similar";
    /// Suggest related artists (band members, side projects, collaborations) from
    /// MusicBrainz (sends MusicBrainz artist ids): `on` (default) or `off`.
    pub const DISCOVER_RELATED: &str = "discover.related";
}

/// The JSON names are the room controller's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomChannel {
    Main,
    Phones,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RoomFade {
    In,
    Out,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomLevel {
    /// Whole dB; -100 is silence.
    pub db: i32,
    /// Above the minimum, or fading in.
    pub on: bool,
    pub fading: Option<RoomFade>,
    /// While off or fading out: the dB the next On returns to.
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

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct RoomState {
    pub configured: bool,
    pub connected: bool,
    #[serde(default)]
    pub cuemix_version: Option<String>,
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

/// Never holds a secret.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Settings {
    pub values: BTreeMap<String, String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Ack {
    pub id: u32,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none", default)]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub status: HealthStatus,
    pub version: String,
    pub uptime_s: u64,
    /// Absent when the player is not running.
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Track {
    /// Stable while queued, unlike the position.
    pub id: u32,
    /// Path relative to the music root, or a stream URL.
    pub uri: String,
    /// The `Title` tag, else the file name.
    pub title: String,
    pub artist: String,
    pub album: String,
    /// The `Name` tag (a stream's station name), or empty.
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

/// The elapsed time is as the server read it; the interface extrapolates while playing.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Player {
    pub state: PlayState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Track>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub position: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u32>,
    pub options: Options,
    /// As MPD reports it, e.g. `44100:16:2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Queue {
    pub version: u32,
    pub tracks: Vec<Track>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MpdState {
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Snapshot {
    pub player: Player,
    pub queue: Queue,
    pub mpd: MpdState,
    /// Oldest first.
    pub activity: Vec<ActivityEntry>,
    #[serde(default)]
    pub audio: Audio,
}

/// MPD's own volume: what a setup without cuemix-web has to turn.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Audio {
    /// 0..=100; `None` when no enabled output has a mixer.
    pub volume: Option<u8>,
    /// Set while Tonearm has muted: the level unmuting returns to.
    #[serde(default)]
    pub muted_from: Option<u8>,
}

/// The second sound card's volume (Settings, Playback), which Tonearm sets on the card itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HeadphonesState {
    /// A second card is set up and its volume control answers.
    pub available: bool,
    /// 0..=100, the level the card is at, or the one unmuting returns to.
    pub volume: u8,
    pub muted: bool,
}

/// A `Delta` applies only to version `from`; otherwise the client asks for a new snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueuePatch {
    Full {
        queue: Queue,
    },
    Delta {
        from: u32,
        to: u32,
        /// Length after the change; a shorter one cuts the tail.
        len: u32,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub audio: Option<Audio>,
    /// Matched by `id`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub activity: Vec<ActivityEntry>,
}

impl Patch {
    pub fn is_empty(&self) -> bool {
        self.player.is_none()
            && self.queue.is_none()
            && self.mpd.is_none()
            && self.audio.is_none()
            && self.activity.is_empty()
    }
}

impl Queue {
    /// False when the patch does not fit this queue's version.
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
                // New positions cannot be guessed.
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

/// Far below MPD's own limit of a million entries.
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub id: u64,
    pub ts_ms: u64,
    pub severity: Severity,
    pub source: Source,
    /// Stable code, e.g. `mpd.disconnected`.
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// What the entry is about, one line each (the files of a job); shown on demand.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    /// How many more there were than `items` keeps.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub items_more: u32,
    /// What did not work, one line each; shown apart from `items`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed_more: u32,
    pub retriable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
    /// Identical consecutive entries merge.
    pub count: u32,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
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
            audio: Audio::default(),
        };
        let json = serde_json::to_string(&ServerMsg::Snapshot(snap.clone())).unwrap();
        assert!(json.starts_with(r#"{"type":"snapshot""#), "{json}");
        assert_eq!(
            serde_json::from_str::<ServerMsg>(&json).unwrap(),
            ServerMsg::Snapshot(snap)
        );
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
        let del = QueuePatch::Delta {
            from: 5,
            to: 6,
            len: 2,
            changes: vec![(1, track(3))],
        };
        assert!(q.apply(&del));
        assert_eq!((q.version, q.tracks.len()), (6, 2));
        assert_eq!(q.tracks[1].id, 3);
        assert!(!q.apply(&del));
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
            QueuePatch::Delta {
                from: 1,
                to: 2,
                len: 3,
                changes: vec![(1, track(2))],
            },
            QueuePatch::Delta {
                from: 1,
                to: 2,
                len: 1,
                changes: vec![(5, track(2))],
            },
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
        // An answer without the newer fields still parses.
        let old: Health =
            serde_json::from_str(r#"{"status":"ok","version":"0.0.0","uptime_s":2}"#).unwrap();
        assert_eq!(old.mpd_connected, None);
    }
}
