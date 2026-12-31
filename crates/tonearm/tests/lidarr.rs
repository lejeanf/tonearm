mod support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::SinkExt;
use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio_tungstenite::tungstenite::Message;
use tonearm::mpd::fake::{FakeMpd, FakeSong, Server, demo_library};
use tonearm_proto::{ClientMsg, Command};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = "0123456789abcdef0123456789abcdef";
const ARTIST: &str = "11111111-aaaa-4bbb-8ccc-000000000001";
const ALBUM1: &str = "22222222-aaaa-4bbb-8ccc-000000000002";
const ALBUM2: &str = "33333333-aaaa-4bbb-8ccc-000000000003";
const NEW_ARTIST: &str = "44444444-aaaa-4bbb-8ccc-000000000004";

#[derive(Default)]
struct Album {
    id: i64,
    mbid: &'static str,
    title: &'static str,
    date: &'static str,
    monitored: bool,
    files: u32,
    total: u32,
    hidden: bool,
}

#[derive(Default)]
struct Mock {
    redirect: bool,
    refuse_add: bool,
    not_lidarr: bool,
    forbidden: bool,
    artist_added: bool,
    artist_monitored: bool,
    new_items: String,
    albums: Vec<Album>,
    queue: Option<(f64, f64, &'static str, &'static str, &'static str)>,
    log: Vec<(String, String, String, String)>,
    slow: Duration,
    no_files: bool,
}

impl Mock {
    fn new() -> Self {
        Self {
            new_items: "none".into(),
            albums: vec![
                Album {
                    id: 21,
                    mbid: ALBUM1,
                    title: "First Light",
                    date: "2019-05-03T00:00:00Z",
                    total: 10,
                    ..Album::default()
                },
                Album {
                    id: 22,
                    mbid: ALBUM2,
                    title: "Second Wind",
                    date: "2021-09-10T00:00:00Z",
                    total: 8,
                    ..Album::default()
                },
            ],
            ..Self::default()
        }
    }

    fn artist(&self) -> Value {
        json!({
            "id": if self.artist_added { 7 } else { 0 },
            "artistName": "Example Artist", "disambiguation": "",
            "foreignArtistId": ARTIST, "monitored": self.artist_monitored,
            "monitorNewItems": self.new_items, "path": "/music/Example Artist",
            "rootFolderPath": "/music", "images": [], "genres": ["rock"], "tags": []
        })
    }

    fn album(&self, a: &Album) -> Value {
        json!({
            "id": if self.artist_added { a.id } else { 0 },
            "title": a.title, "foreignAlbumId": a.mbid, "albumType": "Album",
            "secondaryTypes": [], "releaseDate": a.date, "monitored": a.monitored,
            "artistId": if self.artist_added { 7 } else { 0 },
            "artist": self.artist(),
            "statistics": {"trackFileCount": a.files, "trackCount": a.total,
                           "totalTrackCount": a.total, "sizeOnDisk": 1, "percentOfTracks": 0.0},
            "images": [], "releases": [{"id": 1, "foreignReleaseId": format!("5{}", &a.mbid[1..]), "title": a.title}]
        })
    }

    fn handle(&mut self, method: &str, target: &str, body: &str) -> (u16, String) {
        let (path, query) = target.split_once('?').unwrap_or((target, ""));
        let body_json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
        let ok = |v: Value| (200, v.to_string());
        match (method, path) {
            ("GET", "/api/v1/system/status") if self.redirect => (302, "{}".into()),
            ("GET", "/api/v1/system/status") if self.not_lidarr => (200, "<html>hi</html>".into()),
            ("GET", "/api/v1/system/status") => ok(json!({
                "appName": "Lidarr", "instanceName": "Lidarr", "version": "3.0.1.4866",
                "isDocker": true, "urlBase": ""
            })),
            ("GET", "/api/v1/rootfolder") => ok(json!([
                {"id": 1, "path": "/music", "accessible": true, "freeSpace": 100},
                {"id": 2, "path": "/other", "accessible": true, "freeSpace": 100}
            ])),
            ("GET", "/api/v1/qualityprofile") => {
                ok(json!([{"id": 1, "name": "Lossless"}, {"id": 2, "name": "\u{1b}Any\u{7}"}]))
            }
            ("GET", "/api/v1/metadataprofile") => ok(json!([{"id": 1, "name": "Stan\u{0}dard"}])),
            ("GET", "/api/v1/search") => {
                let mut items =
                    vec![json!({"foreignId": ARTIST, "id": 0, "artist": self.artist()})];
                for a in &self.albums {
                    items.push(json!({"foreignId": a.mbid, "id": 0, "album": self.album(a)}));
                }
                ok(Value::Array(items))
            }
            ("GET", "/api/v1/artist") => ok(if self.artist_added && query.contains(ARTIST) {
                json!([self.artist()])
            } else {
                json!([])
            }),
            ("GET", "/api/v1/artist/lookup") => {
                let mut a = self.artist();
                if query.contains(NEW_ARTIST) {
                    a["foreignArtistId"] = json!(NEW_ARTIST);
                }
                ok(json!([a]))
            }
            ("POST", "/api/v1/artist") => {
                self.artist_added = true;
                self.artist_monitored = body_json["monitored"].as_bool().unwrap_or(false);
                self.new_items = body_json["monitorNewItems"]
                    .as_str()
                    .unwrap_or("none")
                    .to_owned();
                ok(self.artist())
            }
            ("GET", "/api/v1/artist/7") => ok(self.artist()),
            ("PUT", "/api/v1/artist/7") => {
                self.artist_monitored = body_json["monitored"].as_bool().unwrap_or(false);
                self.new_items = body_json["monitorNewItems"]
                    .as_str()
                    .unwrap_or("none")
                    .to_owned();
                ok(self.artist())
            }
            ("GET", "/api/v1/album/lookup") => {
                let list: Vec<Value> = self
                    .albums
                    .iter()
                    .filter(|a| query.contains(a.mbid))
                    .map(|a| self.album(a))
                    .collect();
                ok(Value::Array(list))
            }
            ("POST", "/api/v1/album") if self.refuse_add => (
                400,
                json!([{"errorMessage": "Album is excluded by the metadata profile"}]).to_string(),
            ),
            ("POST", "/api/v1/album") => {
                let id = body_json["foreignAlbumId"].as_str().unwrap_or_default();
                if let Some(a) = self.albums.iter_mut().find(|a| a.mbid == id) {
                    a.hidden = false;
                }
                match self.albums.iter().find(|a| a.mbid == id) {
                    Some(a) => ok(self.album(a)),
                    None => (400, "{}".into()),
                }
            }
            ("PUT", "/api/v1/album/monitor") => {
                for id in body_json["albumIds"].as_array().into_iter().flatten() {
                    for a in self.albums.iter_mut().filter(|a| Some(a.id) == id.as_i64()) {
                        a.monitored = body_json["monitored"].as_bool().unwrap_or(false);
                    }
                }
                ok(json!([]))
            }
            ("GET", "/api/v1/album") if !self.artist_added => ok(json!([])),
            ("GET", "/api/v1/album") => {
                let wanted: Vec<i64> = query
                    .split('&')
                    .filter_map(|kv| kv.strip_prefix("albumIds="))
                    .filter_map(|v| v.parse().ok())
                    .collect();
                let list: Vec<Value> = self
                    .albums
                    .iter()
                    .filter(|a| !a.hidden)
                    .filter(|a| {
                        if query.contains("artistId=7") {
                            true
                        } else if let Some(m) = query.strip_prefix("foreignAlbumId=") {
                            m == a.mbid
                        } else {
                            wanted.contains(&a.id)
                        }
                    })
                    .map(|a| self.album(a))
                    .collect();
                ok(Value::Array(list))
            }
            ("GET", p) if p.starts_with("/api/v1/album/") => {
                let id: i64 = p["/api/v1/album/".len()..].parse().unwrap_or(0);
                match self.albums.iter().find(|a| a.id == id && !a.hidden) {
                    Some(a) => ok(self.album(a)),
                    None => (404, json!({"message": "NotFound"}).to_string()),
                }
            }
            ("POST", "/api/v1/command") => ok(json!({"id": 1, "name": body_json["name"]})),
            ("GET", "/api/v1/command/1") => ok(json!({"id": 1, "status": "completed"})),
            ("GET", "/api/v1/release") => ok(json!([])),
            ("POST", "/api/v1/release/push") => ok(json!(
                {"approved": false, "rejected": true, "rejections": ["FLAC is not wanted in profile"]}
            )),
            ("GET", "/api/v1/queue") => {
                let records: Vec<Value> = self
                    .queue
                    .iter()
                    .map(|(size, left, status, state, tracked)| {
                        json!({
                            "id": 1, "artistId": 7, "albumId": 21, "size": size,
                            "sizeleft": left, "status": status,
                            "trackedDownloadStatus": tracked, "trackedDownloadState": state,
                            "statusMessages": [], "title": "Example Artist - First Light"
                        })
                    })
                    .collect();
                ok(
                    json!({"page": 1, "pageSize": 200, "totalRecords": records.len(), "records": records}),
                )
            }
            ("GET", "/api/v1/trackfile") if self.no_files => ok(json!([])),
            ("GET", "/api/v1/trackfile") => ok(json!([
                {"id": 1, "albumId": 21, "path": "/music/Example Artist/First Light (2019)/01 Song.flac"}
            ])),
            _ => (404, json!({"message": "NotFound"}).to_string()),
        }
    }
}

async fn serve_mock(mock: Arc<Mutex<Mock>>) -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let mock = mock.clone();
            tokio::spawn(async move {
                let mut raw = Vec::new();
                let mut buf = [0u8; 4096];
                let head_end = loop {
                    if let Some(i) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                        break i;
                    }
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                };
                let head = String::from_utf8_lossy(&raw[..head_end]).into_owned();
                let header = |name: &str| {
                    head.lines().skip(1).find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case(name)
                            .then(|| v.trim().to_owned())
                    })
                };
                let len: usize = header("content-length")
                    .and_then(|v| v.parse().ok())
                    .unwrap_or(0);
                while raw.len() < head_end + 4 + len {
                    match s.read(&mut buf).await {
                        Ok(0) | Err(_) => return,
                        Ok(n) => raw.extend_from_slice(&buf[..n]),
                    }
                }
                let body =
                    String::from_utf8_lossy(&raw[head_end + 4..head_end + 4 + len]).into_owned();
                let mut first = head.lines().next().unwrap_or_default().split_whitespace();
                let (method, target) = (
                    first.next().unwrap_or_default().to_owned(),
                    first.next().unwrap_or_default().to_owned(),
                );
                let key = header("x-api-key").unwrap_or_default();
                let (status, out, delay) = {
                    let mut m = mock.lock().unwrap();
                    let path = target.split('?').next().unwrap_or_default();
                    let delay = if path == "/api/v1/search" || path.ends_with("/lookup") {
                        m.slow
                    } else {
                        Duration::ZERO
                    };
                    m.log
                        .push((method.clone(), target.clone(), body.clone(), key.clone()));
                    let (status, out) = if m.forbidden {
                        (403, "Forbidden".to_owned())
                    } else if key != KEY {
                        (401, json!({"message": "Unauthorized"}).to_string())
                    } else {
                        m.handle(&method, &target, &body)
                    };
                    (status, out, delay)
                };
                tokio::time::sleep(delay).await;
                let location = if status == 302 {
                    "Location: http://198.51.100.9/elsewhere\r\n"
                } else {
                    ""
                };
                let location = if status == 401 {
                    "Server: Kestrel\r\n".to_owned()
                } else {
                    location.to_owned()
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\n{location}Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                    out.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
            });
        }
    });
    addr
}

struct Rig {
    web: Harness,
    mock: Arc<Mutex<Mock>>,
    mock_addr: SocketAddr,
    mpd: FakeMpd,
    _server: Server,
    dir: TempDir,
}

async fn rig(
    admin: Option<tonearm::web::admin::AdminToken>,
) -> Result<Rig, Box<dyn std::error::Error>> {
    rig_tuned(admin, |_| {}).await
}

async fn rig_tuned(
    admin: Option<tonearm::web::admin::AdminToken>,
    tune: impl FnOnce(&mut tonearm::web::server::WebConfig) + Send + 'static,
) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = TempDir::new("lidarr")?;
    let state = dir.join("state");
    std::fs::create_dir_all(&state)?;
    let mock = Arc::new(Mutex::new(Mock::new()));
    let mock_addr = serve_mock(mock.clone()).await;
    let MpdRig {
        mpd,
        server,
        player,
        library,
        ..
    } = mpd_rig(FakeMpd::new(demo_library()), &dir, None)?;
    let (secrets, _) = tonearm::secrets::Secrets::load(&state, None)?;
    let secrets = Arc::new(Mutex::new(secrets));
    let st = state.clone();
    let web = harness_tuned(admin, fixture_assets(), move |cfg| {
        cfg.player = Some(player);
        cfg.library = Some(library);
        cfg.state_dir = Some(st);
        cfg.secrets = Some(secrets);
        cfg.lidarr_poll = Some(Duration::from_millis(60));
        cfg.request_timeout = Duration::from_secs(20);
        tune(cfg);
    })
    .await?;
    Ok(Rig {
        web,
        mock,
        mock_addr,
        mpd,
        _server: server,
        dir,
    })
}

impl Rig {
    fn url(&self) -> String {
        format!("http://{}", self.mock_addr)
    }

    async fn get(&self, path: &str) -> Result<(u16, Value), Box<dyn std::error::Error>> {
        http_json(self.web.addr, "GET", path, None).await
    }

    async fn post(
        &self,
        path: &str,
        body: Value,
    ) -> Result<(u16, Value), Box<dyn std::error::Error>> {
        http_json(self.web.addr, "POST", path, Some(&body)).await
    }

    async fn configure(&self, ws: &mut Ws) -> TestResult {
        assert_eq!(set_setting(ws, 1, "lidarr.url", &self.url()).await?, None);
        assert_eq!(
            self.post("/api/lidarr/key", json!({"key": KEY})).await?.0,
            204
        );
        Ok(())
    }

    fn log(&self) -> Vec<(String, String, String, String)> {
        self.mock.lock().unwrap().log.clone()
    }

    fn calls(&self, method: &str, path: &str) -> Vec<Value> {
        self.log()
            .into_iter()
            .filter(|(m, p, _, _)| m == method && p.split('?').next() == Some(path))
            .map(|(_, _, b, _)| serde_json::from_str(&b).unwrap_or(Value::Null))
            .collect()
    }
}

#[tokio::test]
async fn a_slskd_key_given_as_a_credential_is_not_replaced_from_the_page() -> TestResult {
    let dir = TempDir::new("lidarr-credential")?;
    let credentials = dir.join("credentials");
    let state = dir.join("state");
    std::fs::create_dir_all(&credentials)?;
    std::fs::create_dir_all(&state)?;
    let name = tonearm::lidarr::SLSKD_KEY_NAME;
    std::fs::write(credentials.join(name), "from-systemd\n")?;
    let (secrets, _) = tonearm::secrets::Secrets::load(&state, Some(&credentials))?;
    let secrets = Arc::new(Mutex::new(secrets));
    let kept = secrets.clone();
    let r = rig_tuned(None, move |cfg| cfg.secrets = Some(secrets)).await?;
    for key in ["from-the-page", ""] {
        let (status, said) = r.post("/api/lidarr/slskd-key", json!({"key": key})).await?;
        assert_eq!(status, 422, "{said}");
        assert!(
            said.as_str()
                .is_some_and(|s| s.contains("systemd credential")),
            "{said}"
        );
    }
    assert_eq!(
        kept.lock()
            .unwrap()
            .get(name)
            .map(|k| k.expose().to_owned()),
        Some("from-systemd".to_owned())
    );
    assert!(!state.join("secrets.json").exists());
    Ok(())
}

async fn set_setting(
    ws: &mut Ws,
    id: u32,
    key: &str,
    value: &str,
) -> Result<Option<String>, Box<dyn std::error::Error>> {
    let msg = ClientMsg::Command {
        id,
        cmd: Command::SetSetting {
            key: key.to_owned(),
            value: value.to_owned(),
        },
    };
    ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
    for _ in 0..500 {
        let v = next_json(ws).await?;
        if v["type"] == "ack" && v["id"] == id {
            return Ok(v["error"].as_str().map(str::to_owned));
        }
    }
    Err("no ack".into())
}

async fn wait_state(
    ws: &mut Ws,
    what: &str,
    ok: impl Fn(&Value) -> bool,
) -> Result<Value, Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    loop {
        if t0.elapsed() > Duration::from_secs(10) {
            return Err(format!("{what}: never happened").into());
        }
        let Ok(v) = tokio::time::timeout(Duration::from_millis(500), next_json(ws)).await else {
            continue;
        };
        let v = v?;
        if v["type"] == "lidarr" && ok(&v) {
            return Ok(v);
        }
    }
}

fn item<'a>(state: &'a Value, id: &str) -> Option<&'a Value> {
    state["requests"].as_array()?.iter().find(|r| r["id"] == id)
}

#[tokio::test]
async fn it_is_not_configured_until_an_address_and_a_key_are_saved() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    let first = wait_state(&mut ws, "first state", |_| true).await?;
    assert_eq!(first["configured"], false);
    assert_eq!(first["key_set"], false);
    assert_eq!(r.get("/api/lidarr/search?q=example").await?.0, 409);
    let (status, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(status, 200);
    assert_eq!(test["ok"], false);
    assert!(
        test["problem"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("not set up")
    );

    let link_local = format!("http://{}.{}.{}.{}", 169, 254, 169, 254);
    for bad in [
        "ftp://192.0.2.10",
        link_local.as_str(),
        "192.0.2.10",
        "http://u:p@192.0.2.10",
    ] {
        assert!(
            set_setting(&mut ws, 2, "lidarr.url", bad).await?.is_some(),
            "{bad}"
        );
    }
    assert_eq!(set_setting(&mut ws, 3, "lidarr.url", &r.url()).await?, None);
    let st = r.get("/api/lidarr").await?.1;
    assert_eq!(st["configured"], false);
    assert_eq!(r.get("/api/lidarr/search?q=example").await?.0, 409);
    assert!(
        set_setting(&mut ws, 4, "lidarr.quality_profile", "x")
            .await?
            .is_some()
    );
    assert!(
        set_setting(&mut ws, 5, "lidarr.root_folder", "/music/\u{7}")
            .await?
            .is_some()
    );
    Ok(())
}

#[tokio::test]
async fn a_wrong_key_is_reported_and_the_key_is_never_sent_back() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    assert_eq!(set_setting(&mut ws, 1, "lidarr.url", &r.url()).await?, None);
    assert_eq!(
        r.post("/api/lidarr/key", json!({"key": "wrong-key"}))
            .await?
            .0,
        204
    );
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["ok"], false);
    assert_eq!(test["problem"]["reason"], "unauthorized", "{test}");
    let (status, search) = r.get("/api/lidarr/search?q=example").await?;
    assert_eq!(status, 502);
    assert_eq!(search["reason"], "unauthorized", "{search}");
    let st = r.get("/api/lidarr").await?.1;
    assert_eq!(st["configured"], true);
    assert!(!st.to_string().contains("wrong-key"));

    assert_eq!(r.post("/api/lidarr/key", json!({"key": KEY})).await?.0, 204);
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["ok"], true);
    assert_eq!(test["version"], "3.0.1.4866");
    let state = r.get("/api/lidarr").await?.1;
    assert_eq!(state["key_set"], true);
    assert!(!state.to_string().contains(KEY));
    let secrets = std::fs::read_to_string(r.dir.join("state/secrets.json"))?;
    assert!(secrets.contains(KEY));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(r.dir.join("state/secrets.json"))?
            .permissions()
            .mode();
        assert_eq!(mode & 0o077, 0);
    }
    let settings_frame = loop {
        let v = next_json(&mut ws).await?;
        if v["type"] == "settings" {
            break v;
        }
    };
    assert!(!settings_frame.to_string().contains(KEY));
    assert!(
        r.log()
            .iter()
            .all(|(_, path, body, _)| !path.contains(KEY) && !body.contains(KEY))
    );

    assert_eq!(
        r.post("/api/lidarr/key", json!({"key": "a b"})).await?.0,
        422
    );
    assert_eq!(
        r.post("/api/lidarr/key", json!({"key": KEY, "x": 1}))
            .await?
            .0,
        400
    );
    assert_eq!(r.post("/api/lidarr/key", json!({"key": ""})).await?.0, 204);
    assert_eq!(r.get("/api/lidarr").await?.1["configured"], false);
    Ok(())
}

#[tokio::test]
async fn redirects_are_not_followed() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    r.mock.lock().unwrap().redirect = true;
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["ok"], false);
    assert!(
        test["problem"]["message"]
            .as_str()
            .unwrap_or("")
            .contains("redirected"),
        "{test}"
    );
    assert_eq!(r.log().len(), 1);
    Ok(())
}

#[tokio::test]
async fn options_search_request_download_import_and_rescan() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["ok"], true);

    let (status, options) = r.get("/api/lidarr/options").await?;
    assert_eq!(status, 200);
    assert_eq!(options["root_folders"][0]["path"], "/music");
    assert_eq!(options["music_root"], "/srv/music");
    assert_eq!(options["quality_profiles"][1]["name"], "Any");
    assert_eq!(options["metadata_profiles"][0]["name"], "Standard");
    assert_eq!(options["metadata_profiles"][0]["id"], 1);

    let (status, found) = r.get("/api/lidarr/search?q=first%20light").await?;
    assert_eq!(status, 200, "{found}");
    assert_eq!(found["artists"][0]["id"], ARTIST);
    assert_eq!(found["artists"][0]["in_lidarr"], false);
    assert_eq!(found["albums"].as_array().map(Vec::len), Some(2));
    assert_eq!(found["albums"][0]["id"], ALBUM1);
    assert_eq!(found["albums"][0]["presence"], "new");
    assert_eq!(found["albums"][0]["year"], 2019);
    assert_eq!(found["albums"][0]["kind"], "album");
    assert_eq!(r.get("/api/lidarr/search?q=").await?.0, 422);

    let (status, body) = r
        .post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM1}),
        )
        .await?;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["requested"], 1);
    let st = wait_state(&mut ws, "requested", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "requested" && i["note"].is_null())
    })
    .await?;
    assert_eq!(item(&st, ALBUM1).unwrap()["title"], "First Light");
    assert_eq!(item(&st, ALBUM1).unwrap()["artist"], "Example Artist");

    let added = r.calls("POST", "/api/v1/artist");
    assert_eq!(added.len(), 1);
    assert_eq!(added[0]["foreignArtistId"], ARTIST);
    assert_eq!(added[0]["rootFolderPath"], "/music");
    assert_eq!(added[0]["qualityProfileId"], 1);
    assert_eq!(added[0]["metadataProfileId"], 1);
    assert_eq!(added[0]["monitorNewItems"], "none");
    assert_eq!(added[0]["addOptions"]["monitor"], "none");
    assert_eq!(added[0]["addOptions"]["searchForMissingAlbums"], false);
    let monitored = r.calls("PUT", "/api/v1/album/monitor");
    assert_eq!(monitored[0]["albumIds"], json!([21]));
    assert_eq!(monitored[0]["monitored"], true);
    let commands = r.calls("POST", "/api/v1/command");
    assert_eq!(commands.len(), 1);
    assert_eq!(commands[0]["name"], "AlbumSearch");
    assert_eq!(commands[0]["albumIds"], json!([21]));
    assert!(r.log().iter().all(|(_, _, _, key)| key == KEY));
    assert!(!r.mock.lock().unwrap().albums[1].monitored);

    assert_eq!(
        r.post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM1})
        )
        .await?
        .0,
        202
    );
    let (_, found) = r.get("/api/lidarr/search?q=first").await?;
    assert_eq!(found["albums"][0]["presence"], "requested");
    assert_eq!(found["artists"][0]["in_lidarr"], true);

    r.mock.lock().unwrap().queue = Some((1000.0, 600.0, "downloading", "downloading", "ok"));
    let st = wait_state(&mut ws, "40 %", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "downloading" && i["pct"] == 40)
    })
    .await?;
    assert_eq!(st["problem"], Value::Null);
    r.mock.lock().unwrap().queue = Some((1000.0, 100.0, "downloading", "downloading", "ok"));
    wait_state(&mut ws, "90 %", |s| {
        item(s, ALBUM1).is_some_and(|i| i["pct"] == 90)
    })
    .await?;
    r.mock.lock().unwrap().queue = Some((1000.0, 0.0, "completed", "importPending", "ok"));
    wait_state(&mut ws, "importing", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "importing")
    })
    .await?;

    let rescans = || {
        r.mpd
            .commands_seen()
            .iter()
            .filter(|c| *c == "update")
            .count()
    };
    let before = rescans();
    {
        let mut m = r.mock.lock().unwrap();
        m.queue = None;
        m.albums[0].files = 10;
    }
    let st = wait_state(&mut ws, "imported", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "imported")
    })
    .await?;
    assert_eq!(item(&st, ALBUM1).unwrap()["in_library"], false);
    let t0 = Instant::now();
    while rescans() == before {
        assert!(t0.elapsed() < Duration::from_secs(5), "no rescan");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    let mut songs = demo_library();
    songs.push(
        FakeSong::new(
            "Example Artist/First Light (2019)/01 Song.flac",
            "Song",
            "Example Artist",
            "First Light",
            200,
        )
        .track(1),
    );
    r.mpd.set_library(songs);
    wait_state(&mut ws, "in the library", |s| {
        item(s, ALBUM1).is_some_and(|i| i["in_library"] == true)
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(rescans(), before + 1);

    let (_, found) = r.get("/api/lidarr/search?q=first").await?;
    assert_eq!(found["albums"][0]["presence"], "in_library");
    let (status, said) = r
        .post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM1}),
        )
        .await?;
    assert_eq!((status, said["requested"].clone()), (202, json!(0)));

    assert_eq!(
        r.post("/api/lidarr/dismiss", json!({"id": ALBUM1}))
            .await?
            .0,
        204
    );
    wait_state(&mut ws, "dismissed", |s| {
        item(s, ALBUM1).is_some_and(|i| i["removed_ms"].is_number())
    })
    .await?;
    assert_eq!(
        r.post("/api/lidarr/dismiss", json!({"id": ALBUM1}))
            .await?
            .0,
        422
    );
    Ok(())
}

#[tokio::test]
async fn polling_stops_when_nothing_is_in_flight() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(r.log().is_empty(), "nothing was asked for: {:?}", r.log());
    Ok(())
}

#[tokio::test]
async fn an_artist_is_added_quietly_and_albums_are_picked_one_by_one() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;

    let (status, detail) = r.get(&format!("/api/lidarr/artist/{ARTIST}")).await?;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["in_lidarr"], false);
    assert_eq!(detail["name"], "Example Artist");
    assert_eq!(detail["releases"], json!([]));
    assert!(r.calls("POST", "/api/v1/artist").is_empty());
    assert_eq!(r.get("/api/lidarr/artist/not-an-id").await?.0, 422);

    let (status, detail) = r
        .post(&format!("/api/lidarr/artist/{ARTIST}/add"), json!(null))
        .await?;
    assert_eq!(status, 200, "{detail}");
    assert_eq!(detail["in_lidarr"], true);
    assert_eq!(detail["releases"].as_array().map(Vec::len), Some(2));
    assert_eq!(detail["releases"][0]["id"], ALBUM2, "newest first");
    assert_eq!(detail["future"], false);
    assert!(r.calls("PUT", "/api/v1/album/monitor").is_empty());
    assert!(r.calls("POST", "/api/v1/command").is_empty());

    for bad in [
        json!({"kind": "artist", "artist": ARTIST, "albums": []}),
        json!({"kind": "artist", "artist": ARTIST, "albums": ["44444444-aaaa-4bbb-8ccc-0000000000ff"]}),
        json!({"kind": "artist", "artist": ARTIST, "albums": ["../x"]}),
    ] {
        assert_eq!(r.post("/api/lidarr/request", bad).await?.0, 422);
    }

    let (status, body) = r
        .post(
            "/api/lidarr/request",
            json!({"kind": "artist", "artist": ARTIST, "albums": [ALBUM2], "future": true}),
        )
        .await?;
    assert_eq!(status, 202, "{body}");
    assert_eq!(body["requested"], 1);
    wait_state(&mut ws, "requested", |s| item(s, ALBUM2).is_some()).await?;
    let t0 = Instant::now();
    while r.calls("POST", "/api/v1/command").is_empty() {
        assert!(t0.elapsed() < Duration::from_secs(5), "no search");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    {
        let m = r.mock.lock().unwrap();
        assert!(m.albums[1].monitored);
        assert!(!m.albums[0].monitored);
        assert_eq!(m.new_items, "all");
        assert!(m.artist_monitored);
        let puts = m
            .log
            .iter()
            .filter(|(me, p, _, _)| me == "PUT" && p.starts_with("/api/v1/artist/7"))
            .count();
        assert!(puts >= 1);
    }
    let (_, detail) = r.get(&format!("/api/lidarr/artist/{ARTIST}")).await?;
    assert_eq!(detail["future"], true);
    assert_eq!(detail["releases"][0]["presence"], "requested");
    assert_eq!(detail["releases"][1]["presence"], "in_lidarr");
    Ok(())
}

#[tokio::test]
async fn a_failed_download_can_be_retried() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    assert_eq!(
        r.post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM1})
        )
        .await?
        .0,
        202
    );
    wait_state(&mut ws, "set up", |s| {
        item(s, ALBUM1).is_some_and(|i| i["note"].is_null())
    })
    .await?;
    r.mock.lock().unwrap().queue = Some((1000.0, 500.0, "failed", "failed", "error"));
    let st = wait_state(&mut ws, "failed", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "failed")
    })
    .await?;
    assert!(
        !item(&st, ALBUM1).unwrap()["note"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );
    let searches = r.calls("POST", "/api/v1/command").len();
    r.mock.lock().unwrap().queue = None;
    assert_eq!(
        r.post("/api/lidarr/retry", json!({"id": ALBUM1})).await?.0,
        204
    );
    let t0 = Instant::now();
    while r.calls("POST", "/api/v1/command").len() == searches {
        assert!(t0.elapsed() < Duration::from_secs(5), "no new search");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    wait_state(&mut ws, "requested again", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "requested")
    })
    .await?;
    assert_eq!(
        r.post("/api/lidarr/retry", json!({"id": "nope"})).await?.0,
        422
    );
    Ok(())
}

const GB: u64 = 1024 * 1024 * 1024;

fn disk_with(free: u64) -> tonearm::space::Disk {
    tonearm::space::Disk {
        free,
        total: 480 * GB,
        out_of_files: false,
    }
}

#[tokio::test]
async fn requests_wait_while_the_disk_is_nearly_full_and_start_once_there_is_room() -> TestResult {
    let (disk, given) = tokio::sync::watch::channel(disk_with(2 * GB - 1));
    let r = rig_tuned(None, move |cfg| cfg.lidarr_disk = Some(given)).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    let ask = json!({"kind": "album", "artist": ARTIST, "album": ALBUM1});
    let (status, said) = r.post("/api/lidarr/request", ask).await?;
    assert_eq!(status, 202);
    assert_eq!(said["waiting"], true, "{said}");
    let st = wait_state(&mut ws, "held", |s| {
        item(s, ALBUM1)
            .is_some_and(|i| i["note"].as_str().is_some_and(|n| n.contains("free space")))
    })
    .await?;
    let why = st["paused"].as_str().unwrap_or_default();
    assert!(why.contains("paused") && why.contains("2 GB"), "{why}");
    tokio::time::sleep(Duration::from_millis(900)).await;
    let started = |r: &Rig| {
        r.calls("POST", "/api/v1/command").len()
            + r.calls("PUT", "/api/v1/album/monitor").len()
            + r.calls("POST", "/api/v1/album").len()
            + r.calls("POST", "/api/v1/release/push").len()
    };
    assert_eq!(
        started(&r),
        0,
        "a download was started on a nearly full disk"
    );

    let refused = [
        ("/api/lidarr/retry", json!({"id": ALBUM1})),
        (
            "/api/lidarr/grab",
            json!({"id": ALBUM1, "guid": "x", "indexer_id": 1}),
        ),
        (
            "/api/lidarr/link",
            json!({"kind": "torrent", "id": ALBUM1, "format": "FLAC",
                   "url": "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567"}),
        ),
        (
            "/api/lidarr/link",
            json!({"kind": "soulseek", "id": ALBUM1, "user": "peer", "folder": "Music"}),
        ),
        (
            "/api/lidarr/link",
            json!({"kind": "file", "id": ALBUM1, "url": "https://files.example.com/a.flac"}),
        ),
    ];
    for (path, body) in refused {
        let (status, said) = r.post(path, body).await?;
        assert_eq!(status, 422, "{path}: {said}");
        let said = said.as_str().unwrap_or_default();
        assert!(said.contains("almost full"), "{path}: {said}");
    }
    assert_eq!(started(&r), 0);

    for free in [2 * GB + 1, 3 * GB - 1] {
        disk.send(disk_with(free))?;
        tokio::time::sleep(Duration::from_millis(400)).await;
        let st = r.get("/api/lidarr").await?.1;
        assert!(
            st["paused"].is_string() && started(&r) == 0,
            "started again with {free} bytes free, too close to the reserve"
        );
    }

    disk.send(disk_with(3 * GB))?;
    wait_state(&mut ws, "resumed", |s| s["paused"].is_null()).await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let searches = r.calls("POST", "/api/v1/command");
    assert!(!searches.is_empty(), "nothing started with room again");
    assert_eq!(searches.len(), 1, "searched more than once: {searches:?}");
    assert_eq!(searches[0]["name"], "AlbumSearch");
    let st = r.get("/api/lidarr").await?.1;
    assert!(item(&st, ALBUM1).is_some_and(|i| i["note"].is_null()));

    disk.send(disk_with(2 * GB))?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    let st = r.get("/api/lidarr").await?.1;
    assert!(st["paused"].is_null(), "paused above the reserve: {st}");
    Ok(())
}

#[tokio::test]
async fn a_restart_gives_lidarr_its_time_to_list_an_album_again() -> TestResult {
    const UNLISTED: &str = "0f0f0f0f-0000-4000-8000-00000000abcd";
    let r = rig_tuned(None, |cfg| {
        let entry = json!([{"id": UNLISTED, "artist": ARTIST, "artist_id": UNLISTED,
                            "title": "Unlisted", "added": true, "at_ms": 1}]);
        let file = cfg.state_dir.as_ref().unwrap().join("lidarr-requests.json");
        std::fs::write(file, entry.to_string()).unwrap();
    })
    .await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(
        !r.calls("GET", "/api/v1/album").is_empty(),
        "Lidarr was never asked"
    );
    let st = r.get("/api/lidarr").await?.1;
    let it = item(&st, UNLISTED).ok_or("the request is gone")?;
    assert_eq!(
        it["stage"], "requested",
        "given up right after a start: {it}"
    );
    Ok(())
}

#[tokio::test]
async fn a_request_that_cannot_be_saved_is_refused_and_not_listed() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    std::fs::create_dir_all(r.dir.join("state/lidarr-requests.json/in-the-way"))?;
    let ask = json!({"kind": "album", "artist": ARTIST, "album": ALBUM1});
    let (status, said) = r.post("/api/lidarr/request", ask).await?;
    assert!(status >= 400, "an unsaved request was accepted: {said}");
    assert!(said.to_string().contains("could not be saved"), "{said}");
    let state = r.get("/api/lidarr").await?.1;
    assert!(item(&state, ALBUM1).is_none(), "{state}");
    Ok(())
}

#[tokio::test]
async fn requests_are_saved_privately_without_the_key() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    assert_eq!(
        r.post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM2})
        )
        .await?
        .0,
        202
    );
    wait_state(&mut ws, "requested", |s| item(s, ALBUM2).is_some()).await?;
    let saved = std::fs::read_to_string(r.dir.join("state/lidarr-requests.json"))?;
    assert!(saved.contains(ALBUM2));
    assert!(!saved.contains(KEY));
    Ok(())
}

#[tokio::test]
async fn lidarr_routes_need_a_paired_device_when_the_token_is_on() -> TestResult {
    let token = tonearm::web::admin::AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let r = rig(Some(token)).await?;
    assert_eq!(r.post("/api/lidarr/key", json!({"key": KEY})).await?.0, 403);
    assert_eq!(r.get("/api/lidarr/search?q=x").await?.0, 403);
    assert_eq!(r.post("/api/lidarr/test", json!(null)).await?.0, 403);
    assert_eq!(
        r.post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM1})
        )
        .await?
        .0,
        403
    );
    assert_eq!(r.get("/api/lidarr").await?.0, 200);
    Ok(())
}

#[tokio::test]
async fn an_unreachable_lidarr_is_told_apart_from_a_wrong_key_and_a_wrong_service() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0")?;
        l.local_addr()?
    };
    let address = format!("http://{closed}");
    assert_eq!(set_setting(&mut ws, 1, "lidarr.url", &address).await?, None);
    assert_eq!(r.post("/api/lidarr/key", json!({"key": KEY})).await?.0, 204);

    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["ok"], false);
    assert_eq!(test["problem"]["reason"], "unreachable", "{test}");
    assert_eq!(test["problem"]["address"], address.as_str());

    let (status, search) = r.get("/api/lidarr/search?q=example").await?;
    assert_eq!(status, 502);
    assert_eq!(search["reason"], "unreachable", "{search}");
    let (status, options) = r.get("/api/lidarr/options").await?;
    assert_eq!(status, 502);
    assert_eq!(options["reason"], "unreachable", "{options}");

    assert_eq!(
        set_setting(&mut ws, 2, "lidarr.url", "http://no-such-host.invalid:8686").await?,
        None
    );
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["problem"]["reason"], "unreachable", "{test}");

    assert_eq!(set_setting(&mut ws, 3, "lidarr.url", &r.url()).await?, None);
    r.mock.lock().unwrap().not_lidarr = true;
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["problem"]["reason"], "not_lidarr", "{test}");

    r.mock.lock().unwrap().not_lidarr = false;
    assert_eq!(
        r.post("/api/lidarr/key", json!({"key": "wrong"})).await?.0,
        204
    );
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["problem"]["reason"], "unauthorized", "{test}");
    assert_eq!(r.post("/api/lidarr/key", json!({"key": KEY})).await?.0, 204);
    r.mock.lock().unwrap().forbidden = true;
    let (_, test) = r.post("/api/lidarr/test", json!(null)).await?;
    assert_eq!(test["problem"]["reason"], "refused", "{test}");
    assert_eq!(test["problem"]["status"], 403, "{test}");
    Ok(())
}

#[tokio::test]
async fn an_album_the_metadata_profile_skips_is_added_directly() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    r.mock.lock().unwrap().albums[1].hidden = true;
    let (status, body) = r
        .post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM2}),
        )
        .await?;
    assert_eq!(status, 202, "{body}");
    wait_state(&mut ws, "monitored and searched", |s| {
        item(s, ALBUM2).is_some_and(|i| i["stage"] == "requested" && i["note"].is_null())
    })
    .await?;
    let added = r.calls("POST", "/api/v1/album");
    assert_eq!(added.len(), 1);
    assert_eq!(added[0]["foreignAlbumId"], ALBUM2);
    assert_eq!(added[0]["monitored"], true);
    assert_eq!(added[0]["addOptions"]["searchForNewAlbum"], true);
    assert_eq!(added[0]["artist"]["rootFolderPath"], "/music");
    assert_eq!(added[0]["artist"]["qualityProfileId"], 1);
    assert_eq!(added[0]["artist"]["metadataProfileId"], 1);
    let monitored = r.calls("PUT", "/api/v1/album/monitor");
    assert_eq!(monitored[0]["albumIds"], json!([22]));
    let commands = r.calls("POST", "/api/v1/command");
    assert_eq!(commands[0]["albumIds"], json!([22]));
    Ok(())
}

#[tokio::test]
async fn a_refused_add_ends_the_request_naming_the_metadata_profile() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    {
        let mut m = r.mock.lock().unwrap();
        m.albums[1].hidden = true;
        m.refuse_add = true;
    }
    let (status, body) = r
        .post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM2}),
        )
        .await?;
    assert_eq!(status, 202, "{body}");
    let st = wait_state(&mut ws, "failed", |s| {
        item(s, ALBUM2).is_some_and(|i| i["stage"] == "failed")
    })
    .await?;
    let note = item(&st, ALBUM2).unwrap()["note"].as_str().unwrap_or("");
    assert!(note.contains("metadata profile Standard"), "{note}");
    assert!(r.calls("PUT", "/api/v1/album/monitor").is_empty());
    Ok(())
}

#[tokio::test]
async fn a_slow_lidarr_search_outlasts_the_general_request_time_limit() -> TestResult {
    let r = rig_tuned(None, |cfg| {
        cfg.request_timeout = Duration::from_millis(300);
        cfg.lidarr_request_timeout = Duration::from_millis(2500);
    })
    .await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    r.mock.lock().unwrap().slow = Duration::from_millis(1000);

    let t0 = Instant::now();
    let (status, found) = r.get("/api/lidarr/search?q=first%20light").await?;
    assert_eq!(status, 200, "{found}");
    assert!(t0.elapsed() >= Duration::from_millis(1000));
    assert_eq!(found["albums"][0]["id"], ALBUM1);

    let (status, artist) = r.get(&format!("/api/lidarr/artist/{ARTIST}")).await?;
    assert_eq!(status, 200, "{artist}");

    r.mock.lock().unwrap().slow = Duration::from_millis(2900);
    let (status, _) = r.get("/api/lidarr/search?q=second").await?;
    assert_eq!(status, 408);
    Ok(())
}

#[tokio::test]
async fn a_link_goes_to_lidarr_and_a_file_is_downloaded_into_the_import_folder() -> TestResult {
    let files = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let files_at = files.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut s, _)) = files.accept().await {
            let mut buf = [0u8; 2048];
            let _ = s.read(&mut buf).await;
            let body = b"fLaC-not-really-audio";
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = s.write_all(head.as_bytes()).await;
            let _ = s.write_all(body).await;
        }
    });
    let import = std::env::temp_dir().join(format!("tonearm-import-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&import);
    std::fs::create_dir_all(&import)?;
    let dir = import.clone();
    let r = rig_tuned(None, move |cfg| {
        cfg.lidarr_import = Some((dir, "/data/import".to_owned()));
        cfg.discover_connect_to = Some(files_at);
    })
    .await?;
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    r.post(
        "/api/lidarr/request",
        json!({"kind": "album", "artist": ARTIST, "album": ALBUM1}),
    )
    .await?;
    wait_state(&mut ws, "set up", |s| {
        item(s, ALBUM1).is_some_and(|i| i["note"].is_null())
    })
    .await?;

    let magnet = "magnet:?xt=urn:btih:0123456789abcdef0123456789abcdef01234567";
    let (status, said) = r
        .post(
            "/api/lidarr/link",
            json!({"kind": "torrent", "id": ALBUM1, "url": magnet, "format": "FLAC"}),
        )
        .await?;
    assert_eq!(status, 422, "{said}");
    assert!(said.as_str().unwrap().contains("not wanted in profile"));
    let pushed = &r.calls("POST", "/api/v1/release/push")[0];
    assert_eq!(pushed["magnetUrl"], magnet);
    assert_eq!(pushed["protocol"], "TorrentDownloadProtocol");
    assert_eq!(
        pushed["title"],
        "Example Artist - First Light (2019) [WEB FLAC]"
    );

    let (status, said) = r
        .post(
            "/api/lidarr/link",
            json!({"kind": "file", "id": ALBUM1, "url": "http://127.0.0.1/a.flac"}),
        )
        .await?;
    assert_eq!(status, 204, "{said}");
    let (status, said) = r
        .post(
            "/api/lidarr/link",
            json!({"kind": "soulseek", "id": ALBUM1, "user": "peer", "folder": "Music"}),
        )
        .await?;
    assert_eq!(status, 422, "slskd is not set up: {said}");
    let t0 = Instant::now();
    loop {
        let why = r.get("/api/lidarr/why").await?.1;
        let link = why["items"][0]["link"]
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if link.starts_with("Your link failed") {
            break;
        }
        assert!(t0.elapsed() < Duration::from_secs(10), "{why}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let (status, said) = r
        .post(
            "/api/lidarr/link",
            json!({"kind": "file", "id": ALBUM1, "url": "http://files.example.com/01.flac"}),
        )
        .await?;
    assert_eq!(status, 204, "{said}");
    let scan = |r: &Rig| {
        r.calls("POST", "/api/v1/command")
            .into_iter()
            .find(|c| c["name"] == "DownloadedAlbumsScan")
    };
    while scan(&r).is_none() {
        assert!(
            t0.elapsed() < Duration::from_secs(20),
            "no import command: {}",
            r.get("/api/lidarr/why").await?.1
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(
        scan(&r).unwrap()["path"],
        "/data/import/Example Artist - First Light"
    );
    assert!(
        import
            .join("Example Artist - First Light/01.flac")
            .is_file()
    );
    std::fs::remove_dir_all(&import)?;
    Ok(())
}

#[derive(Clone, Copy)]
struct Rest {
    earlier: &'static str,
    arrived: Option<&'static str>,
    no_files: bool,
    read_only: bool,
}

const LANTERN: &str = "Singles/Lantern.mp3";
const ARRIVED_FLAC: &str = "Example Artist/First Light (2019)/03 Lantern.flac";

async fn find_the_rest(case: Rest) -> Result<(String, TempDir, Rig), Box<dyn std::error::Error>> {
    let music = TempDir::new("rest")?;
    let file = music.join(case.earlier);
    std::fs::create_dir_all(file.parent().ok_or("no parent")?)?;
    std::fs::write(&file, b"earlier copy")?;
    if let Some(arrived) = case.arrived {
        let new = music.join(arrived);
        std::fs::create_dir_all(new.parent().ok_or("no parent")?)?;
        std::fs::write(&new, b"new copy")?;
    }
    let root = music.to_path_buf();
    let r = rig_tuned(None, move |cfg| {
        cfg.music_root = root;
        cfg.lidarr_arrival_wait = Some(Duration::from_millis(300));
    })
    .await?;
    r.mock.lock().unwrap().no_files = case.no_files;
    let song =
        |uri: &str| FakeSong::new(uri, "Lantern", "Example Artist", "First Light", 200).track(3);
    let mut songs = demo_library();
    songs.push(song(case.earlier));
    r.mpd.set_library(songs.clone());
    let t0 = Instant::now();
    let album = loop {
        let (_, hits) = r.get("/api/library/search?q=lantern").await?;
        if let Some(id) = hits["hits"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|h| h["track"]["uri"] == case.earlier)
            .and_then(|h| h["album"].as_u64())
        {
            break id;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "the earlier track never showed"
        );
        tokio::time::sleep(Duration::from_millis(30)).await;
    };
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    let (status, body) = r
        .post(
            "/api/lidarr/request",
            json!({"kind": "album", "artist": ARTIST, "album": ALBUM1, "completes": album}),
        )
        .await?;
    assert_eq!(status, 202, "{body}");
    wait_state(&mut ws, "requested", |s| item(s, ALBUM1).is_some()).await?;
    if case.read_only {
        set_mode(&music, 0o555);
    }
    r.mock.lock().unwrap().albums[0].files = 10;
    wait_state(&mut ws, "imported", |s| {
        item(s, ALBUM1).is_some_and(|i| i["stage"] == "imported")
    })
    .await?;
    if let Some(arrived) = case.arrived {
        songs.push(song(arrived));
        r.mpd.set_library(songs);
    }
    let st = wait_state(&mut ws, "the earlier copy dealt with", |s| {
        item(s, ALBUM1).is_some_and(|i| i["note"].is_string())
    })
    .await?;
    let note = item(&st, ALBUM1).unwrap()["note"]
        .as_str()
        .unwrap_or_default()
        .to_owned();
    if case.read_only {
        set_mode(&music, 0o755);
    }
    Ok((note, music, r))
}

#[tokio::test]
async fn the_rest_of_an_album_arrives_and_the_earlier_copy_is_set_aside() -> TestResult {
    let (note, music, _r) = find_the_rest(Rest {
        earlier: LANTERN,
        arrived: Some(ARRIVED_FLAC),
        no_files: false,
        read_only: false,
    })
    .await?;
    assert_eq!(note, "Set aside 1 copy (Duplicates, Set aside)");
    assert!(music.join(ARRIVED_FLAC).exists());
    assert!(!music.join(LANTERN).exists());
    assert!(in_trash(&music, LANTERN));
    Ok(())
}

#[tokio::test]
async fn a_lossless_earlier_copy_stays_and_the_lossy_download_is_set_aside() -> TestResult {
    let earlier = "Singles/Lantern.flac";
    let arrived = "Example Artist/First Light (2019)/03 Lantern.mp3";
    let (note, music, r) = find_the_rest(Rest {
        earlier,
        arrived: Some(arrived),
        no_files: false,
        read_only: false,
    })
    .await?;
    assert_eq!(
        note,
        "Set aside 1 copy (Duplicates, Set aside); kept your better copy of \u{201c}Lantern\u{201d}; Lidarr no longer monitors this album"
    );
    assert!(music.join(earlier).exists());
    assert!(!music.join(arrived).exists());
    assert!(in_trash(&music, arrived));
    let unmonitored = r.calls("PUT", "/api/v1/album/monitor");
    let last = unmonitored
        .last()
        .ok_or("the album was never unmonitored")?;
    assert_eq!(last["albumIds"], json!([21]));
    assert_eq!(last["monitored"], false);
    Ok(())
}

#[tokio::test]
async fn the_earlier_copy_is_kept_when_the_album_cannot_be_placed() -> TestResult {
    let (note, music, _r) = find_the_rest(Rest {
        earlier: LANTERN,
        arrived: Some(ARRIVED_FLAC),
        no_files: true,
        read_only: false,
    })
    .await?;
    assert!(note.contains("Lidarr did not say where"), "{note}");
    assert!(music.join(LANTERN).exists());

    let (note, music, _r) = find_the_rest(Rest {
        earlier: LANTERN,
        arrived: None,
        no_files: false,
        read_only: false,
    })
    .await?;
    assert!(note.contains("did not show in the library"), "{note}");
    assert!(music.join(LANTERN).exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn the_earlier_copy_is_kept_when_the_music_folder_is_read_only() -> TestResult {
    let (note, music, _r) = find_the_rest(Rest {
        earlier: LANTERN,
        arrived: Some(ARRIVED_FLAC),
        no_files: false,
        read_only: true,
    })
    .await?;
    assert!(note.starts_with("Your earlier tracks are kept"), "{note}");
    assert!(music.join(LANTERN).exists());
    Ok(())
}

const HOUR_MS: u64 = 3_600_000;

fn unix_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

fn waiting_since(mbid: &str, album_id: i64, hours: u64, extra: Value) -> Value {
    let at = unix_ms() - hours * HOUR_MS;
    let mut entry = json!({
        "id": mbid, "artist": "Example Artist", "artist_id": ARTIST, "title": "Kept",
        "album_id": album_id, "setup": true, "at_ms": at, "setup_ms": at, "searched_ms": at
    });
    for (k, v) in extra.as_object().into_iter().flatten() {
        entry[k] = v.clone();
    }
    entry
}

async fn following(entries: Vec<Value>) -> Result<(Rig, Ws), Box<dyn std::error::Error>> {
    following_on(entries, None).await
}

async fn following_on(
    entries: Vec<Value>,
    disk: Option<tokio::sync::watch::Receiver<tonearm::space::Disk>>,
) -> Result<(Rig, Ws), Box<dyn std::error::Error>> {
    let r = rig_tuned(None, move |cfg| {
        cfg.lidarr_disk = disk;
        let file = cfg.state_dir.as_ref().unwrap().join("lidarr-requests.json");
        std::fs::write(file, Value::Array(entries).to_string()).unwrap();
    })
    .await?;
    {
        let mut mock = r.mock.lock().unwrap();
        mock.artist_added = true;
        mock.artist_monitored = true;
        for a in &mut mock.albums {
            a.monitored = true;
        }
    }
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    Ok((r, ws))
}

fn searches(r: &Rig) -> Vec<Value> {
    r.calls("POST", "/api/v1/command")
        .into_iter()
        .filter(|c| c["name"] == "AlbumSearch")
        .map(|c| c["albumIds"].clone())
        .collect()
}

#[tokio::test]
async fn a_request_still_waiting_after_a_day_is_searched_again() -> TestResult {
    let (r, mut ws) = following(vec![waiting_since(ALBUM1, 21, 30, json!({}))]).await?;
    let before = unix_ms();
    let st = wait_state(&mut ws, "searched again", |s| {
        item(s, ALBUM1).is_some_and(|i| {
            i["next_search_ms"]
                .as_u64()
                .is_some_and(|t| t > before + 20 * HOUR_MS)
        })
    })
    .await?;
    let next = item(&st, ALBUM1).unwrap()["next_search_ms"]
        .as_u64()
        .unwrap();
    assert!(next < before + 27 * HOUR_MS, "{next}");
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(searches(&r), [json!([21])]);
    let saved = std::fs::read_to_string(r.dir.join("state/lidarr-requests.json"))?;
    let saved: Value = serde_json::from_str(&saved)?;
    assert!(
        saved[0]["searched_ms"]
            .as_u64()
            .is_some_and(|t| t + HOUR_MS > before)
    );
    Ok(())
}

#[tokio::test]
async fn a_request_searched_today_or_ended_is_left_alone() -> TestResult {
    let (r, mut ws) = following(vec![
        waiting_since(ALBUM1, 21, 2, json!({})),
        waiting_since(ALBUM2, 22, 40, json!({"removed_ms": unix_ms()})),
    ])
    .await?;
    wait_state(&mut ws, "followed", |s| {
        item(s, ALBUM1).is_some_and(|i| i["next_search_ms"].is_u64())
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert!(searches(&r).is_empty(), "{:?}", searches(&r));
    Ok(())
}

#[tokio::test]
async fn overdue_requests_are_not_all_searched_at_once() -> TestResult {
    let (r, _ws) = following(vec![
        waiting_since(ALBUM1, 21, 30, json!({})),
        waiting_since(ALBUM2, 22, 50, json!({})),
    ])
    .await?;
    let t0 = Instant::now();
    while searches(&r).is_empty() && t0.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(searches(&r), [json!([22])]);
    Ok(())
}

#[tokio::test]
async fn nothing_is_searched_again_while_the_disk_is_nearly_full() -> TestResult {
    let (disk, given) = tokio::sync::watch::channel(disk_with(2 * GB - 1));
    let due = vec![waiting_since(ALBUM1, 21, 30, json!({}))];
    let (r, mut ws) = following_on(due, Some(given)).await?;
    wait_state(&mut ws, "held", |s| {
        !s["paused"].is_null() && item(s, ALBUM1).is_some_and(|i| i["next_search_ms"].is_null())
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        searches(&r),
        Vec::<Value>::new(),
        "searched again on a nearly full disk"
    );

    disk.send(disk_with(3 * GB - 1))?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        searches(&r),
        Vec::<Value>::new(),
        "searched again while the pause holds"
    );

    disk.send(disk_with(3 * GB))?;
    wait_state(&mut ws, "searched once there is room", |s| {
        item(s, ALBUM1).is_some_and(|i| i["next_search_ms"].as_u64().is_some())
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(searches(&r), [json!([21])]);
    Ok(())
}

#[tokio::test]
async fn a_restart_does_not_shorten_the_gap_between_searches() -> TestResult {
    let just_sent = json!({"removed_ms": unix_ms(), "searched_ms": unix_ms() - 60_000});
    let (r, mut ws) = following(vec![
        waiting_since(ALBUM1, 21, 30, json!({})),
        waiting_since(ALBUM2, 22, 30, json!({})),
        waiting_since("22222222-aaaa-4bbb-8ccc-000000000003", 23, 40, just_sent),
    ])
    .await?;
    wait_state(&mut ws, "followed", |s| {
        item(s, ALBUM1).is_some_and(|i| i["next_search_ms"].as_u64().is_some())
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(
        searches(&r),
        Vec::<Value>::new(),
        "searched within five minutes of the last search"
    );
    Ok(())
}

#[tokio::test]
async fn a_request_that_waited_to_be_set_up_still_gets_its_daily_week() -> TestResult {
    let began = unix_ms() - 30 * HOUR_MS;
    let waited =
        json!({"at_ms": unix_ms() - 30 * 24 * HOUR_MS, "setup_ms": began, "searched_ms": began});
    let (r, mut ws) = following(vec![waiting_since(ALBUM1, 21, 30, waited)]).await?;
    wait_state(&mut ws, "searched within the day", |s| {
        item(s, ALBUM1).is_some_and(|i| i["next_search_ms"].as_u64().is_some())
    })
    .await?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(searches(&r), [json!([21])], "no daily search after setup");
    Ok(())
}

const ALBUM3: &str = "55555555-aaaa-4bbb-8ccc-000000000005";
const ALBUM4: &str = "66666666-aaaa-4bbb-8ccc-000000000006";
const TURN: &str = "Waiting for its turn";

type Queue = (f64, f64, &'static str, &'static str, &'static str);
type DiskSender = tokio::sync::watch::Sender<tonearm::space::Disk>;

fn not_started(mbid: &str, album_id: i64, minutes: u64, extra: Value) -> Value {
    let at = unix_ms() - minutes * 60_000;
    let mut entry = json!({
        "id": mbid, "artist": "Example Artist", "artist_id": ARTIST, "title": "Kept",
        "album_id": album_id, "at_ms": at
    });
    for (k, v) in extra.as_object().into_iter().flatten() {
        entry[k] = v.clone();
    }
    entry
}

async fn after_a_full_disk(
    entries: Vec<Value>,
    limits: Option<(u64, u64)>,
) -> Result<(Rig, Ws, DiskSender), Box<dyn std::error::Error>> {
    let (disk, given) = tokio::sync::watch::channel(disk_with(2 * GB - 1));
    let r = rig_tuned(None, move |cfg| {
        cfg.lidarr_disk = Some(given);
        cfg.lidarr_turn_limits =
            limits.map(|(no_source, no_progress)| tonearm::lidarr::TurnLimits {
                no_source: Duration::from_millis(no_source),
                no_progress: Duration::from_millis(no_progress),
            });
        let file = cfg.state_dir.as_ref().unwrap().join("lidarr-requests.json");
        std::fs::write(file, Value::Array(entries).to_string()).unwrap();
    })
    .await?;
    {
        let mut mock = r.mock.lock().unwrap();
        mock.artist_added = true;
        mock.artist_monitored = true;
        for (id, mbid) in [(23, ALBUM3), (24, ALBUM4)] {
            mock.albums.push(Album {
                id,
                mbid,
                title: "Another",
                date: "2022-01-01T00:00:00Z",
                total: 5,
                ..Album::default()
            });
        }
    }
    let mut ws = connect(&r.web).await?;
    r.configure(&mut ws).await?;
    wait_state(&mut ws, "paused", |s| !s["paused"].is_null()).await?;
    Ok((r, ws, disk))
}

fn note<'a>(state: &'a Value, id: &str) -> &'a str {
    item(state, id).map_or("", |i| i["note"].as_str().unwrap_or(""))
}

fn import(r: &Rig, album_id: i64) {
    let mut mock = r.mock.lock().unwrap();
    for a in mock.albums.iter_mut().filter(|a| a.id == album_id) {
        a.files = a.total;
    }
}

fn queued(r: &Rig, queue: Option<Queue>) {
    r.mock.lock().unwrap().queue = queue;
}

async fn searched(r: &Rig, albums: &[i64]) -> TestResult {
    let wanted: Vec<Value> = albums.iter().map(|i| json!([i])).collect();
    let t0 = Instant::now();
    while searches(r).len() < wanted.len() && t0.elapsed() < Duration::from_secs(6) {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert_eq!(searches(r), wanted, "not one after another");
    Ok(())
}

#[tokio::test]
async fn after_a_full_disk_the_waiting_requests_start_one_after_another() -> TestResult {
    let (r, mut ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM3, 23, 10, json!({})),
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
        ],
        None,
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    wait_state(&mut ws, "in line", |s| {
        note(s, ALBUM1).is_empty() && note(s, ALBUM2) == TURN && note(s, ALBUM3) == TURN
    })
    .await?;
    searched(&r, &[21]).await?;

    let ask = json!({"kind": "album", "artist": ARTIST, "album": ALBUM4});
    let (status, said) = r.post("/api/lidarr/request", ask).await?;
    assert_eq!(status, 202, "{said}");
    assert_eq!(said["in_line"], true, "{said}");
    assert_eq!(said["waiting"], false, "{said}");
    wait_state(&mut ws, "the new one joins", |s| note(s, ALBUM4) == TURN).await?;

    queued(&r, Some((1000.0, 500.0, "failed", "failed", "error")));
    searched(&r, &[21, 22]).await?;
    import(&r, 22);
    searched(&r, &[21, 22, 23]).await?;
    assert_eq!(
        r.post("/api/lidarr/dismiss", json!({"id": ALBUM3}))
            .await?
            .0,
        204
    );
    searched(&r, &[21, 22, 23, 24]).await?;
    let st = r.get("/api/lidarr").await?.1;
    assert_eq!(note(&st, ALBUM4), "");
    Ok(())
}

#[tokio::test]
async fn without_a_full_disk_the_requests_start_at_once() -> TestResult {
    let (r, _ws) = following(vec![
        not_started(ALBUM2, 22, 20, json!({})),
        not_started(ALBUM1, 21, 30, json!({})),
    ])
    .await?;
    let t0 = Instant::now();
    while searches(&r).len() < 2 {
        assert!(
            t0.elapsed() < Duration::from_secs(5),
            "one waits for nothing"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

#[tokio::test]
async fn a_request_without_a_source_does_not_hold_up_the_next() -> TestResult {
    let (r, _ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
        ],
        Some((2_500, 600_000)),
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    searched(&r, &[21]).await?;
    searched(&r, &[21, 22]).await?;
    let st = r.get("/api/lidarr").await?.1;
    assert_eq!(item(&st, ALBUM1).unwrap()["stage"], "requested");
    Ok(())
}

#[tokio::test]
async fn a_download_that_stands_still_does_not_hold_up_the_next() -> TestResult {
    let (r, _ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
        ],
        Some((600_000, 2_500)),
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    for left in [900.0, 700.0, 500.0, 300.0] {
        queued(&r, Some((1000.0, left, "downloading", "downloading", "ok")));
        searched(&r, &[21]).await?;
    }
    searched(&r, &[21, 22]).await?;
    let st = r.get("/api/lidarr").await?.1;
    assert_eq!(item(&st, ALBUM1).unwrap()["stage"], "downloading");
    Ok(())
}

#[tokio::test]
async fn an_album_lidarr_cannot_set_up_does_not_hold_up_the_next() -> TestResult {
    let (r, _ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 99, 30, json!({})),
        ],
        Some((1_000, 600_000)),
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    searched(&r, &[22]).await
}

#[tokio::test]
async fn the_line_goes_on_after_a_restart() -> TestResult {
    let (r, _ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
        ],
        None,
    )
    .await?;
    drop(disk);
    let saved = std::fs::read_to_string(r.dir.join("state/lidarr-requests.json"))?;
    let saved: Vec<Value> = serde_json::from_str(&saved)?;
    let (r, _ws) = following(saved).await?;
    searched(&r, &[21]).await?;
    import(&r, 21);
    searched(&r, &[21, 22]).await
}

#[tokio::test]
async fn the_next_request_waits_when_the_disk_is_low_again() -> TestResult {
    let (r, mut ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
        ],
        None,
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    searched(&r, &[21]).await?;
    disk.send(disk_with(2 * GB - 1))?;
    import(&r, 21);
    wait_state(&mut ws, "paused again", |s| {
        !s["paused"].is_null() && note(s, ALBUM2).contains("free space")
    })
    .await?;
    searched(&r, &[21]).await?;
    disk.send(disk_with(3 * GB))?;
    searched(&r, &[21, 22]).await
}

#[tokio::test]
async fn a_search_that_is_due_waits_until_the_line_is_empty() -> TestResult {
    let (r, _ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
            waiting_since(ALBUM3, 23, 30, json!({})),
        ],
        None,
    )
    .await?;
    r.mock.lock().unwrap().albums[2].monitored = true;
    disk.send(disk_with(3 * GB))?;
    searched(&r, &[21]).await?;
    let st = r.get("/api/lidarr").await?.1;
    assert!(
        item(&st, ALBUM3).unwrap()["next_search_ms"].is_null(),
        "a search is promised that will not be sent: {st}"
    );
    import(&r, 21);
    searched(&r, &[21, 22, 23]).await
}

#[tokio::test]
async fn searching_again_by_hand_joins_the_end_of_the_line() -> TestResult {
    let (r, mut ws, disk) = after_a_full_disk(
        vec![
            not_started(ALBUM2, 22, 20, json!({})),
            not_started(ALBUM1, 21, 30, json!({})),
            not_started(
                ALBUM3,
                23,
                90,
                json!({"error": "Lidarr reported a problem"}),
            ),
        ],
        None,
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    searched(&r, &[21]).await?;
    assert_eq!(
        r.post("/api/lidarr/retry", json!({"id": ALBUM3})).await?.0,
        204
    );
    wait_state(&mut ws, "joined", |s| note(s, ALBUM3) == TURN).await?;
    let why = r.get("/api/lidarr/why").await?.1;
    assert!(
        !why.to_string().contains("\"searching\":true"),
        "a waiting request claims a search: {why}"
    );
    import(&r, 21);
    searched(&r, &[21, 22]).await?;
    import(&r, 22);
    searched(&r, &[21, 22, 23]).await
}

#[tokio::test]
async fn an_unlisted_album_gets_its_time_when_its_turn_comes() -> TestResult {
    const UNLISTED: &str = "0f0f0f0f-0000-4000-8000-00000000abcd";
    let (r, mut ws, disk) = after_a_full_disk(
        vec![
            json!({"id": UNLISTED, "artist": "Example Artist", "artist_id": ARTIST,
                   "title": "Unlisted", "added": true, "at_ms": 1}),
            not_started(ALBUM2, 22, 20, json!({})),
        ],
        None,
    )
    .await?;
    disk.send(disk_with(3 * GB))?;
    tokio::time::sleep(Duration::from_millis(900)).await;
    let st = r.get("/api/lidarr").await?.1;
    assert_eq!(item(&st, UNLISTED).unwrap()["stage"], "requested", "{st}");
    assert_eq!(note(&st, ALBUM2), TURN);
    assert_eq!(
        r.post("/api/lidarr/dismiss", json!({"id": UNLISTED}))
            .await?
            .0,
        204
    );
    wait_state(&mut ws, "the next one", |s| note(s, ALBUM2).is_empty()).await?;
    searched(&r, &[22]).await
}

async fn slskd(searches: Value, downloads: Value) -> std::io::Result<SocketAddr> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let mut raw = Vec::new();
            while !raw.ends_with(b"\r\n\r\n") {
                match s.read_u8().await {
                    Ok(b) => raw.push(b),
                    Err(_) => break,
                }
            }
            let asked = String::from_utf8_lossy(&raw).into_owned();
            let body = if asked.starts_with("GET /api/v0/searches ") {
                searches.to_string()
            } else if asked.starts_with("GET /api/v0/transfers/downloads ") {
                downloads.to_string()
            } else {
                json!({"presence": "Online"}).to_string()
            };
            let answer = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    Ok(address)
}

#[tokio::test]
async fn a_request_says_what_soulseek_found_for_it() -> TestResult {
    let search = |text: &str, state: &str, files: u32, users: u32, at: &str| {
        json!({"id": "x", "searchText": text, "state": state, "fileCount": files,
               "responseCount": users, "lockedFileCount": 0, "startedAt": at, "responses": []})
    };
    let done = "Completed, TimedOut";
    let nothing = search(
        "Example Artist First Light",
        done,
        0,
        0,
        "2026-01-02T10:00:00Z",
    );
    let failed = json!([{"username": "peer", "directories": [{
        "directory": "Music\\Example Artist\\First Light",
        "files": [{"state": "Completed, Errored", "size": 9, "bytesTransferred": 1,
                   "requestedAt": "2026-01-02T09:00:00"}]}]}]);
    let running = json!([{"username": "peer", "directories": [{
        "directory": "Music\\Example Artist\\First Light",
        "files": [{"state": "InProgress", "size": 10, "bytesTransferred": 4,
                   "requestedAt": "2026-01-02T09:00:00"}]}]}]);
    let at = json!(1_767_348_000_000_u64);
    for (searches, downloads, says, when) in [
        (
            json!([]),
            json!([]),
            "Soulseek: no search seen yet",
            Value::Null,
        ),
        (
            json!([nothing]),
            json!([]),
            "Soulseek: nothing found",
            at.clone(),
        ),
        (
            json!([nothing]),
            failed.clone(),
            "Soulseek: nothing found",
            at,
        ),
        (
            json!([]),
            failed,
            "Soulseek: the transfer from peer failed",
            Value::Null,
        ),
        (
            json!({"not": "a list"}),
            running.clone(),
            "Soulseek: downloading from peer \u{b7} 40 %",
            Value::Null,
        ),
        (
            json!({"not": "a list"}),
            json!([]),
            "slskd's answer could not be read",
            Value::Null,
        ),
        (
            json!([nothing]),
            running,
            "Soulseek: downloading from peer \u{b7} 40 %",
            Value::Null,
        ),
    ] {
        let address = slskd(searches, downloads).await?;
        let (r, mut ws) = following(vec![waiting_since(
            ALBUM1,
            21,
            1,
            json!({"title": "First Light"}),
        )])
        .await?;
        let url = format!("http://{address}");
        assert_eq!(set_setting(&mut ws, 90, "slskd.url", &url).await?, None);
        let (status, said) = r.post("/api/lidarr/slskd-key", json!({"key": KEY})).await?;
        assert_eq!(status, 204, "{said}");
        let t0 = Instant::now();
        loop {
            let why = r.get("/api/lidarr/why").await?.1;
            let item = &why["items"][0];
            if item["soulseek"] == says {
                assert_eq!(item["soulseek_ms"], when, "{says}");
                break;
            }
            assert!(t0.elapsed() < Duration::from_secs(15), "{says}: {why}");
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
    Ok(())
}
