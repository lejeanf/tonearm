//! Tonearm server: the web interface, `/api` and `/ws` in front of MPD.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod assets;

/// The refs and commits a beta build was made from, stamped by `scripts/beta-deploy.sh`
/// through `TONEARM_BETA_BUILD` at compile time. `None` for releases and ordinary builds.
pub fn beta_build() -> Option<&'static str> {
    option_env!("TONEARM_BETA_BUILD").filter(|s| !s.trim().is_empty())
}

/// The build hash of the embedded interface (its `ta-build` meta tag); `None` with the
/// placeholder page.
pub fn ui_build() -> Option<&'static str> {
    option_env!("TONEARM_UI_BUILD")
}
pub mod automation;
pub mod coalesce;
pub mod config;
pub mod covers;
pub mod duplicates;
pub mod engine;
pub mod fixes;
mod fsutil;
pub mod headphones;
pub mod host;
pub mod inline_hashes;
pub mod jobs;
pub mod library;
pub mod lidarr;
pub mod mixer;
pub mod mpd;
pub mod net;
pub mod playback;
pub mod playlists;
pub mod radio;
pub mod ratings;
pub mod room;
pub mod room_meters;
pub mod secrets;
pub mod settings;
pub mod tidy;
pub mod trash;
pub mod update;
pub mod waveform;
pub mod web;
