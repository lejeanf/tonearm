use crate::util::{clip, lock};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::net::http::Target;
use crate::net::ssrf;

pub const USER_AGENT: &str = concat!(
    "Tonearm/",
    env!("CARGO_PKG_VERSION"),
    " ( https://github.com/lejeanf/tonearm )"
);
const MAX_HEAD: usize = 16 * 1024;
const TRUNCATE_PATIENCE: Duration = Duration::from_secs(3);
const PACE_FORGET: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Webp,
    Gif,
    Ico,
}

impl Kind {
    pub fn content_type(self) -> &'static str {
        match self {
            Self::Png => "image/png",
            Self::Jpeg => "image/jpeg",
            Self::Webp => "image/webp",
            Self::Gif => "image/gif",
            Self::Ico => "image/x-icon",
        }
    }

    pub fn sniff(bytes: &[u8]) -> Option<Self> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Some(Self::Png)
        } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
            Some(Self::Jpeg)
        } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
            Some(Self::Gif)
        } else if bytes.len() >= 12 && &bytes[..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else if bytes.len() >= 6 && bytes[..4] == [0, 0, 1, 0] && bytes[4..6] != [0, 0] {
            Some(Self::Ico)
        } else {
            None
        }
    }

    pub fn from_header(value: &str) -> Option<Self> {
        let essence = value.split(';').next().unwrap_or_default().trim();
        if essence.eq_ignore_ascii_case("image/vnd.microsoft.icon") {
            return Some(Self::Ico);
        }
        [Self::Png, Self::Jpeg, Self::Webp, Self::Gif, Self::Ico]
            .into_iter()
            .find(|k| essence.eq_ignore_ascii_case(k.content_type()))
    }
}

#[derive(Debug, Clone)]
pub struct Request<'a> {
    pub url: &'a str,
    pub accept: &'a str,
    pub max_bytes: usize,
    pub redirects: u8,
    pub images: Option<&'a [Kind]>,
    pub timeout: Duration,
    pub pace: Option<Duration>,
    pub headers: &'a [(&'a str, &'a str)],
    pub truncate: bool,
    pub trusted: bool,
}

impl<'a> Request<'a> {
    pub fn image(url: &'a str, kinds: &'a [Kind], max_bytes: usize, timeout: Duration) -> Self {
        Self {
            url,
            accept: "image/png, image/jpeg, image/webp, image/gif",
            max_bytes,
            redirects: 0,
            images: Some(kinds),
            timeout,
            pace: None,
            headers: &[],
            truncate: false,
            trusted: false,
        }
    }

    pub fn json(url: &'a str, max_bytes: usize, timeout: Duration) -> Self {
        Self {
            url,
            accept: "application/json",
            max_bytes,
            redirects: 0,
            images: None,
            timeout,
            pace: None,
            headers: &[],
            truncate: false,
            trusted: false,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Fetched {
    pub url: String,
    pub kind: Option<Kind>,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Fetched {
    pub fn json<T: serde::de::DeserializeOwned>(&self) -> Result<T, String> {
        serde_json::from_slice(&self.body).map_err(|_| "the answer is not valid JSON".to_owned())
    }

    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

const OPEN_STEP: Duration = Duration::from_secs(60);

pub struct Fetcher {
    connect_to: Option<SocketAddr>,
    next_slot: Mutex<HashMap<String, Instant>>,
    hosts: Option<&'static [&'static str]>,
}

impl std::fmt::Debug for Fetcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Fetcher").finish_non_exhaustive()
    }
}

impl Fetcher {
    pub fn new(connect_to: Option<SocketAddr>) -> Arc<Self> {
        Arc::new(Self {
            connect_to,
            next_slot: Mutex::new(HashMap::new()),
            hosts: None,
        })
    }

    pub fn restricted(connect_to: Option<SocketAddr>, hosts: &'static [&'static str]) -> Arc<Self> {
        Arc::new(Self {
            connect_to,
            next_slot: Mutex::new(HashMap::new()),
            hosts: Some(hosts),
        })
    }

    pub fn allows(&self, url: &str) -> bool {
        ssrf::check_url(url, true).is_ok_and(|p| self.host_allowed(&p).is_ok())
    }

    fn host_allowed(&self, parsed: &Target) -> Result<(), String> {
        let Some(hosts) = self.hosts else {
            return Ok(());
        };
        if !parsed.https && self.connect_to.is_none() {
            return Err("only https addresses are fetched here".into());
        }
        let host = parsed.host.trim_end_matches('.');
        let ok = hosts
            .iter()
            .any(|h| host == *h || host.strip_suffix(h).is_some_and(|p| p.ends_with('.')));
        if ok {
            Ok(())
        } else {
            Err("that host is not on the list of hosts fetched from".into())
        }
    }

    pub async fn get_patiently(&self, req: &Request<'_>) -> Result<Fetched, String> {
        for wait in BACKOFF {
            match self.get(req).await {
                Err(e) if asked_to_wait(&e) => tokio::time::sleep(Duration::from_secs(*wait)).await,
                other => return other,
            }
        }
        self.get(req).await
    }

    pub async fn get_json_patiently(&self, req: &Request<'_>) -> Result<serde_json::Value, String> {
        self.get_patiently(req).await?.json()
    }

    pub async fn get(&self, req: &Request<'_>) -> Result<Fetched, String> {
        let mut url = req.url.trim().to_owned();
        let mut hops = 0u8;
        let redirects = if req.trusted { 0 } else { req.redirects };
        loop {
            let parsed = ssrf::check_url(&url, !req.trusted)?;
            self.host_allowed(&parsed)?;
            if let Some(gap) = req.pace {
                self.pace(&parsed.host, gap).await;
            }
            let answer = tokio::time::timeout(req.timeout, self.hop(&url, &parsed, req))
                .await
                .map_err(|_| TOO_LONG.to_owned())??;
            match answer {
                Hop::Done(fetched) => return Ok(fetched),
                Hop::Redirect(location) => {
                    if hops >= redirects {
                        return Err(if redirects == 0 {
                            "the server answered with a redirect".into()
                        } else {
                            "too many redirects".into()
                        });
                    }
                    hops += 1;
                    let mut next = join_url(&url, &location)?;
                    if self.hosts.is_some()
                        && self.connect_to.is_none()
                        && next.len() > 7
                        && next[..7].eq_ignore_ascii_case("http://")
                    {
                        next = format!("https://{}", &next[7..]);
                    }
                    if parsed.https && !next.to_ascii_lowercase().starts_with("https://") {
                        return Err("a redirect from https to http was refused".into());
                    }
                    url = next;
                }
            }
        }
    }

    pub async fn download<W: AsyncWrite + Unpin>(
        &self,
        url: &str,
        out: &mut W,
        max: u64,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, String> {
        let (_, body) = self.open(url, None).await?;
        body.copy_to(out, max, OPEN_STEP, progress).await
    }

    pub async fn open(
        &self,
        url: &str,
        range: Option<&str>,
    ) -> Result<(crate::net::http::Head, crate::net::http::Body), String> {
        let mut url = url.trim().to_owned();
        let mut headers = vec![("Accept", "*/*")];
        if let Some(range) = range {
            headers.push(("Range", range));
        }
        for _ in 0..=5 {
            let target = ssrf::check_url(&url, true)?;
            if !target.https && self.connect_to.is_none() {
                return Err("only https addresses are downloaded".into());
            }
            self.host_allowed(&target)?;
            let addr = self.resolve(&target.host, target.port(), false).await?;
            let (head, body) = tokio::time::timeout(
                OPEN_STEP,
                crate::net::http::get(addr, &target, crate::net::http::Version::Http11, &headers),
            )
            .await
            .map_err(|_| TOO_LONG.to_owned())??;
            match head.status {
                200 => return Ok((head, body)),
                206 if range.is_some() => return Ok((head, body)),
                301 | 302 | 303 | 307 | 308 => {
                    url = join_url(&url, head.get("location").unwrap_or_default())?;
                }
                status => return Err(format!("{ANSWERED}{status}")),
            }
        }
        Err("too many redirects".into())
    }

    async fn pace(&self, host: &str, gap: Duration) {
        let wait = {
            let mut slots = lock(&self.next_slot);
            let now = Instant::now();
            if slots.len() > 256 {
                slots.retain(|_, t| *t + PACE_FORGET > now);
            }
            let start = slots.get(host).copied().unwrap_or(now).max(now);
            slots.insert(host.to_owned(), start + gap);
            start - now
        };
        if !wait.is_zero() {
            tokio::time::sleep(wait).await;
        }
    }

    async fn hop(&self, url: &str, parsed: &Target, req: &Request<'_>) -> Result<Hop, String> {
        let addr = self
            .resolve(&parsed.host, parsed.port(), req.trusted)
            .await?;
        let tcp = TcpStream::connect(addr)
            .await
            .map_err(|e| format!("cannot connect: {e}"))?;
        let request = request_text(parsed, req)?;
        let raw = if parsed.https {
            let name = rustls::pki_types::ServerName::try_from(parsed.host.clone())
                .map_err(|_| "the host name is not valid".to_owned())?;
            let stream = tokio_rustls::TlsConnector::from(tls_config())
                .connect(name, tcp)
                .await
                .map_err(|e| format!("TLS failed: {e}"))?;
            exchange(stream, &request, req).await?
        } else {
            exchange(tcp, &request, req).await?
        };
        judge(url, raw, req)
    }

    async fn resolve(&self, host: &str, port: u16, trusted: bool) -> Result<SocketAddr, String> {
        if let Some(addr) = self.connect_to {
            return Ok(addr);
        }
        let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host, port))
            .await
            .map_err(|e| format!("cannot resolve the host name: {e}"))?
            .collect();
        let ips: Vec<IpAddr> = addrs.iter().map(SocketAddr::ip).collect();
        if !trusted {
            ssrf::all_public(&ips)?;
        }
        addrs
            .first()
            .copied()
            .ok_or_else(|| "no address".to_owned())
    }
}

enum Hop {
    Done(Fetched),
    Redirect(String),
}

struct Raw {
    head: String,
    body: Vec<u8>,
}

fn request_text(target: &Target, req: &Request<'_>) -> Result<String, String> {
    let mut text = format!(
        "GET {} HTTP/1.0\r\nHost: {}\r\nAccept: {}\r\nUser-Agent: {USER_AGENT}\r\n",
        target.path,
        target.host_header(),
        req.accept
    );
    for (name, value) in req.headers {
        let clean = |s: &str| s.bytes().all(|b| (0x20..0x7f).contains(&b));
        if !clean(name) || !clean(value) || name.contains(':') {
            return Err("a request header is not valid".into());
        }
        text.push_str(&format!("{name}: {value}\r\n"));
    }
    text.push_str("Connection: close\r\n\r\n");
    Ok(text)
}

pub fn origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    let end = url[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| after_scheme + i);
    &url[..end]
}

pub fn join_url(base: &str, location: &str) -> Result<String, String> {
    let loc = location.trim();
    if loc.is_empty() {
        return Err("the redirect has no address".into());
    }
    let lower = loc.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Ok(loc.to_owned());
    }
    if let Some(rest) = loc.strip_prefix("//") {
        let scheme = if base.to_ascii_lowercase().starts_with("https://") {
            "https"
        } else {
            "http"
        };
        return Ok(format!("{scheme}://{rest}"));
    }
    if lower.contains("://") || lower.starts_with("javascript:") || lower.starts_with("data:") {
        return Err("the redirect address is not http or https".into());
    }
    let origin = origin(base);
    if loc.starts_with('/') {
        return Ok(format!("{origin}{loc}"));
    }
    let path = Target::parse(base)?.path;
    let path = path.split('?').next().unwrap_or("/");
    let dir = &path[..path.rfind('/').map_or(0, |i| i + 1)];
    let dir = if dir.is_empty() { "/" } else { dir };
    Ok(format!("{origin}{dir}{loc}"))
}

pub(crate) fn tls_config() -> Arc<rustls::ClientConfig> {
    static CONFIG: OnceLock<Arc<rustls::ClientConfig>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .map(|b| b.with_root_certificates(roots).with_no_client_auth());
            Arc::new(config.unwrap_or_else(|e| panic!("TLS configuration: {e}")))
        })
        .clone()
}

async fn exchange<S: AsyncRead + AsyncWrite + Unpin>(
    mut stream: S,
    request: &str,
    req: &Request<'_>,
) -> Result<Raw, String> {
    let max = req.max_bytes;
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
    check_head(&head, if req.truncate { usize::MAX } else { max })?;
    let mut body = raw[head_end + 4..].to_vec();
    let status = status_of(&head);
    if (300..400).contains(&status) {
        return Ok(Raw { head, body });
    }
    let deadline = Instant::now() + TRUNCATE_PATIENCE;
    while body.len() <= max {
        if req.truncate && body.len() >= max {
            break;
        }
        let read = if req.truncate {
            match tokio::time::timeout_at(deadline, stream.read(&mut buf)).await {
                Ok(r) => r,
                Err(_) => break,
            }
        } else {
            stream.read(&mut buf).await
        };
        let n = match read {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(e) => return Err(format!("cannot read the body: {e}")),
        };
        body.extend_from_slice(&buf[..n]);
    }
    if req.truncate {
        body.truncate(max);
    }
    Ok(Raw { head, body })
}

const ANSWERED: &str = "the server answered with error ";

const TOO_LONG: &str = "the server took too long to answer";

const BACKOFF: &[u64] = if cfg!(test) { &[0] } else { &[2, 5, 15] };

fn asked_to_wait(error: &str) -> bool {
    matches!(status_in(error), Some(503 | 429))
}

pub fn is_busy(error: &str) -> bool {
    asked_to_wait(error) || error == TOO_LONG
}

pub fn plain(source: &str, error: &str) -> String {
    if is_busy(error) {
        format!("{source}{BUSY}: try again in a moment")
    } else {
        format!("{source}: {error}")
    }
}

pub const BUSY: &str = " is busy";

pub fn status_in(error: &str) -> Option<u16> {
    error
        .strip_prefix(ANSWERED)?
        .parse()
        .ok()
        .filter(|&s| s != 0)
}

fn status_of(head: &str) -> u16 {
    head.lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn header<'h>(head: &'h str, name: &str) -> Option<&'h str> {
    head.lines().skip(1).find_map(|line| {
        let (k, v) = line.split_once(':')?;
        k.trim().eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

fn header_list(head: &str) -> Vec<(String, String)> {
    head.lines()
        .skip(1)
        .filter_map(|line| {
            let (k, v) = line.split_once(':')?;
            Some((k.trim().to_ascii_lowercase(), clip(v.trim(), 500)))
        })
        .collect()
}

fn check_head(head: &str, max: usize) -> Result<(), String> {
    if let Some(v) = header(head, "content-length")
        && v.parse::<usize>().is_ok_and(|n| n > max)
    {
        return Err("the answer is too big".into());
    }
    if header(head, "content-encoding").is_some_and(|v| !v.eq_ignore_ascii_case("identity")) {
        return Err("the response is encoded".into());
    }
    if header(head, "transfer-encoding").is_some() {
        return Err("the response is chunked".into());
    }
    Ok(())
}

fn judge(url: &str, raw: Raw, req: &Request<'_>) -> Result<Hop, String> {
    let status = status_of(&raw.head);
    if matches!(status, 301 | 302 | 303 | 307 | 308) {
        let location = header(&raw.head, "location").ok_or("a redirect without an address")?;
        return Ok(Hop::Redirect(location.to_owned()));
    }
    if status != 200 {
        return Err(format!("{ANSWERED}{status}"));
    }
    if raw.body.len() > req.max_bytes && !req.truncate {
        return Err("the answer is too big".into());
    }
    let kind = match req.images {
        None => None,
        Some(kinds) => {
            let declared = header(&raw.head, "content-type").and_then(Kind::from_header);
            if !declared.is_some_and(|k| kinds.contains(&k)) {
                return Err("the content type is not an accepted image type".into());
            }
            let sniffed = Kind::sniff(&raw.body).filter(|k| kinds.contains(k));
            Some(sniffed.ok_or("the bytes are not an accepted image")?)
        }
    };
    Ok(Hop::Done(Fetched {
        url: url.to_owned(),
        kind,
        headers: header_list(&raw.head),
        body: raw.body,
    }))
}

pub fn encode(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for b in value.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_status_is_read_back_from_a_refusal_only() {
        let refused = format!("{}404", super::ANSWERED);
        assert_eq!(super::status_in(&refused), Some(404));
        assert_eq!(super::status_in("could not connect: 404 Road"), None);
        assert_eq!(super::status_in("the answer is too big"), None);
    }

    use super::*;

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";
    const ALL: &[Kind] = &[Kind::Png, Kind::Jpeg, Kind::Webp, Kind::Gif];

    fn raw(head: &str, body: &[u8]) -> Raw {
        Raw {
            head: head.to_owned(),
            body: body.to_vec(),
        }
    }

    fn image_req(max: usize) -> Request<'static> {
        Request::image(
            "https://img.example.com/a",
            ALL,
            max,
            Duration::from_secs(1),
        )
    }

    #[test]
    fn the_formats_are_told_apart_by_their_first_bytes() {
        assert_eq!(Kind::sniff(PNG), Some(Kind::Png));
        assert_eq!(Kind::sniff(&[0xff, 0xd8, 0xff, 0xe0, 0]), Some(Kind::Jpeg));
        assert_eq!(Kind::sniff(b"GIF89a\x01\0"), Some(Kind::Gif));
        assert_eq!(Kind::sniff(b"GIF87a\x01\0"), Some(Kind::Gif));
        assert_eq!(Kind::sniff(b"RIFF\x10\0\0\0WEBPVP8 "), Some(Kind::Webp));
        assert_eq!(Kind::sniff(b"\0\0\x01\0\x01\0\x10\x10"), Some(Kind::Ico));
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
            b"\0\0\x01\0\0\0",
            b"\0\0\x02\0\x01\0",
        ] {
            assert_eq!(Kind::sniff(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn the_header_must_name_an_accepted_type_and_the_bytes_decide() {
        assert_eq!(Kind::from_header("image/webp"), Some(Kind::Webp));
        assert_eq!(
            Kind::from_header("IMAGE/PNG; charset=binary"),
            Some(Kind::Png)
        );
        assert_eq!(Kind::from_header("image/x-icon"), Some(Kind::Ico));
        assert_eq!(
            Kind::from_header("image/vnd.microsoft.icon"),
            Some(Kind::Ico)
        );
        assert_eq!(Kind::from_header("image/svg+xml"), None);
        assert_eq!(Kind::from_header("text/html"), None);
        let ok = "HTTP/1.0 200 OK\r\nContent-Type: image/png";
        assert!(judge("u", raw(ok, b"<svg onload=alert(1)>"), &image_req(100)).is_err());
        let svg = "HTTP/1.0 200 OK\r\nContent-Type: image/svg+xml";
        assert!(judge("u", raw(svg, PNG), &image_req(100)).is_err());
        let jpeg_header = "HTTP/1.0 200 OK\r\nContent-Type: image/jpeg";
        match judge("u", raw(jpeg_header, PNG), &image_req(100)) {
            Ok(Hop::Done(f)) => assert_eq!(f.kind, Some(Kind::Png)),
            _ => panic!("expected an image"),
        }
        let gif = "HTTP/1.0 200 OK\r\nContent-Type: image/gif";
        let only_jpeg = Request::image("u", &[Kind::Jpeg], 100, Duration::from_secs(1));
        assert!(judge("u", raw(gif, b"GIF89a\x01\0"), &only_jpeg).is_err());
    }

    #[test]
    fn the_size_cap_applies_to_the_header_and_the_body() {
        let head = |extra: &str| format!("HTTP/1.0 200 OK\r\nContent-Type: image/png\r\n{extra}");
        assert!(check_head(&head("Content-Length: 1000"), 1000).is_ok());
        assert!(check_head(&head("Content-Length: 1001"), 1000).is_err());
        let mut big = PNG.to_vec();
        big.resize(1001, 0);
        assert!(judge("u", raw(&head(""), &big), &image_req(1000)).is_err());
        big.truncate(1000);
        assert!(judge("u", raw(&head(""), &big), &image_req(1000)).is_ok());
    }

    #[test]
    fn only_a_plain_200_or_a_redirect_passes() {
        assert!(check_head("HTTP/1.1 200 OK\r\nContent-Encoding: gzip", 10).is_err());
        assert!(check_head("HTTP/1.1 200 OK\r\nContent-Encoding: identity", 10).is_ok());
        assert!(check_head("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked", 10).is_err());
        let req = image_req(100);
        assert!(judge("u", raw("HTTP/1.1 404 Not Found", b""), &req).is_err());
        assert!(judge("u", raw("HTTP/1.1 200 OK", PNG), &req).is_err());
        match judge("u", raw("HTTP/1.1 307 Moved\r\nLocation: /next", b""), &req) {
            Ok(Hop::Redirect(l)) => assert_eq!(l, "/next"),
            _ => panic!("expected a redirect"),
        }
        assert!(judge("u", raw("HTTP/1.1 302 Found", b""), &req).is_err());
    }

    #[test]
    fn redirect_targets_are_made_absolute() {
        let base = "https://a.example.com/x/y.json?q=1";
        assert_eq!(
            join_url(base, "https://b.example.org/z").unwrap(),
            "https://b.example.org/z"
        );
        assert_eq!(
            join_url(base, "//c.example.net/p").unwrap(),
            "https://c.example.net/p"
        );
        assert_eq!(
            join_url(base, "/root").unwrap(),
            "https://a.example.com/root"
        );
        assert_eq!(
            join_url(base, "sib.jpg").unwrap(),
            "https://a.example.com/x/sib.jpg"
        );
        assert!(join_url(base, "").is_err());
        assert!(join_url(base, "file:///etc/passwd").is_err());
        assert!(join_url(base, "javascript:alert(1)").is_err());
    }

    #[test]
    fn query_values_are_percent_encoded() {
        assert_eq!(encode("AC/DC & Co"), "AC%2FDC%20%26%20Co");
        assert_eq!(encode("é"), "%C3%A9");
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn request_headers_cannot_inject_lines() {
        let parsed = ssrf::check_url("https://api.example.com/x", true).unwrap();
        let mut req = Request::json("https://api.example.com/x", 10, Duration::from_secs(1));
        let text = request_text(&parsed, &req).unwrap();
        assert!(text.contains("User-Agent: Tonearm/"));
        assert!(text.starts_with("GET /x HTTP/1.0\r\nHost: api.example.com\r\n"));
        let evil = [("X-A", "1\r\nHost: evil.example")];
        req.headers = &evil;
        assert!(request_text(&parsed, &req).is_err());
    }

    #[test]
    fn the_client_name_says_nothing_about_the_user() {
        assert!(USER_AGENT.starts_with("Tonearm/"));
        assert!(!USER_AGENT.contains('@'));
    }

    #[tokio::test]
    async fn a_local_address_is_refused_before_any_connection() {
        let f = Fetcher::new(None);
        for url in ["http://localhost/a.png", "http://127.0.0.1:1/a.png"] {
            let req = Request::image(url, ALL, 10, Duration::from_secs(2));
            assert_eq!(
                f.get(&req).await.unwrap_err(),
                "local network addresses are refused",
                "{url}"
            );
            assert_eq!(
                f.download(url, &mut Vec::new(), 10, |_, _| {}).await,
                Err("local network addresses are refused".to_owned()),
                "{url}"
            );
            assert!(!f.allows(url), "{url}");
        }
    }

    fn probe_req(max: usize) -> Request<'static> {
        Request {
            truncate: true,
            ..Request::json("https://s.example.com/live", max, Duration::from_secs(1))
        }
    }

    #[tokio::test]
    async fn a_long_body_is_cut_when_truncating_and_refused_otherwise() {
        for (truncate, ok) in [(true, true), (false, false)] {
            let (client, mut server) = tokio::io::duplex(1 << 20);
            tokio::spawn(async move {
                let mut buf = [0u8; 256];
                let _ = server.read(&mut buf).await;
                let head =
                    "HTTP/1.0 200 OK\r\nContent-Type: audio/mpeg\r\nicy-name: Glass Wave\r\n\r\n";
                let _ = server.write_all(head.as_bytes()).await;
                let _ = server.write_all(&vec![7u8; 100_000]).await;
            });
            let req = Request {
                truncate,
                ..probe_req(1000)
            };
            let raw = exchange(client, "GET / HTTP/1.0\r\n\r\n", &req)
                .await
                .unwrap();
            match judge("u", raw, &req) {
                Ok(Hop::Done(f)) if ok => {
                    assert_eq!(f.body.len(), 1000);
                    assert_eq!(f.header("content-type"), Some("audio/mpeg"));
                    assert_eq!(f.header("icy-name"), Some("Glass Wave"));
                    assert_eq!(f.header("nothing"), None);
                }
                Err(e) if !ok => assert!(e.contains("too big"), "{e}"),
                _ => panic!("truncate={truncate}"),
            }
        }
    }

    #[tokio::test]
    async fn a_json_answer_is_waited_for_and_must_be_json() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            for answer in [
                "HTTP/1.0 503 Busy\r\n\r\n",
                "HTTP/1.0 200 OK\r\n\r\n{\"n\":1}",
                "HTTP/1.0 200 OK\r\n\r\n<html>",
            ] {
                let (mut s, _) = listener.accept().await.unwrap();
                let _ = s.read(&mut [0u8; 1024]).await;
                let _ = s.write_all(answer.as_bytes()).await;
            }
        });
        let f = Fetcher::new(Some(addr));
        let req = Request::json("http://api.example.com/x", 100, Duration::from_secs(5));
        assert_eq!(
            f.get_json_patiently(&req).await,
            Ok(serde_json::json!({"n": 1}))
        );
        assert_eq!(
            f.get_json_patiently(&req).await,
            Err("the answer is not valid JSON".to_owned())
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pacing_spaces_requests_to_one_host() {
        let f = Fetcher::new(None);
        let t0 = Instant::now();
        f.pace("musicbrainz.org", Duration::from_secs(1)).await;
        f.pace("musicbrainz.org", Duration::from_secs(1)).await;
        f.pace("coverartarchive.org", Duration::from_secs(1)).await;
        f.pace("musicbrainz.org", Duration::from_secs(1)).await;
        assert_eq!(t0.elapsed(), Duration::from_secs(2));
    }

    #[tokio::test]
    async fn an_opened_stream_is_checked_like_a_download() {
        let f = Fetcher::new(None);
        for (url, why) in [
            (
                "http://example.invalid/x",
                "only https addresses are downloaded",
            ),
            ("https://127.0.0.1/x", "local network addresses are refused"),
            ("https://localhost/x", "local network addresses are refused"),
        ] {
            let got = f.open(url, Some("bytes=5-")).await.map(|_| ());
            assert_eq!(got, Err(why.to_owned()), "{url}");
        }
    }

    #[tokio::test]
    async fn a_download_over_plain_http_is_refused_before_the_host_is_looked_up() {
        let mut out = Vec::new();
        let got = Fetcher::new(None)
            .download("http://example.invalid/x", &mut out, 100, |_, _| {})
            .await;
        assert_eq!(got, Err("only https addresses are downloaded".to_owned()));
    }
}
