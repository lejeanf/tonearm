//! The little Tonearm asks of slskd (API v0): its downloads, and for a folder the user names,
//! what is in it and to download it. The same address rules as the Lidarr client: only the
//! saved address, which may be on the local network, and no redirects.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use serde::Deserialize;
use serde_json::{Value, json};
use tonearm_proto::validate::is_forbidden_lidarr_ip;

use crate::net::fetch::encode;
use crate::net::http::{Target, Version, request};
use crate::secrets::Secret;

const TIMEOUT: Duration = Duration::from_secs(20);
const MAX_RESPONSE: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Unreachable,
    /// 401: the key is wrong.
    Unauthorized,
    /// 403: the key's role does not allow this.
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
    /// Flags joined with ", ", such as "Queued, Remotely" or "Completed, Succeeded".
    pub state: String,
    pub size: u64,
    pub bytes_transferred: u64,
}

/// A file of a folder a user shares.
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
    target: Target,
    base: String,
    key: Secret,
}

impl Client {
    pub fn new(url: &str, key: &Secret) -> Option<Self> {
        let checked = tonearm_proto::validate::lidarr_url(url).ok()?;
        let target = Target::parse(&checked).ok()?;
        Some(Self {
            base: target.path.trim_end_matches('/').to_owned(),
            target,
            key: key.clone(),
        })
    }

    pub async fn downloads(&self) -> Result<Vec<UserTransfers>, Error> {
        let bytes = self.call("GET", "/transfers/downloads", None).await?;
        serde_json::from_slice(&bytes).map_err(|_| Error::Failed(0))
    }

    /// Whether the user is offline. Needs a read-write key: `None` when slskd does not say.
    pub async fn offline(&self, user: &str) -> Option<bool> {
        let path = format!("/users/{}/status", encode(user));
        let bytes = self.call("GET", &path, None).await.ok()?;
        let v: Value = serde_json::from_slice(&bytes).ok()?;
        Some(v.get("presence")?.as_str()?.eq_ignore_ascii_case("offline"))
    }

    /// The files directly in `folder` of what `user` shares.
    pub async fn folder(&self, user: &str, folder: &str) -> Result<Vec<Shared>, Error> {
        let path = format!("/users/{}/directory", encode(user));
        let bytes = self
            .call("POST", &path, Some(&json!({ "directory": folder })))
            .await?;
        let v: Value = serde_json::from_slice(&bytes).map_err(|_| Error::Failed(0))?;
        // Older slskd answers with one directory instead of a list.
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

    /// Queues files (full remote paths) of `user` for download.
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
        let mut target = self.target.clone();
        target.path = format!("{}/api/v0{path}", self.base);
        let port = target.port();
        let addrs: Vec<SocketAddr> = match target.host.parse::<IpAddr>() {
            Ok(ip) => vec![SocketAddr::new(ip, port)],
            Err(_) => tokio::net::lookup_host((target.host.as_str(), port))
                .await
                .map_err(|_| Error::Unreachable)?
                .collect(),
        };
        if addrs.iter().any(|a| is_forbidden_lidarr_ip(a.ip())) {
            return Err(Error::Unreachable);
        }
        let addr = addrs.first().copied().ok_or(Error::Unreachable)?;
        let bytes = body.map(|v| v.to_string().into_bytes());
        let mut headers = vec![
            ("X-API-Key", self.key.expose()),
            ("Accept", "application/json"),
        ];
        if bytes.is_some() {
            headers.push(("Content-Type", "application/json"));
        }
        let (head, response) = request(
            addr,
            &target,
            method,
            Version::Http11,
            &headers,
            bytes.as_deref(),
        )
        .await
        .map_err(|_| Error::Unreachable)?;
        match head.status {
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

/// Letters and digits only, lowercase: how folder names are compared with album names.
fn fold(s: &str) -> String {
    s.chars()
        .filter(|c| c.is_alphanumeric())
        .flat_map(char::to_lowercase)
        .collect()
}

pub fn has(state: &str, flag: &str) -> bool {
    state.split(", ").any(|f| f == flag)
}

/// The best-placed download whose folder names the artist and the album.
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

/// The folder's transfers in a few words.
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
}
