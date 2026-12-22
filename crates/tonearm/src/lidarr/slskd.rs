use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};

use super::api::ApiClient;
use crate::net::fetch::encode;
use crate::secrets::Secret;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unreachable,
    Unauthorized,
    Forbidden,
    Failed(u16),
}

impl Error {
    pub fn words(self) -> String {
        match self {
            Self::Unreachable => {
                "Tonearm can't reach slskd: check its address and the firewall".into()
            }
            Self::Unauthorized => "slskd refused the API key".into(),
            Self::Forbidden => "slskd's API key may only read: this needs a read-write key".into(),
            Self::Failed(0) => "slskd's answer could not be read".into(),
            Self::Failed(status) => format!("slskd answered {status}"),
        }
    }
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct UserTransfers {
    pub username: String,
    pub directories: Vec<Directory>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct Directory {
    pub directory: String,
    pub files: Vec<Transfer>,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct Transfer {
    pub state: String,
    pub size: u64,
    pub bytes_transferred: u64,
}

#[derive(Debug, Default, Clone, Deserialize)]
#[serde(default)]
pub struct Shared {
    pub filename: String,
    pub size: u64,
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct Listing {
    name: String,
    files: Vec<Shared>,
}

pub struct Client {
    api: ApiClient,
}

impl Client {
    pub fn new(url: &str, key: &Secret) -> Option<Self> {
        let checked = tonearm_proto::validate::lidarr_url(url).ok()?;
        let api = ApiClient::new(&checked, key, "X-API-Key", "/api/v0").ok()?;
        Some(Self { api })
    }

    pub async fn downloads(&self) -> Result<Vec<UserTransfers>, Error> {
        let bytes = self.call("GET", "/transfers/downloads", None).await?;
        serde_json::from_slice(&bytes).map_err(|_| Error::Failed(0))
    }

    pub async fn offline(&self, user: &str) -> Option<bool> {
        let path = format!("/users/{}/status", encode(user));
        let bytes = self.call("GET", &path, None).await.ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        Some(v.get("presence")?.as_str()?.eq_ignore_ascii_case("offline"))
    }

    pub async fn folder(&self, user: &str, folder: &str) -> Result<Vec<Shared>, Error> {
        let path = format!("/users/{}/directory", encode(user));
        let bytes = self
            .call("POST", &path, Some(&json!({ "directory": folder })))
            .await?;
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Failed(0))?;
        let list = match v {
            Value::Array(a) => a,
            one => vec![one],
        };
        let mut listings = list
            .into_iter()
            .filter_map(|v| serde_json::from_value::<Listing>(v).ok());
        let listing = listings
            .find(|l| l.name.eq_ignore_ascii_case(folder) || l.name.is_empty())
            .unwrap_or_default();
        Ok(listing.files)
    }

    pub async fn enqueue(&self, user: &str, files: &[Shared]) -> Result<(), Error> {
        let path = format!("/transfers/downloads/{}", encode(user));
        let body: Vec<Value> = files
            .iter()
            .map(|f| json!({"filename": f.filename, "size": f.size}))
            .collect();
        self.call("POST", &path, Some(&Value::Array(body))).await?;
        Ok(())
    }

    async fn call(&self, method: &str, path: &str, body: Option<&Value>) -> Result<Vec<u8>, Error> {
        tokio::time::timeout(TIMEOUT, self.exchange(method, path, body))
            .await
            .map_err(|_| Error::Unreachable)?
    }

    async fn exchange(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Vec<u8>, Error> {
        let bytes = body.map(|v| v.to_string().into_bytes());
        let (status, response) = self
            .api
            .send(method, path, bytes.as_deref())
            .await
            .map_err(|_| Error::Unreachable)?;
        match status {
            200..=299 => response
                .read(MAX_RESPONSE, |_| {})
                .await
                .map_err(|_| Error::Failed(0)),
            401 => Err(Error::Unauthorized),
            403 => Err(Error::Forbidden),
            status => Err(Error::Failed(status)),
        }
    }
}

fn fold(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn has(state: &str, flag: &str) -> bool {
    state.split(", ").any(|f| f == flag)
}

pub fn matching<'a>(
    all: &'a [UserTransfers],
    artist: &str,
    title: &str,
) -> Option<(&'a str, &'a Directory)> {
    let (artist, title) = (fold(artist), fold(title));
    if title.is_empty() {
        return None;
    }
    all.iter()
        .flat_map(|u| u.directories.iter().map(|d| (u.username.as_str(), d)))
        .filter(|(_, d)| {
            let path = fold(&d.directory);
            path.contains(&title) && path.contains(&artist)
        })
        .max_by_key(|(_, d)| rank(d))
}

fn rank(d: &Directory) -> u8 {
    let any = |flag: &str| d.files.iter().any(|f| has(&f.state, flag));
    if any("InProgress") {
        3
    } else if any("Queued") {
        2
    } else if finished(d) {
        1
    } else {
        0
    }
}

pub fn finished(d: &Directory) -> bool {
    !d.files.is_empty() && d.files.iter().all(|f| has(&f.state, "Succeeded"))
}

pub fn words(user: &str, d: &Directory, offline: bool) -> String {
    let any = |flag: &str| d.files.iter().any(|f| has(&f.state, flag));
    let gone = if offline { " \u{b7} user offline" } else { "" };
    match rank(d) {
        3 => {
            let size: u64 = d.files.iter().map(|f| f.size).sum();
            let done: u64 = d.files.iter().map(|f| f.bytes_transferred).sum();
            let pct = done.saturating_mul(100).checked_div(size).unwrap_or(0);
            format!("Soulseek: downloading from {user} \u{b7} {pct} %")
        }
        2 if any("Remotely") => format!("Soulseek: queued remotely at {user}{gone}"),
        2 => format!("Soulseek: queued in slskd, from {user}{gone}"),
        1 => format!("Soulseek: downloaded from {user}, waiting for the import"),
        _ => format!("Soulseek: the transfer from {user} failed{gone}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::FakeHttp;

    fn dir(path: &str, states: &[&str]) -> Directory {
        Directory {
            directory: path.into(),
            files: states
                .iter()
                .map(|s| Transfer {
                    state: (*s).into(),
                    size: 100,
                    bytes_transferred: 40,
                })
                .collect(),
        }
    }

    #[test]
    fn the_album_folder_is_found_and_worded() {
        let all = vec![UserTransfers {
            username: "peer".into(),
            directories: vec![
                dir("Music\\Other\\Thing", &["InProgress"]),
                dir(
                    "Music\\Some Band\\2020 - Night, Wait!",
                    &["Queued, Remotely"],
                ),
            ],
        }];
        let (user, d) = matching(&all, "Some Band", "Night Wait").unwrap();
        assert_eq!(
            words(user, d, true),
            "Soulseek: queued remotely at peer \u{b7} user offline"
        );
        assert!(matching(&all, "Some Band", "Absent").is_none());
        let busy = dir("x", &["InProgress", "Completed, Succeeded"]);
        assert!(words("p", &busy, false).ends_with("40 %"));
        assert!(finished(&dir("x", &["Completed, Succeeded"])));
        assert!(words("p", &dir("x", &["Completed, Errored"]), false).contains("failed"));
    }

    async fn answered(status: u16, body: &'static str) -> Result<Vec<UserTransfers>, Error> {
        let fake = FakeHttp::serve(move |_, _| (status, body.to_owned())).await;
        let key = Secret::new("0123456789abcdef".to_owned());
        Client::new(&format!("http://{}", fake.addr), &key)
            .expect("client")
            .downloads()
            .await
    }

    #[tokio::test]
    async fn downloads_are_read_from_slskds_answer_and_refusals_are_told_apart() {
        let got = answered(200, r#"[{"username": "peer", "directories": []}]"#)
            .await
            .expect("downloads");
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].username, "peer");
        for (status, error) in [
            (401, Error::Unauthorized),
            (403, Error::Forbidden),
            (500, Error::Failed(500)),
        ] {
            assert_eq!(answered(status, "[]").await.unwrap_err(), error);
        }
    }
}
