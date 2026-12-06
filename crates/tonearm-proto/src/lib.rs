//! Wire types shared by the Tonearm server and its web interface.
//!
//! JSON over one WebSocket (`/ws`): the server sends `Welcome`, then a
//! `Snapshot`, then `Patch`es; the client sends `Command`s answered by `Ack`s.
//! M0 only carries the handshake and health; later milestones add the player,
//! library and room messages.

use serde::{Deserialize, Serialize};

// Radio favourites: the station record and the import bodies live in their own file.
pub mod radio;
pub use radio::{
    ImportCommit, ImportItem, ImportPreview, ImportProblem, ImportResult, RadioList, Station,
    StationDraft,
};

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
    fn unknown_fields_and_types_are_rejected_cleanly() {
        assert!(serde_json::from_str::<ClientMsg>(r#"{"type":"nope"}"#).is_err());
    }
}
