//! The one outbound client for Lidarr. Talks only to the configured address, which may be on
//! the local network (or this machine) but never link-local or multicast, and sends the API
//! key only as an `X-Api-Key` header.
//!
//! Redirects are never followed (the key must not leave for another host), every call has a
//! time limit and the answer is capped.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::Value;
use tonearm_proto::validate::is_forbidden_lidarr_ip;

use super::LidarrError;
use super::model;
use crate::net::http::{CANNOT_CONNECT, Target, Version, request};
use crate::secrets::Secret;

/// The whole call once connected: send, read. (Connecting has its own, shorter limit.)
pub const TIMEOUT: Duration = Duration::from_secs(15);
/// For searches and lookups, where Lidarr asks MusicBrainz.
pub const LONG_TIMEOUT: Duration = Duration::from_secs(45);
/// The largest answer read (a big artist's albums with their releases).
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;

pub struct Client {
    target: Target,
    /// The URL base (`/lidarr`) without a trailing slash, or empty.
    base: String,
    key: Secret,
    /// The saved address as shown to the user.
    address: String,
    timeout: Duration,
    long_timeout: Duration,
}

impl Client {
    /// `url` is the saved address (already checked when it was saved, and checked again).
    pub fn new(url: &str, key: &Secret) -> Result<Self, LidarrError> {
        let checked = tonearm_proto::validate::lidarr_url(url)
            .map_err(|e| LidarrError::Invalid(e.to_owned()))?;
        if checked.is_empty() {
            return Err(LidarrError::NotConfigured);
        }
        let target = Target::parse(&checked).map_err(LidarrError::Invalid)?;
        let base = target.path.trim_end_matches('/').to_owned();
        Ok(Self {
            target,
            base,
            key: key.clone(),
            address: checked.trim_end_matches('/').to_owned(),
            timeout: TIMEOUT,
            long_timeout: LONG_TIMEOUT,
        })
    }

    /// Tests only: both whole-call limits.
    #[doc(hidden)]
    pub fn with_timeout(mut self, limit: Duration) -> Self {
        self.timeout = limit;
        self.long_timeout = limit;
        self
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, LidarrError> {
        self.get_max(path, MAX_RESPONSE).await
    }

    /// [`Self::get`] with a larger answer allowed for this one call.
    pub async fn get_max<T: DeserializeOwned>(
        &self,
        path: &str,
        max: usize,
    ) -> Result<T, LidarrError> {
        let body = self.call("GET", path, None, max).await?;
        model::parse(&body).map_err(|_| LidarrError::NotLidarr)
    }

    /// The raw answer (a picture).
    pub async fn get_bytes(&self, path: &str) -> Result<Vec<u8>, LidarrError> {
        self.call("GET", path, None, MAX_RESPONSE).await
    }

    pub async fn post(&self, path: &str, body: &Value) -> Result<Vec<u8>, LidarrError> {
        self.call("POST", path, Some(body), MAX_RESPONSE).await
    }

    pub async fn put(&self, path: &str, body: &Value) -> Result<Vec<u8>, LidarrError> {
        self.call("PUT", path, Some(body), MAX_RESPONSE).await
    }

    pub async fn delete(&self, path: &str) -> Result<(), LidarrError> {
        self.call("DELETE", path, None, MAX_RESPONSE).await?;
        Ok(())
    }

    async fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
        max: usize,
    ) -> Result<Vec<u8>, LidarrError> {
        let bytes = match body {
            Some(v) => {
                Some(serde_json::to_vec(v).map_err(|_| LidarrError::Failed("bad request".into()))?)
            }
            None => None,
        };
        let limit = if path.starts_with("/release") {
            // An interactive search asks every indexer.
            self.long_timeout * 2
        } else if path.starts_with("/search")
            || path.starts_with("/album/lookup")
            || path.starts_with("/artist/lookup")
        {
            self.long_timeout
        } else {
            self.timeout
        };
        tokio::time::timeout(limit, self.exchange(method, path, bytes.as_deref(), max))
            .await
            .map_err(|_| LidarrError::Slow)?
    }

    async fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max: usize,
    ) -> Result<Vec<u8>, LidarrError> {
        let mut target = self.target.clone();
        target.path = format!("{}/api/v1{path}", self.base);
        let addr = self.resolve().await?;
        let mut headers = vec![
            ("X-Api-Key", self.key.expose()),
            ("Accept", "application/json"),
        ];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let (head, response) = request(addr, &target, method, Version::Http11, &headers, body)
            .await
            .map_err(|e| {
                if e.starts_with(CANNOT_CONNECT) {
                    self.unreachable()
                } else {
                    LidarrError::Failed(format!("Lidarr: {e}"))
                }
            })?;
        let status = head.status;
        let bytes = response
            .read(max, |_| {})
            .await
            .map_err(|e| LidarrError::Failed(format!("Lidarr: {e}")))?;
        match status {
            200..=299 => Ok(bytes),
            401 => Err(LidarrError::Unauthorized),
            403 => Err(LidarrError::Refused(403)),
            300..=399 => Err(LidarrError::Failed(
                "Lidarr redirected the request: use the address it answers on (http or https, and its URL base)"
                    .into(),
            )),
            404 => Err(LidarrError::Failed(
                model::error_message(&bytes)
                    .filter(|m| m.contains("cache"))
                    .unwrap_or_else(|| {
                        "Lidarr does not know that address: check the URL base".into()
                    }),
            )),
            _ => {
                let said = model::error_message(&bytes)
                    .map(|m| format!(": {m}"))
                    .unwrap_or_default();
                Err(LidarrError::Failed(format!(
                    "Lidarr answered {status}{said}"
                )))
            }
        }
    }

    /// The address to connect to; every answer of a name must be acceptable.
    async fn resolve(&self) -> Result<SocketAddr, LidarrError> {
        let port = self.target.port();
        let addrs: Vec<SocketAddr> = match self.target.host.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => tokio::net::lookup_host((self.target.host.as_str(), port))
                .await
                .map_err(|_| self.unreachable())?
                .collect(),
        };
        if addrs.iter().any(|a| is_forbidden_lidarr_ip(a.ip())) {
            return Err(LidarrError::Invalid(
                "that address is not allowed: use your Lidarr server's address on the network"
                    .into(),
            ));
        }
        addrs.first().copied().ok_or_else(|| self.unreachable())
    }

    fn unreachable(&self) -> LidarrError {
        LidarrError::Unreachable(self.address.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_closed_port_is_unreachable_and_names_the_address() {
        let closed = {
            let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            l.local_addr().unwrap()
        };
        let url = format!("http://{closed}/");
        let client = Client::new(&url, &Secret::new("test-key".to_owned())).unwrap();
        let e = client
            .get::<serde_json::Value>("/system/status")
            .await
            .unwrap_err();
        assert_eq!(e, LidarrError::Unreachable(format!("http://{closed}")));
        let words = e.to_string();
        assert!(words.contains(&format!("can't reach Lidarr at http://{closed}")));
        assert!(words.contains("firewall") && words.contains("8686"));
    }

    #[tokio::test]
    async fn a_connection_that_is_never_answered_is_slow_not_unreachable() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            let mut held = Vec::new();
            while let Ok((s, _)) = listener.accept().await {
                held.push(s);
            }
        });
        let client = Client::new(
            &format!("http://{addr}"),
            &Secret::new("test-key".to_owned()),
        )
        .unwrap()
        .with_timeout(Duration::from_millis(200));
        let e = client
            .get::<serde_json::Value>("/search?term=x")
            .await
            .unwrap_err();
        assert_eq!(e, LidarrError::Slow);
        assert!(e.to_string().contains("took too long"));
    }

    async fn answer_once(reply: &'static str) -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            use tokio::io::{AsyncReadExt, AsyncWriteExt};
            while let Ok((mut s, _)) = listener.accept().await {
                let mut buf = [0u8; 2048];
                let _ = s.read(&mut buf).await;
                let _ = s.write_all(reply.as_bytes()).await;
            }
        });
        format!("http://{addr}")
    }

    #[tokio::test]
    async fn lidarrs_401_is_a_wrong_key_and_a_proxys_403_is_a_refusal() {
        let key = Secret::new("test-key".to_owned());
        let lidarr = answer_once(
            "HTTP/1.1 401 Unauthorized\r\nServer: Kestrel\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}",
        )
        .await;
        let e = Client::new(&lidarr, &key)
            .unwrap()
            .get::<serde_json::Value>("/system/status")
            .await
            .unwrap_err();
        assert_eq!(e, LidarrError::Unauthorized);
        let proxy = answer_once(
            "HTTP/1.1 403 Forbidden\r\nContent-Length: 9\r\nConnection: close\r\n\r\nForbidden",
        )
        .await;
        let e = Client::new(&proxy, &key)
            .unwrap()
            .get::<serde_json::Value>("/system/status")
            .await
            .unwrap_err();
        assert_eq!(e, LidarrError::Refused(403));
        assert!(e.to_string().contains("proxy"));
        assert!(!e.to_string().contains("API key"));
    }

    #[tokio::test]
    async fn an_unknown_host_name_is_unreachable() {
        let client = Client::new(
            "http://no-such-host.invalid:8686",
            &Secret::new("test-key".to_owned()),
        )
        .unwrap();
        let e = client
            .get::<serde_json::Value>("/system/status")
            .await
            .unwrap_err();
        assert!(matches!(e, LidarrError::Unreachable(_)), "{e:?}");
    }
}
