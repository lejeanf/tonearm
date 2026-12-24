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

const AUDIO_BYTES: usize = 6000;

async fn files_mock() -> SocketAddr {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let base = format!("http://feeds.example.com:{}", addr.port());
                let body: Vec<u8> = match path.as_str() {
                    "/feed.xml" => format!(
                        r#"<?xml version="1.0"?><rss version="2.0" xmlns:itunes="x"><channel><title>Notes</title>
<item><title>First one</title><guid>g1</guid><pubDate>Tue, 10 Jun 2025 04:00:00 GMT</pubDate>
<itunes:duration>600</itunes:duration><enclosure url="{base}/ep1.mp3" length="{AUDIO_BYTES}" type="audio/mpeg"/></item>
<item><title>Not audio</title><guid>g2</guid><pubDate>Mon, 09 Jun 2025 04:00:00 GMT</pubDate>
<enclosure url="{base}/ep2.mp3" length="10" type="audio/mpeg"/></item>
</channel></rss>"#
                    )
                    .into_bytes(),
                    "/ep1.mp3" => {
                        let mut v = b"ID3\x04\0\0\0\0\0\0".to_vec();
                        v.resize(AUDIO_BYTES, 7);
                        v
                    }
                    _ => b"<html>sign in to listen</html>".to_vec(),
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    addr
}

#[tokio::test]
async fn episodes_are_listed_downloaded_checked_and_removed() -> TestResult {
    let addr = files_mock().await;
    let dir = TempDir::new("podcast-files")?;
    let (state, music) = (dir.join("state"), dir.join("music"));
    std::fs::create_dir_all(&state)?;
    std::fs::create_dir_all(&music)?;
    let show = json!({
        "feed_id": 21, "title": "Studio Notes",
        "feed_url": format!("http://feeds.example.com:{}/feed.xml", addr.port()),
    });
    std::fs::write(
        state.join("podcasts.json"),
        json!({"version": 1, "shows": [show]}).to_string(),
    )?;
    let (s, m) = (state.clone(), music.clone());
    let h = harness_tuned(None, fixture_assets(), move |c| {
        c.podcasts_base = Some("http://api.example.com".into());
        c.covers_connect_to = Some(addr);
        c.state_dir = Some(s);
        c.music_root = m;
    })
    .await?;

    let (status, page) = call(&h, "GET", "/api/podcasts/episodes?feed=21", None).await;
    assert_eq!(status, 200, "{page}");
    let list = page["episodes"].as_array().unwrap();
    let titles: Vec<&str> = list.iter().map(|e| e["title"].as_str().unwrap()).collect();
    assert_eq!(titles, ["First one", "Not audio"]);
    assert!(list.iter().all(|e| e["state"] == "remote"));
    assert_eq!(list[0]["duration_s"], 600);
    let (first, second) = (
        list[0]["id"].as_str().unwrap().to_owned(),
        list[1]["id"].as_str().unwrap().to_owned(),
    );
    assert!(
        !page.to_string().contains("ep1.mp3"),
        "audio addresses stay on the server"
    );

    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/download",
        Some(json!({"feed_id": 21, "id": first})),
    )
    .await;
    assert_eq!(status, 202);
    let state_of = |id: String| {
        let h = &h;
        async move {
            let (_, page) = call(h, "GET", "/api/podcasts/episodes?feed=21", None).await;
            page["episodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|e| e["id"] == id)
                .cloned()
                .unwrap()
        }
    };
    let mut done = state_of(first.clone()).await;
    for _ in 0..200 {
        if done["state"] == "downloaded" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        done = state_of(first.clone()).await;
    }
    assert_eq!(done["state"], "downloaded", "{done}");
    let (status, library) = call(&h, "GET", "/api/podcasts/browse?group=topic", None).await;
    assert_eq!(status, 200, "{library}");
    assert_eq!(library["total"], 2);
    let groups = library["groups"].as_array().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["title"], "Other");
    let entries = groups[0]["items"].as_array().unwrap();
    assert_eq!(entries.len(), 2);
    assert!(
        entries
            .iter()
            .all(|e| e["show"] == "Studio Notes" && e["feed_id"] == 21)
    );
    assert!(
        entries
            .iter()
            .any(|e| e["episode"]["id"] == first && e["episode"]["state"] == "downloaded")
    );
    assert!(!library.to_string().contains("ep1.mp3"));
    let (_, narrowed) = call(
        &h,
        "GET",
        "/api/podcasts/browse?group=topic&downloaded=1",
        None,
    )
    .await;
    assert_eq!(narrowed["groups"][0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(narrowed["total"], 2);
    let file = music.join(format!(
        "Podcasts/studio-notes/first-one-{}.mp3",
        &first[..8]
    ));
    assert_eq!(std::fs::metadata(&file)?.len(), AUDIO_BYTES as u64);
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file)?.permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "the player's group can read it, others cannot");
        for dir in [music.join("Podcasts"), music.join("Podcasts/studio-notes")] {
            let mode = std::fs::metadata(&dir)?.permissions().mode() & 0o777;
            assert_eq!(mode, 0o750, "{}", dir.display());
        }
    }

    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/download",
        Some(json!({"feed_id": 21, "id": second})),
    )
    .await;
    assert_eq!(status, 202);
    let mut bad = state_of(second.clone()).await;
    for _ in 0..200 {
        if bad["state"] == "failed" {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        bad = state_of(second.clone()).await;
    }
    assert_eq!(bad["state"], "failed", "{bad}");
    assert!(bad["note"].as_str().unwrap().contains("not audio"));
    let left: Vec<String> = std::fs::read_dir(music.join("Podcasts/studio-notes"))?
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        left.len(),
        1,
        "nothing is left from the refused file: {left:?}"
    );

    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/play",
        Some(json!({"feed_id": 21, "id": first})),
    )
    .await;
    assert_eq!(status, 503, "without a player there is nothing to play on");

    let (status, _) = call(
        &h,
        "POST",
        "/api/podcasts/remove-download",
        Some(json!({"feed_id": 21, "id": first})),
    )
    .await;
    assert_eq!(status, 204);
    assert!(!file.exists());
    assert_eq!(state_of(first.clone()).await["state"], "remote");

    for (path, body, want) in [
        (
            "/api/podcasts/download",
            json!({"feed_id": 21, "id": "../../etc"}),
            422,
        ),
        (
            "/api/podcasts/download",
            json!({"feed_id": 99, "id": first}),
            404,
        ),
        (
            "/api/podcasts/download",
            json!({"feed_id": 21, "id": "0000000000000000"}),
            404,
        ),
        (
            "/api/podcasts/play",
            json!({"feed_id": 21, "id": second}),
            503,
        ),
    ] {
        let (status, _) = call(&h, "POST", path, Some(body)).await;
        assert_eq!(status, want, "{path}");
    }
    let (status, _) = call(&h, "GET", "/api/podcasts/episodes?feed=99", None).await;
    assert_eq!(status, 404);
    let (status, _) = call(&h, "GET", "/api/podcasts/episodes", None).await;
    assert_eq!(status, 400);
    Ok(())
}
