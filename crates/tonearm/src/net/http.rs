use std::net::SocketAddr;

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;

const MAX_HEAD: usize = 16 * 1024;
const MAX_CHUNK_LINE: usize = 1024;
const READ_IDLE: std::time::Duration = std::time::Duration::from_secs(300);
const MAX_TARGET_LEN: usize = 4096;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub https: bool,
    pub host: String,
    pub explicit_port: Option<u16>,
    pub path: String,
}

impl Target {
    pub fn parse(url: &str) -> Result<Self, String> {
        let url = url.trim();
        if url.is_empty() {
            return Err("the address is empty".into());
        }
        if url.len() > MAX_TARGET_LEN || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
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
    s.get(..prefix.len())
        .filter(|start| start.eq_ignore_ascii_case(prefix))
        .map(|_| &s[prefix.len()..])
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Version {
    Http10,
    Http11,
}

#[derive(Debug, Clone)]
pub struct Head {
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

    pub fn get(&self, name: &str) -> Option<&str> {
        self.all(name).next()
    }

    pub fn all(&self, name: &str) -> impl Iterator<Item = &str> {
        self.headers
            .iter()
            .filter(move |(k, _)| k == name)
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

pub struct Body {
    stream: Stream,
    buffered: Vec<u8>,
    chunked: bool,
    length: Option<u64>,
}

pub async fn get(
    addr: SocketAddr,
    target: &Target,
    version: Version,
    headers: &[(&str, &str)],
) -> Result<(Head, Body), String> {
    request(addr, target, "GET", version, headers, None).await
}

const CONNECT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

pub const CANNOT_CONNECT: &str = "cannot connect";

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
    pub async fn read(self, max: usize, mut progress: impl FnMut(u64)) -> Result<Vec<u8>, String> {
        let mut body = Vec::new();
        self.copy_to(&mut body, max as u64, READ_IDLE, |n, _| progress(n))
            .await?;
        Ok(body)
    }

    pub async fn copy_to<W: AsyncWrite + Unpin>(
        mut self,
        out: &mut W,
        max: u64,
        idle: std::time::Duration,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, String> {
        let too_big = || "the response is too big".to_owned();
        if self.length.is_some_and(|n| n > max) {
            return Err(too_big());
        }
        let length = self.length.filter(|_| !self.chunked);
        let mut written = 0u64;
        let mut left = 0u64;
        while length.is_none_or(|n| written < n) {
            if self.chunked && left == 0 {
                left = self.chunk_size(idle).await?;
                if left == 0 {
                    break;
                }
                if written.saturating_add(left) > max {
                    return Err(too_big());
                }
            }
            if self.buffered.is_empty() && !self.fill_within(idle).await? {
                if self.chunked || length.is_some() {
                    return Err(cut());
                }
                break;
            }
            let wanted = if self.chunked {
                left
            } else {
                length.map_or(u64::MAX, |n| n - written)
            };
            let take = self
                .buffered
                .len()
                .min(usize::try_from(wanted).unwrap_or(usize::MAX));
            written += take as u64;
            if written > max {
                return Err(too_big());
            }
            out.write_all(&self.buffered[..take])
                .await
                .map_err(|e| format!("cannot write the file: {e}"))?;
            self.buffered.drain(..take);
            progress(written, length);
            if self.chunked {
                left -= take as u64;
                if left == 0 {
                    self.chunk_end(idle).await?;
                }
            }
        }
        out.flush()
            .await
            .map_err(|e| format!("cannot write the file: {e}"))?;
        Ok(written)
    }

    async fn chunk_size(&mut self, idle: std::time::Duration) -> Result<u64, String> {
        let invalid = || "invalid chunk size".to_owned();
        let line_end = loop {
            if let Some(i) = self.buffered.windows(2).position(|w| w == b"\r\n") {
                break i;
            }
            if self.buffered.len() > MAX_CHUNK_LINE {
                return Err(invalid());
            }
            if !self.fill_within(idle).await? {
                return Err(cut());
            }
        };
        let line = String::from_utf8_lossy(&self.buffered[..line_end]);
        let size = line.split(';').next().unwrap_or_default().trim();
        let size = u64::from_str_radix(size, 16).map_err(|_| invalid())?;
        self.buffered.drain(..line_end + 2);
        Ok(size)
    }

    async fn chunk_end(&mut self, idle: std::time::Duration) -> Result<(), String> {
        while self.buffered.len() < 2 {
            if !self.fill_within(idle).await? {
                return Err(cut());
            }
        }
        if !self.buffered.starts_with(b"\r\n") {
            return Err("invalid chunk".into());
        }
        self.buffered.drain(..2);
        Ok(())
    }

    async fn fill_within(&mut self, idle: std::time::Duration) -> Result<bool, String> {
        tokio::time::timeout(idle, self.fill())
            .await
            .map_err(|_| "the server stopped sending".to_owned())?
    }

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
}

fn cut() -> String {
    "the connection closed before the end of the answer".to_owned()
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

    #[test]
    fn the_request_path_keeps_the_query_and_drops_the_fragment() {
        for (url, path) in [
            ("https://img.example.com", "/"),
            ("https://img.example.com/a/b.webp", "/a/b.webp"),
            ("https://img.example.com/a.png?x=1#f", "/a.png?x=1"),
            ("https://img.example.com?x=1", "/?x=1"),
            ("https://img.example.com#/x", "/"),
            ("http://[2606:4700::1111]:80/l.png", "/l.png"),
        ] {
            assert_eq!(Target::parse(url).unwrap().path, path, "{url}");
        }
    }

    #[test]
    fn the_server_parser_bounds_names_and_never_panics() {
        for odd in ["abcdefé", "abcdefgé", "éééééééé"] {
            assert!(Target::parse(odd).is_err(), "{odd}");
        }
        let url = |n: usize| format!("https://example.com/{}", "a".repeat(n - 20));
        assert!(Target::parse(&url(MAX_TARGET_LEN)).is_ok());
        assert!(Target::parse(&url(MAX_TARGET_LEN + 1)).is_err());
        assert_eq!(Target::parse("  ").unwrap_err(), "the address is empty");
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

    async fn copy(response: &'static [u8], max: u64) -> (Vec<u8>, Result<u64, String>) {
        let addr = serve_once(response).await;
        let t = Target::parse(&format!("http://{addr}/x")).unwrap();
        let (_, body) = get(addr, &t, Version::Http11, &[]).await.unwrap();
        let mut out = Vec::new();
        let done = body
            .copy_to(&mut out, max, std::time::Duration::from_secs(5), |_, _| {})
            .await;
        (out, done)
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
        for short in [
            &b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\nshort"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhel",
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello\r\n",
        ] {
            let e = fetch(short, 100).await.unwrap_err();
            assert!(e.contains("closed before the end"), "{e}");
        }
        for (big, max) in [
            (&b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n0123456789a"[..], 10),
            (b"HTTP/1.0 200 OK\r\n\r\n0123456789", 5),
            (
                b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n0123456789a\r\n0\r\n\r\n",
                10,
            ),
        ] {
            assert_eq!(fetch(big, max).await.unwrap_err(), "the response is too big");
            let (mut out, to_file) = copy(big, max as u64).await;
            assert_eq!(to_file.unwrap_err(), "the response is too big");
            out.truncate(max);
            assert!(out.len() <= max);
        }
        for bad in [
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n\r\n5\r\nhello\r\n0\r\n\r\n",
        ] {
            assert_eq!(fetch(bad, 100).await.unwrap_err(), "invalid chunk size");
        }
    }

    #[tokio::test]
    async fn a_chunk_not_followed_by_a_line_break_is_refused() {
        for bad in [
            &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhello0\r\n\r\n"[..],
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloXX0\r\n\r\n",
        ] {
            assert_eq!(fetch(bad, 100).await.unwrap_err(), "invalid chunk");
            assert_eq!(copy(bad, 100).await.1.unwrap_err(), "invalid chunk");
        }
    }

    #[tokio::test]
    async fn a_chunked_body_fed_one_byte_at_a_time_arrives_whole() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            s.set_nodelay(true).unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            for byte in b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;x=y\r\nhello\r\n6\r\n world\r\n0\r\n\r\n" {
                s.write_all(&[*byte]).await.unwrap();
                tokio::time::sleep(std::time::Duration::from_millis(1)).await;
            }
        });
        let t = Target::parse(&format!("http://{addr}/x")).unwrap();
        let (_, body) = get(addr, &t, Version::Http11, &[]).await.unwrap();
        let mut seen = Vec::new();
        let body = body.read(100, |n| seen.push(n)).await.unwrap();
        assert_eq!(body, b"hello world");
        assert!(seen.is_sorted(), "{seen:?}");
        assert_eq!(seen.last(), Some(&11));
    }

    #[tokio::test]
    async fn an_empty_body_does_not_wait_for_the_server_to_close() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        let t = Target::parse(&format!("http://{addr}/x")).unwrap();
        let (_, body) = get(addr, &t, Version::Http11, &[]).await.unwrap();
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), body.read(100, |_| {}));
        assert_eq!(read.await.expect("waited for the close").unwrap(), b"");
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

    #[tokio::test]
    async fn a_chunk_announcing_more_than_the_limit_is_refused_before_anything_is_written() {
        let (out, done) = copy(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n0123",
            10,
        )
        .await;
        assert_eq!(done, Err("the response is too big".to_owned()));
        assert_eq!(out, b"");
        let (out, done) = copy(
            b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nb\r\n0123456789a\r\n0\r\n\r\n",
            11,
        )
        .await;
        assert_eq!(done, Ok(11));
        assert_eq!(out, b"0123456789a");
    }

    async fn paced(first: Vec<u8>, then: Vec<u8>, go: tokio::sync::oneshot::Receiver<()>) -> Body {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            s.write_all(&first).await.unwrap();
            let _ = go.await;
            let _ = s.write_all(&then).await;
        });
        let t = Target::parse(&format!("http://{addr}/x")).unwrap();
        get(addr, &t, Version::Http11, &[]).await.unwrap().1
    }

    #[tokio::test]
    async fn bytes_past_the_announced_length_are_not_written() {
        let (release, go) = tokio::sync::oneshot::channel();
        let body = paced(
            b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nhe".to_vec(),
            b"lloEXTRA".to_vec(),
            go,
        )
        .await;
        let mut release = Some(release);
        let mut out = Vec::new();
        let done = body
            .copy_to(&mut out, 100, std::time::Duration::from_secs(5), |_, _| {
                if let Some(r) = release.take() {
                    let _ = r.send(());
                }
            })
            .await;
        assert_eq!(done, Ok(5));
        assert_eq!(out, b"hello");
    }

    #[tokio::test]
    async fn a_chunk_size_line_that_never_ends_is_refused_while_it_is_still_coming() {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            s.write_all(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n")
                .await
                .unwrap();
            while s.write_all(&[b'1'; MAX_CHUNK_LINE + 1]).await.is_ok() {
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
        });
        let t = Target::parse(&format!("http://{addr}/x")).unwrap();
        let (_, body) = get(addr, &t, Version::Http11, &[]).await.unwrap();
        let read = tokio::time::timeout(std::time::Duration::from_secs(5), body.read(100, |_| {}));
        assert_eq!(
            read.await.expect("still reading the line"),
            Err("invalid chunk size".to_owned())
        );
    }

    #[tokio::test]
    async fn a_chunk_size_line_of_exactly_the_limit_is_read() {
        let mut first = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5;".to_vec();
        first.resize(first.len() + MAX_CHUNK_LINE - 2, b'x');
        let (release, go) = tokio::sync::oneshot::channel();
        let body = paced(first, b"\r\nhello\r\n0\r\n\r\n".to_vec(), go).await;
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let _ = release.send(());
        });
        assert_eq!(body.read(100, |_| {}).await, Ok(b"hello".to_vec()));
    }

    #[tokio::test]
    async fn a_wrong_chunk_ending_is_named_even_when_nothing_follows_it() {
        let bad = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n5\r\nhelloXX";
        assert_eq!(fetch(bad, 100).await, Err("invalid chunk".to_owned()));
    }
}
