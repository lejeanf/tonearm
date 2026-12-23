mod support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;
use tonearm::automation::shelly::{self, Addr, Policy};
use tonearm::automation::{FixedClock, Timing};
use tonearm::engine::{self, EngineConfig};
use tonearm::mpd::fake::{FakeMpd, Server, demo_library};
use tonearm::secrets::Secrets;
use tonearm::settings::{Settings, Values};
use tonearm_proto::automation::{
    Action, AutomationReply, Condition, Device, HISTORY_LEN, Outcome, Password, Readings, Rule,
    Trigger, template,
};
use tonearm_proto::setting::ROOM_CUEMIX_URL;
use tonearm_proto::{ClientMsg, Command, ServerMsg, Source};

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn at(h: u64, m: u64) -> u64 {
    let day = 20_429;
    (day * 86_400 + h * 3600 + m * 60) * 1000
}

#[derive(Default)]
struct Plug {
    basic_first: bool,
    watts: f64,
    password: Option<String>,
    missed: usize,
    hold_after: Option<usize>,
    down: bool,
    off: bool,
}

struct FakeShelly {
    addr: SocketAddr,
    plug: Arc<Mutex<Plug>>,
}

impl FakeShelly {
    async fn start(password: Option<&str>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let plug = Arc::new(Mutex::new(Plug {
            watts: 2.0,
            password: password.map(str::to_owned),
            ..Plug::default()
        }));
        let p = plug.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(shelly_answer(s, p.clone()));
            }
        });
        Self { addr, plug }
    }

    fn set_watts(&self, w: f64) {
        self.plug.lock().unwrap().watts = w;
    }

    fn set_down(&self, down: bool) {
        self.plug.lock().unwrap().down = down;
    }

    fn set_output(&self, on: bool) {
        self.plug.lock().unwrap().off = !on;
    }

    fn missed(&self) -> usize {
        self.plug.lock().unwrap().missed
    }

    fn hold_after(&self, misses: Option<usize>) {
        self.plug.lock().unwrap().hold_after = misses;
    }
}

fn sha(s: &str) -> String {
    Sha256::digest(s.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn param<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let i = header.find(&format!("{name}="))? + name.len() + 1;
    let rest = &header[i..];
    if let Some(r) = rest.strip_prefix('"') {
        r.split('"').next()
    } else {
        rest.split(',').next().map(str::trim)
    }
}

fn held(plug: &Mutex<Plug>) -> bool {
    let p = plug.lock().unwrap();
    p.down && p.hold_after == Some(p.missed)
}

async fn shelly_answer(mut s: TcpStream, plug: Arc<Mutex<Plug>>) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 2048];
    while !raw.windows(4).any(|w| w == b"\r\n\r\n") {
        match s.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
    let head = String::from_utf8_lossy(&raw).to_string();
    let path = head
        .split_whitespace()
        .nth(1)
        .unwrap_or_default()
        .to_owned();
    while held(&plug) {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (watts, password, output, basic_first) = {
        let mut p = plug.lock().unwrap();
        if p.down {
            p.missed += 1;
            return;
        }
        (p.watts, p.password.clone(), !p.off, p.basic_first)
    };
    if let Some(pw) = password {
        let auth = head
            .lines()
            .find_map(|l| l.strip_prefix("Authorization: "))
            .unwrap_or_default();
        let ok = param(auth, "response").is_some_and(|resp| {
            let ha1 = sha(&format!("admin:shelly-test:{pw}"));
            let ha2 = sha(&format!("GET:{path}"));
            let want = sha(&format!(
                "{ha1}:abc123:{}:{}:auth:{ha2}",
                param(auth, "nc").unwrap_or_default(),
                param(auth, "cnonce").unwrap_or_default()
            ));
            resp == want && param(auth, "uri") == Some(path.as_str())
        });
        if !ok {
            let basic = if basic_first {
                "WWW-Authenticate: Basic realm=\"shelly-test\"\r\n"
            } else {
                ""
            };
            let _ = s
                .write_all(
                    format!("HTTP/1.1 401 Unauthorized\r\n{basic}WWW-Authenticate: Digest qop=\"auth\", realm=\"shelly-test\", nonce=\"abc123\", algorithm=SHA-256\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .as_bytes(),
                )
                .await;
            return;
        }
    }
    let body = if path.starts_with("/rpc/Switch.GetStatus?id=0") {
        json!({"id":0,"source":"init","output":output,"apower":watts,"voltage":230.1})
    } else if path == "/rpc/Shelly.GetDeviceInfo" {
        json!({"id":"shellyplugsg3-test","model":"S3PL-00112EU","gen":3,"app":"PlugSG3"})
    } else {
        json!({"code":-105,"message":"Argument 'id', value 1 not found!"})
    }
    .to_string();
    let _ = s
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
}

struct FakeRoom {
    addr: SocketAddr,
    posts: Arc<Mutex<Vec<Value>>>,
}

fn room_power(main_on: bool) -> String {
    json!({"event":"power",
        "main":{"on":main_on,"fading":null,"plug":null,"return_db":if main_on { Value::Null } else { json!(-18.0) }},
        "phones":{"on":false,"fading":null,"plug":null,"return_db":json!(-30.0)}})
    .to_string()
}

impl FakeRoom {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let posts = Arc::new(Mutex::new(Vec::new()));
        let (events, _) = tokio::sync::broadcast::channel::<String>(16);
        let p = posts.clone();
        tokio::spawn(async move {
            while let Ok((s, _)) = listener.accept().await {
                tokio::spawn(room_answer(s, p.clone(), events.clone()));
            }
        });
        Self { addr, posts }
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }
}

async fn room_answer(
    mut s: TcpStream,
    posts: Arc<Mutex<Vec<Value>>>,
    events: tokio::sync::broadcast::Sender<String>,
) {
    let mut peek = [0u8; 64];
    let Ok(n) = s.peek(&mut peek).await else {
        return;
    };
    if peek[..n].starts_with(b"GET /ws ") {
        let mut rx = events.subscribe();
        let Ok(mut ws) = tokio_tungstenite::accept_async(s).await else {
            return;
        };
        let snapshot = json!({"event":"snapshot","state":{"schema_version":1,"main":{"db":-100.0},
            "control_room":{"dim":false,"mono":false,"speaker_b":false,"talkback":false,"phones_db":-100.0},
            "mixes":[]},
            "session":{"active_preset":null,"modified":false,"connection":"demo","device":null}})
        .to_string();
        for t in [snapshot, room_power(false)] {
            if ws.send(Message::text(t)).await.is_err() {
                return;
            }
        }
        loop {
            tokio::select! {
                ev = rx.recv() => {
                    let Ok(ev) = ev else { return };
                    if ws.send(Message::text(ev)).await.is_err() { return }
                }
                f = ws.next() => if !matches!(f, Some(Ok(_))) { return },
            }
        }
    }
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let start = loop {
        match s.read(&mut buf).await {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
        if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..start]).to_string();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    while raw.len() < start + len {
        match s.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
    let body = if head.starts_with("POST /api/v1/command") {
        let cmd: Value = serde_json::from_slice(&raw[start..]).unwrap_or_default();
        posts.lock().unwrap().push(cmd);
        let _ = events.send(room_power(true));
        json!({"ok":true})
    } else {
        json!({"api":1,"version":"0.10.0","main":{"db":-100.0,"on":false},"motu":{"status":"demo"}})
    }
    .to_string();
    let _ = s
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
}

struct Rig {
    mpd: FakeMpd,
    _server: Server,
    web: Harness,
    clock: Arc<FixedClock>,
    dir: TempDir,
}

impl Rig {
    async fn start(room_url: Option<String>) -> Result<Self, Box<dyn std::error::Error>> {
        Self::polling(room_url, Duration::from_millis(50)).await
    }

    async fn polling(
        room_url: Option<String>,
        poll: Duration,
    ) -> Result<Self, Box<dyn std::error::Error>> {
        let dir = TempDir::new("auto")?;
        let lib = demo_library();
        let songs: Vec<&str> = lib.iter().take(3).map(|s| s.uri.as_str()).collect();
        let mpd = FakeMpd::new(demo_library());
        mpd.add_stored_playlist("Morning", &songs);
        let (server, client) = serve_fake(&mpd, &dir)?;
        let player = engine::spawn(EngineConfig {
            client: client.clone(),
            state_dir: Some(dir.to_path_buf()),
        });
        let playlists = tonearm::playlists::spawn(tonearm::playlists::PlaylistsConfig {
            client,
            player: player.clone(),
            library: None,
        });
        let t0 = std::time::Instant::now();
        while !playlists.current().loaded {
            if t0.elapsed() > Duration::from_secs(10) {
                return Err("the playlists were never read".into());
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let clock = FixedClock::at(at(7, 45));
        let (secrets, _) = Secrets::load(&dir, None)?;
        let (c, d) = (clock.clone(), dir.to_path_buf());
        let settings = Settings::in_memory(Values::from([(
            ROOM_CUEMIX_URL.to_owned(),
            room_url.unwrap_or_default(),
        )]));
        let web = harness_tuned(None, fixture_assets(), move |cfg| {
            cfg.player = Some(player);
            cfg.playlists = Some(playlists);
            cfg.state_dir = Some(d);
            cfg.settings = settings;
            cfg.secrets = Some(Arc::new(Mutex::new(secrets)));
            cfg.shelly_allow_loopback = true;
            cfg.automation_clock = Some(tonearm::automation::ClockRef(c));
            cfg.automation_timing = Timing {
                poll,
                rearm: Duration::from_millis(200),
            };
        })
        .await?;
        Ok(Self {
            mpd,
            _server: server,
            web,
            clock,
            dir,
        })
    }
}

struct Client2 {
    ws: Ws,
    next: u32,
    early: std::collections::VecDeque<ServerMsg>,
}

impl Client2 {
    async fn open(rig: &Rig) -> Result<Self, Box<dyn std::error::Error>> {
        Ok(Self {
            ws: connect(&rig.web).await?,
            next: 1,
            early: Default::default(),
        })
    }

    async fn msg(&mut self) -> Result<ServerMsg, Box<dyn std::error::Error>> {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), self.ws.next())
                .await?
                .ok_or("socket closed")??;
            if let Message::Text(t) = frame {
                return Ok(serde_json::from_str(t.as_ref())?);
            }
        }
    }

    async fn send(
        &mut self,
        cmd: Command,
    ) -> Result<(Option<AutomationReply>, Option<String>), Box<dyn std::error::Error>> {
        let id = self.next;
        self.next += 1;
        let text = serde_json::to_string(&ClientMsg::Command { id, cmd })?;
        self.ws.send(Message::text(text)).await?;
        let mut reply = None;
        self.early.clear();
        loop {
            match self.msg().await? {
                ServerMsg::AutomationReply(r) => reply = Some(r),
                ServerMsg::Ack(a) if a.id == id => return Ok((reply, a.error)),
                m => self.early.push_back(m),
            }
        }
    }

    async fn until<T>(
        &mut self,
        mut pick: impl FnMut(&ServerMsg) -> Option<T>,
    ) -> Result<T, Box<dyn std::error::Error>> {
        while let Some(m) = self.early.pop_front() {
            if let Some(t) = pick(&m) {
                return Ok(t);
            }
        }
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let m = tokio::time::timeout_at(deadline, self.msg())
                .await
                .map_err(|_| "the message never came")??;
            if let Some(t) = pick(&m) {
                return Ok(t);
            }
        }
    }

    async fn add_device(
        &mut self,
        addr: SocketAddr,
        pw: Option<&str>,
    ) -> Result<u32, Box<dyn std::error::Error>> {
        let (reply, err) = self
            .send(Command::DeviceSave {
                device: Device {
                    id: 0,
                    name: "Coffee machine".into(),
                    addr: addr.to_string(),
                    channel: 0,
                    model: String::new(),
                    has_password: false,
                },
                password: pw.map(|p| Password(p.into())),
            })
            .await?;
        assert_eq!(err, None);
        let Some(AutomationReply::Saved { saved, .. }) = reply else {
            return Err("no Saved reply".into());
        };
        Ok(saved)
    }

    async fn log_entry(&mut self, code: &str) -> Result<String, Box<dyn std::error::Error>> {
        self.until(|m| match m {
            ServerMsg::Patch(p) => p
                .activity
                .iter()
                .find(|e| e.code == code && e.source == Source::Automation)
                .map(|e| e.message.clone()),
            _ => None,
        })
        .await
    }
}

fn coffee(device: u32) -> Rule {
    let mut r = template(0, device, "Morning");
    r.enabled = true;
    r
}

#[tokio::test]
async fn coffee_turns_the_monitors_on_and_plays_morning_once_a_day() -> TestResult {
    let room = FakeRoom::start().await;
    let rig = Rig::start(Some(room.url())).await?;
    let shelly = FakeShelly::start(Some("s3cret")).await;
    let mut c = Client2::open(&rig).await?;
    let dev = c.add_device(shelly.addr, Some("s3cret")).await?;
    let (reply, err) = c.send(Command::RuleSave { rule: coffee(dev) }).await?;
    assert_eq!(err, None);
    assert!(matches!(
        reply,
        Some(AutomationReply::Saved { saved: 1, .. })
    ));
    tokio::time::sleep(Duration::from_millis(400)).await;
    shelly.set_watts(1342.0);
    let ran = c.log_entry("automation.ran").await?;
    assert_eq!(
        ran,
        "\u{201c}Coffee \u{2192} morning music\u{201d} ran: turn monitors on, play 'Morning' (shuffle)"
    );
    let posts = room.posts.lock().unwrap().clone();
    assert_eq!(posts.len(), 1, "{posts:?}");
    assert_eq!(posts[0]["on"], true, "{posts:?}");
    let log = rig.mpd.commands_seen();
    let at_clear = log.iter().rposition(|l| l == "clear").ok_or("no clear")?;
    let played = &log[at_clear..];
    assert_eq!(
        played.iter().filter(|l| l.starts_with("add ")).count(),
        3,
        "{log:?}"
    );
    assert!(played.iter().any(|l| l.starts_with("play")), "{log:?}");

    shelly.set_watts(2.0);
    c.send(Command::Pause).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    rig.clock.set(at(9, 10));
    shelly.set_watts(1400.0);
    let (mut skipped, mut reason) = (None, None);
    while skipped.is_none() || reason.is_none() {
        match c.msg().await? {
            ServerMsg::Patch(p) => {
                if let Some(e) = p.activity.iter().find(|e| e.code == "automation.skipped") {
                    skipped = Some(e.message.clone());
                }
            }
            ServerMsg::Automations(s) => {
                if let Some(l) = s
                    .last_runs
                    .first()
                    .filter(|l| l.outcome == Outcome::Skipped)
                {
                    reason = l.reason.clone();
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        skipped.as_deref(),
        Some(
            "\u{201c}Coffee \u{2192} morning music\u{201d} skipped: it already ran today at 07:45"
        )
    );
    assert_eq!(reason.as_deref(), Some("it already ran today at 07:45"));
    assert_eq!(room.posts.lock().unwrap().len(), 1, "no second monitors-on");
    Ok(())
}

#[tokio::test]
async fn outside_the_window_the_brew_is_skipped_with_the_reason() -> TestResult {
    let rig = Rig::start(None).await?;
    rig.clock.set(at(12, 5));
    let shelly = FakeShelly::start(None).await;
    let mut c = Client2::open(&rig).await?;
    let dev = c.add_device(shelly.addr, None).await?;
    c.send(Command::RuleSave { rule: coffee(dev) }).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    shelly.set_watts(1342.0);
    let skipped = c.log_entry("automation.skipped").await?;
    assert!(
        skipped.ends_with("skipped: it is 12:05, outside 07:30\u{2013}12:00"),
        "{skipped}"
    );
    assert!(!rig.mpd.commands_seen().iter().any(|l| l == "clear"));
    Ok(())
}

#[tokio::test]
async fn a_dry_run_reports_without_acting() -> TestResult {
    let rig = Rig::start(None).await?;
    let shelly = FakeShelly::start(None).await;
    let mut c = Client2::open(&rig).await?;
    let dev = c.add_device(shelly.addr, None).await?;
    c.until(|m| match m {
        ServerMsg::Readings(r) if r.readings.iter().any(|x| x.watts == Some(2)) => Some(()),
        _ => None,
    })
    .await?;
    let (reply, err) = c.send(Command::RuleDryRun { rule: coffee(dev) }).await?;
    assert_eq!(err, None);
    let Some(AutomationReply::DryRun { report, .. }) = reply else {
        return Err("no dry-run reply".into());
    };
    assert_eq!(
        report.trigger,
        "Coffee machine uses more than 300 W for 3 s (it reads 2 W now)"
    );
    assert!(report.would_run, "{report:?}");
    assert_eq!(report.checks.len(), 3);
    assert_eq!(
        report.steps,
        [
            "turn monitors on \u{2014} the room isn't reachable now",
            "play 'Morning' (shuffle)",
        ]
    );
    let log = rig.mpd.commands_seen();
    assert!(
        !log.iter().any(|l| l == "clear" || l.starts_with("load")),
        "{log:?}"
    );
    Ok(())
}

#[tokio::test]
async fn devices_are_tested_and_passwords_never_leave_the_server() -> TestResult {
    let rig = Rig::start(None).await?;
    let shelly = FakeShelly::start(Some("s3cret")).await;
    let mut c = Client2::open(&rig).await?;
    let test = |pw: Option<&str>| Command::DeviceTest {
        addr: shelly.addr.to_string(),
        channel: 0,
        password: pw.map(|p| Password(p.into())),
        device: None,
    };
    let (_, err) = c.send(test(None)).await?;
    assert_eq!(err.as_deref(), Some("The device asks for a password"));
    let (_, err) = c.send(test(Some("wrong"))).await?;
    assert_eq!(err.as_deref(), Some("The device refused the password"));
    let (reply, err) = c.send(test(Some("s3cret"))).await?;
    assert_eq!(err, None);
    let Some(AutomationReply::Tested { tested, .. }) = reply else {
        return Err("no test reply".into());
    };
    assert_eq!((tested.model.as_str(), tested.watts), ("Shelly PlugSG3", 2));

    let dev = c.add_device(shelly.addr, Some("s3cret")).await?;
    let state = c
        .until(|m| match m {
            ServerMsg::Automations(s) if !s.devices.is_empty() => Some(s.clone()),
            _ => None,
        })
        .await?;
    assert!(state.devices[0].has_password);
    assert!(!serde_json::to_string(&state)?.contains("s3cret"));
    c.until(|m| match m {
        ServerMsg::Readings(r)
            if r.readings
                .iter()
                .any(|x| x.id == dev && x.online && x.watts == Some(2)) =>
        {
            Some(())
        }
        _ => None,
    })
    .await?;
    let saved = std::fs::read_to_string(rig.dir.join("automations.json"))?;
    assert!(!saved.contains("s3cret"));
    Ok(())
}

#[tokio::test]
async fn a_digest_challenge_after_a_basic_one_still_logs_in() -> TestResult {
    let shelly = FakeShelly::start(Some("s3cret")).await;
    shelly.plug.lock().unwrap().basic_first = true;
    let addr = Addr::parse(&shelly.addr.to_string())?;
    let policy = Policy {
        allow_loopback: true,
    };
    assert_eq!(
        shelly::model(&addr, Some("s3cret"), policy)
            .await
            .map_err(|e| e.detail)?,
        "Shelly PlugSG3"
    );
    Ok(())
}

#[tokio::test]
async fn public_and_metadata_addresses_are_refused() -> TestResult {
    let rig = Rig::start(None).await?;
    let mut c = Client2::open(&rig).await?;
    let metadata = std::net::Ipv4Addr::new(169, 254, 169, 254).to_string();
    let with_scheme = format!("http://{}/rpc", std::net::Ipv4Addr::new(192, 168, 1, 5));
    for addr in [metadata.as_str(), "8.8.8.8:80", with_scheme.as_str()] {
        let (_, err) = c
            .send(Command::DeviceTest {
                addr: addr.into(),
                channel: 0,
                password: None,
                device: None,
            })
            .await?;
        assert!(err.is_some(), "{addr}");
    }
    Ok(())
}

#[tokio::test]
async fn rules_are_admin_actions_when_the_token_is_on() -> TestResult {
    let token = tonearm::web::admin::AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let h = harness_tuned(Some(token), fixture_assets(), |_| {}).await?;
    let mut ws = connect(&h).await?;
    let rule = Rule {
        id: 0,
        name: "x".into(),
        enabled: true,
        trigger: Trigger::PlaybackStarts,
        conditions: vec![Condition::OncePerDay],
        actions: vec![Action::Stop],
    };
    let text = serde_json::to_string(&ClientMsg::Command {
        id: 9,
        cmd: Command::RuleSave { rule },
    })?;
    ws.send(Message::text(text)).await?;
    loop {
        let v = next_json(&mut ws).await?;
        if v["type"] == "ack" && v["id"] == 9 {
            assert!(
                v["error"].as_str().unwrap_or_default().contains("paired"),
                "{v}"
            );
            break;
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_brew_while_music_plays_is_skipped() -> TestResult {
    let rig = Rig::start(None).await?;
    let shelly = FakeShelly::start(None).await;
    let mut c = Client2::open(&rig).await?;
    let dev = c.add_device(shelly.addr, None).await?;
    let mut rule = coffee(dev);
    rule.actions = vec![Action::PlayPlaylist {
        name: "Morning".into(),
        shuffle: false,
    }];
    c.send(Command::RuleSave { rule }).await?;
    tokio::time::sleep(Duration::from_millis(400)).await;
    shelly.set_watts(1342.0);
    c.log_entry("automation.ran").await?;
    rig.clock.set(at(7, 50) + 86_400_000);
    shelly.set_watts(2.0);
    tokio::time::sleep(Duration::from_millis(400)).await;
    shelly.set_watts(1400.0);
    let skipped = c.log_entry("automation.skipped").await?;
    assert!(
        skipped.ends_with("skipped: something is already playing"),
        "{skipped}"
    );
    Ok(())
}

fn readings_of(m: &ServerMsg) -> Option<&Readings> {
    match m {
        ServerMsg::Readings(r) => Some(r),
        _ => None,
    }
}

#[tokio::test]
async fn a_plug_that_stops_answering_is_offline_after_three_misses_and_logged_once() -> TestResult {
    let rig = Rig::polling(None, Duration::from_millis(250)).await?;
    let shelly = FakeShelly::start(None).await;
    let mut c = Client2::open(&rig).await?;
    c.add_device(shelly.addr, None).await?;
    c.until(|m| {
        readings_of(m)?
            .readings
            .iter()
            .any(|x| x.online && x.watts == Some(2))
            .then_some(())
    })
    .await?;

    shelly.hold_after(Some(3));
    shelly.set_down(true);
    let mut codes = Vec::new();
    let mut note = |m: &ServerMsg| {
        if let ServerMsg::Patch(p) = m {
            codes.extend(
                p.activity
                    .iter()
                    .filter(|e| e.code.starts_with("shelly."))
                    .map(|e| e.code.clone()),
            );
        }
    };
    let first_miss = c
        .until(|m| {
            note(m);
            let r = readings_of(m)?.readings.first()?;
            r.watts.is_none().then_some(r.online)
        })
        .await?;
    assert!(first_miss, "one miss is not yet offline");
    c.until(|m| {
        note(m);
        let r = readings_of(m)?.readings.first()?;
        (!r.online).then_some(())
    })
    .await?;
    assert_eq!(shelly.missed(), 3);
    shelly.hold_after(None);

    tokio::time::sleep(Duration::from_millis(600)).await;
    shelly.set_down(false);
    let (mut online, mut back) = (false, false);
    c.until(|m| {
        note(m);
        back |=
            matches!(m, ServerMsg::Patch(p) if p.activity.iter().any(|e| e.code == "shelly.back"));
        online |= readings_of(m).is_some_and(|r| r.readings[0].online);
        (online && back).then_some(())
    })
    .await?;
    assert_eq!(codes, ["shelly.offline", "shelly.back"]);

    let quiet = tokio::time::timeout(Duration::from_millis(800), async {
        loop {
            if let Ok(ServerMsg::Readings(r)) = c.msg().await {
                return r;
            }
        }
    })
    .await;
    assert!(quiet.is_err(), "unchanged readings are not sent again");
    Ok(())
}

#[tokio::test]
async fn the_power_history_of_a_plug_stops_growing_at_its_limit() -> TestResult {
    let rig = Rig::polling(None, Duration::from_millis(10)).await?;
    let shelly = FakeShelly::start(None).await;
    let mut c = Client2::open(&rig).await?;
    c.add_device(shelly.addr, None).await?;
    let began = std::time::Instant::now();
    let mut full = 0;
    while full < 2 {
        assert!(began.elapsed() < Duration::from_secs(40), "never filled");
        tokio::time::sleep(Duration::from_millis(500)).await;
        let mut late = Client2::open(&rig).await?;
        let len = late
            .until(|m| readings_of(m)?.history.first().map(Vec::len))
            .await?;
        assert!(len <= HISTORY_LEN, "{len}");
        if len == HISTORY_LEN {
            full += 1;
        }
    }
    Ok(())
}

fn ran_when(id: u32, name: &str, trigger: Trigger) -> Rule {
    Rule {
        id,
        name: name.into(),
        trigger,
        conditions: Vec::new(),
        actions: vec![Action::Stop],
        ..coffee(0)
    }
}

impl Client2 {
    async fn save_rule(&mut self, rule: Rule) -> Result<u32, Box<dyn std::error::Error>> {
        let (reply, err) = self.send(Command::RuleSave { rule }).await?;
        assert_eq!(err, None);
        let Some(AutomationReply::Saved { saved, .. }) = reply else {
            return Err("no Saved reply".into());
        };
        Ok(saved)
    }

    async fn nothing_ran(&mut self) -> TestResult {
        let ran = tokio::time::timeout(Duration::from_millis(600), async {
            loop {
                if let Ok(ServerMsg::Patch(p)) = self.msg().await
                    && let Some(e) = p.activity.iter().find(|e| e.code == "automation.ran")
                {
                    return e.message.clone();
                }
            }
        })
        .await;
        match ran {
            Ok(message) => Err(format!("a rule ran: {message}").into()),
            Err(_) => Ok(()),
        }
    }
}

#[tokio::test]
async fn a_rule_watches_only_its_own_plug_and_an_edit_replaces_what_it_watches() -> TestResult {
    let rig = Rig::start(None).await?;
    let (busy, idle) = (FakeShelly::start(None).await, FakeShelly::start(None).await);
    busy.set_watts(1000.0);
    idle.set_output(false);
    let mut c = Client2::open(&rig).await?;
    c.add_device(busy.addr, None).await?;
    let device = c.add_device(idle.addr, None).await?;

    let above = |watts| Trigger::PowerAbove {
        device,
        watts,
        secs: 0,
    };
    let power = c.save_rule(ran_when(0, "Power", above(5000))).await?;
    c.save_rule(ran_when(0, "Switch", Trigger::SwitchOn { device }))
        .await?;
    c.nothing_ran().await?;
    c.save_rule(ran_when(power, "Power", above(300))).await?;
    c.nothing_ran().await?;

    idle.set_output(true);
    assert!(c.log_entry("automation.ran").await?.contains("Switch"));
    idle.set_watts(900.0);
    assert!(c.log_entry("automation.ran").await?.contains("Power"));
    Ok(())
}
