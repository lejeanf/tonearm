//! Wire types shared by the Tonearm server and its web interface.
//!
//! JSON over one WebSocket (`/ws`): the server sends `Welcome`, then a
//! `Snapshot`, then `Patch`es; the client sends `Command`s answered by `Ack`s.
//! M0 only carries the handshake and health; the room (Monitors and Headphones) and the
//! settings come next, then the player and the library.

pub mod validate;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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
    /// The room audio (Monitors and Headphones): sent after `Welcome` and on every change.
    Room(RoomState),
    /// The settings in force (no secrets): sent after `Welcome` and on every change.
    Settings(Settings),
}

/// Client → server messages.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Command { id: u32, cmd: Command },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Welcome {
    /// Server version (SemVer, from Cargo).
    pub version: String,
    pub protocol: u32,
    /// True when an admin token is configured and this connection is paired.
    pub admin: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum Command {
    /// Round-trip check used by the interface and the tests.
    Ping,
    /// Set a room channel's level, in whole dB. Knob drags may send many: the server keeps
    /// the last value of a burst and acknowledges each with the real outcome.
    RoomSet { channel: RoomChannel, db: i32 },
    /// Switch a room channel on or off (a fade, run by the room controller).
    RoomPower { channel: RoomChannel, on: bool },
    /// While a channel is off: the level its next On fades back to (a drag on the off knob).
    RoomReturnLevel { channel: RoomChannel, db: i32 },
    /// Change one setting; applied and saved at once. The `Ack` tells whether it was accepted.
    SetSetting { key: String, value: String },
}

/// Settings keys the server knows (see `SetSetting`).
pub mod setting {
    /// Address of the room controller: `http://host[:port]`, or empty for none.
    pub const ROOM_CUEMIX_URL: &str = "room.cuemix_url";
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
}

/// `GET /api/health`
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Health {
    pub status: HealthStatus,
    pub version: String,
    pub uptime_s: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HealthStatus {
    Ok,
    Degraded,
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
        });
        let json = serde_json::to_string(&msg).unwrap();
        assert!(json.starts_with(r#"{"type":"welcome""#), "{json}");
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
}
