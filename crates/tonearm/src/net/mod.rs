//! Outbound HTTP: [`fetch`] is the guarded client for third-party addresses, [`http`] the small client of the updater and Lidarr; [`cidr`] is the address ranges of `[web] trusted_proxies`.

pub mod cidr;
pub mod fetch;
pub mod http;

pub use fetch::{Fetched, Fetcher, Kind, Request, status_in};
