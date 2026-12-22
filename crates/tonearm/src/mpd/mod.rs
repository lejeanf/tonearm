pub mod client;
pub mod conn;
#[cfg(any(test, feature = "fake-mpd"))]
pub mod fake;
pub mod protocol;

pub use client::{Client, IdleEvent, Lease, spawn_idle};
pub use conn::{Conn, Endpoint, MpdError};
