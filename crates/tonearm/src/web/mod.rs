//! Web side: HTTP + JSON WebSocket server and the optional admin token.

pub mod admin;
mod automation_ws;
mod body;
pub mod cidr;
mod covers_api;
mod duplicates_api;
mod library_api;
mod lidarr_api;
mod playlist_api;
mod radio_api;
pub mod server;
mod tidy_api;
mod waveform_api;
mod ws;
