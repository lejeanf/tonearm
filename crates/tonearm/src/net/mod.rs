//! Outbound HTTP: the one guarded client every server-side fetch goes through (station logos,
//! cover sources, pasted cover addresses). The address rules themselves are in
//! [`crate::radio::ssrf`]. The updater, which talks only to GitHub and needs status codes,
//! ETags and progress, has its own small client in [`http`] on the same TLS configuration.

pub mod fetch;
pub mod http;

pub use fetch::{Fetched, Fetcher, Kind, Request, status_in};
