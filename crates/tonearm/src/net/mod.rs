//! Outbound HTTP: [`fetch`] is the guarded client for third-party addresses, [`http`] the updater's.

pub mod fetch;
pub mod http;

pub use fetch::{Fetched, Fetcher, Kind, Request, status_in};
