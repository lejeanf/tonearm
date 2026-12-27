use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct KeepPlaying {
    pub on: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quiet: Option<Quiet>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub songs: Vec<Suggested>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Suggested {
    pub id: u32,
    pub why: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quiet {
    ThisQueue,
    Automation,
    Repeat,
    Stream,
    Podcast,
    Away,
    RoomOff,
    FewSongs,
    Unplayable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum KeepAct {
    On,
    Off,
    NotThisTime,
    Undo,
}

impl KeepPlaying {
    pub fn why(&self, id: u32) -> Option<&str> {
        self.songs
            .iter()
            .find(|s| s.id == id)
            .map(|s| s.why.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Command, ServerMsg};

    #[test]
    fn the_message_and_the_command_keep_their_shape() {
        let msg = ServerMsg::KeepPlaying(KeepPlaying {
            on: true,
            quiet: Some(Quiet::ThisQueue),
            songs: vec![Suggested {
                id: 7,
                why: "Krautrock, 1975".into(),
            }],
        });
        let json = serde_json::to_string(&msg).unwrap();
        assert_eq!(
            json,
            r#"{"type":"keep_playing","on":true,"quiet":"this_queue","songs":[{"id":7,"why":"Krautrock, 1975"}]}"#
        );
        assert_eq!(serde_json::from_str::<ServerMsg>(&json).unwrap(), msg);
        assert_eq!(
            serde_json::from_str::<Command>(r#"{"cmd":"keep_playing","act":"not_this_time"}"#)
                .unwrap(),
            Command::KeepPlaying {
                act: KeepAct::NotThisTime
            }
        );
    }

    #[test]
    fn a_song_that_was_not_suggested_has_no_reason() {
        let k = KeepPlaying {
            songs: vec![Suggested {
                id: 7,
                why: "Random pick".into(),
            }],
            ..KeepPlaying::default()
        };
        assert_eq!(k.why(7), Some("Random pick"));
        assert_eq!(k.why(8), None);
    }
}
