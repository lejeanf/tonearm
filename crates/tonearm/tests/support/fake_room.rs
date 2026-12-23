use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_tungstenite::tungstenite::Message;

pub struct FakeRoom {
    addr: SocketAddr,
    pub posts: Arc<Mutex<Vec<Value>>>,
}

fn room_power(main_on: bool) -> String {
    json!({"event":"power",
        "main":{"on":main_on,"fading":null,"plug":null,"return_db":if main_on { Value::Null } else { json!(-18.0) }},
        "phones":{"on":false,"fading":null,"plug":null,"return_db":json!(-30.0)}})
    .to_string()
}

impl FakeRoom {
    pub async fn start() -> Self {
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

    pub fn url(&self) -> String {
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
