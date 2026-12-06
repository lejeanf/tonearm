//! Outbound HTTP: the one guarded client every server-side fetch goes through (station logos,
//! cover sources, pasted cover addresses). The address rules themselves are in
//! [`crate::radio::ssrf`].

pub mod fetch;

pub use fetch::{Fetched, Fetcher, Kind, Request};
