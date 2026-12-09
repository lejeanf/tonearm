//! Test server and tiny clients shared by the integration tests.

#![allow(dead_code)]

use std::io::Write as _;
use std::net::SocketAddr;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use serde_json::Value;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};
use tonearm::assets::{Asset, AssetSet};
use tonearm::inline_hashes::inline_hashes;
use tonearm::web::admin::AdminToken;
use tonearm::web::server::{WebConfig, serve};
use tonearm_proto::{ClientMsg, Command, ServerMsg};

pub const T: Duration = Duration::from_secs(3);

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub const INDEX_HTML: &str = "<!doctype html><html><head><style>html{background:#121214}</style>\
<script type=\"module\">import init from '/app-0123456789abcdef.js'; init();</script></head>\
<body><div id=\"app\"></div></body></html>";

pub const APP_JS: &str = "export default function init() { console.log('tonearm'); }\n";

/// A realistic mini interface: hashed bundle, shell, manifest, service worker. Variants are
/// really compressed (the bundle is repetitive, so both are smaller than the original).
pub fn fixture_assets() -> &'static AssetSet {
    fn leak(bytes: Vec<u8>) -> &'static [u8] {
        Box::leak(bytes.into_boxed_slice())
    }
    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }
    fn brotli(data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut w = brotli::CompressorWriter::new(&mut out, 4096, 5, 22);
            w.write_all(data).unwrap();
        }
        out
    }
    let big_js = APP_JS.repeat(200);
    let entries: [(&'static str, String); 4] = [
        ("app-0123456789abcdef.js", big_js),
        ("index.html", INDEX_HTML.to_owned()),
        ("manifest.webmanifest", "{\"name\":\"Tonearm\"}".repeat(50)),
        ("sw.js", "self.addEventListener('fetch',()=>{});".repeat(50)),
    ];
    let files: Vec<Asset> = entries
        .iter()
        .map(|(path, text)| Asset {
            path,
            identity: leak(text.clone().into_bytes()),
            brotli: Some(leak(brotli(text.as_bytes()))),
            gzip: Some(leak(gzip(text.as_bytes()))),
            digest: Box::leak(format!("digest-of-{path}").into_boxed_str()),
        })
        .collect();
    let hashes = inline_hashes(INDEX_HTML);
    let strs = |v: Vec<String>| -> &'static [&'static str] {
        Box::leak(
            v.into_iter()
                .map(|s| &*Box::leak(s.into_boxed_str()))
                .collect::<Vec<&'static str>>()
                .into_boxed_slice(),
        )
    };
    Box::leak(Box::new(AssetSet {
        files: Box::leak(files.into_boxed_slice()),
        script_hashes: strs(hashes.scripts),
        style_hashes: strs(hashes.styles),
    }))
}

pub struct Harness {
    pub addr: SocketAddr,
    _stop: tokio::sync::oneshot::Sender<()>,
}

pub async fn harness() -> Result<Harness, Box<dyn std::error::Error>> {
    harness_with(None, fixture_assets()).await
}

pub async fn harness_with(
    admin_token: Option<AdminToken>,
    assets: &'static AssetSet,
) -> Result<Harness, Box<dyn std::error::Error>> {
    harness_tuned(admin_token, assets, |_| {}).await
}

/// Request timeout of the test server (short, so the slow-body test is quick).
pub const TEST_REQUEST_TIMEOUT: Duration = Duration::from_millis(800);

/// Like [`harness_with`], then `tune` may change the web config. By default the loopback
/// address is the trusted proxy, so the tests can send forwarded headers.
pub async fn harness_tuned(
    admin_token: Option<AdminToken>,
    assets: &'static AssetSet,
    tune: impl FnOnce(&mut WebConfig),
) -> Result<Harness, Box<dyn std::error::Error>> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let addr = listener.local_addr()?;
    let (stop, rx) = tokio::sync::oneshot::channel::<()>();
    let mut cfg = WebConfig {
        trust_forwarded_headers: true,
        trusted_proxies: vec!["127.0.0.1".parse()?, "::1".parse()?],
        request_timeout: TEST_REQUEST_TIMEOUT,
        allowed_origins: vec!["http://player.example.com:8443".to_owned()],
        allowed_hosts: vec!["player.example.net".to_owned()],
        hostname: "tonearm".to_owned(),
        admin_token,
        state_dir: None,
        ..WebConfig::default()
    };
    tune(&mut cfg);
    tokio::spawn(serve(listener, cfg, assets, async {
        let _ = rx.await;
    }));
    Ok(Harness { addr, _stop: stop })
}

pub async fn connect(h: &Harness) -> Result<Ws, Box<dyn std::error::Error>> {
    let (ws, _) = tokio::time::timeout(T, connect_async(format!("ws://{}/ws", h.addr))).await??;
    Ok(ws)
}

/// Connect with an optional `Origin` header; returns the handshake status.
pub async fn connect_with_origin(
    h: &Harness,
    origin: Option<&str>,
) -> Result<u16, Box<dyn std::error::Error>> {
    use tokio_tungstenite::tungstenite::Error as WsErr;
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let mut req = format!("ws://{}/ws", h.addr).into_client_request()?;
    if let Some(o) = origin {
        req.headers_mut().insert("origin", o.parse()?);
    }
    match tokio::time::timeout(T, connect_async(req)).await? {
        Ok((_, resp)) => Ok(resp.status().as_u16()),
        Err(WsErr::Http(resp)) => Ok(resp.status().as_u16()),
        Err(e) => Err(e.into()),
    }
}

/// Next JSON text frame (pings etc. skipped).
pub async fn next_json(ws: &mut Ws) -> Result<Value, Box<dyn std::error::Error>> {
    loop {
        let msg = tokio::time::timeout(T, ws.next())
            .await?
            .ok_or("socket closed")??;
        if let Message::Text(t) = msg {
            return Ok(serde_json::from_str(t.as_ref())?);
        }
    }
}

/// A fresh temporary directory, removed when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    /// `tonearm-<tag>-<pid>-<n>` under the system temp directory, created empty.
    pub fn new(tag: &str) -> std::io::Result<Self> {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir)?;
        Ok(Self(dir))
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Next message from the server, parsed.
pub async fn next_msg(ws: &mut Ws) -> Result<ServerMsg, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(next_json(ws).await?)?)
}

/// Sends a command and waits for its `Ack`; the error it carries, if any.
pub async fn send(
    ws: &mut Ws,
    id: u32,
    cmd: Command,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let msg = ClientMsg::Command { id, cmd };
    ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
    for _ in 0..500 {
        if let ServerMsg::Ack(a) = next_msg(ws).await?
            && a.id == id
        {
            return Ok(a.error);
        }
    }
    Err("no ack".into())
}

/// Reads messages until `pick` returns something.
pub async fn until<T>(
    ws: &mut Ws,
    mut pick: impl FnMut(&ServerMsg) -> Option<T>,
) -> Result<T, Box<dyn std::error::Error>> {
    for _ in 0..500 {
        let m = next_msg(ws).await?;
        if let Some(t) = pick(&m) {
            return Ok(t);
        }
    }
    Err("the message never came".into())
}

/// Polls every 20 ms until `ok` holds; an error naming `what` after `limit`.
pub async fn eventually(
    what: &str,
    limit: Duration,
    mut ok: impl FnMut() -> bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    while !ok() {
        if t0.elapsed() > limit {
            return Err(format!("{what}: never happened").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

pub struct HttpResp {
    pub status: u16,
    pub headers: String,
    pub body: Vec<u8>,
}

impl HttpResp {
    pub fn header(&self, name: &str) -> Option<String> {
        self.headers.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            k.trim()
                .eq_ignore_ascii_case(name)
                .then(|| v.trim().to_string())
        })
    }
}

pub async fn http_get(
    addr: SocketAddr,
    path: &str,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request(addr, "GET", path, &[], None).await
}

pub async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request_bytes(addr, method, path, headers, body.map(str::as_bytes)).await
}

/// [`http_request`] with a binary body.
pub async fn http_request_bytes(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request_within(T, addr, method, path, headers, body).await
}

/// [`http_request_bytes`] for a server that may take up to `limit` to answer.
pub async fn http_request_within(
    limit: Duration,
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    let mut s = TcpStream::connect(addr).await?;
    let mut req = format!("{method} {path} HTTP/1.1\r\nConnection: close\r\n");
    // `Host: localhost` unless the test names its own.
    if !headers.iter().any(|(k, _)| k.eq_ignore_ascii_case("host")) {
        req.push_str("Host: localhost\r\n");
    }
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    if let Some(b) = body {
        req.push_str(&format!("Content-Length: {}\r\n", b.len()));
    }
    req.push_str("\r\n");
    s.write_all(req.as_bytes()).await?;
    s.write_all(body.unwrap_or_default()).await?;
    let mut raw = Vec::new();
    tokio::time::timeout(limit, s.read_to_end(&mut raw)).await??;
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or("no header end")?;
    let head = String::from_utf8_lossy(&raw[..split]).to_string();
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .ok_or("no status")?
        .parse()?;
    let headers = head.lines().skip(1).collect::<Vec<_>>().join("\n");
    let mut body = raw[split + 4..].to_vec();
    // Connection: close with a chunked body would need decoding; the bodies under test have a
    // content-length, so the raw tail is the body.
    if headers
        .to_ascii_lowercase()
        .contains("transfer-encoding: chunked")
    {
        body = Vec::new();
    }
    Ok(HttpResp {
        status,
        headers,
        body,
    })
}
