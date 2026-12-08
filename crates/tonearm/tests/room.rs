//! The room link against a fake cuemix-web server speaking the real 0.10.0 wire formats:
//! connect, mirror, forward commands (with their real outcome), coalesce a knob drag,
//! reconnect, and follow the address saved in the settings.

mod support;

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Notify, broadcast};
use tokio_tungstenite::tungstenite::Message;
use tonearm::settings::{Settings, Values};
use tonearm::web::admin::AdminToken;
use tonearm_proto::setting::ROOM_CUEMIX_URL;

type TestResult = Result<(), Box<dyn std::error::Error>>;

// ----------------------------------------------------------- fake cuemix-web ---

#[derive(Default)]
struct Fake {
    /// Bodies of `POST /api/v1/command`.
    posts: Vec<Value>,
    /// Text frames the WebSocket client sent.
    ws_in: Vec<Value>,
    ws_connections: usize,
    summary_requests: usize,
    /// Answer every command with this 400 error text instead of accepting it.
    refuse: Option<String>,
    /// Answer every WebSocket command with an `error` event carrying this text.
    ws_error: Option<String>,
    main_db: i32,
    phones_db: i32,
}

struct FakeCuemix {
    addr: SocketAddr,
    state: Arc<Mutex<Fake>>,
    events: broadcast::Sender<String>,
    kick: Arc<Notify>,
}

fn snapshot(main: i32, phones: i32) -> String {
    json!({"event":"snapshot","state":{"schema_version":1,"main":{"db":main as f64},
        "control_room":{"dim":false,"mono":false,"speaker_b":false,"talkback":false,"phones_db":phones as f64},
        "mixes":[]},
        "session":{"active_preset":null,"modified":false,"connection":"demo","device":null}})
    .to_string()
}

fn power(main_on: bool, phones_on: bool, fading: Option<&str>) -> String {
    json!({"event":"power",
        "main":{"on":main_on,"fading":fading,"plug":null,"return_db":if main_on { Value::Null } else { json!(-18.0) }},
        "phones":{"on":phones_on,"fading":null,"plug":null,"return_db":null}})
    .to_string()
}

impl FakeCuemix {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(Fake {
            main_db: -12,
            phones_db: -30,
            ..Fake::default()
        }));
        let (events, _) = broadcast::channel(64);
        let kick = Arc::new(Notify::new());
        let me = Self {
            addr,
            state: state.clone(),
            events: events.clone(),
            kick: kick.clone(),
        };
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                tokio::spawn(handle(stream, state.clone(), events.clone(), kick.clone()));
            }
        });
        me
    }

    fn url(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn send(&self, event: String) {
        let _ = self.events.send(event);
    }

    fn with<R>(&self, f: impl FnOnce(&mut Fake) -> R) -> R {
        f(&mut self.state.lock().unwrap())
    }
}

async fn handle(
    mut stream: TcpStream,
    state: Arc<Mutex<Fake>>,
    events: broadcast::Sender<String>,
    kick: Arc<Notify>,
) {
    let mut head = [0u8; 512];
    let Ok(n) = stream.peek(&mut head).await else {
        return;
    };
    let first = String::from_utf8_lossy(&head[..n]);
    if first.starts_with("GET /ws ") {
        // The real server's checks, in short: a browser Origin would be refused.
        let mut rx = events.subscribe();
        let Ok(mut ws) = tokio_tungstenite::accept_async(stream).await else {
            return;
        };
        let (main, phones) = {
            let mut s = state.lock().unwrap();
            s.ws_connections += 1;
            (s.main_db, s.phones_db)
        };
        // What a new client receives first: snapshot, labels, presets, power.
        for text in [
            snapshot(main, phones),
            r#"{"event":"labels"}"#.to_owned(),
            r#"{"event":"presets","names":[],"hidden":[]}"#.to_owned(),
            power(true, true, None),
        ] {
            if ws.send(Message::text(text)).await.is_err() {
                return;
            }
        }
        loop {
            tokio::select! {
                ev = rx.recv() => {
                    let Ok(ev) = ev else { return };
                    if ws.send(Message::text(ev)).await.is_err() { return }
                }
                frame = ws.next() => match frame {
                    Some(Ok(Message::Text(t))) => {
                        if let Ok(v) = serde_json::from_str::<Value>(t.as_ref()) {
                            let err = {
                                let mut s = state.lock().unwrap();
                                s.ws_in.push(v);
                                s.ws_error.clone()
                            };
                            if let Some(message) = err {
                                let ev = json!({"event":"error","message":message}).to_string();
                                if ws.send(Message::text(ev)).await.is_err() {
                                    return;
                                }
                            }
                        }
                    }
                    Some(Ok(_)) => {}
                    _ => return,
                },
                () = kick.notified() => {
                    let _ = ws.close(None).await;
                    return;
                }
            }
        }
    }
    // Plain HTTP: read the request, answer, close.
    let mut raw = Vec::new();
    let mut buf = [0u8; 4096];
    let body_start = loop {
        let Ok(n) = stream.read(&mut buf).await else {
            return;
        };
        if n == 0 {
            return;
        }
        raw.extend_from_slice(&buf[..n]);
        if let Some(p) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
    };
    let head = String::from_utf8_lossy(&raw[..body_start]).to_string();
    let len: usize = head
        .lines()
        .find_map(|l| {
            l.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|v| v.trim().parse().unwrap_or(0))
        })
        .unwrap_or(0);
    while raw.len() < body_start + len {
        let Ok(n) = stream.read(&mut buf).await else {
            return;
        };
        if n == 0 {
            break;
        }
        raw.extend_from_slice(&buf[..n]);
    }
    let body = &raw[body_start..];
    // The real server refuses a browser Origin and unknown host names; we are neither.
    assert!(!head.to_ascii_lowercase().contains("\r\norigin:"), "{head}");
    let (status, json) = if head.starts_with("GET /api/v1/summary ") {
        state.lock().unwrap().summary_requests += 1;
        (
            200,
            json!({"api":1,"version":"0.10.0","main":{"db":-12.0,"on":true},"motu":{"status":"demo"}}),
        )
    } else if head.starts_with("POST /api/v1/command ") {
        assert!(
            head.to_ascii_lowercase()
                .contains("content-type: application/json"),
            "{head}"
        );
        let cmd: Value = serde_json::from_slice(body).unwrap_or_default();
        let refuse = {
            let mut s = state.lock().unwrap();
            s.posts.push(cmd.clone());
            s.refuse.clone()
        };
        match refuse {
            Some(e) => (400, json!({"ok":false,"error":e})),
            None => {
                // Like the real engine: apply, then broadcast to every client.
                let mut s = state.lock().unwrap();
                match (cmd["cmd"].as_str(), cmd["param"].as_str()) {
                    (Some("set"), Some("main_vol")) => {
                        s.main_db = cmd["db"].as_f64().unwrap_or(0.0) as i32;
                        let _ = events.send(json!({"event":"changed","params":[{"param":"main_vol","db":s.main_db as f64}]}).to_string());
                    }
                    (Some("power"), _) => {
                        let on = cmd["on"] == true;
                        let _ = events.send(power(on, true, None));
                    }
                    _ => {}
                }
                (200, json!({"ok":true}))
            }
        }
    } else {
        (404, json!({"ok":false,"error":"not found"}))
    };
    let body = json.to_string();
    let _ = stream
        .write_all(
            format!(
                "HTTP/1.1 {status} X\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
}

// ------------------------------------------------------------ tonearm client ---

/// A Tonearm WebSocket client that keeps the latest room, settings and acks it saw.
struct Client {
    ws: Ws,
    room: Value,
    settings: Value,
    acks: HashMap<u64, Value>,
    /// Every `room_meters` message received.
    meters: Vec<Value>,
    next: u32,
}

impl Client {
    async fn connect(h: &Harness) -> Result<Self, Box<dyn std::error::Error>> {
        let mut ws = connect(h).await?;
        assert_eq!(next_json(&mut ws).await?["type"], "welcome");
        let mut c = Self {
            ws,
            room: Value::Null,
            settings: Value::Null,
            acks: HashMap::new(),
            meters: Vec::new(),
            next: 1,
        };
        c.until(|c| !c.room.is_null() && !c.settings.is_null())
            .await?;
        Ok(c)
    }

    /// Reads messages until `cond` holds (5 s at most).
    async fn until(&mut self, cond: impl Fn(&Client) -> bool) -> TestResult {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !cond(self) {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            let msg = tokio::time::timeout(left, next_json(&mut self.ws))
                .await
                .map_err(|_| format!("timed out; room {} acks {:?}", self.room, self.acks))??;
            match msg["type"].as_str() {
                Some("room") => self.room = msg,
                Some("settings") => self.settings = msg,
                Some("room_meters") => self.meters.push(msg),
                Some("ack") => {
                    self.acks.insert(msg["id"].as_u64().unwrap_or(0), msg);
                }
                _ => {}
            }
        }
        Ok(())
    }

    async fn send(&mut self, cmd: Value) -> Result<u32, Box<dyn std::error::Error>> {
        let id = self.next;
        self.next += 1;
        self.ws
            .send(Message::text(
                json!({"type":"command","id":id,"cmd":cmd}).to_string(),
            ))
            .await?;
        Ok(id)
    }

    /// Reads whatever arrives for `time`.
    async fn listen(&mut self, time: Duration) {
        let _ = self.until_for(time).await;
    }

    async fn until_for(&mut self, time: Duration) -> TestResult {
        let end = tokio::time::Instant::now() + time;
        loop {
            let left = end.saturating_duration_since(tokio::time::Instant::now());
            let Ok(msg) = tokio::time::timeout(left, next_json(&mut self.ws)).await else {
                return Ok(());
            };
            let msg = msg?;
            match msg["type"].as_str() {
                Some("room") => self.room = msg,
                Some("room_meters") => self.meters.push(msg),
                Some("ack") => {
                    self.acks.insert(msg["id"].as_u64().unwrap_or(0), msg);
                }
                _ => {}
            }
        }
    }

    /// Sends a command and waits for its acknowledgement.
    async fn call(&mut self, cmd: Value) -> Result<Value, Box<dyn std::error::Error>> {
        let id = self.send(cmd).await?;
        self.until(|c| c.acks.contains_key(&u64::from(id))).await?;
        Ok(self.acks[&u64::from(id)].clone())
    }

    fn connected(&self) -> bool {
        self.room["connected"] == true
    }
}

async fn harness_with_room(url: &str) -> Result<Harness, Box<dyn std::error::Error>> {
    let settings =
        Settings::in_memory(Values::from([(ROOM_CUEMIX_URL.to_owned(), url.to_owned())]));
    harness_tuned(None, fixture_assets(), move |cfg| cfg.settings = settings).await
}

// --------------------------------------------------------------------- tests ---

#[tokio::test]
async fn the_room_mirrors_cuemix_and_follows_its_changes_both_ways() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;
    assert_eq!(c.room["configured"], true);
    assert_eq!(c.room["cuemix_version"], "0.10.0");
    assert_eq!(c.room["main"]["db"], -12);
    assert_eq!(c.room["phones"]["db"], -30);
    assert_eq!(c.room["main"]["on"], true);
    assert_eq!(c.settings["values"][ROOM_CUEMIX_URL], fake.url());

    // A change made on cuemix-web's own screen reaches the Tonearm client.
    fake.send(power(false, true, Some("out")));
    c.until(|c| c.room["main"]["on"] == false).await?;
    assert_eq!(c.room["main"]["fading"], "out");
    assert_eq!(c.room["main"]["return_db"], -18);
    fake.send(json!({"event":"changed","params":[{"param":"phones_vol","db":-8.0}]}).to_string());
    c.until(|c| c.room["phones"]["db"] == -8).await?;

    // A second client gets the current state in its greeting.
    let mut d = Client::connect(&h).await?;
    d.until(Client::connected).await?;
    assert_eq!(d.room["phones"]["db"], -8);
    Ok(())
}

#[tokio::test]
async fn commands_are_forwarded_with_their_real_outcome() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;

    let ack = c
        .call(json!({"cmd":"room_set","channel":"main","db":-20}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    assert_eq!(
        fake.with(|f| f.posts.clone()),
        vec![json!({"cmd":"set","param":"main_vol","db":-20})]
    );
    // The echo of the change comes back through the mirror.
    c.until(|c| c.room["main"]["db"] == -20).await?;

    let ack = c
        .call(json!({"cmd":"room_power","channel":"main","on":false}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    assert_eq!(
        fake.with(|f| f.posts.last().cloned()),
        Some(json!({"cmd":"power","channel":"main","on":false}))
    );
    c.until(|c| c.room["main"]["on"] == false).await?;

    // The return level only exists on the WebSocket.
    let ack = c
        .call(json!({"cmd":"room_return_level","channel":"main","db":-33}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    for _ in 0..50 {
        if !fake.with(|f| f.ws_in.is_empty()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(
        fake.with(|f| f.ws_in.clone()),
        vec![json!({"cmd":"set_return_level","channel":"main","db":-33})]
    );

    // A refusal by cuemix-web is the answer to the command, in its own words.
    fake.with(|f| f.refuse = Some("speaker plug unreachable".into()));
    let ack = c
        .call(json!({"cmd":"room_power","channel":"main","on":true}))
        .await?;
    let error = ack["error"].as_str().unwrap_or_default();
    assert!(error.contains("speaker plug unreachable"), "{ack}");
    Ok(())
}

// Several worker threads: commands must reach the room in the order they were sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_knob_drag_becomes_a_few_writes_ending_on_the_last_value() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;

    let mut ids = Vec::new();
    for i in 0..40 {
        ids.push(
            c.send(json!({"cmd":"room_set","channel":"phones","db":-60 + i}))
                .await?,
        );
    }
    c.until(|c| ids.iter().all(|id| c.acks.contains_key(&u64::from(*id))))
        .await?;
    // Every command got its outcome, and it was a success.
    assert!(
        ids.iter()
            .all(|id| c.acks[&u64::from(*id)].get("error").is_none())
    );
    let posts = fake.with(|f| f.posts.clone());
    assert!(
        !posts.is_empty() && posts.len() <= 8,
        "{} writes",
        posts.len()
    );
    assert_eq!(
        posts.last(),
        Some(&json!({"cmd":"set","param":"phones_vol","db":-21}))
    );
    // Values only ever go forward: an old value never lands after a newer one.
    let dbs: Vec<i64> = posts.iter().filter_map(|p| p["db"].as_i64()).collect();
    assert!(dbs.windows(2).all(|w| w[0] < w[1]), "{dbs:?}");
    Ok(())
}

#[tokio::test]
async fn the_link_comes_back_after_cuemix_drops_it() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;
    assert_eq!(fake.with(|f| f.ws_connections), 1);

    fake.kick.notify_waiters();
    c.until(|c| !c.connected()).await?;
    assert_eq!(c.room["configured"], true);
    // Commands are refused while the link is down, with a reason the user can read.
    let ack = c
        .call(json!({"cmd":"room_set","channel":"main","db":-5}))
        .await;
    if let Ok(ack) = ack {
        // (The link may already be back on a fast machine; then the command simply works.)
        assert!(ack.get("error").is_some() || fake.with(|f| !f.posts.is_empty()));
    }
    c.until(Client::connected).await?;
    assert_eq!(fake.with(|f| f.ws_connections), 2);

    // And state changes made while it was down are picked up from the new snapshot.
    fake.with(|f| f.main_db = -44);
    fake.kick.notify_waiters();
    c.until(|c| !c.connected()).await?;
    c.until(|c| c.connected() && c.room["main"]["db"] == -44)
        .await?;
    Ok(())
}

#[tokio::test]
async fn without_an_address_the_room_is_not_configured_and_commands_say_so() -> TestResult {
    let h = harness().await?;
    let mut c = Client::connect(&h).await?;
    assert_eq!(c.room["configured"], false);
    let ack = c
        .call(json!({"cmd":"room_power","channel":"main","on":true}))
        .await?;
    assert!(
        ack["error"]
            .as_str()
            .is_some_and(|e| e.contains("isn't set up")),
        "{ack}"
    );
    Ok(())
}

#[tokio::test]
async fn an_unreachable_address_is_reported_and_retried() -> TestResult {
    // A port nothing listens on.
    let closed = {
        let l = TcpListener::bind("127.0.0.1:0").await?;
        l.local_addr()?
    };
    let h = harness_with_room(&format!("http://{closed}")).await?;
    let mut c = Client::connect(&h).await?;
    c.until(|c| c.room["error"].is_string()).await?;
    assert_eq!(c.room["configured"], true);
    assert_eq!(c.room["connected"], false);
    Ok(())
}

#[tokio::test]
async fn the_address_saved_in_the_settings_is_applied_live() -> TestResult {
    let first = FakeCuemix::start().await;
    let second = FakeCuemix::start().await;
    second.with(|f| f.main_db = -7);
    let h = harness_with_room(&first.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(|c| c.connected() && c.room["main"]["db"] == -12)
        .await?;

    let ack = c
        .call(json!({"cmd":"set_setting","key":"room.cuemix_url","value":second.url()}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    c.until(|c| c.connected() && c.room["main"]["db"] == -7)
        .await?;
    assert_eq!(c.settings["values"][ROOM_CUEMIX_URL], second.url());
    assert_eq!(second.with(|f| f.ws_connections), 1);

    // Bad addresses are refused with a message and change nothing.
    for bad in [
        "nonsense",
        "https://example.com",
        "http://192.0.2.9/path",
        "http://u:p@192.0.2.9",
    ] {
        let ack = c
            .call(json!({"cmd":"set_setting","key":"room.cuemix_url","value":bad}))
            .await?;
        assert!(ack["error"].is_string(), "{bad}: {ack}");
    }
    let ack = c
        .call(json!({"cmd":"set_setting","key":"nope","value":"x"}))
        .await?;
    assert!(ack["error"].is_string(), "{ack}");
    assert!(c.connected());

    // An empty address switches the room off; the card goes back to "not configured".
    let ack = c
        .call(json!({"cmd":"set_setting","key":"room.cuemix_url","value":""}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    c.until(|c| c.room["configured"] == false).await?;
    Ok(())
}

#[tokio::test]
async fn settings_need_a_paired_device_when_the_admin_token_is_on_but_the_room_stays_open()
-> TestResult {
    let fake = FakeCuemix::start().await;
    let settings = Settings::in_memory(Values::from([(ROOM_CUEMIX_URL.to_owned(), fake.url())]));
    let token = AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let h = harness_tuned(Some(token), fixture_assets(), move |cfg| {
        cfg.settings = settings
    })
    .await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;
    let ack = c
        .call(json!({"cmd":"set_setting","key":"room.cuemix_url","value":""}))
        .await?;
    assert!(
        ack["error"].as_str().is_some_and(|e| e.contains("paired")),
        "{ack}"
    );
    assert_eq!(c.settings["values"][ROOM_CUEMIX_URL], fake.url());
    let ack = c
        .call(json!({"cmd":"room_set","channel":"main","db":-3}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    Ok(())
}

#[tokio::test]
async fn levels_outside_the_range_are_refused_not_clamped() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;
    for cmd in [
        json!({"cmd":"room_set","channel":"main","db":5}),
        json!({"cmd":"room_set","channel":"main","db":-101}),
        json!({"cmd":"room_return_level","channel":"main","db":1}),
    ] {
        let ack = c.call(cmd).await?;
        assert!(
            ack["error"]
                .as_str()
                .is_some_and(|e| e.contains("-100 and 0")),
            "{ack}"
        );
    }
    assert!(fake.with(|f| f.posts.is_empty() && f.ws_in.is_empty()));
    Ok(())
}

#[tokio::test]
async fn a_refusal_of_the_return_level_reaches_the_ack() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;
    fake.with(|f| f.ws_error = Some("return level must be between -100 and 0 dB".into()));
    let ack = c
        .call(json!({"cmd":"room_return_level","channel":"main","db":-30}))
        .await?;
    assert!(
        ack["error"]
            .as_str()
            .is_some_and(|e| e.contains("return level must be")),
        "{ack}"
    );
    fake.with(|f| f.ws_error = None);
    let ack = c
        .call(json!({"cmd":"room_return_level","channel":"main","db":-30}))
        .await?;
    assert!(ack.get("error").is_none(), "{ack}");
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn power_toggles_are_coalesced_and_follow_the_level_writes() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;
    let mut ids = Vec::new();
    ids.push(
        c.send(json!({"cmd":"room_set","channel":"main","db":-40}))
            .await?,
    );
    for i in 0..30 {
        ids.push(
            c.send(json!({"cmd":"room_power","channel":"main","on": i % 2 == 1}))
                .await?,
        );
    }
    c.until(|c| ids.iter().all(|id| c.acks.contains_key(&u64::from(*id))))
        .await?;
    assert!(
        ids.iter()
            .all(|id| c.acks[&u64::from(*id)].get("error").is_none())
    );
    let posts = fake.with(|f| f.posts.clone());
    let powers: Vec<&Value> = posts.iter().filter(|p| p["cmd"] == "power").collect();
    assert!(powers.len() <= 4, "{} power writes", powers.len());
    // The level went out first, the last toggle (on = true) went out last.
    assert_eq!(posts.first().map(|p| p["cmd"].clone()), Some(json!("set")));
    assert_eq!(
        posts.last(),
        Some(&json!({"cmd":"power","channel":"main","on":true}))
    );
    Ok(())
}

fn meter_frame(set: &[(usize, u8)]) -> String {
    let mut raw = vec![255u8; 70];
    for &(i, b) in set {
        raw[i] = b;
    }
    json!({"event":"meter_raw","raw":raw}).to_string()
}

#[tokio::test]
async fn meters_go_only_to_clients_that_asked_and_stop_with_them() -> TestResult {
    let fake = FakeCuemix::start().await;
    let h = harness_with_room(&fake.url()).await?;
    let mut idle = Client::connect(&h).await?;
    let mut c = Client::connect(&h).await?;
    c.until(Client::connected).await?;

    // Meters stream in from the room, but nobody asked: nothing is sent.
    for i in 0..10u8 {
        fake.send(meter_frame(&[(46, 20 + i)]));
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    c.listen(Duration::from_millis(200)).await;
    idle.listen(Duration::from_millis(50)).await;
    assert!(c.meters.is_empty() && idle.meters.is_empty());

    // Asking gets the current reading (silence), then the changes, Phones following Main
    // until the patch says otherwise.
    let ack = c.call(json!({"cmd":"room_meters","on":true})).await?;
    assert!(ack.get("error").is_none(), "{ack}");
    c.until(|c| !c.meters.is_empty()).await?;
    assert_eq!(c.meters[0]["main"], json!([255, 255]));
    fake.send(
        json!({"event":"patch","sources":(0..46).map(|i| if i == 42 || i == 38 { 46 } else if i == 43 || i == 39 { 47 } else { 255 }).collect::<Vec<u32>>()})
            .to_string(),
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    fake.send(meter_frame(&[(46, 24), (47, 30), (64, 2), (65, 2)]));
    c.until(|c| {
        c.meters
            .last()
            .is_some_and(|m| m["main"] == json!([24, 30]))
    })
    .await?;
    assert_eq!(
        c.meters.last().map(|m| m["phones"].clone()),
        Some(json!([24, 30]))
    );

    // Never faster than about 16 a second, whatever the room sends (30 frames a second).
    let before = c.meters.len();
    for i in 0..45u8 {
        fake.send(meter_frame(&[(46, 40 + i % 5), (47, 90)]));
        tokio::time::sleep(Duration::from_millis(33)).await;
    }
    c.listen(Duration::from_millis(150)).await;
    let during = c.meters.len() - before;
    assert!((5..=26).contains(&during), "{during} updates in 1.5 s");

    // The client that did not ask still got nothing; stopping stops the stream.
    idle.listen(Duration::from_millis(50)).await;
    assert!(idle.meters.is_empty());
    let ack = c.call(json!({"cmd":"room_meters","on":false})).await?;
    assert!(ack.get("error").is_none(), "{ack}");
    c.listen(Duration::from_millis(100)).await;
    let stopped = c.meters.len();
    for i in 0..10u8 {
        fake.send(meter_frame(&[(46, i)]));
        tokio::time::sleep(Duration::from_millis(33)).await;
    }
    c.listen(Duration::from_millis(100)).await;
    assert_eq!(c.meters.len(), stopped);

    // A connection that ends takes its interest with it: the next asker starts from silence.
    let mut d = Client::connect(&h).await?;
    d.call(json!({"cmd":"room_meters","on":true})).await?;
    fake.send(meter_frame(&[(46, 10)]));
    d.until(|d| d.meters.last().is_some_and(|m| m["main"][0] == 10))
        .await?;
    drop(d);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut e = Client::connect(&h).await?;
    e.call(json!({"cmd":"room_meters","on":true})).await?;
    e.until(|e| !e.meters.is_empty()).await?;
    assert_eq!(e.meters[0]["main"], json!([255, 255]));
    Ok(())
}
