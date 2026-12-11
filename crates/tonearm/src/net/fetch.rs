//! The guarded HTTP client for third-party addresses.
//! See docs/ARCHITECTURE.md, "Guarded fetcher".

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::Instant;

use crate::radio::ssrf;

/// What the server calls itself. MusicBrainz asks for an application name, a version and a
/// way to learn about the application: the public project page, never a person.
pub const USER_AGENT: &str = concat!(
    "Tonearm/",
    env!("CARGO_PKG_VERSION"),
    " ( https://github.com/lejeanf/tonearm )"
);
const MAX_HEAD: usize = 16 * 1024;
/// How long a [`Request::truncate`] fetch waits for the body to fill up.
const TRUNCATE_PATIENCE: Duration = Duration::from_secs(3);
/// How long pacing entries are remembered once their slot has passed.
const PACE_FORGET: Duration = Duration::from_secs(60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Png,
    Jpeg,
    Webp,
    Gif,
    /// A Windows icon (`favicon.ico`). Never served as it is: the logo proxy turns it into a PNG.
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

    /// By magic bytes; `None` for anything else (SVG, HTML, ...).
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

    /// The format a `Content-Type` value names, when it is one of these.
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
    /// Largest body accepted (the `Content-Length` and the bytes read).
    pub max_bytes: usize,
    /// Redirects followed; 0 refuses any.
    pub redirects: u8,
    /// `Some`: the answer must be an image of one of these kinds, by header and by bytes.
    pub images: Option<&'a [Kind]>,
    /// Connecting, the TLS handshake, the request and the body of one hop.
    pub timeout: Duration,
    /// Wait this long between two requests to the same host name (`None`: no pacing).
    pub pace: Option<Duration>,
    /// Extra request headers (name, value); values must be plain ASCII without line breaks.
    pub headers: &'a [(&'a str, &'a str)],
    /// Read at most `max_bytes` of the body and answer with what arrived (or with what came
    /// in a few seconds), instead of refusing a longer one. For looking into a live stream.
    pub truncate: bool,
    /// The address was chosen by the administrator (a private directory mirror): the
    /// local-network rule is skipped for it, and no redirect is followed.
    pub trusted: bool,
}

impl<'a> Request<'a> {
    /// An image fetch: no redirects, no pacing.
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

    /// A JSON API call: no redirects, no pacing.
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
    /// The address that answered (after redirects).
    pub url: String,
    /// The sniffed image kind for an image request.
    pub kind: Option<Kind>,
    /// Response headers, names in lowercase.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Fetched {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
}

/// The client. Cheap to share; holds only the pacing table.
pub struct Fetcher {
    /// Connect here whatever a name resolves to. Tests only: the address text is still
    /// checked, but a fake server on the loopback address could never pass the public check.
    connect_to: Option<SocketAddr>,
    /// Host name -> the earliest time the next request may start.
    next_slot: Mutex<HashMap<String, Instant>>,
    /// `Some`: only these host names (and their sub-domains) are contacted, on every hop,
    /// and only over `https` (unless `connect_to` is set, in tests).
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

    /// A fetcher that contacts only `hosts` (and their sub-domains), over `https`, on the
    /// first request and on every redirect.
    pub fn restricted(connect_to: Option<SocketAddr>, hosts: &'static [&'static str]) -> Arc<Self> {
        Arc::new(Self {
            connect_to,
            next_slot: Mutex::new(HashMap::new()),
            hosts: Some(hosts),
        })
    }

    /// Whether a restricted fetcher would contact `url` (its text only).
    pub fn allows(&self, url: &str) -> bool {
        ssrf::parse_url(url, true).is_ok_and(|p| self.host_allowed(&p).is_ok())
    }

    fn host_allowed(&self, parsed: &ssrf::ParsedUrl) -> Result<(), String> {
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

    /// [`Self::get`], asking a server that said to wait (503, 429) again after 2, 5 and
    /// 15 seconds. A timeout is not retried: it has already cost its wait.
    pub async fn get_patiently(&self, req: &Request<'_>) -> Result<Fetched, String> {
        for wait in BACKOFF {
            match self.get(req).await {
                Err(e) if asked_to_wait(&e) => tokio::time::sleep(Duration::from_secs(*wait)).await,
                other => return other,
            }
        }
        self.get(req).await
    }

    /// Fetches `req.url`, following at most `req.redirects` redirects. The `Err` text says
    /// what went wrong, for logs and for the user.
    pub async fn get(&self, req: &Request<'_>) -> Result<Fetched, String> {
        let mut url = req.url.trim().to_owned();
        let mut hops = 0u8;
        let redirects = if req.trusted { 0 } else { req.redirects };
        loop {
            let parsed = ssrf::parse_url(&url, !req.trusted)?;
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

    /// Streams a big file from a public `https` address into `out`: the same address rules as
    /// [`Self::get`] on every hop, at most `max` bytes, and no name but the address's own.
    pub async fn download<W: AsyncWrite + Unpin>(
        &self,
        url: &str,
        out: &mut W,
        max: u64,
        progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, String> {
        const STEP: Duration = Duration::from_secs(60);
        let mut url = url.trim().to_owned();
        for _ in 0..=5 {
            let parsed = ssrf::parse_url(&url, true)?;
            if !parsed.https && self.connect_to.is_none() {
                return Err("only https addresses are downloaded".into());
            }
            self.host_allowed(&parsed)?;
            let target = crate::net::http::Target::parse(&url)?;
            let addr = self.resolve(&parsed.host, target.port(), false).await?;
            let (head, body) = tokio::time::timeout(
                STEP,
                crate::net::http::get(
                    addr,
                    &target,
                    crate::net::http::Version::Http11,
                    &[("Accept", "*/*")],
                ),
            )
            .await
            .map_err(|_| TOO_LONG.to_owned())??;
            match head.status {
                200 => return body.copy_to(out, max, STEP, progress).await,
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
            let mut slots = self.next_slot.lock().unwrap_or_else(|e| e.into_inner());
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

    async fn hop(
        &self,
        url: &str,
        parsed: &ssrf::ParsedUrl,
        req: &Request<'_>,
    ) -> Result<Hop, String> {
        let port = parsed.port.unwrap_or(if parsed.https { 443 } else { 80 });
        let target = self.resolve(&parsed.host, port, req.trusted).await?;
        let tcp = TcpStream::connect(target)
            .await
            .map_err(|e| format!("cannot connect: {e}"))?;
        let request = request_text(url, parsed, req)?;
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

    /// The address to connect to: one the name resolves to, after every answer was checked.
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

fn request_text(url: &str, parsed: &ssrf::ParsedUrl, req: &Request<'_>) -> Result<String, String> {
    let host_header = match parsed.port {
        Some(p) if parsed.host.contains(':') => format!("[{}]:{p}", parsed.host),
        None if parsed.host.contains(':') => format!("[{}]", parsed.host),
        Some(p) => format!("{}:{p}", parsed.host),
        None => parsed.host.clone(),
    };
    let mut text = format!(
        "GET {} HTTP/1.0\r\nHost: {host_header}\r\nAccept: {}\r\nUser-Agent: {USER_AGENT}\r\n",
        path_and_query(url),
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

pub fn path_and_query(url: &str) -> String {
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

/// `scheme://authority` of an absolute address.
pub fn origin(url: &str) -> &str {
    let after_scheme = url.find("://").map_or(0, |i| i + 3);
    let end = url[after_scheme..]
        .find(['/', '?', '#'])
        .map_or(url.len(), |i| after_scheme + i);
    &url[..end]
}

/// A `Location` value made absolute against the address that sent it.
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
    // Relative to the base's directory.
    let path = path_and_query(base);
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
            // Deprecated for lacking post-quantum key exchange; irrelevant for fetching public
            // pictures and metadata, and the alternative (aws-lc-rs) needs a bigger C toolchain.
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

/// Sends `request` and reads the head and at most `max + 1` body bytes.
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
    // Refuse early what the head already rules out, before reading a big body.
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
            // TLS peers that close without close_notify: what was read is judged by its bytes.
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

/// Pauses before a busy server is asked again.
const BACKOFF: &[u64] = if cfg!(test) { &[0] } else { &[2, 5, 15] };

fn asked_to_wait(error: &str) -> bool {
    matches!(status_in(error), Some(503 | 429))
}

/// Whether a server asked to wait or did not answer in time: said as "busy".
pub fn is_busy(error: &str) -> bool {
    asked_to_wait(error) || error == TOO_LONG
}

/// What to show for `source`'s failure: a busy server is said as such.
pub fn plain(source: &str, error: &str) -> String {
    if is_busy(error) {
        format!("{source}{BUSY}: try again in a moment")
    } else {
        format!("{source}: {error}")
    }
}

/// In the line [`plain`] makes for a busy server.
pub const BUSY: &str = " is busy";

/// The HTTP status of an error [`Fetcher::get`] returned for an answer other than 200; `None`
/// for any other failure (no connection, too big, wrong type, ...).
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

fn clip(s: &str, n: usize) -> String {
    s.chars().filter(|c| !c.is_control()).take(n).collect()
}

/// Percent-encodes a query value (RFC 3986 unreserved characters stay as they are).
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
        // Header and bytes disagree: the bytes are what is served.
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
    fn query_values_are_percent_encoded() {
        assert_eq!(encode("AC/DC & Co"), "AC%2FDC%20%26%20Co");
        assert_eq!(encode("é"), "%C3%A9");
        assert_eq!(encode("a-b_c.d~e"), "a-b_c.d~e");
    }

    #[test]
    fn request_headers_cannot_inject_lines() {
        let parsed = ssrf::check_url("https://api.example.com/x").unwrap();
        let mut req = Request::json("https://api.example.com/x", 10, Duration::from_secs(1));
        let text = request_text("https://api.example.com/x", &parsed, &req).unwrap();
        assert!(text.contains("User-Agent: Tonearm/"));
        assert!(text.starts_with("GET /x HTTP/1.0\r\nHost: api.example.com\r\n"));
        let evil = [("X-A", "1\r\nHost: evil.example")];
        req.headers = &evil;
        assert!(request_text("https://api.example.com/x", &parsed, &req).is_err());
    }

    #[test]
    fn the_client_name_says_nothing_about_the_user() {
        assert!(USER_AGENT.starts_with("Tonearm/"));
        assert!(!USER_AGENT.contains('@'));
    }

    #[tokio::test]
    async fn a_local_address_is_refused_before_any_connection() {
        let f = Fetcher::new(None);
        for url in [
            "http://localhost/a.png",
            "http://127.0.0.1:1/a.png",
            "https://tonearm.example.lan/a.png",
        ] {
            let req = Request::image(url, ALL, 10, Duration::from_secs(2));
            assert!(f.get(&req).await.is_err(), "{url}");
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

    #[test]
    fn the_local_network_rule_can_only_be_lifted_for_a_configured_address() {
        assert!(ssrf::parse_url("http://127.0.0.1:8080/x", false).is_ok());
        assert!(ssrf::parse_url("http://127.0.0.1:8080/x", true).is_err());
        assert!(ssrf::parse_url("ftp://127.0.0.1/x", false).is_err());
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
}
