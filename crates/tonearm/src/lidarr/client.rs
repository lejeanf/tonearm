use std::time::Duration;

use serde::de::DeserializeOwned;
use serde_json::{Map, Value};

use super::LidarrError;
use super::api::{ApiClient, Fault};
use super::model;
use crate::secrets::Secret;

pub const TIMEOUT: Duration = Duration::from_secs(15);
pub const LONG_TIMEOUT: Duration = Duration::from_secs(45);
pub const MAX_RESPONSE: usize = 16 * 1024 * 1024;

pub struct Client {
    api: ApiClient,
    address: String,
    timeout: Duration,
    long_timeout: Duration,
}

impl Client {
    pub fn new(url: &str, key: &Secret) -> Result<Self, LidarrError> {
        let checked = tonearm_proto::validate::lidarr_url(url)
            .map_err(|e| LidarrError::Invalid(e.to_owned()))?;
        if checked.is_empty() {
            return Err(LidarrError::NotConfigured);
        }
        let api =
            ApiClient::new(&checked, key, "X-Api-Key", "/api/v1").map_err(LidarrError::Invalid)?;
        Ok(Self {
            api,
            address: checked.trim_end_matches('/').to_owned(),
            timeout: TIMEOUT,
            long_timeout: LONG_TIMEOUT,
        })
    }

    #[doc(hidden)]
    pub fn with_timeout(mut self, limit: Duration) -> Self {
        self.timeout = limit;
        self.long_timeout = limit;
        self
    }

    pub async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T, LidarrError> {
        self.get_max(path, MAX_RESPONSE).await
    }

    pub async fn get_max<T: DeserializeOwned>(
        &self,
        path: &str,
        max: usize,
    ) -> Result<T, LidarrError> {
        let body = self.call("GET", path, None, max).await?;
        model::parse(&body).map_err(|_| LidarrError::NotLidarr)
    }

    pub async fn get_if_there<T: DeserializeOwned>(
        &self,
        path: &str,
    ) -> Result<Option<T>, LidarrError> {
        let (status, body) =
            tokio::time::timeout(self.timeout, self.ask("GET", path, None, MAX_RESPONSE))
                .await
                .map_err(|_| LidarrError::Slow)??;
        if status == 404 && model::error_message(&body).is_some() {
            return Ok(None);
        }
        let body = answered(status, body)?;
        model::parse(&body)
            .map(Some)
            .map_err(|_| LidarrError::NotLidarr)
    }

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

    pub async fn edit(
        &self,
        get_path: &str,
        change: impl FnOnce(&mut Map<String, Value>) -> String,
    ) -> Result<(), LidarrError> {
        let mut v: Value = self.get(get_path).await?;
        let put_path = change(object(&mut v)?);
        self.put(&put_path, &v).await?;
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

    fn fault(&self, fault: Fault) -> LidarrError {
        match fault {
            Fault::Unreachable => self.unreachable(),
            Fault::NotAllowed => LidarrError::Invalid(
                "that address is not allowed: \
                 use your Lidarr server's address on the network"
                    .into(),
            ),
            Fault::Broken(e) => LidarrError::Failed(format!("Lidarr: {e}")),
        }
    }

    async fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max: usize,
    ) -> Result<Vec<u8>, LidarrError> {
        let (status, bytes) = self.ask(method, path, body, max).await?;
        answered(status, bytes)
    }

    async fn ask(
        &self,
        method: &str,
        path: &str,
        body: Option<&[u8]>,
        max: usize,
    ) -> Result<(u16, Vec<u8>), LidarrError> {
        let answer = self.api.send(method, path, body).await;
        let (status, response) = answer.map_err(|fault| self.fault(fault))?;
        let bytes = response
            .read(max, |_| {})
            .await
            .map_err(|e| LidarrError::Failed(format!("Lidarr: {e}")))?;
        Ok((status, bytes))
    }

    fn unreachable(&self) -> LidarrError {
        LidarrError::Unreachable(self.address.clone())
    }
}

fn answered(status: u16, bytes: Vec<u8>) -> Result<Vec<u8>, LidarrError> {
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

pub fn object(v: &mut Value) -> Result<&mut Map<String, Value>, LidarrError> {
    v.as_object_mut()
        .ok_or_else(|| LidarrError::Failed("unexpected answer from Lidarr".into()))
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
