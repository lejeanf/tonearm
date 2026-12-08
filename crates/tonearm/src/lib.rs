//! Tonearm server: the web interface, `/api` and `/ws` in front of MPD.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod assets;
pub mod automation;
pub mod config;
pub mod covers;
pub mod engine;
pub mod inline_hashes;
pub mod library;
pub mod lidarr;
pub mod mpd;
pub mod net;
pub mod playlists;
pub mod radio;
pub mod room;
pub mod secrets;
pub mod settings;
pub mod update;
pub mod waveform;
pub mod web;
