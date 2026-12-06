//! The station-logo proxy: the server fetches a station's logo once, checks it, keeps it in
//! the state directory and serves it from there, so the browser never contacts the logo's
//! host (the content security policy allows `img-src 'self' data:` and stays that way).
//!
//! The fetch is deliberately small and strict:
//! - the address passes the SSRF text checks ([`ssrf::check_url`]), then the addresses its name
//!   resolves to must all be public ([`ssrf::all_public`]), and the connection goes to exactly
//!   those addresses;
//! - no redirects, no `Content-Encoding`, no chunked bodies (an HTTP/1.0 request, so servers
//!   answer with a plain body), a total time limit, and a size cap;
//! - the bytes must be a PNG, JPEG, WebP or GIF by their first bytes (SVG can carry script and is
//!   refused), whatever `Content-Type` says; the type served is the sniffed one;
//! - a failed fetch is remembered for a while, so a dead logo address is not hammered.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::sync::Semaphore;

use super::ssrf;

/// Largest logo accepted.
pub const MAX_BYTES: usize = 512 * 1024;
/// Connecting, the TLS handshake, the request and the whole body together.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// Longest response head read.
const MAX_HEAD: usize = 16 * 1024;
/// Fetches running at once (a list of stations asks for all its logos together).
const PARALLEL: usize = 4;
/// How long a failed address is not tried again.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// Failed addresses remembered.
const MAX_FAILED: usize = 1024;
/// Folder inside the state directory.
pub const DIR_NAME: &str = "radio-logos";

/// The image formats accepted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Webp,
    Gif,
}

impl Kind {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
        }
    }

    /// The format of `bytes` by its magic bytes; `None` for anything else (SVG, HTML, ...).
    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }

    /// Whether a `Content-Type` header value names one of the accepted formats.
    fn header_matches(value: &str) -> bool {
        let essence = value.split(';').next().unwrap_or_default().trim();
        ["image/png", "image/jpeg", "image/webp", "image/gif"]
            .iter()
            .any(|t| essence.eq_ignore_ascii_case(t))
    }
}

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
    /// Connect here whatever the name resolves to. Tests only: the address text is still
    /// checked, but a fake server on the loopback address could never pass the public check.
    connect_to: Option<SocketAddr>,
    slots: Semaphore,
    failed: Mutex<HashMap<String, Instant>>,
}

impl Logos {
    pub fn new(state_dir: Option<&std::path::Path>, connect_to: Option<SocketAddr>) -> Arc<Self> {
        Arc::new(Self {
            dir: state_dir.map(|d| d.join(DIR_NAME)),
            connect_to,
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
        let parsed = ssrf::check_url(url)?;
        let port = parsed.port.unwrap_or(if parsed.https { 443 } else { 80 });
        let target = self.resolve(&parsed.host, port).await?;
        let tcp = TcpStream::connect(target)
            .await
            .map_err(|e| format!("cannot connect: {e}"))?;
        let host_header = match parsed.port {
            Some(p) if parsed.host.contains(':') => format!("[{}]:{p}", parsed.host),
            None if parsed.host.contains(':') => format!("[{}]", parsed.host),
            Some(p) => format!("{}:{p}", parsed.host),
            None => parsed.host.clone(),
        };
        let request = format!(
            "GET {} HTTP/1.0\r\nHost: {host_header}\r\nAccept: image/png, image/jpeg, image/webp, image/gif\r\n\
             User-Agent: tonearm\r\nConnection: close\r\n\r\n",
            path_and_query(url)
        );
        if parsed.https {
            let name = rustls::pki_types::ServerName::try_from(parsed.host.clone())
                .map_err(|_| "the host name is not valid".to_owned())?;
            let tls = tls_config();
            let stream = tokio_rustls::TlsConnector::from(tls)
                .connect(name, tcp)
                .await
                .map_err(|e| format!("TLS failed: {e}"))?;
            exchange(stream, &request).await
        } else {
            exchange(tcp, &request).await
        }
    }

    /// The address to connect to: one the name resolves to, after every answer was checked.
    async fn resolve(&self, host: &str, port: u16) -> Result<SocketAddr, String> {
        if let Some(addr) = self.connect_to {
            return Ok(addr);
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("cannot resolve the host name: {e}"))?
            .collect();
        let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
        ssrf::all_public(&ips)?;
        addrs
            .first()
            .copied()
            .ok_or_else(|| "no address".to_owned())
    }
}

/// Everything after the authority, without the fragment; `/` when there is nothing.
fn path_and_query(url: &str) -> String {
    let url = url.trim();
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    let rest = &url[after_scheme..];
    let path = rest.find(['/', '?']).map_or("", |i| &rest[i..]);
    let path = path.split('#').next().unwrap_or_default();
    match path {
        "" => "/".to_owned(),
        p if p.starts_with('?') => format!("/{p}"),
        p => p.to_owned(),
    }
}

/// The file name of a logo address in the cache: SHA-256 of the address, in hex.
pub fn cache_key(url: &str) -> String {
    Sha256::digest(url.trim().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            // Deprecated for lacking post-quantum key exchange; irrelevant for fetching a
            // public picture, and the alternative (aws-lc-rs) needs a bigger C toolchain.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map(|b| b.with_root_certificates(roots).with_no_client_auth());
            // The default provider supports the default protocol versions; this cannot fail.
            Arc::new(config.unwrap_or_else(|e| panic!("TLS configuration: {e}")))
        })
        .clone()
}

/// Sends `request`, reads the response and checks it.
async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    request: &str,
) -> Result<Logo, String> {
    stream
        .write_all(request.as_bytes())
        .await
        .map_err(|e| format!("cannot send the request: {e}"))?;
    let mut raw: Vec<u8> = Vec::new();
    let mut buf = [0u8; 8192];
    let head_end = loop {
        if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break i;
        }
        if raw.len() > MAX_HEAD {
            return Err("the response head is too long".into());
        }
        let n = stream
            .read(&mut buf)
            .await
            .map_err(|e| format!("cannot read the response: {e}"))?;
        if n == 0 {
            return Err("the connection closed before the response head".into());
        }
        raw.extend_from_slice(&buf[..n]);
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
    check_head(&head)?;
    let mut body = raw[head_end + 4..].to_vec();
    while body.len() <= MAX_BYTES {
        let n = match stream.read(&mut buf).await {
            Ok(0) => break,
            Ok(n) => n,
            // TLS peers that close without close_notify: what was read is judged by its bytes.
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("cannot read the body: {e}")),
        };
        body.extend_from_slice(&buf[..n]);
    }
    check_body(body)
}

/// The status line and headers: a plain `200` image, not too big, not encoded.
fn check_head(head: &str) -> Result<(), String> {
    let mut lines = head.lines();
    let status = lines.next().unwrap_or_default();
    if status.split_whitespace().nth(1) != Some("200") {
        return Err(format!("the server answered \"{status}\""));
    }
    let mut type_ok = false;
    for line in lines {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        let (k, v) = (k.trim().to_ascii_lowercase(), v.trim());
        match k.as_str() {
            "content-type" => type_ok = Kind::header_matches(v),
            "content-length" if v.parse::<usize>().is_ok_and(|n| n > MAX_BYTES) => {
                return Err("the logo is too big".into());
            }
            "content-encoding" if !v.eq_ignore_ascii_case("identity") => {
                return Err("the response is encoded".into());
            }
            "transfer-encoding" => return Err("the response is chunked".into()),
            _ => {}
        }
    }
    if type_ok {
        Ok(())
    } else {
        Err("the content type is not png, jpeg, webp or gif".into())
    }
}

/// The body: within the cap and an image by its first bytes.
fn check_body(body: Vec<u8>) -> Result<Logo, String> {
    if body.len() > MAX_BYTES {
        return Err("the logo is too big".into());
    }
    let kind = Kind::sniff(&body).ok_or("the bytes are not a png, jpeg, webp or gif image")?;
    Ok(Logo { kind, bytes: body })
}

#[cfg(test)]
mod tests {
    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

    #[test]
    fn the_four_formats_are_told_apart_by_their_first_bytes() {
        assert_eq!(Kind::sniff(PNG), Some(Kind::Png));
        assert_eq!(Kind::sniff(&[0xff, 0xd8, 0xff, 0xe0, 0]), Some(Kind::Jpeg));
        assert_eq!(Kind::sniff(b"GIF89a\x01\0"), Some(Kind::Gif));
        assert_eq!(Kind::sniff(b"GIF87a\x01\0"), Some(Kind::Gif));
        assert_eq!(Kind::sniff(b"RIFF\x10\0\0\0WEBPVP8 "), Some(Kind::Webp));
    }

    #[test]
    fn everything_else_is_refused() {
        for bad in [
            &b""[..],
            b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>",
            b"<?xml version=\"1.0\"?><svg/>",
            b"<!DOCTYPE html><html></html>",
            b"RIFF\x10\0\0\0WAVEfmt ",
            b"RIFF\x10\0\0",
            b"\x89PNG",
            b"GIF90a",
            b"%PDF-1.7",
        ] {
            assert_eq!(Kind::sniff(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_header_must_name_an_accepted_type_but_never_decides_alone() {
        assert!(Kind::header_matches("image/webp"));
        assert!(Kind::header_matches("IMAGE/PNG; charset=binary"));
        assert!(!Kind::header_matches("image/svg+xml"));
        assert!(!Kind::header_matches("text/html"));
        assert!(!Kind::header_matches(""));
        // Right header, wrong bytes.
        assert!(check_body(b"<svg onload=alert(1)>".to_vec()).is_err());
        // Right bytes pass, and the served type is the sniffed one.
        assert_eq!(check_body(PNG.to_vec()).unwrap().kind, Kind::Png);
    }

    #[test]
    fn the_size_cap_applies_to_the_header_and_the_body() {
        let head = |extra: &str| format!("HTTP/1.0 200 OK\r\nContent-Type: image/png\r\n{extra}");
        assert!(check_head(&head("Content-Length: 1000")).is_ok());
        assert!(check_head(&head(&format!("Content-Length: {}", MAX_BYTES + 1))).is_err());
        let mut big = PNG.to_vec();
        big.resize(MAX_BYTES + 1, 0);
        assert!(check_body(big).is_err());
        let mut exact = PNG.to_vec();
        exact.resize(MAX_BYTES, 0);
        assert!(check_body(exact).is_ok());
    }

    #[test]
    fn only_a_plain_200_image_response_passes() {
        assert!(check_head("HTTP/1.1 200 OK\r\nContent-Type: image/gif").is_ok());
        assert!(
            check_head(
                "HTTP/1.1 301 Moved\r\nLocation: http://x.example/\r\nContent-Type: image/gif"
            )
            .is_err()
        );
        assert!(check_head("HTTP/1.1 404 Not Found\r\nContent-Type: image/png").is_err());
        assert!(check_head("HTTP/1.1 200 OK\r\nContent-Type: image/svg+xml").is_err());
        assert!(check_head("HTTP/1.1 200 OK").is_err());
        assert!(
            check_head("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Encoding: gzip")
                .is_err()
        );
        assert!(
            check_head("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nTransfer-Encoding: chunked")
                .is_err()
        );
    }

    #[test]
    fn the_request_path_keeps_the_query_and_drops_the_fragment() {
        assert_eq!(path_and_query("https://img.example.com"), "/");
        assert_eq!(
            path_and_query("https://img.example.com/a/b.webp"),
            "/a/b.webp"
        );
        assert_eq!(
            path_and_query("https://img.example.com/a.png?x=1#f"),
            "/a.png?x=1"
        );
        assert_eq!(path_and_query("https://img.example.com?x=1"), "/?x=1");
        assert_eq!(
            path_and_query("http://[2606:4700::1111]:80/l.png"),
            "/l.png"
        );
    }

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
