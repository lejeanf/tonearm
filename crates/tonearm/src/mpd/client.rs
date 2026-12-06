//! The client the engine uses: a small pool of command connections and one connection that
//! only waits for changes (`idle`) and reports them.
//!
//! Pooled connections are opened on demand, reused, and dropped on any error that is not an
//! MPD `ACK` (the connection may be out of step). A command that fails on a *reused*
//! connection is retried once on a fresh one: MPD closes idle command connections after its
//! `connection_timeout`, and that must not show up as an error.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{OwnedSemaphorePermit, Semaphore, mpsc};

use super::conn::{Conn, Endpoint, MpdError};
use super::protocol::{Response, Subsystem};
use crate::secrets::Secret;

/// Command connections open at once.
pub const POOL_SIZE: usize = 3;
/// First and last wait between reconnect attempts of the idle connection. Capped low on
/// purpose: after `systemctl restart mpd` the interface must be back within seconds.
pub const BACKOFF_FIRST: Duration = Duration::from_millis(200);
pub const BACKOFF_MAX: Duration = Duration::from_secs(2);

#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    endpoint: Endpoint,
    password: Option<Secret>,
    idle: Mutex<Vec<Conn>>,
    slots: Arc<Semaphore>,
}

impl std::fmt::Debug for Client {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Client")
            .field("endpoint", &self.inner.endpoint)
            .finish_non_exhaustive()
    }
}

impl Client {
    pub fn new(endpoint: Endpoint, password: Option<Secret>) -> Self {
        Self {
            inner: Arc::new(Inner {
                endpoint,
                password,
                idle: Mutex::new(Vec::new()),
                slots: Arc::new(Semaphore::new(POOL_SIZE)),
            }),
        }
    }

    pub fn endpoint(&self) -> &Endpoint {
        &self.inner.endpoint
    }

    /// A fresh connection (not from the pool).
    pub async fn connect(&self) -> Result<Conn, MpdError> {
        Conn::connect(&self.inner.endpoint, self.inner.password.as_ref()).await
    }

    /// Borrow a command connection; waits when all are in use.
    pub async fn lease(&self) -> Lease {
        // The semaphore is never closed, so this cannot fail; on the impossible error the
        // lease just has no permit.
        let permit = self.inner.slots.clone().acquire_owned().await.ok();
        let conn = self
            .inner
            .idle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .pop();
        Lease {
            client: self.clone(),
            conn,
            reused: true,
            _permit: permit,
        }
    }

    /// One command on a pooled connection.
    pub async fn run(&self, line: &str) -> Result<Response, MpdError> {
        self.lease().await.command(line).await
    }

    /// Drop every pooled connection (after the daemon went away).
    pub fn forget_connections(&self) {
        self.inner
            .idle
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clear();
    }
}

/// A borrowed command connection; goes back to the pool when dropped, unless it failed.
pub struct Lease {
    client: Client,
    conn: Option<Conn>,
    /// The connection came from the pool (so a failure may only mean it had gone stale).
    reused: bool,
    _permit: Option<OwnedSemaphorePermit>,
}

impl Lease {
    async fn ensure(&mut self) -> Result<&mut Conn, MpdError> {
        if self.conn.is_none() {
            self.conn = Some(self.client.connect().await?);
            self.reused = false;
        }
        match self.conn.as_mut() {
            Some(c) => Ok(c),
            None => Err(MpdError::Closed),
        }
    }

    pub async fn command(&mut self, line: &str) -> Result<Response, MpdError> {
        let first = self.ensure().await?.command(line).await;
        match first {
            Err(e) if !e.is_command_failure() => {
                self.conn = None;
                if self.reused {
                    // A stale pooled connection: retry once on a new one.
                    self.reused = false;
                    return self.ensure().await?.command(line).await.inspect_err(|e| {
                        if !e.is_command_failure() {
                            self.conn = None;
                        }
                    });
                }
                Err(e)
            }
            other => other,
        }
    }

    pub async fn command_list(&mut self, lines: &[&str]) -> Result<Vec<Response>, MpdError> {
        let first = self.ensure().await?.command_list(lines).await;
        match first {
            Err(e) if !e.is_command_failure() => {
                self.conn = None;
                if self.reused {
                    self.reused = false;
                    return self
                        .ensure()
                        .await?
                        .command_list(lines)
                        .await
                        .inspect_err(|e| {
                            if !e.is_command_failure() {
                                self.conn = None;
                            }
                        });
                }
                Err(e)
            }
            other => other,
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        if let Some(conn) = self.conn.take() {
            self.client
                .inner
                .idle
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .push(conn);
        }
    }
}

/// What the idle connection reports.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum IdleEvent {
    /// The connection is up (also after a reconnect): the engine must read everything again.
    Connected,
    /// MPD changed; the subsystems are named.
    Changed(Vec<Subsystem>),
    /// The connection is lost; reconnecting.
    Disconnected(String),
    /// The connection cannot be made (first failure of a streak, and a refused password).
    Unreachable(String),
}

/// The next wait after `previous` (`None`: the first failure).
pub fn next_backoff(previous: Option<Duration>) -> Duration {
    match previous {
        None => BACKOFF_FIRST,
        Some(d) => (d * 2).min(BACKOFF_MAX),
    }
}

/// Start the idle connection. It reconnects forever with a short backoff and ends when the
/// receiver is dropped.
pub fn spawn_idle(client: Client) -> mpsc::Receiver<IdleEvent> {
    let (tx, rx) = mpsc::channel(32);
    tokio::spawn(async move {
        let mut backoff: Option<Duration> = None;
        let mut reported_unreachable = false;
        loop {
            match client.connect().await {
                Ok(mut conn) => {
                    backoff = None;
                    reported_unreachable = false;
                    // Pooled connections may belong to the daemon that just went away.
                    client.forget_connections();
                    if tx.send(IdleEvent::Connected).await.is_err() {
                        return;
                    }
                    let reason = loop {
                        match conn.idle().await {
                            Ok(subs) if subs.is_empty() => {}
                            Ok(subs) => {
                                if tx.send(IdleEvent::Changed(subs)).await.is_err() {
                                    return;
                                }
                            }
                            Err(e) => break e.to_string(),
                        }
                    };
                    if tx.send(IdleEvent::Disconnected(reason)).await.is_err() {
                        return;
                    }
                }
                Err(e) => {
                    // Report once per streak, not every 2 s.
                    if !reported_unreachable {
                        reported_unreachable = true;
                        if tx
                            .send(IdleEvent::Unreachable(e.to_string()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    if matches!(e, MpdError::Auth(_)) {
                        // Retrying a wrong password every 2 s helps nobody: wait longer.
                        tokio::time::sleep(Duration::from_secs(30)).await;
                    }
                }
            }
            let wait = next_backoff(backoff);
            backoff = Some(wait);
            tokio::time::sleep(wait).await;
        }
    });
    rx
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_to_a_cap() {
        let mut d = None;
        let mut seen = Vec::new();
        for _ in 0..7 {
            let w = next_backoff(d);
            seen.push(w.as_millis());
            d = Some(w);
        }
        assert_eq!(seen, [200, 400, 800, 1600, 2000, 2000, 2000]);
    }
}
