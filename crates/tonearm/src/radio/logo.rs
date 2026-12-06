//! The station-logo proxy: the server fetches a station's logo once, checks it, keeps it in
//! the state directory and serves it from there, so the browser never contacts the logo's
//! host (the content security policy allows `img-src 'self' data:` and stays that way).
//!
//! The fetch goes through the guarded client in [`crate::net::fetch`] (SSRF checks on the text
//! and on the resolved addresses, no redirects, HTTP/1.0 with no encodings, a time limit), with
//! the logo's own limits:
//! - a size cap ([`MAX_BYTES`]);
//! - the bytes must be a PNG, JPEG, WebP or GIF by their first bytes (SVG can carry script and is
//!   refused) and the `Content-Type` must name one of them; the type served is the sniffed one;
//! - a failed fetch is remembered for a while, so a dead logo address is not hammered.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

pub use crate::net::Kind;
use crate::net::{Fetcher, Request};

/// Largest logo accepted.
pub const MAX_BYTES: usize = 512 * 1024;
/// Connecting, the TLS handshake, the request and the whole body together.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Fetches running at once (a list of stations asks for all its logos together).
const PARALLEL: usize = 4;
/// How long a failed address is not tried again.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// Failed addresses remembered.
const MAX_FAILED: usize = 1024;
/// Folder inside the state directory.
pub const DIR_NAME: &str = "radio-logos";
/// The formats a logo may be.
const KINDS: &[Kind] = &[Kind::Png, Kind::Jpeg, Kind::Webp, Kind::Gif];

/// A checked logo.
#[derive(Debug, Clone)]
pub struct Logo {
    pub kind: Kind,
    pub bytes: Vec<u8>,
}

/// The fetcher and its cache.
pub struct Logos {
    /// `<state>/radio-logos`; `None` fetches every time and keeps nothing (tests).
    dir: Option<PathBuf>,
    /// The guarded client (see [`crate::net::fetch`]).
    http: Arc<Fetcher>,
    slots: Semaphore,
    failed: Mutex<HashMap<String, Instant>>,
}

impl Logos {
    pub fn new(state_dir: Option<&std::path::Path>, connect_to: Option<SocketAddr>) -> Arc<Self> {
        Arc::new(Self {
            dir: state_dir.map(|d| d.join(DIR_NAME)),
            http: Fetcher::new(connect_to),
            slots: Semaphore::new(PARALLEL),
            failed: Mutex::new(HashMap::new()),
        })
    }

    /// The logo at `url`: from the cache, else fetched and cached. `None` on any failure (the
    /// reason goes to the log at debug level only).
    pub async fn get(&self, url: &str) -> Option<Logo> {
        let key = cache_key(url);
        if let Some(logo) = self.read_cached(&key).await {
            return Some(logo);
        }
        if self.recently_failed(url) {
            return None;
        }
        let _slot = self.slots.acquire().await.ok()?;
        // Another request may have fetched it while this one waited.
        if let Some(logo) = self.read_cached(&key).await {
            return Some(logo);
        }
        let fetched = tokio::time::timeout(TIMEOUT, self.fetch(url)).await;
        match fetched {
            Ok(Ok(logo)) => {
                self.write_cached(&key, &logo.bytes).await;
                Some(logo)
            }
            Ok(Err(why)) => {
                tracing::debug!(%why, "station logo not fetched");
                self.remember_failure(url);
                None
            }
            Err(_) => {
                tracing::debug!("station logo fetch timed out");
                self.remember_failure(url);
                None
            }
        }
    }

    fn recently_failed(&self, url: &str) -> bool {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        failed.get(url).is_some_and(|t| t.elapsed() < RETRY_AFTER)
    }

    fn remember_failure(&self, url: &str) {
        let mut failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if failed.len() >= MAX_FAILED {
            failed.retain(|_, t| t.elapsed() < RETRY_AFTER);
            if failed.len() >= MAX_FAILED {
                failed.clear();
            }
        }
        failed.insert(url.to_owned(), Instant::now());
    }

    async fn read_cached(&self, key: &str) -> Option<Logo> {
        let path = self.dir.as_ref()?.join(key);
        let bytes = tokio::fs::read(path).await.ok()?;
        if bytes.len() > MAX_BYTES {
            return None;
        }
        // A damaged file is a miss: it is fetched again and replaced.
        Some(Logo {
            kind: Kind::sniff(&bytes)?,
            bytes,
        })
    }

    /// Temp file, then rename: a crash leaves the old file or the new one.
    async fn write_cached(&self, key: &str, bytes: &[u8]) {
        let Some(dir) = &self.dir else { return };
        let result = async {
            tokio::fs::create_dir_all(dir).await?;
            let tmp = dir.join(format!(".tmp-{key}-{}", std::process::id()));
            tokio::fs::write(&tmp, bytes).await?;
            tokio::fs::rename(&tmp, dir.join(key)).await
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot keep a station logo");
        }
    }

    async fn fetch(&self, url: &str) -> Result<Logo, String> {
        let fetched = self
            .http
            .get(&Request::image(url, KINDS, MAX_BYTES, TIMEOUT))
            .await?;
        let kind = fetched.kind.ok_or("not an image")?;
        Ok(Logo {
            kind,
            bytes: fetched.body,
        })
    }
}

/// The file name of a logo address in the cache: SHA-256 of the address, in hex.
pub fn cache_key(url: &str) -> String {
    Sha256::digest(url.trim().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_key_is_a_hash_of_the_address() {
        let k = cache_key("https://img.example.com/a.png");
        assert_eq!(k.len(), 64);
        assert!(k.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(k, cache_key("https://img.example.com/b.png"));
        assert_eq!(k, cache_key(" https://img.example.com/a.png "));
    }

    #[tokio::test]
    async fn a_local_address_is_refused_before_any_connection() {
        let logos = Logos::new(None, None);
        assert!(logos.get("http://localhost/a.png").await.is_none());
        assert!(logos.get("http://127.0.0.1:1/a.png").await.is_none());
        assert!(
            logos
                .get("https://tonearm.example.lan/a.png")
                .await
                .is_none()
        );
    }
}
