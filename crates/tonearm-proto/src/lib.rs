pub mod album_check;
pub mod host;
pub mod keep_playing;
pub mod library;
pub mod map;
pub mod playlist;
pub mod podcast_browse;
pub mod podcasts;
pub mod ratings;
pub mod validate;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

pub use keep_playing::{KeepAct, KeepPlaying};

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

pub const PROTOCOL_VERSION: u32 = 2;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Welcome(Welcome),
    Ack(Ack),
    Radios(RadioList),
    Snapshot(Snapshot),
    Patch(Patch),
    Room(RoomState),
    RoomMeters(RoomMeters),
    Headphones(HeadphonesState),
    Settings(Settings),
    Update(UpdateState),
    Library(library::LibraryStatus),
    Playlists(playlist::PlaylistList),
    CoverStatus(CoverStatus),
    CoverSearch(CoverSearch),
    Automations(AutomationState),
    Readings(Readings),
    AutomationReply(AutomationReply),
    Lidarr(LidarrState),
    Fixes(library::FixCounts),
    Ratings { list: String },
    KeepPlaying(KeepPlaying),
    Job { of: JobOf, status: tidy::WorkStatus },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobOf {
    Tidy,
    Trash,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beta: Option<String>,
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
    QueueMove {
        id: u32,
        to: u32,
    },
    QueueRemove {
        id: u32,
    },
    QueueClear,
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
    RoomSet {
        channel: RoomChannel,
        db: i32,
    },
    RoomRefresh,
    RoomPower {
        channel: RoomChannel,
        on: bool,
    },
    RoomReturnLevel {
        channel: RoomChannel,
        db: i32,
    },
    RoomMeters {
        on: bool,
    },
    SetVolume {
        percent: u8,
    },
    SetMute {
        on: bool,
    },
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
    UpdateCheck,
    UpdateInstall {
        version: String,
    },
    UpdateRollback,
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
    KeepPlaying {
        act: KeepAct,
    },
    Rate {
        item: library::LibItem,
        #[serde(default)]
        rating: Option<Rating>,
    },
    DeviceSave {
        device: automation::Device,
        #[serde(default)]
        password: Option<automation::Password>,
    },
    DeviceRemove {
        id: u32,
    },
    DeviceTest {
        addr: String,
        #[serde(default)]
        channel: u8,
        #[serde(default)]
        password: Option<automation::Password>,
        #[serde(default)]
        device: Option<u32>,
    },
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
    RuleDryRun {
        rule: automation::Rule,
    },
    PlaylistCreate {
        name: String,
    },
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
    PlaylistRemove {
        name: String,
        pos: u32,
        uri: String,
    },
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
    pub const ROOM_CUEMIX_URL: &str = "room.cuemix_url";
    pub const ROOM_HEADPHONES: &str = "room.headphones";
    pub const UPDATE_CHECK: &str = "update.check";
    pub const UPDATE_INTERVAL_H: &str = "update.interval_h";
    pub const UPDATE_AUTO_INSTALL: &str = "update.auto_install";
    pub const ARTIST_PHOTOS: &str = "library.artist_photos";
    pub const UPDATE_INTERVALS: [&str; 4] = ["6", "12", "24", "168"];
    pub const PLAYBACK_CROSSFADE: &str = "playback.crossfade";
    pub const CROSSFADES: [&str; 4] = ["0", "2", "4", "8"];
    pub const PLAYBACK_REPLAYGAIN: &str = "playback.replaygain";
    pub const REPLAYGAINS: [&str; 3] = ["off", "track", "album"];
    pub const PLAYBACK_GAPLESS: &str = "playback.gapless_albums";
    pub const PLAYBACK_KEEP_PLAYING: &str = "playback.keep_playing";
    pub const PLAYBACK_KEEP_PLAYING_MODE: &str = "playback.keep_playing_mode";
    pub const PLAYBACK_ARTIST_LINKS: &str = "playback.artist_links";
    pub const PLAYBACK_SOUND: &str = "playback.sound";
    pub const KEEP_PLAYING_MODES: [&str; 2] = ["radio", "albums"];
    pub const SLSKD_URL: &str = "slskd.url";
    pub const SLSKD_DOWNLOADS: &str = "slskd.downloads_folder";
    pub const LIDARR_URL: &str = "lidarr.url";
    pub const LIDARR_ROOT_FOLDER: &str = "lidarr.root_folder";
    pub const LIDARR_QUALITY_PROFILE: &str = "lidarr.quality_profile";
    pub const LIDARR_METADATA_PROFILE: &str = "lidarr.metadata_profile";
    pub const DISCOVER_SIMILAR: &str = "discover.similar";
    pub const DISCOVER_RELATED: &str = "discover.related";
}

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
    pub db: i32,
    pub on: bool,
    pub fading: Option<RoomFade>,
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

pub const METER_SILENCE: u8 = 255;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct RoomMeters {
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
    pub fn db(byte: u8) -> Option<f32> {
        (byte != METER_SILENCE).then(|| -f32::from(byte) / 2.0)
    }
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mpd_connected: Option<bool>,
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
    pub id: u32,
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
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
    pub activity: Vec<ActivityEntry>,
    #[serde(default)]
    pub audio: Audio,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Audio {
    pub volume: Option<u8>,
    #[serde(default)]
    pub muted_from: Option<u8>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct HeadphonesState {
    pub available: bool,
    pub volume: u8,
    pub muted: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum QueuePatch {
    Full {
        queue: Queue,
    },
    Delta {
        from: u32,
        to: u32,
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
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub items: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub items_more: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub failed_more: u32,
    pub retriable: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action: Option<String>,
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
            beta: Some("main@abc1234 + feat/x@def5678".into()),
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
        let old: Health =
            serde_json::from_str(r#"{"status":"ok","version":"0.0.0","uptime_s":2}"#).unwrap();
        assert_eq!(old.mpd_connected, None);
    }
}
