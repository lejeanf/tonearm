#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod assets;

pub fn beta_build() -> Option<&'static str> {
    option_env!("TONEARM_BETA_BUILD").filter(|s| !s.trim().is_empty())
}

pub fn ui_build() -> Option<&'static str> {
    option_env!("TONEARM_UI_BUILD")
}
pub mod autofill;
pub mod automation;
pub mod coalesce;
pub mod config;
pub mod covers;
pub mod duplicates;
pub mod engine;
pub mod fileerror;
pub mod fixes;
mod fsutil;
pub use fsutil::{Running, contain_panics};
pub mod headphones;
pub mod host;
pub mod inline_hashes;
pub mod jobs;
pub mod library;
pub mod lidarr;
pub mod map;
pub mod mixer;
pub mod mpd;
pub mod net;
pub mod playback;
pub mod playlists;
pub mod podcasts;
pub mod radio;
pub mod ratings;
pub mod room;
pub mod room_meters;
pub mod secrets;
pub mod settings;
pub mod space;
mod stop;
#[cfg(test)]
mod testing;
mod text;
pub mod tidy;
pub mod trash;
pub mod update;
mod util;
pub mod waveform;
pub mod web;
