//! Radios > Discover over the wire: `GET /api/radio/search` and `/api/radio/filters` against a
//! mock radio-browser on the loopback address. Nothing here reaches the internet: the
//! test hook sends every outbound connection to the mock, which tells its hosts apart by the
//! `Host` header (`rb.example.com` is the directory, `rb-down.example.com` a mirror that is
//! down, `stream.example.com` serves a stream and playlists).

mod support;

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use serde_json::Value;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::web::admin::AdminToken;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// radio-browser's JSON shape, hand-written.
const BBC: &str = r#"[
  {"stationuuid":"9617a958-0601-11e8-ae97-52543be04c81","name":"BBC Radio 1",
   "url":"http://stream.example.com/r1.pls","url_resolved":"https://stream.example.com/r1/live.aac",
   "homepage":"https://www.example.com/radio1","favicon":"https://img.example.com/r1.png",
   "tags":"pop,dance","countrycode":"GB","country":"The United Kingdom","language":"english",
   "codec":"AAC","bitrate":128,"lastcheckok":1,"clickcount":900},
  {"stationuuid":"b2","name":"BBC World Service","url_resolved":"https://stream.example.com/ws.mp3",
   "tags":"news","countrycode":"GB","country":"The United Kingdom","language":"english",
   "codec":"MP3","bitrate":96}
]"#;
const JAZZ: &str = r#"[{"stationuuid":"j1","name":"Harbour Jazz","url_resolved":"https://stream.example.com/jazz","tags":"jazz","countrycode":"NO","country":"Norway","language":"norwegian","codec":"AAC","bitrate":64}]"#;
const KNOWN: &str = r#"[{"stationuuid":"k1","name":"Known FM","url_resolved":"https://stream.example.com/known.aac","favicon":"https://img.example.com/k.png","tags":"talk","countrycode":"FR","country":"France","language":"french","codec":"AAC","bitrate":96}]"#;
const TAGS: &str = r#"[{"name":"pop","stationcount":900},{"name":"jazz","stationcount":400},{"name":"none","stationcount":0}]"#;
const COUNTRIES: &str = r#"[{"name":"Norway","iso_3166_1":"NO","stationcount":300},{"name":"France","iso_3166_1":"FR","stationcount":800}]"#;
const LANGUAGES: &str =
    r#"[{"name":"english","stationcount":5000},{"name":"french","stationcount":700}]"#;

#[derive(Default)]
struct Seen {
    /// The mock's own port.
    port: u16,
    /// (host, path and query, user agent) of every request.
    requests: Vec<(String, String, String)>,
}

impl Seen {
    fn count(&self, host: &str, path_start: &str) -> usize {
        self.requests
            .iter()
            .filter(|(h, p, _)| h.starts_with(host) && p.starts_with(path_start))
            .count()
    }
}

fn query_value(path: &str, key: &str) -> String {
    path.split_once('?')
        .map(|(_, q)| q)
        .unwrap_or_default()
        .split('&')
        .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
        .unwrap_or_default()
        .to_owned()
}

fn unescape(s: &str) -> String {
    let mut out = Vec::new();
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && i + 2 < b.len()
            && let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16)
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn response(status: &str, ctype: &str, extra: &str, body: &[u8]) -> Vec<u8> {
    let mut out = format!(
        "HTTP/1.0 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\n\r\n",
        body.len()
    )
    .into_bytes();
    out.extend_from_slice(body);
    out
}

fn answer(port: u16, host: &str, path: &str) -> Vec<u8> {
    let json = |body: &str| response("200 OK", "application/json", "", body.as_bytes());
    let route = path.split('?').next().unwrap_or_default();
    if host.starts_with("rb-down.") {
        return response("503 Service Unavailable", "text/plain", "", b"down");
    }
    if host.starts_with("rb.") {
        return match route {
            "/json/stations/search" => {
                let name = unescape(&query_value(path, "name")).to_lowercase();
                if name.contains("bbc") {
                    json(BBC)
                } else if query_value(path, "tag") == "jazz" {
                    json(JAZZ)
                } else if name.is_empty() {
                    json(BBC)
                } else {
                    json("[]")
                }
            }
            "/json/stations/byurl" => {
                if unescape(&query_value(path, "url")) == "https://stream.example.com/known.aac" {
                    json(KNOWN)
                } else {
                    json("[]")
                }
            }
            "/json/tags" => json(TAGS),
            "/json/countries" => json(COUNTRIES),
            "/json/languages" => json(LANGUAGES),
            _ => response("404 Not Found", "text/plain", "", b"no"),
        };
    }
    if host.starts_with("stream.") {
        return match route {
            "/live.mp3" => response(
                "200 OK",
                "audio/mpeg",
                "icy-name: Glass Wave\r\nicy-br: 128\r\nicy-genre: jazz,chill\r\nicy-url: https://www.example.com/glass\r\n",
                &vec![0xff; 100 * 1024],
            ),
            "/list.pls" => {
                let body = format!(
                    "[playlist]\nNumberOfEntries=2\nFile1=http://stream.example.com:{port}/nothing.html\nTitle1=Broken\nFile2=http://stream.example.com:{port}/live.mp3\nTitle2=Glass Wave Radio\nVersion=2\n"
                );
                response("200 OK", "audio/x-scpls", "", body.as_bytes())
            }
            "/nothing.html" => response("200 OK", "text/html", "", b"<html>hi</html>"),
            "/page.html" => response("200 OK", "text/html", "", b"<html>hi</html>"),
            "/moved" => response(
                "302 Found",
                "text/plain",
                "Location: http://localhost:1/inside\r\n",
                b"",
            ),
            _ => response("404 Not Found", "text/plain", "", b"no"),
        };
    }
    response("404 Not Found", "text/plain", "", b"unknown host")
}

async fn mock() -> (SocketAddr, Arc<Mutex<Seen>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen = Arc::new(Mutex::new(Seen {
        port: addr.port(),
        ..Seen::default()
    }));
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
                let header = |name: &str| {
                    req.lines()
                        .find_map(|l| {
                            let (k, v) = l.split_once(':')?;
                            k.eq_ignore_ascii_case(name).then(|| v.trim().to_owned())
                        })
                        .unwrap_or_default()
                };
                let (host, agent) = (header("host"), header("user-agent"));
                log.lock()
                    .unwrap()
                    .requests
                    .push((host.clone(), path.clone(), agent));
                let bare = host.split(':').next().unwrap_or_default().to_owned();
                let out = answer(addr.port(), &bare, &path);
                let _ = s.write_all(&out).await;
            });
        }
    });
    (addr, seen)
}

async fn harness_for(servers: &[&str], admin: Option<AdminToken>) -> (Harness, Arc<Mutex<Seen>>) {
    let (addr, seen) = mock().await;
    let servers: Vec<String> = servers
        .iter()
        .map(|h| format!("http://{h}.example.com:{}", addr.port()))
        .collect();
    let h = harness_tuned(admin, fixture_assets(), move |c| {
        c.directory_servers = servers;
        c.directory_connect_to = Some(addr);
    })
    .await
    .unwrap();
    (h, seen)
}

async fn get_json(h: &Harness, path: &str) -> Result<(u16, Value), Box<dyn std::error::Error>> {
    let r = http_get(h.addr, path).await?;
    let body = serde_json::from_slice(&r.body).unwrap_or(Value::Null);
    Ok((r.status, body))
}

fn names(v: &Value) -> Vec<String> {
    v["hits"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| s["name"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn a_search_is_mapped_fails_over_to_a_working_mirror_and_is_cached() -> TestResult {
    let (h, seen) = harness_for(&["rb-down", "rb"], None).await;
    let (status, found) = get_json(&h, "/api/radio/search?q=bbc").await?;
    assert_eq!(status, 200, "{found}");
    assert_eq!(names(&found), ["BBC Radio 1", "BBC World Service"]);
    assert_eq!(found["from_url"], false);
    let first = &found["hits"][0];
    assert_eq!(first["stationuuid"], "9617a958-0601-11e8-ae97-52543be04c81");
    assert_eq!(first["url"], "https://stream.example.com/r1/live.aac");
    assert_eq!(first["favicon"], "https://img.example.com/r1.png");
    assert_eq!(first["countrycode"], "GB");
    assert_eq!(first["bitrate"], 128);
    assert_eq!(first["tags"], serde_json::json!(["pop", "dance"]));

    // Asked again (even in capitals): answered from memory, the directory sees nothing new.
    let (_, again) = get_json(&h, "/api/radio/search?q=BBC").await?;
    assert_eq!(names(&again), names(&found));
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen.count("rb.", "/json/stations/search"), 1);
        // Only the query went out, from a polite client that says nothing about the user.
        let (_, path, agent) = seen
            .requests
            .iter()
            .find(|(h, p, _)| h.starts_with("rb.") && p.starts_with("/json/stations/search"))
            .ok_or("no search seen")?;
        assert!(
            path.contains("name=bbc") && path.contains("hidebroken=true"),
            "{path}"
        );
        assert!(path.contains("limit=30"), "{path}");
        assert!(agent.starts_with("Tonearm/"), "{agent}");
    }

    // Filters narrow the search; a name nobody has is an empty list, not an error.
    let (_, jazz) = get_json(&h, "/api/radio/search?tag=jazz&country=NO").await?;
    assert_eq!(names(&jazz), ["Harbour Jazz"]);
    let (status, none) = get_json(&h, "/api/radio/search?q=zzzz").await?;
    assert_eq!((status, names(&none).len()), (200, 0));
    // The limit is capped.
    get_json(&h, "/api/radio/search?q=lim&limit=5000").await?;
    let seen = seen.lock().unwrap();
    assert!(
        seen.requests
            .iter()
            .any(|(_, p, _)| p.contains("name=lim") && p.contains("limit=50")),
        "{:?}",
        seen.requests
    );
    Ok(())
}

#[tokio::test]
async fn when_no_mirror_answers_the_search_says_so_plainly() -> TestResult {
    let (h, _) = harness_for(&["rb-down"], None).await;
    let r = http_get(h.addr, "/api/radio/search?q=bbc").await?;
    assert_eq!(r.status, 502);
    assert!(String::from_utf8_lossy(&r.body).contains("did not answer"));
    let r = http_get(h.addr, "/api/radio/filters").await?;
    assert_eq!(r.status, 502);
    Ok(())
}

#[tokio::test]
async fn the_filter_lists_are_ranked_and_kept_for_a_day() -> TestResult {
    let (h, seen) = harness_for(&["rb"], None).await;
    let (status, lists) = get_json(&h, "/api/radio/filters").await?;
    assert_eq!(status, 200, "{lists}");
    assert_eq!(lists["tags"][0]["label"], "pop");
    assert_eq!(lists["tags"].as_array().map(Vec::len), Some(2));
    assert_eq!(lists["countries"][0]["label"], "France");
    assert_eq!(lists["countries"][0]["value"], "FR");
    assert_eq!(lists["languages"][1]["value"], "french");
    get_json(&h, "/api/radio/filters").await?;
    assert_eq!(seen.lock().unwrap().count("rb.", "/json/tags"), 1);
    Ok(())
}

#[tokio::test]
async fn a_pasted_address_resolves_to_one_station() -> TestResult {
    let (h, seen) = harness_for(&["rb"], None).await;
    let mock_port = seen.lock().unwrap().port;

    // A stream the directory does not list: what it announces.
    let url = format!("http%3A%2F%2Fstream.example.com%3A{mock_port}%2Flive.mp3");
    let (status, r) = get_json(&h, &format!("/api/radio/search?q={url}")).await?;
    assert_eq!(status, 200, "{r}");
    assert_eq!(r["from_url"], true);
    let hit = &r["hits"][0];
    assert_eq!(hit["name"], "Glass Wave");
    assert_eq!(hit["codec"], "MP3");
    assert_eq!(hit["bitrate"], 128);
    assert_eq!(hit["tags"], serde_json::json!(["jazz", "chill"]));
    assert_eq!(hit["homepage"], "https://www.example.com/glass");
    assert!(hit.get("stationuuid").is_none());

    // A playlist: its first stream that opens (the first entry is a web page).
    let list = format!("http%3A%2F%2Fstream.example.com%3A{mock_port}%2Flist.pls");
    let (status, r) = get_json(&h, &format!("/api/radio/search?q={list}")).await?;
    assert_eq!(status, 200, "{r}");
    let hit = &r["hits"][0];
    assert_eq!(hit["name"], "Glass Wave", "the stream's own name wins");
    assert_eq!(
        hit["url"],
        format!("http://stream.example.com:{mock_port}/live.mp3")
    );
    assert_eq!(
        hit["resolved_from"],
        format!("http://stream.example.com:{mock_port}/list.pls")
    );

    // An address the directory lists: the directory's station, without opening the stream.
    let before = seen.lock().unwrap().count("stream.", "/");
    let (status, r) = get_json(
        &h,
        "/api/radio/search?q=https%3A%2F%2Fstream.example.com%2Fknown.aac",
    )
    .await?;
    assert_eq!(status, 200, "{r}");
    assert_eq!(r["hits"][0]["stationuuid"], "k1");
    assert_eq!(r["hits"][0]["name"], "Known FM");
    assert_eq!(seen.lock().unwrap().count("stream.", "/"), before);

    // A web page is neither.
    let page = format!("http%3A%2F%2Fstream.example.com%3A{mock_port}%2Fpage.html");
    let r = http_get(h.addr, &format!("/api/radio/search?q={page}")).await?;
    assert_eq!(r.status, 422);
    assert!(String::from_utf8_lossy(&r.body).contains("neither an audio stream nor a playlist"));
    Ok(())
}

#[tokio::test]
async fn addresses_on_the_local_network_are_refused_and_never_contacted() -> TestResult {
    let (h, seen) = harness_for(&["rb"], None).await;
    for q in [
        "http%3A%2F%2Flocalhost%3A8000%2Flive.mp3",
        "http%3A%2F%2F127.0.0.1%2Flive",
        "https%3A%2F%2Fprinter.local%2Fstream.pls",
        "ftp%3A%2F%2Fstream.example.com%2Flive.mp3",
        "http%3A%2F%2Fstream.example.com%2Fmoved",
    ] {
        let r = http_get(h.addr, &format!("/api/radio/search?q={q}")).await?;
        assert_eq!(r.status, 422, "{q}: {}", String::from_utf8_lossy(&r.body));
    }
    let r = http_get(
        h.addr,
        "/api/radio/search?q=http%3A%2F%2Flocalhost%3A8000%2Flive.mp3",
    )
    .await?;
    assert_eq!(
        String::from_utf8_lossy(&r.body),
        "Local network addresses are refused."
    );
    // Only the redirecting address itself was opened; nothing it pointed at, and no local host.
    let seen = seen.lock().unwrap();
    assert!(
        seen.requests
            .iter()
            .all(|(host, _, _)| host.starts_with("rb.") || host.starts_with("stream.")),
        "{:?}",
        seen.requests
    );
    Ok(())
}

#[tokio::test]
async fn looking_up_an_address_needs_a_paired_device_when_the_admin_token_is_on() -> TestResult {
    let token = AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let (h, _) = harness_for(&["rb"], Some(token)).await;
    // Searching by name is a plain read.
    assert_eq!(
        http_get(h.addr, "/api/radio/search?q=bbc").await?.status,
        200
    );
    let url = "/api/radio/search?q=https%3A%2F%2Fstream.example.com%2Fknown.aac";
    let r = http_get(h.addr, url).await?;
    assert_eq!(r.status, 403);
    assert!(String::from_utf8_lossy(&r.body).contains("pair"));
    let bearer = format!("Bearer {}", "ab".repeat(32));
    let r = http_request(h.addr, "GET", url, &[("Authorization", &bearer)], None).await?;
    assert_eq!(r.status, 200);
    Ok(())
}

#[tokio::test]
async fn cross_site_requests_are_refused() -> TestResult {
    let (h, seen) = harness_for(&["rb"], None).await;
    for path in ["/api/radio/search?q=bbc", "/api/radio/filters"] {
        let r = http_request(
            h.addr,
            "GET",
            path,
            &[("Origin", "http://evil.example")],
            None,
        )
        .await?;
        assert_eq!(r.status, 403, "{path}");
    }
    assert!(seen.lock().unwrap().requests.is_empty());
    Ok(())
}

/// The only test that would reach radio-browser itself; run by hand.
#[tokio::test]
#[ignore = "needs the internet"]
async fn the_real_directory_answers() -> TestResult {
    let h = harness().await?;
    let (status, found) = get_json(&h, "/api/radio/search?q=bbc").await?;
    assert_eq!(status, 200, "{found}");
    assert!(!names(&found).is_empty());
    Ok(())
}
