use std::path::PathBuf;

use anyhow::{Context, Result};

use crate::mpd::conn::{Conn, Endpoint};
use crate::secrets::Secret;

pub struct Door {
    path: PathBuf,
    guests: tokio::task::JoinHandle<()>,
}

impl Drop for Door {
    fn drop(&mut self) {
        self.guests.abort();
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Door {
    #[cfg(unix)]
    pub async fn open(path: PathBuf, mpd: Endpoint, password: Option<Secret>) -> Result<Self> {
        use std::os::unix::fs::PermissionsExt;
        Conn::connect(&mpd, password.as_ref())
            .await
            .context("cannot reach MPD")?;
        let _ = std::fs::remove_file(&path);
        let listener = tokio::net::UnixListener::bind(&path)
            .with_context(|| format!("cannot open {}", path.display()))?;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
        let guests = tokio::spawn(async move {
            let mut open = tokio::task::JoinSet::new();
            loop {
                let guest = tokio::select! {
                    guest = listener.accept() => guest,
                    Some(_) = open.join_next() => continue,
                };
                let Ok((guest, _)) = guest else {
                    return;
                };
                let (mpd, password) = (mpd.clone(), password.clone());
                open.spawn(async move {
                    let done = match Conn::connect(&mpd, password.as_ref()).await {
                        Ok(conn) => conn.lend(guest).await,
                        Err(e) => Err(e),
                    };
                    if let Err(e) = done {
                        tracing::warn!("blissify lost MPD: {e}");
                    }
                });
            }
        });
        Ok(Self { path, guests })
    }

    #[cfg(not(unix))]
    pub async fn open(_: PathBuf, _: Endpoint, _: Option<Secret>) -> Result<Self> {
        anyhow::bail!("unix sockets are not available on this system")
    }
}
