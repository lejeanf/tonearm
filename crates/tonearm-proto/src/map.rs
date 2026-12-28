use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct MapStatus {
    pub artists: u32,
    pub artists_read: u32,
    pub artists_unnamed: u32,
    pub sound: Sound,
    pub songs: u32,
    pub songs_heard: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Sound {
    #[default]
    Missing,
    NoHelper,
    Off,
    Waiting,
    Listening,
    Done,
    Failed,
}
