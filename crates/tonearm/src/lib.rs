//! Tonearm server: the web interface, `/api` and `/ws` in front of MPD.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

pub mod assets;
pub mod config;
pub mod inline_hashes;
pub mod room;
pub mod secrets;
pub mod settings;
pub mod web;
