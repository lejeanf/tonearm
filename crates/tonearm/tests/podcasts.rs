mod support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FEEDS: &str = r#"{"status":"true","feeds":[
  {"id":11,"title":"Studio Notes","url":"https://feeds.example.com/notes.xml","author":"Ada",
   "artwork":"https://img.example.com/n.jpg","language":"en","categories":{"104":"Music"},
   "episodeCount":212,"newestItemPubdate":1700000000,"dead":0},
  {"id":12,"title":"Long Drive","url":"https://feeds.example.com/drive.xml","language":"fr","dead":0},
  {"id":13,"title":"Gone","url":"https://feeds.example.com/gone.xml","dead":1}]}"#;
const ONE: &str = r#"{"status":"true","feed":{"id":11,"title":"Studio Notes","url":"https://feeds.example.com/notes.xml","author":"Ada","language":"en","dead":0}}"#;

#[derive(Default)]
struct Seen {
    requests: Vec<(String, std::collections::HashMap<String, String>)>,
}

async fn mock() -> (SocketAddr, Arc<Mutex<Seen>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen::default()));
    let log = seen.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let log = log.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let headers = req
                    .lines()
                    .filter_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        Some((k.trim().to_ascii_lowercase(), v.trim().to_owned()))
                    })
                    .collect();
                log.lock().unwrap().requests.push((path.clone(), headers));
                let body = if path.starts_with("/search/byterm") {
                    FEEDS
                } else if path.starts_with("/podcasts/byfeedid?id=11") {
                    ONE
                } else {
                    r#"{"status":"true","feed":[]}"#
                };
                let out = format!(
                    "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                    body.len()
                );
                let _ = s.write_all(out.as_bytes()).await;
            });
        }
    });
    (addr, seen)
}

async fn harness(addr: SocketAddr) -> Harness {
    harness_tuned(None, fixture_assets(), move |c| {
        c.podcasts_base = Some(format!("http://api.example.com:{}", addr.port()));
        c.covers_connect_to = Some(addr);
    })
    .await
    .unwrap()
}

async fn call(h: &Harness, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    http_json(h.addr, method, path, body.as_ref())
        .await
        .unwrap()
}

#[tokio::test]
async fn without_a_key_search_answers_from_subscriptions_only_and_asks_for_the_key() -> TestResult {
    let (addr, seen) = mock().await;
    let h = harness(addr).await;
    let (status, found) = call(&h, "GET", "/api/podcasts/search?q=notes", None).await;
    assert_eq!(status, 200);
    assert_eq!(found["key_set"], false);
    assert!(found["web"].as_array().unwrap().is_empty());
    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/subscribe",
        Some(json!({"feed_id": 11})),
    )
    .await;
    assert_eq!(status, 409);
    assert!(seen.lock().unwrap().requests.is_empty());
    Ok(())
}

#[tokio::test]
async fn a_search_is_signed_sends_only_the_text_and_marks_subscribed_shows() -> TestResult {
    let (addr, seen) = mock().await;
    let h = harness(addr).await;
    let (status, keys) = call(
        &h,
        "POST",
        "/api/podcasts/keys",
        Some(json!({"key": "K123", "secret": "S456"})),
    )
    .await;
    assert_eq!(
        (status, keys["key"].clone(), keys["secret"].clone()),
        (200, json!(true), json!(true))
    );
    assert!(!keys.to_string().contains("S456"));

    let (status, shows) = call(
        &h,
        "POST",
        "/api/podcasts/subscribe",
        Some(json!({"feed_id": 11})),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(shows["title"], "Studio Notes");
    assert_eq!(shows["subscribed"], true);

    let (status, found) = call(&h, "GET", "/api/podcasts/search?q=notes%20drive", None).await;
    assert_eq!(status, 200);
    let web = found["web"].as_array().unwrap();
    assert_eq!(web.len(), 2, "the dead feed is dropped");
    assert_eq!(web[0]["subscribed"], true);
    assert!(web[1].get("subscribed").is_none());
    assert!(found["subscriptions"].as_array().unwrap().is_empty());

    let requests = seen.lock().unwrap().requests.clone();
    let (path, headers) = requests.last().unwrap();
    assert!(
        path.starts_with("/search/byterm?q=notes%20drive&max="),
        "{path}"
    );
    assert_eq!(headers["x-auth-key"], "K123");
    let date = &headers["x-auth-date"];
    assert_eq!(
        headers["authorization"],
        tonearm::podcasts::directory::sign("K123", "S456", date)
    );
    assert!(headers["user-agent"].starts_with("Tonearm/"));
    assert!(!path.contains("K123") && !path.contains("S456"));

    let (_, found) = call(&h, "GET", "/api/podcasts/search?q=studio", None).await;
    assert_eq!(found["subscriptions"][0]["feed_id"], 11);
    let (_, list) = call(&h, "GET", "/api/podcasts", None).await;
    assert_eq!(list["shows"].as_array().unwrap().len(), 1);

    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/unsubscribe",
        Some(json!({"feed_id": 11})),
    )
    .await;
    assert_eq!(status, 204);
    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/unsubscribe",
        Some(json!({"feed_id": 11})),
    )
    .await;
    assert_eq!(status, 404);
    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/subscribe",
        Some(json!({"feed_id": 99})),
    )
    .await;
    assert_eq!(status, 404);
    Ok(())
}

#[tokio::test]
async fn bad_requests_are_refused() -> TestResult {
    let (addr, _) = mock().await;
    let h = harness(addr).await;
    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/keys",
        Some(json!({"key": "has space"})),
    )
    .await;
    assert_eq!(status, 422);
    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/keys",
        Some(json!({"other": "x"})),
    )
    .await;
    assert!(status == 400 || status == 422, "{status}");
    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/subscribe",
        Some(json!({"feed_id": "x"})),
    )
    .await;
    assert!(status == 400 || status == 422, "{status}");
    Ok(())
}
