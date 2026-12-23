use std::net::{IpAddr, SocketAddr};

use tonearm_proto::validate::is_forbidden_lidarr_ip;

use crate::net::http::{Body, CANNOT_CONNECT, Target, Version, request};
use crate::secrets::Secret;

pub(super) struct ApiClient {
    target: Target,
    base: String,
    key: Secret,
    key_header: &'static str,
    prefix: &'static str,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) enum Fault {
    Unreachable,
    NotAllowed,
    Broken(String),
}

impl ApiClient {
    pub(super) fn new(
        url: &str,
        key: &Secret,
        key_header: &'static str,
        prefix: &'static str,
    ) -> Result<Self, String> {
        let target = Target::parse(url)?;
        Ok(Self {
            base: target.path.trim_end_matches('/').to_owned(),
            target,
            key: key.clone(),
            key_header,
            prefix,
        })
    }

    pub(super) async fn send(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
    ) -> Result<(u16, Body), Fault> {
        let mut target = self.target.clone();
        target.path = format!("{}{}{path}", self.base, self.prefix);
        let addr = self.resolve().await?;
        let mut headers = vec![
            (self.key_header, self.key.expose()),
            ("Accept", "application/json"),
        ];
        if body.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let (head, response) = request(addr, &target, method, Version::Http11, &headers, body)
            .await
            .map_err(|e| {
                if e.starts_with(CANNOT_CONNECT) {
                    Fault::Unreachable
                } else {
                    Fault::Broken(e)
                }
            })?;
        Ok((head.status, response))
    }

    async fn resolve(&self) -> Result<SocketAddr, Fault> {
        let port = self.target.port();
        let addrs: Vec<SocketAddr> = match self.target.host.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => tokio::net::lookup_host((self.target.host.as_str(), port))
                .await
                .map_err(|_| Fault::Unreachable)?
                .collect(),
        };
        if addrs.iter().any(|a| is_forbidden_lidarr_ip(a.ip())) {
            return Err(Fault::NotAllowed);
        }
        addrs.first().copied().ok_or(Fault::Unreachable)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn a_forbidden_address_is_never_contacted() {
        let key = Secret::new("test-key");
        for url in ["http://169.254.169.254", "http://[fe80::1]:8686"] {
            let api = ApiClient::new(url, &key, "X-Api-Key", "/api/v1").unwrap();
            assert_eq!(
                api.send("GET", "/system/status", None).await.err(),
                Some(Fault::NotAllowed),
                "{url}"
            );
        }
    }

    #[tokio::test]
    async fn the_key_and_the_paths_reach_the_server() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/base/", listener.local_addr().unwrap());
        let seen = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let n = s.read(&mut buf).await.unwrap();
            let _ = s
                .write_all(b"HTTP/1.1 201 Created\r\nContent-Length: 0\r\n\r\n")
                .await;
            String::from_utf8_lossy(&buf[..n]).into_owned()
        });
        let api = ApiClient::new(&url, &Secret::new("test-key"), "X-Api-Key", "/api/v1").unwrap();
        let (status, _) = api.send("GET", "/artist", None).await.ok().unwrap();
        assert_eq!(status, 201);
        let seen = seen.await.unwrap();
        assert!(
            seen.starts_with("GET /base/api/v1/artist HTTP/1.1\r\n"),
            "{seen}"
        );
        assert!(seen.contains("\r\nX-Api-Key: test-key\r\n"), "{seen}");
        assert!(!seen.contains("Content-Type"), "{seen}");
    }
}
