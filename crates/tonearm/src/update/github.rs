use std::net::SocketAddr;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tonearm_proto::update::{Release, Version};

use super::{SUMS, asset_name};
use crate::net::http::{self as net, Target};

pub const MAX_REDIRECTS: usize = 5;
pub const MAX_LIST_BYTES: usize = 2 * 1024 * 1024;
pub const MAX_NOTES: usize = 20_000;
const CUT: &str = "\n\nThe rest is on this version's page on GitHub.";
pub const PER_PAGE: usize = 30;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Listed {
    pub release: Release,
    #[serde(default)]
    pub notes: Option<String>,
    pub assets: Option<Assets>,
}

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

fn shown(body: &str) -> String {
    let body = body.trim();
    let Some((end, _)) = body.char_indices().nth(MAX_NOTES) else {
        return body.to_owned();
    };
    let kept = &body[..end];
    let kept = kept.rfind('\n').map_or(kept, |line| &kept[..line]);
    format!("{}{CUT}", kept.trim_end())
}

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
        let notes = shown(&r.body.unwrap_or_default());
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
                prerelease: r.prerelease || parsed.pre.is_some(),
                installable: assets.is_some(),
            },
            notes: Some(notes),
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

#[derive(Debug, Clone)]
pub struct Client {
    pub api_url: String,
    pub connect_to: Option<SocketAddr>,
}

pub struct Fetched {
    pub status: u16,
    pub etag: Option<String>,
    pub body: Vec<u8>,
}

impl Client {
    fn custom_origin(&self) -> Option<(bool, String, u16)> {
        let t = Target::parse(&self.api_url).ok()?;
        (t.host != "api.github.com").then(|| (t.https, t.host.clone(), t.port()))
    }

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
                    && crate::net::ssrf::host_refusal(&t.host).is_none()))
    }

    async fn address(&self, t: &Target) -> Result<SocketAddr, String> {
        if let Some(a) = self.connect_to {
            return Ok(a);
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((t.host.as_str(), t.port()))
            .await
            .map_err(|e| format!("cannot resolve {}: {e}", t.host))?
            .collect();
        if self.custom_origin().is_none_or(|(_, h, _)| h != t.host) {
            let ips: Vec<_> = addrs.iter().map(SocketAddr::ip).collect();
            crate::net::ssrf::all_public(&ips)?;
        }
        addrs
            .first()
            .copied()
            .ok_or_else(|| "no address".to_owned())
    }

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
        assert_eq!(list[1].notes.as_deref(), Some("Notes for v0.2.0"));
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
    fn long_notes_are_kept_whole_and_endless_ones_end_at_a_line() {
        let line = format!("- {}\n", "\u{e9}".repeat(96));
        let long = line.repeat(150);
        assert_eq!(shown(&long), long.trim(), "long notes are whole");
        let cut = shown(&line.repeat(250));
        let (kept, said) = cut.split_once("\n\n").unwrap();
        assert!(kept.lines().all(|l| l == line.trim()), "no half line");
        assert_eq!(kept.lines().count(), 202);
        assert_eq!(said, "The rest is on this version's page on GitHub.");
        assert!(shown(&"a".repeat(30_000)).starts_with(&"a".repeat(20_000)));
    }

    #[tokio::test]
    async fn a_long_signed_redirect_is_followed() {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for answer in [
                format!(
                    "HTTP/1.1 302 Found\r\nLocation: /asset?sig={}\r\nContent-Length: 0\r\n\r\n",
                    "a".repeat(3000)
                ),
                "HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok".to_owned(),
            ] {
                let (mut s, _) = listener.accept().await.unwrap();
                let mut seen = Vec::new();
                let mut buf = [0u8; 1024];
                while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
                    let n = s.read(&mut buf).await.unwrap();
                    if n == 0 {
                        break;
                    }
                    seen.extend_from_slice(&buf[..n]);
                }
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        let c = Client {
            api_url: format!("http://{addr}/releases"),
            connect_to: None,
        };
        let got = c
            .get(
                &format!("http://{addr}/download"),
                &[],
                100,
                Duration::from_secs(5),
                |_, _| {},
            )
            .await
            .map(|f| f.body);
        assert_eq!(got, Ok(b"ok".to_vec()));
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
