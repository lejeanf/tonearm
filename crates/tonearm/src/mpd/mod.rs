//! The MPD client: protocol parser ([`protocol`]), one connection ([`conn`]), the pool and the
//! idle connection ([`client`]). [`fake`] is a scripted stand-in daemon for tests and demos.

pub mod client;
pub mod conn;
pub mod fake;
pub mod protocol;

pub use client::{Client, IdleEvent, Lease, spawn_idle};
pub use conn::{Conn, Endpoint, MpdError};
