//! The release list (GitHub REST API) and the downloads, over [`crate::net`].
//!
//! Only GitHub is contacted: `api.github.com`, `github.com` and its download hosts
//! (`*.githubusercontent.com`), over https, at public addresses; or the operator's own
//! `[update] api_url` origin (a mirror, or the fake server of the tests). Redirects are
//! followed (a release download always redirects) only to those hosts, at most
//! [`MAX_REDIRECTS`] times.

use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tonearm_proto::update::{Release, Version};

use super::{SUMS, asset_name};
use crate::net::http::{self as net, Target};

/// Redirects followed per request.
pub const MAX_REDIRECTS: usize = 5;
/// The largest release list accepted.
pub const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
/// Characters of release notes kept.
pub const MAX_NOTES: usize = 1500;
/// Releases listed (the newest).
pub const PER_PAGE: usize = 30;

/// A release and where its files are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub release: Release,
    pub assets: Option<Assets>,
}

/// The download addresses of the four release files.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Assets {
    pub binary: String,
    pub binary_sig: String,
    pub sums: String,
    pub sums_sig: String,
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

/// The releases in a GitHub API answer, newest first by SemVer. Drafts, tags that are not
/// `vX.Y.Z[-pre]` and duplicates are dropped.
pub fn parse_list(json: &[u8]) -> Result<Vec<Listed>, String> {
    let raw: Vec<GhRelease> =
        serde_json::from_slice(json).map_err(|_| "GitHub sent an unexpected answer".to_owned())?;
    let mut out: Vec<Listed> = Vec::new();
    for r in raw {
        if r.draft {
            continue;
        }
        let Some(version) = r.tag_name.strip_prefix('v') else {
            continue;
        };
        let Some(parsed) = Version::parse(version) else {
            continue;
        };
        if out.iter().any(|l| l.release.version == version) {
            continue;
        }
        let find = |name: &str| {
            r.assets
                .iter()
                .find(|a| a.name == name)
                .map(|a| a.browser_download_url.clone())
        };
        let bin = asset_name(version);
        let assets = (|| {
            Some(Assets {
                binary: find(&bin)?,
                binary_sig: find(&format!("{bin}.minisig"))?,
                sums: find(SUMS)?,
                sums_sig: find(&format!("{SUMS}.minisig"))?,
            })
        })();
        let notes: String = r.body.unwrap_or_default().chars().take(MAX_NOTES).collect();
        let date = r
            .published_at
            .as_deref()
            .and_then(|d| d.get(..10))
            .filter(|d| d.bytes().all(|b| b.is_ascii_digit() || b == b'-'))
            .unwrap_or_default()
            .to_owned();
        out.push(Listed {
            release: Release {
                version: version.to_owned(),
                date,
                // A version with a pre-release part is one, whatever the flag says.
                prerelease: r.prerelease || parsed.pre.is_some(),
                notes: notes.trim().to_owned(),
                installable: assets.is_some(),
            },
            assets,
        });
    }
    out.sort_by(|a, b| {
        let va = Version::parse(&a.release.version);
        let vb = Version::parse(&b.release.version);
        match (va, vb) {
            (Some(a), Some(b)) => b.precedence(&a),
            _ => std::cmp::Ordering::Equal,
        }
    });
    Ok(out)
}

/// Where the client may connect.
#[derive(Debug, Clone)]
pub struct Client {
    /// The release list address.
    pub api_url: String,
    /// Tests only: connect here whatever the host name.
    pub connect_to: Option<SocketAddr>,
}

/// An answer after redirects.
pub struct Fetched {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

impl Client {
    /// The operator's API origin (`scheme://host:port`), when it is not GitHub's own.
    fn custom_origin(&self) -> Option<(bool, String, u16)> {
        let t = Target::parse(&self.api_url).ok()?;
        (t.host != "api.github.com").then(|| (t.https, t.host.clone(), t.port()))
    }

    /// Whether `t` is a host this client may contact.
    fn allowed(&self, t: &Target) -> bool {
        if let Some((https, host, port)) = self.custom_origin()
            && t.https == https
            && t.host == host
            && t.port() == port
        {
            return true;
        }
        t.https
            && t.explicit_port.is_none_or(|p| p == 443)
            && (t.host == "api.github.com"
                || t.host == "github.com"
                || (t.host.ends_with(".githubusercontent.com")
                    && crate::radio::ssrf::host_refusal(&t.host).is_none()))
    }

    async fn address(&self, t: &Target) -> Result<SocketAddr, String> {
        if let Some(a) = self.connect_to {
            return Ok(a);
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((t.host.as_str(), t.port()))
            .await
            .map_err(|e| format!("cannot resolve {}: {e}", t.host))?
            .collect();
        // GitHub is on the internet: a name answering with a local address is refused (a
        // mirror the operator configured is theirs to place).
        if self.custom_origin().is_none_or(|(_, h, _)| h != t.host) {
            let ips: Vec<_> = addrs.iter().map(SocketAddr::ip).collect();
            crate::radio::ssrf::all_public(&ips)?;
        }
        addrs
            .first()
            .copied()
            .ok_or_else(|| "no address".to_owned())
    }

    /// GET `url` (following allowed redirects), refusing bodies over `max`. A `304` (with an
    /// `If-None-Match` header) comes back with an empty body.
    pub async fn get(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        max: usize,
        timeout: Duration,
        progress: impl FnMut(u64, u64),
    ) -> Result<Fetched, String> {
        tokio::time::timeout(timeout, self.get_inner(url, headers, max, progress))
            .await
            .map_err(|_| "the download timed out".to_owned())?
    }

    async fn get_inner(
        &self,
        url: &str,
        headers: &[(&str, &str)],
        max: usize,
        mut progress: impl FnMut(u64, u64),
    ) -> Result<Fetched, String> {
        let mut url = url.to_owned();
        for _ in 0..=MAX_REDIRECTS {
            let target = Target::parse(&url)?;
            if !self.allowed(&target) {
                return Err(format!("refusing to contact {}", target.host));
            }
            let addr = self.address(&target).await?;
            let (head, body) = net::get(addr, &target, net::Version::Http11, headers).await?;
            match head.status {
                301 | 302 | 303 | 307 | 308 => {
                    let next = head
                        .get("location")
                        .ok_or("a redirect without a Location")?
                        .to_owned();
                    url = if next.starts_with('/') {
                        // Same origin, as browsers resolve it.
                        let scheme = if target.https { "https" } else { "http" };
                        format!("{scheme}://{}{next}", target.host_header())
                    } else {
                        next
                    };
                    continue;
                }
                304 => {
                    return Ok(Fetched {
                        status: 304,
                        etag: head.get("etag").map(str::to_owned),
                        body: Vec::new(),
                    });
                }
                200 => {
                    let total = head.content_length().unwrap_or(0);
                    let etag = head.get("etag").map(str::to_owned);
                    let body = body.read(max, |n| progress(n, total)).await?;
                    return Ok(Fetched {
                        status: 200,
                        etag,
                        body,
                    });
                }
                403 | 429 => {
                    return Err(
                        "GitHub is limiting requests from this address; try again later".into(),
                    );
                }
                404 => return Err("not found on GitHub".into()),
                s => return Err(format!("GitHub answered HTTP {s}")),
            }
        }
        Err("too many redirects".into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gh(tag: &str, pre: bool, draft: bool, files: &[&str]) -> serde_json::Value {
        serde_json::json!({
            "tag_name": tag,
            "prerelease": pre,
            "draft": draft,
            "published_at": "2026-12-06T10:00:00Z",
            "body": "Notes for ".to_owned() + tag,
            "assets": files.iter().map(|f| serde_json::json!({
                "name": f,
                "browser_download_url": format!("https://github.com/lejeanf/tonearm/releases/download/{tag}/{f}"),
            })).collect::<Vec<_>>(),
        })
    }

    fn full(v: &str) -> Vec<String> {
        let b = asset_name(v);
        vec![
            b.clone(),
            format!("{b}.minisig"),
            SUMS.into(),
            format!("{SUMS}.minisig"),
        ]
    }

    #[test]
    fn the_list_is_sorted_filtered_and_marks_installable_releases() {
        let f2 = full("0.2.0");
        let f3 = full("0.3.0-rc.1");
        let f1 = full("0.1.0");
        let json = serde_json::json!([
            gh(
                "v0.2.0",
                false,
                false,
                &f2.iter().map(String::as_str).collect::<Vec<_>>()
            ),
            gh(
                "v0.3.0-rc.1",
                false,
                false,
                &f3.iter().map(String::as_str).collect::<Vec<_>>()
            ),
            gh(
                "v0.1.0",
                false,
                false,
                &f1[..2].iter().map(String::as_str).collect::<Vec<_>>()
            ),
            gh("v9.9.9", false, true, &[]),
            gh("nightly", true, false, &[]),
            gh("v0.2.0", false, false, &[]),
        ]);
        let list = parse_list(json.to_string().as_bytes()).unwrap();
        let versions: Vec<_> = list.iter().map(|l| l.release.version.as_str()).collect();
        assert_eq!(versions, ["0.3.0-rc.1", "0.2.0", "0.1.0"]);
        assert!(list[0].release.prerelease, "a pre-release by its version");
        assert!(list[1].release.installable && !list[2].release.installable);
        assert_eq!(list[1].release.date, "2026-12-06");
        assert_eq!(list[1].release.notes, "Notes for v0.2.0");
        assert!(
            list[1]
                .assets
                .as_ref()
                .unwrap()
                .binary
                .ends_with(&asset_name("0.2.0"))
        );
        assert!(parse_list(b"{\"message\":\"Not Found\"}").is_err());
    }

    #[test]
    fn only_github_or_the_configured_origin_may_be_contacted() {
        let c = Client {
            api_url: super::super::DEFAULT_API_URL.into(),
            connect_to: None,
        };
        let ok = |u: &str| c.allowed(&Target::parse(u).unwrap());
        assert!(ok("https://api.github.com/repos/x"));
        assert!(ok(
            "https://github.com/lejeanf/tonearm/releases/download/v1/x"
        ));
        assert!(ok("https://release-assets.githubusercontent.com/x"));
        assert!(!ok("http://github.com/x"));
        assert!(!ok("https://github.com:8443/x"));
        assert!(!ok("https://evil.example.com/x"));
        assert!(!ok("https://githubusercontent.com.evil.example/x"));
        assert!(!ok("http://127.0.0.1:8080/x"));
        let mirror = Client {
            api_url: "http://127.0.0.1:9000/releases".into(),
            connect_to: None,
        };
        assert!(mirror.allowed(&Target::parse("http://127.0.0.1:9000/dl/x").unwrap()));
        assert!(!mirror.allowed(&Target::parse("http://127.0.0.1:9001/dl/x").unwrap()));
    }
}
