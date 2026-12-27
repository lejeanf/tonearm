#![allow(dead_code)]

pub mod fake_room;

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
use tonearm::engine::{self, EngineConfig};
use tonearm::inline_hashes::inline_hashes;
use tonearm::library::{self, LibraryConfig, PhotosConfig};
use tonearm::mpd::fake::{FakeMpd, Server};
use tonearm::mpd::{Client, Endpoint};
use tonearm::trash::TRASH_DIR;
use tonearm::web::admin::AdminToken;
use tonearm::web::server::{WebConfig, serve};
use tonearm_proto::{ClientMsg, Command, ServerMsg};

pub const T: Duration = Duration::from_secs(3);

pub type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

pub const INDEX_HTML: &str = "<!doctype html><html><head><style>html{background:#121214}</style>\
<script type=\"module\">import init from '/app-0123456789abcdef.js'; init();</script></head>\
<body><div id=\"app\"></div></body></html>";

pub const APP_JS: &str = "export default function init() { console.log('tonearm'); }\n";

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

pub const TEST_REQUEST_TIMEOUT: Duration = Duration::from_millis(800);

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

pub async fn next_besides_jobs(ws: &mut Ws) -> Result<Value, Box<dyn std::error::Error>> {
    loop {
        let msg = next_json(ws).await?;
        if msg["type"] != "job" {
            return Ok(msg);
        }
    }
}

pub struct TempDir(PathBuf);

impl TempDir {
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

pub async fn next_msg(ws: &mut Ws) -> Result<ServerMsg, Box<dyn std::error::Error>> {
    Ok(serde_json::from_value(next_json(ws).await?)?)
}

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

pub async fn http_request_bytes(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request_within(T, addr, method, path, headers, body).await
}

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

pub fn serve_fake(mpd: &FakeMpd, dir: &Path) -> std::io::Result<(Server, Client)> {
    let socket = dir.join("mpd.sock");
    let server = mpd.serve_unix(&socket)?;
    Ok((server, Client::new(Endpoint::Unix(socket), None)))
}

pub struct MpdRig {
    pub mpd: FakeMpd,
    pub server: Server,
    pub player: engine::Handle,
    pub library: library::Handle,
    pub client: Client,
}

pub fn mpd_rig(mpd: FakeMpd, dir: &Path, photos: Option<PhotosConfig>) -> std::io::Result<MpdRig> {
    let state = dir.join("state");
    std::fs::create_dir_all(&state)?;
    let (server, client) = serve_fake(&mpd, dir)?;
    let player = engine::spawn(EngineConfig {
        client: client.clone(),
        state_dir: None,
    });
    let library = library::spawn(LibraryConfig {
        client: client.clone(),
        state_dir: Some(state),
        music_root: None,
        photos,
    });
    Ok(MpdRig {
        mpd,
        server,
        player,
        library,
        client,
    })
}

pub async fn http_json(
    addr: SocketAddr,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let text = body.map(Value::to_string);
    let headers: &[(&str, &str)] = match body {
        Some(_) => &[("Content-Type", "application/json")],
        None => &[],
    };
    let r = http_request(addr, method, path, headers, text.as_deref()).await?;
    let value = serde_json::from_slice(&r.body)
        .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&r.body).into_owned()));
    Ok((r.status, value))
}

pub fn flac_tagged(sum: u8, tag: &str) -> Vec<u8> {
    let mut v = b"fLaC".to_vec();
    v.extend([0x00, 0, 0, 34]);
    let mut info = [0u8; 34];
    info[18..34].fill(sum);
    v.extend(info);
    v.extend([0x84, 0, 0, u8::try_from(tag.len()).unwrap_or(0)]);
    v.extend(tag.as_bytes());
    v.extend(b"frames");
    v
}

pub fn flac_of(size: usize) -> Vec<u8> {
    let mut v = b"fLaC".to_vec();
    v.extend([0x80, 0, 0, 34]);
    v.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
    v.extend([0x01, 0xF4, 0x00, 0xF0, 0, 0, 0, 0]);
    v.extend([0; 16]);
    v.extend([0xFF, 0xF8, 0xC4, 0x08]);
    v.resize(size, 0x55);
    v
}

pub fn in_trash(root: &Path, p: &str) -> bool {
    std::fs::read_dir(root.join(TRASH_DIR))
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.path().join(p).exists())
}

#[cfg(unix)]
pub fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt as _;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).expect("mode");
}

#[cfg(not(unix))]
pub fn set_mode(_: &Path, _: u32) {}

pub fn with_one_blocking_thread<T>(work: impl Future<Output = T>) -> T {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .expect("runtime")
        .block_on(work)
}

pub async fn hold_the_blocking_thread() -> std::sync::mpsc::Sender<()> {
    let (started, running) = tokio::sync::oneshot::channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    drop(tokio::task::spawn_blocking(move || {
        let _ = started.send(());
        held.recv()
    }));
    running.await.expect("the blocking thread is held");
    release
}

pub async fn blocking_work_done() {
    tokio::task::spawn_blocking(|| ())
        .await
        .expect("the blocking thread is free");
}

pub async fn give_up_waiting_until(ended: impl Fn() -> bool) {
    let started = Instant::now();
    while !ended() {
        assert!(started.elapsed() < Duration::from_secs(60), "never ended");
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::time::resume();
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[cfg(target_os = "linux")]
pub fn resident(path: &Path) -> Option<u64> {
    use std::os::fd::AsRawFd as _;
    let file = std::fs::File::open(path).expect("open");
    let len = usize::try_from(file.metadata().expect("size").len()).expect("fits");
    // SAFETY: statfs fills the zeroed struct it is given for an open descriptor.
    let kind = unsafe {
        let mut found: libc::statfs = std::mem::zeroed();
        assert_eq!(libc::fstatfs(file.as_raw_fd(), &raw mut found), 0, "statfs");
        found.f_type
    };
    if len == 0 || kind == libc::TMPFS_MAGIC {
        println!("{}: not held on a disk, nothing to measure", path.display());
        return None;
    }
    // SAFETY: a read-only shared mapping of an open file, never read, unmapped before returning.
    let held = unsafe {
        let none = std::ptr::null_mut();
        let map = libc::mmap(
            none,
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        );
        assert_ne!(map, libc::MAP_FAILED, "mmap");
        let page = usize::try_from(libc::sysconf(libc::_SC_PAGESIZE)).expect("page size");
        let mut seen = vec![0u8; len.div_ceil(page)];
        assert_eq!(libc::mincore(map, len, seen.as_mut_ptr()), 0, "mincore");
        libc::munmap(map, len);
        seen.iter().filter(|b| **b & 1 == 1).count() * page
    };
    Some(held as u64)
}

#[cfg(not(target_os = "linux"))]
pub fn resident(_: &Path) -> Option<u64> {
    None
}
