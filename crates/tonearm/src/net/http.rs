//! The small HTTP(S) client of the updater and Lidarr. See docs/ARCHITECTURE.md, "Updater HTTP client".

use std::net::SocketAddr;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

const MAX_HEAD: usize = 16 * 1024;

/// A checked `http`/`https` address, split for the request.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub https: bool,
    /// Lowercase; IPv6 literals without brackets.
    pub host: String,
    /// The port given in the address, if any.
    pub explicit_port: Option<u16>,
    /// Everything after the authority, without the fragment; `/` when there is nothing.
    pub path: String,
}

impl Target {
    /// Splits an `http(s)://host[:port]/path?query` address. Refuses user names, spaces and
    /// control characters; says nothing about *where* the host is (the caller's job).
    pub fn parse(url: &str) -> Result<Self, String> {
        let url = url.trim();
        if url.len() > 4096 || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
            return Err("the address is not valid".into());
        }
        let (https, rest) = if let Some(r) = strip_prefix_ci(url, "https://") {
            (true, r)
        } else if let Some(r) = strip_prefix_ci(url, "http://") {
            (false, r)
        } else {
            return Err("only http:// and https:// addresses are accepted".into());
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, tail) = rest.split_at(end);
        if authority.contains('@') || authority.contains('\\') || authority.contains('%') {
            return Err("the host name is not valid".into());
        }
        let (host, explicit_port) = split_host_port(authority)?;
        if host.is_empty() {
            return Err("the host name is empty".into());
        }
        let path = tail.split('#').next().unwrap_or_default();
        let path = match path {
            "" => "/".to_owned(),
            p if p.starts_with('?') => format!("/{p}"),
            p => p.to_owned(),
        };
        Ok(Self {
            https,
            host: host.to_ascii_lowercase(),
            explicit_port,
            path,
        })
    }

    pub fn port(&self) -> u16 {
        self.explicit_port
            .unwrap_or(if self.https { 443 } else { 80 })
    }

    pub fn host_header(&self) -> String {
        let host = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        match self.explicit_port {
            Some(p) => format!("{host}:{p}"),
            None => host,
        }
    }
}

fn strip_prefix_ci<'a>(s: &'a str, prefix: &str) -> Option<&'a str> {
    (s.len() >= prefix.len() && s[..prefix.len()].eq_ignore_ascii_case(prefix))
        .then(|| &s[prefix.len()..])
}

fn split_host_port(authority: &str) -> Result<(String, Option<u16>), String> {
    let port = |p: &str| {
        Some(p)
            .filter(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
            .and_then(|p| p.parse::<u16>().ok())
            .ok_or_else(|| "the port is not valid".to_owned())
    };
    if let Some(v6) = authority.strip_prefix('[') {
        let (addr, tail) = v6.split_once(']').ok_or("the host name is not valid")?;
        let p = match tail {
            "" => None,
            t => Some(port(t.strip_prefix(':').ok_or("the port is not valid")?)?),
        };
        return Ok((addr.to_owned(), p));
    }
    match authority.rsplit_once(':') {
        Some((h, p)) => Ok((h.trim_end_matches('.').to_owned(), Some(port(p)?))),
        None => Ok((authority.trim_end_matches('.').to_owned(), None)),
    }
}

/// The request line's protocol. HTTP/1.0 makes servers send a plain body (no chunks).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Http10,
    Http11,
}

#[derive(Debug, Clone)]
pub struct Head {
    /// The whole head as received (status line and headers), without the blank line.
    pub raw: String,
    pub status: u16,
    pub headers: Vec<(String, String)>,
}

impl Head {
    fn parse(raw: String) -> Self {
        let mut lines = raw.lines();
        let status = lines
            .next()
            .and_then(|l| l.split_whitespace().nth(1))
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let headers = lines
            .filter_map(|l| l.split_once(':'))
            .map(|(k, v)| (k.trim().to_ascii_lowercase(), v.trim().to_owned()))
            .collect();
        Self {
            raw,
            status,
            headers,
        }
    }

    /// The first value of a header (`name` in lowercase).
    pub fn get(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }

    pub fn content_length(&self) -> Option<u64> {
        self.get("content-length")?.parse().ok()
    }

    fn chunked(&self) -> bool {
        self.get("transfer-encoding")
            .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"))
    }
}

type Stream = Box<dyn AsyncRead + Unpin + Send>;

/// The rest of a response after its head.
pub struct Body {
    stream: Stream,
    /// Bytes read past the head.
    buffered: Vec<u8>,
    chunked: bool,
    length: Option<u64>,
}

/// Connects to `addr`, sends `GET target.path` with `headers` (besides `Host`, `User-Agent`,
/// `Accept-Encoding: identity` and `Connection: close`) and reads the response head.
pub async fn get(
    addr: SocketAddr,
    target: &Target,
    version: Version,
    headers: &[(&str, &str)],
) -> Result<(Head, Body), String> {
    request(addr, target, "GET", version, headers, None).await
}

/// How long [`request`] waits for the TCP connection.
const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Start of the error [`request`] returns when the TCP connection cannot be made.
pub const CANNOT_CONNECT: &str = "cannot connect";

/// [`get`] with another method and an optional body (`Content-Length` is added for it).
pub async fn request(
    addr: SocketAddr,
    target: &Target,
    method: &str,
    version: Version,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<(Head, Body), String> {
    let mut request = format!(
        "{method} {} {}\r\nHost: {}\r\nUser-Agent: {}\r\nAccept-Encoding: identity\r\nConnection: close\r\n",
        target.path,
        match version {
            Version::Http10 => "HTTP/1.0",
            Version::Http11 => "HTTP/1.1",
        },
        target.host_header(),
        super::fetch::USER_AGENT,
    );
    for (k, v) in headers {
        if [k, v]
            .iter()
            .any(|s| s.contains(['\r', '\n']) || s.chars().any(char::is_control))
        {
            return Err("invalid request header".into());
        }
        request.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        request.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    request.push_str("\r\n");
    let mut request = request.into_bytes();
    request.extend_from_slice(body.unwrap_or_default());
    let tcp = tokio::time::timeout(CONNECT_TIMEOUT, TcpStream::connect(addr))
        .await
        .map_err(|_| format!("{CANNOT_CONNECT}: timed out"))?
        .map_err(|e| format!("{CANNOT_CONNECT}: {e}"))?;
    let stream: Stream = if target.https {
        let name = rustls::pki_types::ServerName::try_from(target.host.clone())
            .map_err(|_| "the host name is not valid".to_owned())?;
        let mut tls = tokio_rustls::TlsConnector::from(super::fetch::tls_config())
            .connect(name, tcp)
            .await
            .map_err(|e| format!("TLS failed: {e}"))?;
        send(&mut tls, &request).await?;
        Box::new(tls)
    } else {
        let mut tcp = tcp;
        send(&mut tcp, &request).await?;
        Box::new(tcp)
    };
    read_head(stream).await
}

async fn send<S: AsyncWrite + Unpin>(stream: &mut S, request: &[u8]) -> Result<(), String> {
    stream
        .write_all(request)
        .await
        .map_err(|e| format!("cannot send the request: {e}"))?;
    stream
        .flush()
        .await
        .map_err(|e| format!("cannot send the request: {e}"))
}

async fn read_head(mut stream: Stream) -> Result<(Head, Body), String> {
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
    let head = Head::parse(String::from_utf8_lossy(&raw[..head_end]).into_owned());
    let body = Body {
        chunked: head.chunked(),
        length: head.content_length(),
        stream,
        buffered: raw[head_end + 4..].to_vec(),
    };
    Ok((head, body))
}

impl Body {
    /// Reads the whole body, refusing more than `max` bytes. `progress` gets the bytes read
    /// so far after every read.
    pub async fn read(
        mut self,
        max: usize,
        mut progress: impl FnMut(u64),
    ) -> Result<Vec<u8>, String> {
        if self.length.is_some_and(|n| n > max as u64) {
            return Err("the response is too big".into());
        }
        if self.chunked {
            return self.read_chunked(max, progress).await;
        }
        let mut body = std::mem::take(&mut self.buffered);
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            if body.len() > max {
                return Err("the response is too big".into());
            }
            progress(body.len() as u64);
            if self.length.is_some_and(|n| body.len() as u64 >= n) {
                break;
            }
            let n = match self.stream.read(&mut buf).await {
                Ok(0) => break,
                Ok(n) => n,
                // TLS peers that close without close_notify: the length check below decides.
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(format!("cannot read the body: {e}")),
            };
            body.extend_from_slice(&buf[..n]);
        }
        if let Some(n) = self.length {
            if (body.len() as u64) < n {
                return Err("the connection closed before the end of the body".into());
            }
            body.truncate(usize::try_from(n).unwrap_or(usize::MAX));
        }
        Ok(body)
    }

    /// Writes the body to `out` as it arrives, refusing more than `max` bytes. A read that
    /// gets nothing for `idle` ends it. `progress` gets the bytes written and the length the
    /// server announced.
    pub async fn copy_to<W: AsyncWrite + Unpin>(
        mut self,
        out: &mut W,
        max: u64,
        idle: std::time::Duration,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, String> {
        let too_big = || "the file is bigger than Tonearm accepts".to_owned();
        let cut = || "the connection closed before the end of the file".to_owned();
        if self.length.is_some_and(|n| n > max) {
            return Err(too_big());
        }
        let mut written = 0u64;
        // Chunked bodies: bytes left of the current chunk.
        let mut left = 0u64;
        loop {
            if self.chunked && left == 0 {
                let line_end = loop {
                    if let Some(i) = self.buffered.windows(2).position(|w| w == b"\r\n") {
                        break i;
                    }
                    if self.buffered.len() > 1024 || !self.fill_within(idle).await? {
                        return Err(cut());
                    }
                };
                let line = String::from_utf8_lossy(&self.buffered[..line_end]).into_owned();
                self.buffered.drain(..line_end + 2);
                if line.is_empty() {
                    continue;
                }
                let size = line.split(';').next().unwrap_or_default().trim();
                left = u64::from_str_radix(size, 16).map_err(|_| "invalid chunk size")?;
                if left == 0 {
                    break;
                }
            }
            if self.buffered.is_empty() && !self.fill_within(idle).await? {
                if self.chunked {
                    return Err(cut());
                }
                break;
            }
            let mut take = self.buffered.len();
            if self.chunked {
                take = take.min(usize::try_from(left).unwrap_or(usize::MAX));
                left -= take as u64;
            } else if let Some(n) = self.length {
                take = take.min(usize::try_from(n - written).unwrap_or(usize::MAX));
            }
            written += take as u64;
            if written > max {
                return Err(too_big());
            }
            out.write_all(&self.buffered[..take])
                .await
                .map_err(|e| format!("cannot write the file: {e}"))?;
            self.buffered.drain(..take);
            progress(written, self.length);
            if !self.chunked && self.length.is_some_and(|n| written >= n) {
                break;
            }
        }
        if self.length.is_some_and(|n| written < n) {
            return Err(cut());
        }
        out.flush()
            .await
            .map_err(|e| format!("cannot write the file: {e}"))?;
        Ok(written)
    }

    async fn fill_within(&mut self, idle: std::time::Duration) -> Result<bool, String> {
        tokio::time::timeout(idle, self.fill())
            .await
            .map_err(|_| "the server stopped sending".to_owned())?
    }

    /// More bytes into `self.buffered`; `false` at the end of the stream.
    async fn fill(&mut self) -> Result<bool, String> {
        let mut buf = [0u8; 16 * 1024];
        match self.stream.read(&mut buf).await {
            Ok(0) => Ok(false),
            Ok(n) => {
                self.buffered.extend_from_slice(&buf[..n]);
                Ok(true)
            }
            Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
            Err(e) => Err(format!("cannot read the body: {e}")),
        }
    }

    async fn read_chunked(
        mut self,
        max: usize,
        mut progress: impl FnMut(u64),
    ) -> Result<Vec<u8>, String> {
        let truncated = || "the connection closed inside a chunk".to_owned();
        let mut body = Vec::new();
        loop {
            let line_end = loop {
                if let Some(i) = self.buffered.windows(2).position(|w| w == b"\r\n") {
                    break i;
                }
                if self.buffered.len() > 1024 {
                    return Err("invalid chunk size".into());
                }
                if !self.fill().await? {
                    return Err(truncated());
                }
            };
            let line = String::from_utf8_lossy(&self.buffered[..line_end]).into_owned();
            let size_text = line.split(';').next().unwrap_or_default().trim();
            let size = usize::from_str_radix(size_text, 16)
                .map_err(|_| "invalid chunk size".to_owned())?;
            self.buffered.drain(..line_end + 2);
            if size == 0 {
                // Trailers are not used; whatever follows is ignored.
                return Ok(body);
            }
            if body.len().saturating_add(size) > max {
                return Err("the response is too big".into());
            }
            while self.buffered.len() < size + 2 {
                if !self.fill().await? {
                    return Err(truncated());
                }
            }
            body.extend_from_slice(&self.buffered[..size]);
            if &self.buffered[size..size + 2] != b"\r\n" {
                return Err("invalid chunk".into());
            }
            self.buffered.drain(..size + 2);
            progress(body.len() as u64);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_split_into_host_port_and_path() {
        let t = Target::parse("https://API.github.com/repos/x/y/releases?per_page=30#f").unwrap();
        assert!(t.https);
        assert_eq!(t.host, "api.github.com");
        assert_eq!(t.port(), 443);
        assert_eq!(t.path, "/repos/x/y/releases?per_page=30");
        assert_eq!(t.host_header(), "api.github.com");
        let t = Target::parse("http://127.0.0.1:8081").unwrap();
        assert_eq!((t.port(), t.path.as_str()), (8081, "/"));
        assert_eq!(t.host_header(), "127.0.0.1:8081");
        let t = Target::parse("http://[2001:db8::1]:80?x").unwrap();
        assert_eq!(t.host, "2001:db8::1");
        assert_eq!(t.path, "/?x");
        assert_eq!(t.host_header(), "[2001:db8::1]:80");
        for bad in [
            "ftp://x",
            "https://user@x/",
            "https://x:99999/",
            "https://x:/",
            "https:///a",
            "https://x/a b",
            "https://x\\y/",
        ] {
            assert!(Target::parse(bad).is_err(), "{bad}");
        }
    }

    async fn serve_once(response: &'static [u8]) -> SocketAddr {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            s.write_all(response).await.unwrap();
        });
        addr
    }

    async fn fetch(response: &'static [u8], max: usize) -> Result<Vec<u8>, String> {
        let addr = serve_once(response).await;
        let t = Target::parse(&format!("http://{addr}/x")).unwrap();
        let (head, body) = get(addr, &t, Version::Http11, &[("Accept", "*/*")]).await?;
        assert_eq!(head.status, 200);
        body.read(max, |_| {}).await
    }

    #[tokio::test]
    async fn bodies_by_length_by_chunks_and_until_close() {
        let r = fetch(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhelloEXTRA",
            100,
        )
        .await;
        assert_eq!(r.unwrap(), b"hello");
        let r = fetch(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\n6\r\n world\r\n0\r\n\r\n",
            100,
        )
        .await;
        assert_eq!(r.unwrap(), b"hello world");
        let r = fetch(b"HTTP/1.0 200 OK\r\n\r\nuntil close", 100).await;
        assert_eq!(r.unwrap(), b"until close");
    }

    #[tokio::test]
    async fn short_big_and_broken_bodies_are_errors() {
        assert!(
            fetch(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort", 100)
                .await
                .is_err()
        );
        assert!(
            fetch(b"HTTP/1.1 200 OK\r\nContent-Length: 500\r\n\r\n", 100)
                .await
                .is_err()
        );
        assert!(
            fetch(b"HTTP/1.0 200 OK\r\n\r\n0123456789", 5)
                .await
                .is_err()
        );
        assert!(
            fetch(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n",
                100
            )
            .await
            .is_err()
        );
        assert!(
            fetch(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel",
                100
            )
            .await
            .is_err()
        );
        assert!(
            fetch(
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n64\r\n",
                10
            )
            .await
            .is_err()
        );
    }

    #[tokio::test]
    async fn headers_with_line_breaks_are_refused() {
        let addr = serve_once(b"HTTP/1.1 200 OK\r\n\r\n").await;
        let t = Target::parse(&format!("http://{addr}/")).unwrap();
        assert!(
            get(addr, &t, Version::Http11, &[("X", "a\r\nEvil: 1")])
                .await
                .is_err()
        );
    }
}
