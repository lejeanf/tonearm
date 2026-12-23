mod support;

use std::io::Read as _;
use std::time::Duration;

use futures_util::SinkExt;
use serde_json::Value;
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Message;
use tonearm::settings::{Settings, Values};
use tonearm::update::{Updater, UpdaterConfig};
use tonearm::web::admin::AdminToken;
use tonearm::web::server::{HEADER_READ_TIMEOUT, MAX_WS_PER_IP};
use tonearm_proto::automation::Device;
use tonearm_proto::library::LibItem;
use tonearm_proto::radio::StationDraft;
use tonearm_proto::ratings::Rating;
use tonearm_proto::{
    ClientMsg, Command, Health, HealthStatus, PROTOCOL_VERSION, ServerMsg, setting,
};

type TestResult = Result<(), Box<dyn std::error::Error>>;

#[tokio::test]
async fn health_reports_status_version_and_uptime() -> TestResult {
    let h = harness().await?;
    let r = http_get(h.addr, "/api/health").await?;
    assert_eq!(r.status, 200);
    assert!(
        r.header("content-type")
            .is_some_and(|c| c.starts_with("application/json"))
    );
    let health: Health = serde_json::from_slice(&r.body)?;
    assert_eq!(health.status, HealthStatus::Ok);
    assert_eq!(health.version, env!("CARGO_PKG_VERSION"));
    assert!(health.uptime_s < 60);
    let r = http_request(h.addr, "POST", "/api/health", &[], Some("")).await?;
    assert_eq!(r.status, 405);
    Ok(())
}

#[tokio::test]
async fn ws_sends_welcome_then_acknowledges_pings() -> TestResult {
    let h = harness().await?;
    let mut ws = connect(&h).await?;
    let welcome = next_json(&mut ws).await?;
    assert_eq!(welcome["type"], "welcome");
    assert_eq!(welcome["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(welcome["protocol"], PROTOCOL_VERSION);
    assert_eq!(welcome["admin"], false);
    let radios = next_json(&mut ws).await?;
    assert_eq!(radios["type"], "radios");
    assert_eq!(radios["stations"], serde_json::json!([]));
    let room = next_json(&mut ws).await?;
    assert_eq!(room["type"], "room");
    assert_eq!(room["configured"], false);
    assert_eq!(room["connected"], false);
    let phones = next_json(&mut ws).await?;
    assert_eq!(phones["type"], "headphones");
    assert_eq!(phones["available"], false);
    let settings = next_json(&mut ws).await?;
    assert_eq!(settings["type"], "settings");
    assert_eq!(settings["values"]["room.cuemix_url"], "");
    let covers = next_json(&mut ws).await?;
    assert_eq!(covers["type"], "cover_status");
    assert_eq!(covers["counts"]["missing"], 0);
    let lidarr = next_json(&mut ws).await?;
    assert_eq!(lidarr["type"], "lidarr");
    assert_eq!(lidarr["configured"], false);
    let fixes = next_json(&mut ws).await?;
    assert_eq!(fixes["type"], "fixes");
    assert_eq!(
        (
            &fixes["covers"],
            &fixes["tags"],
            &fixes["names"],
            &fixes["duplicates"]
        ),
        (&0.into(), &0.into(), &0.into(), &0.into()),
        "the fixing pages have nothing left to do in an empty library"
    );
    let keep = next_json(&mut ws).await?;
    assert_eq!(keep["type"], "keep_playing");
    assert_eq!(keep["on"], true);
    let autos = next_json(&mut ws).await?;
    assert_eq!(autos["type"], "automations");
    assert_eq!(autos["rules"], serde_json::json!([]));
    assert_eq!(next_json(&mut ws).await?["type"], "readings");
    let work = next_json(&mut ws).await?;
    assert_eq!(
        (&work["type"], &work["of"]),
        (&"job".into(), &"tidy".into())
    );
    assert_eq!(work["status"]["running"], false);
    let trash = next_json(&mut ws).await?;
    assert_eq!(
        (&trash["type"], &trash["of"]),
        (&"job".into(), &"trash".into())
    );

    ws.send(Message::text(
        r#"{"type":"command","id":7,"cmd":{"cmd":"ping"}}"#,
    ))
    .await?;
    let ack = next_besides_jobs(&mut ws).await?;
    assert_eq!(ack["type"], "ack");
    assert_eq!(ack["id"], 7);
    assert!(ack.get("error").is_none(), "{ack}");

    for (text, id) in [
        ("not json", 0),
        (r#"{"type":"command","id":9,"cmd":{"cmd":"explode"}}"#, 9),
        (
            "{\"type\":\"command\",\"id\":3,\"cmd\":{\"cmd\":\"ping\"}}\0",
            0,
        ),
    ] {
        ws.send(Message::text(text)).await?;
        let ack = next_besides_jobs(&mut ws).await?;
        assert_eq!(ack["type"], "ack", "{text:?}");
        assert_eq!(ack["id"], id, "{text:?}");
        assert!(ack["error"].is_string(), "{ack}");
    }
    ws.send(Message::text(
        r#"{"type":"command","id":8,"cmd":{"cmd":"ping"}}"#,
    ))
    .await?;
    assert_eq!(next_besides_jobs(&mut ws).await?["id"], 8);
    Ok(())
}

#[tokio::test]
async fn ws_origin_policy() -> TestResult {
    let h = harness().await?;
    let same = format!("http://{}", h.addr);
    assert_eq!(connect_with_origin(&h, Some(&same)).await?, 101);
    assert_eq!(
        connect_with_origin(&h, Some("http://player.example.com:8443")).await?,
        101
    );
    assert_eq!(
        connect_with_origin(&h, Some("http://evil.example")).await?,
        403
    );
    Ok(())
}

#[tokio::test]
async fn websockets_are_capped_per_client_address() -> TestResult {
    let h = harness().await?;
    let mut open = Vec::new();
    for _ in 0..MAX_WS_PER_IP {
        open.push(connect(&h).await?);
    }
    assert_eq!(connect_with_origin(&h, None).await?, 503);
    let mut first = open.remove(0);
    first.close(None).await?;
    drop(first);
    let mut status = 0;
    for _ in 0..50 {
        tokio::time::sleep(Duration::from_millis(50)).await;
        status = connect_with_origin(&h, None).await?;
        if status == 101 {
            break;
        }
    }
    assert_eq!(status, 101);
    Ok(())
}

#[tokio::test]
async fn a_client_that_never_finishes_its_headers_is_dropped() -> TestResult {
    let h = harness().await?;
    let mut s = TcpStream::connect(h.addr).await?;
    s.write_all(b"GET / HTTP/1.1\r\nHost: localhost\r\n")
        .await?;
    let started = std::time::Instant::now();
    let mut buf = [0u8; 256];
    let read = tokio::time::timeout(HEADER_READ_TIMEOUT * 2, async {
        loop {
            match s.read(&mut buf).await {
                Ok(0) | Err(_) => return,
                Ok(_) => {}
            }
        }
    })
    .await;
    assert!(read.is_ok(), "still open after {:?}", started.elapsed());
    assert!(started.elapsed() >= HEADER_READ_TIMEOUT / 2);
    Ok(())
}

#[tokio::test]
async fn a_client_that_stalls_in_the_body_is_answered_408_and_dropped() -> TestResult {
    let h = harness_with(
        Some(AdminToken::parse(&"ab".repeat(32)).ok_or("token")?),
        fixture_assets(),
    )
    .await?;
    let mut s = TcpStream::connect(h.addr).await?;
    s.write_all(
        b"POST /api/admin/pair HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{\"token\":",
    )
    .await?;
    let started = std::time::Instant::now();
    let mut raw = Vec::new();
    tokio::time::timeout(TEST_REQUEST_TIMEOUT * 4, s.read_to_end(&mut raw)).await??;
    let text = String::from_utf8_lossy(&raw);
    assert!(text.starts_with("HTTP/1.1 408"), "{text}");
    assert!(
        text.to_ascii_lowercase().contains("x-frame-options: deny"),
        "{text}"
    );
    assert!(started.elapsed() >= TEST_REQUEST_TIMEOUT / 2);
    assert_eq!(http_get(h.addr, "/api/health").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn forwarded_headers_from_an_untrusted_peer_are_ignored() -> TestResult {
    for proxies in [vec![], vec!["192.0.2.0/24".parse()?]] {
        let h = harness_tuned(
            Some(AdminToken::parse(&"ab".repeat(32)).ok_or("token")?),
            fixture_assets(),
            |c| c.trusted_proxies = proxies,
        )
        .await?;
        let r = http_request(
            h.addr,
            "GET",
            "/api/health",
            &[("X-Forwarded-Host", "rebind.attacker.example")],
            None,
        )
        .await?;
        assert_eq!(r.status, 200);
        let r = http_request(
            h.addr,
            "GET",
            "/api/health",
            &[
                ("Host", "rebind.attacker.example"),
                ("X-Forwarded-Host", "localhost"),
            ],
            None,
        )
        .await?;
        assert_eq!(r.status, 421);
        let secret = "ab".repeat(32);
        let body = format!(r#"{{"token":"{secret}"}}"#);
        let r = http_request(
            h.addr,
            "POST",
            "/api/admin/pair",
            &[
                ("Content-Type", "application/json"),
                ("X-Forwarded-Proto", "https"),
            ],
            Some(&body),
        )
        .await?;
        assert_eq!(r.status, 200);
        let cookie = r.header("set-cookie").ok_or("no cookie")?;
        assert!(!cookie.contains("Secure"), "{cookie}");
    }
    Ok(())
}

#[tokio::test]
async fn requests_for_an_unknown_host_name_are_refused_everywhere() -> TestResult {
    let h = harness().await?;
    let evil = [
        ("Host", "rebind.attacker.example:8080"),
        ("Origin", "http://rebind.attacker.example:8080"),
    ];
    for (method, path, body) in [
        ("GET", "/", None),
        ("GET", "/index.html", None),
        ("GET", "/api/health", None),
        ("GET", "/api/admin", None),
        ("POST", "/api/admin/pair", Some(r#"{"token":"x"}"#)),
        ("POST", "/api/admin/unpair", Some("")),
        ("GET", "/ws", None),
    ] {
        let mut headers = evil.to_vec();
        headers.push(("Content-Type", "application/json"));
        let r = http_request(h.addr, method, path, &headers, body).await?;
        assert_eq!(r.status, 421, "{method} {path}");
        assert_eq!(r.header("x-frame-options").as_deref(), Some("DENY"));
    }
    let upgrade = [
        ("Host", "rebind.attacker.example"),
        ("Origin", "http://rebind.attacker.example"),
        ("Connection", "Upgrade"),
        ("Upgrade", "websocket"),
        ("Sec-WebSocket-Version", "13"),
        ("Sec-WebSocket-Key", "dGhlIHNhbXBsZSBub25jZQ=="),
    ];
    let r = http_request(h.addr, "GET", "/ws", &upgrade, None).await?;
    assert_eq!(r.status, 421);
    let r = http_request(
        h.addr,
        "GET",
        "/api/health",
        &[("X-Forwarded-Host", "rebind.attacker.example")],
        None,
    )
    .await?;
    assert_eq!(r.status, 421);

    for host in [
        h.addr.to_string(),
        "127.0.0.1".to_owned(),
        "[::1]:8080".to_owned(),
        "LOCALHOST".to_owned(),
        "tonearm.local:8080".to_owned(),
        "living-room.local.".to_owned(),
        "tonearm".to_owned(),
        "Player.Example.NET".to_owned(),
        "player.example.com:8443".to_owned(),
    ] {
        let r = http_request(h.addr, "GET", "/api/health", &[("Host", &host)], None).await?;
        assert_eq!(r.status, 200, "{host}");
    }
    for host in ["x.example", "127.0.0.1:99999", "user@127.0.0.1"] {
        let r = http_request(h.addr, "GET", "/api/health", &[("Host", host)], None).await?;
        assert_ne!(r.status, 200, "{host:?}");
    }
    Ok(())
}

#[tokio::test]
async fn every_response_carries_the_security_headers() -> TestResult {
    let h = harness().await?;
    let assets = fixture_assets();
    for (path, accept) in [
        ("/", ""),
        ("/index.html", ""),
        ("/app-0123456789abcdef.js", ""),
        ("/api/health", ""),
        ("/api/nope", ""),
        ("/some/spa/route", "text/html"),
        ("/missing.png", ""),
    ] {
        let r = http_request(h.addr, "GET", path, &[("Accept", accept)], None).await?;
        let csp = r.header("content-security-policy").ok_or("no CSP")?;
        for part in [
            "default-src 'self';",
            "script-src 'self' 'wasm-unsafe-eval'",
            "worker-src 'self';",
            "connect-src 'self' ws://localhost wss://localhost;",
            "img-src 'self' data:;",
            "manifest-src 'self';",
            "frame-ancestors 'none';",
            "base-uri 'none';",
            "form-action 'none'",
        ] {
            assert!(csp.contains(part), "{path}: {part} not in {csp}");
        }
        assert!(!csp.contains("unsafe-inline"), "{path}: {csp}");
        for hash in assets.script_hashes.iter().chain(assets.style_hashes) {
            assert!(
                csp.contains(&format!("'{hash}'")),
                "{path}: {hash} not in {csp}"
            );
        }
        assert_eq!(
            r.header("x-frame-options").as_deref(),
            Some("DENY"),
            "{path}"
        );
        assert_eq!(
            r.header("x-content-type-options").as_deref(),
            Some("nosniff")
        );
        assert_eq!(r.header("referrer-policy").as_deref(), Some("no-referrer"));
        assert_eq!(
            r.header("cross-origin-opener-policy").as_deref(),
            Some("same-origin")
        );
        assert_eq!(
            r.header("cross-origin-resource-policy").as_deref(),
            Some("same-origin"),
            "{path}"
        );
    }
    Ok(())
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut out)
        .unwrap();
    out
}

fn unbrotli(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    brotli::Decompressor::new(bytes, 4096)
        .read_to_end(&mut out)
        .unwrap();
    out
}

#[tokio::test]
async fn the_interface_is_served_in_the_best_encoding_with_validators() -> TestResult {
    let h = harness().await?;
    let js = "/app-0123456789abcdef.js";
    let original = APP_JS.repeat(200).into_bytes();
    let get = |accept: &'static str| {
        let addr = h.addr;
        async move { http_request(addr, "GET", js, &[("Accept-Encoding", accept)], None).await }
    };

    let plain = get("").await?;
    assert_eq!(plain.status, 200);
    assert_eq!(plain.body, original);
    assert_eq!(plain.header("content-encoding"), None);
    assert_eq!(plain.header("vary").as_deref(), Some("Accept-Encoding"));
    assert_eq!(
        plain.header("content-type").as_deref(),
        Some("text/javascript; charset=utf-8")
    );
    assert_eq!(
        plain.header("etag").as_deref(),
        Some("\"digest-of-app-0123456789abcdef.js\"")
    );

    let gz = get("gzip, deflate").await?;
    assert_eq!(gz.header("content-encoding").as_deref(), Some("gzip"));
    assert_eq!(gz.header("vary").as_deref(), Some("Accept-Encoding"));
    assert_eq!(gunzip(&gz.body), original);
    assert!(gz.body.len() < original.len());

    let br = get("gzip, br").await?;
    assert_eq!(br.header("content-encoding").as_deref(), Some("br"));
    assert_eq!(unbrotli(&br.body), original);
    assert_ne!(br.header("etag"), plain.header("etag"));

    let refused = get("br;q=0, gzip;q=0").await?;
    assert_eq!(refused.header("content-encoding"), None);

    let etag = br.header("etag").ok_or("no etag")?;
    let r = http_request(
        h.addr,
        "GET",
        js,
        &[("Accept-Encoding", "br"), ("If-None-Match", &etag)],
        None,
    )
    .await?;
    assert_eq!(r.status, 304);
    assert!(r.body.is_empty());
    assert_eq!(r.header("etag"), Some(etag.clone()));
    assert!(r.header("content-security-policy").is_some());
    let r = http_request(
        h.addr,
        "GET",
        js,
        &[("Accept-Encoding", "gzip"), ("If-None-Match", &etag)],
        None,
    )
    .await?;
    assert_eq!(r.status, 200);
    Ok(())
}

#[tokio::test]
async fn cache_control_follows_the_content_hash_in_the_file_name() -> TestResult {
    let h = harness().await?;
    for (path, cache) in [
        (
            "/app-0123456789abcdef.js",
            "public, max-age=31536000, immutable",
        ),
        ("/", "no-cache"),
        ("/index.html", "no-cache"),
        ("/sw.js", "no-cache"),
        ("/manifest.webmanifest", "no-cache"),
    ] {
        let r = http_get(h.addr, path).await?;
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.header("cache-control").as_deref(), Some(cache), "{path}");
    }
    let manifest = http_get(h.addr, "/manifest.webmanifest").await?;
    assert_eq!(
        manifest.header("content-type").as_deref(),
        Some("application/manifest+json")
    );
    let index = http_get(h.addr, "/").await?;
    assert_eq!(
        index.header("content-type").as_deref(),
        Some("text/html; charset=utf-8")
    );
    assert_eq!(index.body, INDEX_HTML.as_bytes());
    Ok(())
}

#[tokio::test]
async fn unknown_routes_fall_back_to_the_shell_only_for_browsers() -> TestResult {
    let h = harness().await?;
    let index = http_get(h.addr, "/").await?;
    let html = [("Accept", "text/html,application/xhtml+xml;q=0.9,*/*;q=0.8")];
    for path in ["/library/albums", "/now-playing", "/a/b/c.d"] {
        let r = http_request(h.addr, "GET", path, &html, None).await?;
        assert_eq!(r.status, 200, "{path}");
        assert_eq!(r.body, index.body, "{path}");
        assert_eq!(r.header("cache-control").as_deref(), Some("no-cache"));
        let r = http_request(h.addr, "GET", path, &[("Accept", "*/*")], None).await?;
        assert_eq!(r.status, 404, "{path}");
        assert_eq!(http_get(h.addr, path).await?.status, 404, "{path}");
    }
    for path in ["/api/nope", "/api", "/api/", "/ws/x"] {
        let r = http_request(h.addr, "GET", path, &html, None).await?;
        assert_eq!(r.status, 404, "{path}");
    }
    let r = http_request(h.addr, "GET", "/apiary", &html, None).await?;
    assert_eq!(r.status, 200);
    Ok(())
}

#[tokio::test]
async fn path_traversal_never_serves_files() -> TestResult {
    let h = harness().await?;
    let index = http_get(h.addr, "/").await?;
    let html = [("Accept", "text/html")];
    for p in [
        "/../Cargo.toml",
        "/..%2fCargo.toml",
        "/assets/../../Cargo.toml",
        "/%2e%2e/Cargo.toml",
        "/..\\Cargo.toml",
    ] {
        let r = http_request(h.addr, "GET", p, &html, None).await?;
        let body = String::from_utf8_lossy(&r.body);
        assert!(!body.contains("[package]"), "{p} leaked a file");
        assert!(
            r.status == 404 || (r.status == 200 && r.body == index.body),
            "{p}: {}",
            r.status
        );
    }
    Ok(())
}

#[tokio::test]
async fn the_embedded_interface_is_served_without_a_trunk_build() -> TestResult {
    let h = harness_with(None, tonearm::assets::embedded()).await?;
    let r = http_request(h.addr, "GET", "/", &[("Accept-Encoding", "gzip, br")], None).await?;
    assert_eq!(r.status, 200);
    assert_eq!(r.header("cache-control").as_deref(), Some("no-cache"));
    assert!(
        r.header("content-type")
            .is_some_and(|c| c.starts_with("text/html"))
    );
    let body = match r.header("content-encoding").as_deref() {
        Some("br") => unbrotli(&r.body),
        Some("gzip") => gunzip(&r.body),
        _ => r.body.clone(),
    };
    let html = String::from_utf8(body)?;
    assert!(html.contains("<html"), "{html}");
    let csp = r.header("content-security-policy").ok_or("no CSP")?;
    for hash in tonearm::inline_hashes::inline_hashes(&html)
        .scripts
        .iter()
        .chain(&tonearm::inline_hashes::inline_hashes(&html).styles)
    {
        assert!(csp.contains(hash), "{hash} not in {csp}");
    }
    Ok(())
}

#[tokio::test]
async fn admin_token_pairing_and_cookie_flow() -> TestResult {
    use tokio_tungstenite::tungstenite::client::IntoClientRequest;
    let secret = "5a".repeat(32);
    let h = harness_with(AdminToken::parse(&secret), fixture_assets()).await?;
    let json = ("Content-Type", "application/json");

    let r = http_get(h.addr, "/api/admin").await?;
    let v: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(
        (v["required"].clone(), v["paired"].clone()),
        (true.into(), false.into())
    );
    assert_eq!(r.header("cache-control").as_deref(), Some("no-store"));

    let mut ws = connect(&h).await?;
    assert_eq!(next_json(&mut ws).await?["admin"], false);

    let bad = format!(r#"{{"token":"{}"}}"#, "00".repeat(32));
    let r = http_request(h.addr, "POST", "/api/admin/pair", &[json], Some(&bad)).await?;
    assert_eq!(r.status, 403);
    assert!(r.header("set-cookie").is_none());

    let big = format!(r#"{{"token":"{}"}}"#, "a".repeat(400));
    let r = http_request(h.addr, "POST", "/api/admin/pair", &[json], Some(&big)).await?;
    assert_eq!(r.status, 413);
    for ct in [
        "text/plain",
        "application/x-www-form-urlencoded",
        "multipart/form-data",
    ] {
        let r = http_request(
            h.addr,
            "POST",
            "/api/admin/pair",
            &[("Content-Type", ct)],
            Some(r#"{"token":"x"}"#),
        )
        .await?;
        assert_eq!(r.status, 415, "{ct}");
    }
    let r = http_request(
        h.addr,
        "POST",
        "/api/admin/pair",
        &[],
        Some(r#"{"token":"x"}"#),
    )
    .await?;
    assert_eq!(r.status, 415);
    for body in [
        "",
        "not json",
        "[]",
        r#"{"token":1}"#,
        r#"{"token":"x","extra":1}"#,
        "{\"token\":\"x\"}\0",
    ] {
        let r = http_request(h.addr, "POST", "/api/admin/pair", &[json], Some(body)).await?;
        assert_eq!(r.status, 400, "{body:?}");
    }
    let good = format!(r#"{{"token":"{secret}"}}"#);
    let r = http_request(
        h.addr,
        "POST",
        "/api/admin/pair",
        &[json, ("Origin", "http://evil.example")],
        Some(&good),
    )
    .await?;
    assert_eq!(r.status, 403);
    let r = http_request(
        h.addr,
        "POST",
        "/api/admin/unpair",
        &[("Origin", "http://evil.example")],
        None,
    )
    .await?;
    assert_eq!(r.status, 403);

    let r = http_request(h.addr, "POST", "/api/admin/pair", &[json], Some(&good)).await?;
    assert_eq!(r.status, 200);
    let cookie = r.header("set-cookie").ok_or("no cookie")?;
    assert!(
        cookie.starts_with(&format!("tonearm_admin={secret};")),
        "{cookie}"
    );
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"),
        "{cookie}"
    );
    assert!(!cookie.contains("Secure"), "plain HTTP: no Secure flag");
    let jar = format!("tonearm_admin={secret}");

    let r = http_request(
        h.addr,
        "POST",
        "/api/admin/pair",
        &[json, ("X-Forwarded-Proto", "https")],
        Some(&good),
    )
    .await?;
    assert!(
        r.header("set-cookie")
            .is_some_and(|c| c.contains("; Secure"))
    );

    let r = http_request(h.addr, "GET", "/api/admin", &[("Cookie", &jar)], None).await?;
    assert_eq!(serde_json::from_slice::<Value>(&r.body)?["paired"], true);
    let bearer = format!("Bearer {secret}");
    let r = http_request(
        h.addr,
        "GET",
        "/api/admin",
        &[("Authorization", &bearer)],
        None,
    )
    .await?;
    assert_eq!(serde_json::from_slice::<Value>(&r.body)?["paired"], true);

    let mut req = format!("ws://{}/ws", h.addr).into_client_request()?;
    req.headers_mut().insert("cookie", jar.parse()?);
    let (mut paired, _) = tokio::time::timeout(T, connect_async(req)).await??;
    assert_eq!(next_json(&mut paired).await?["admin"], true);

    let r = http_request(
        h.addr,
        "POST",
        "/api/admin/unpair",
        &[("Cookie", &jar)],
        None,
    )
    .await?;
    let cleared = r.header("set-cookie").ok_or("no cookie")?;
    assert!(
        cleared.starts_with("tonearm_admin=;") && cleared.contains("Max-Age=0"),
        "{cleared}"
    );
    Ok(())
}

#[tokio::test]
async fn lidarr_covers_need_a_paired_device() -> TestResult {
    let secret = "6b".repeat(32);
    let h = harness_with(AdminToken::parse(&secret), fixture_assets()).await?;
    let path = "/api/lidarr/cover/0f3a1c64-1f0a-4b8e-9a52-6f0f3e1d2c11";
    assert_eq!(http_get(h.addr, path).await?.status, 403);
    let cookie = format!("tonearm_admin={secret}");
    let bearer = format!("Bearer {secret}");
    for header in [
        ("Cookie", cookie.as_str()),
        ("Authorization", bearer.as_str()),
    ] {
        let r = http_request(h.addr, "GET", path, &[header], None).await?;
        assert_eq!(r.status, 404, "{}", header.0);
    }
    let r = http_request(
        h.addr,
        "GET",
        path,
        &[
            ("Cookie", cookie.as_str()),
            ("Origin", "http://evil.example"),
        ],
        None,
    )
    .await?;
    assert_eq!(r.status, 403);
    Ok(())
}

#[tokio::test]
async fn trash_changes_need_a_paired_device() -> TestResult {
    let secret = "7c".repeat(32);
    let h = harness_with(AdminToken::parse(&secret), fixture_assets()).await?;
    let cookie = format!("tonearm_admin={secret}");
    let routes = [
        ("/api/trash/restore-many", r#"{"ids":[1]}"#),
        ("/api/trash/stop", ""),
        ("/api/trash/retry", ""),
        ("/api/duplicates/fix", r#"{"flag":["a/1.flac"]}"#),
        ("/api/trash/ghost/delete", r#"{"name":"1"}"#),
    ];
    for (path, body) in routes {
        let json = [("Content-Type", "application/json")];
        let r = http_request(h.addr, "POST", path, &json, Some(body)).await?;
        assert_eq!(r.status, 403, "unpaired: {path}");
        let r = http_request(
            h.addr,
            "POST",
            path,
            &[
                ("Content-Type", "application/json"),
                ("Cookie", cookie.as_str()),
                ("Origin", "http://evil.example"),
            ],
            Some(body),
        )
        .await?;
        assert_eq!(r.status, 403, "another site: {path}");
    }
    assert_eq!(http_get(h.addr, "/api/trash").await?.status, 200);
    let paired = [
        ("Content-Type", "application/json"),
        ("Cookie", cookie.as_str()),
    ];
    let many = |ids: String| {
        let body = format!(r#"{{"ids":{ids}}}"#);
        async move {
            http_request(
                h.addr,
                "POST",
                "/api/trash/restore-many",
                &paired,
                Some(&body),
            )
            .await
        }
    };
    assert_eq!(
        many("[]".to_owned()).await?.status,
        400,
        "nothing to restore is a bad request, not a running job"
    );
    let all = format!("[{}]", vec!["1"; 5000].join(","));
    assert_eq!(
        many(all).await?.status,
        202,
        "as many as the page can tick, in one request"
    );
    let long = format!("{}/01 Song.flac", "Artist/Album ".repeat(8));
    let paths = serde_json::to_string(&vec![long; 5000])?;
    for (path, body) in [
        ("/api/duplicates/unflag", format!(r#"{{"paths":{paths}}}"#)),
        ("/api/duplicates/flag", format!(r#"{{"paths":{paths}}}"#)),
        (
            "/api/duplicates/fix",
            format!(r#"{{"flag":{paths},"aside":{paths}}}"#),
        ),
    ] {
        assert!(body.len() > 512 * 1024, "larger than any small body limit");
        let r = http_request(h.addr, "POST", path, &paired, Some(&body)).await?;
        assert!(
            r.status != 413 && r.status != 400 && r.status != 403,
            "{path}: {} for as many paths as a page can tick",
            r.status
        );
    }
    let job = http_get(h.addr, "/api/trash").await?;
    assert_eq!(job.status, 200);
    let job_text = String::from_utf8_lossy(&job.body);
    assert!(job_text.contains(r#""total":5000"#), "{job_text}");
    Ok(())
}

#[tokio::test]
async fn a_trash_job_is_pushed_over_the_socket() -> TestResult {
    let dir = TempDir::new("trash-push")?;
    let music = dir.to_path_buf();
    let h = harness_tuned(None, fixture_assets(), |c| c.music_root = music).await?;
    let mut ws = connect(&h).await?;
    let paired = [("Content-Type", "application/json")];
    let body = r#"{"ids":[1]}"#;
    let mut status = 409;
    while status == 409 {
        let url = "/api/trash/restore-many";
        status = http_request(h.addr, "POST", url, &paired, Some(body))
            .await?
            .status;
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(status, 202, "the start-up check is over");
    loop {
        let msg = next_json(&mut ws).await?;
        let status = &msg["status"];
        if msg["of"] == "trash" && status["total"] == 1 && status["running"] == false {
            assert_eq!(msg["type"], "job");
            assert_eq!((&status["done"], &status["retry"]), (&1.into(), &1.into()));
            return Ok(());
        }
    }
}

#[tokio::test]
async fn admin_token_off_changes_nothing() -> TestResult {
    let h = harness().await?;
    let v: Value = serde_json::from_slice(&http_get(h.addr, "/api/admin").await?.body)?;
    assert_eq!(v["required"], false);
    assert_eq!(v["paired"], false);
    let r = http_request(
        h.addr,
        "POST",
        "/api/admin/pair",
        &[("Content-Type", "application/json")],
        Some(r#"{"token":"x"}"#),
    )
    .await?;
    assert_eq!(r.status, 404);
    let mut ws = connect(&h).await?;
    assert_eq!(next_json(&mut ws).await?["admin"], false);
    Ok(())
}

struct Wired {
    h: Harness,
    _server: tonearm::mpd::fake::Server,
    _dir: TempDir,
}

const TRACK: &str = "The Example Band/First Light/01 Opening.flac";

async fn wired() -> Result<Wired, Box<dyn std::error::Error>> {
    let dir = TempDir::new("feeds")?;
    let rig = mpd_rig(
        tonearm::mpd::fake::FakeMpd::new(tonearm::mpd::fake::demo_library()),
        &dir,
        None,
    )?;
    let playlists = tonearm::playlists::spawn(tonearm::playlists::PlaylistsConfig {
        client: rig.client.clone(),
        player: rig.player.clone(),
        library: Some(rig.library.clone()),
    });
    let settings = Settings::in_memory(Values::new());
    let mut update = UpdaterConfig::new(
        Some(dir.join("update")),
        "http://127.0.0.1:9/releases".to_owned(),
        None,
    );
    update.first_check_after = Duration::from_secs(3600);
    let updater = Updater::start(update, settings.clone());
    let (player, library) = (rig.player, rig.library.clone());
    let h = harness_tuned(None, fixture_assets(), move |c| {
        c.player = Some(player);
        c.library = Some(library);
        c.playlists = Some(playlists);
        c.settings = settings;
        c.updater = Some(updater);
    })
    .await?;
    let started = std::time::Instant::now();
    while rig.library.status().hash.is_empty() {
        assert!(started.elapsed() < T, "the index was never built");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(Wired {
        h,
        _server: rig.server,
        _dir: dir,
    })
}

async fn command(ws: &mut Ws, cmd: Command) -> TestResult {
    let msg = ClientMsg::Command { id: 1, cmd };
    ws.send(Message::text(serde_json::to_string(&msg)?)).await?;
    Ok(())
}

fn kind(msg: &Value) -> String {
    match msg["of"].as_str() {
        Some(of) => format!("job {of}"),
        None => msg["type"].as_str().unwrap_or_default().to_owned(),
    }
}

async fn greeting(ws: &mut Ws) -> Result<Vec<String>, Box<dyn std::error::Error>> {
    let mut kinds = Vec::new();
    while kinds.last().is_none_or(|k| k != "job trash") {
        kinds.push(kind(&next_json(ws).await?));
    }
    Ok(kinds)
}

#[tokio::test]
async fn a_new_client_gets_every_feed_in_order() -> TestResult {
    let w = wired().await?;
    let mut ws = connect(&w.h).await?;
    let item = LibItem::Track {
        uri: TRACK.to_owned(),
    };
    let rating = Some(Rating::Like);
    command(&mut ws, Command::Rate { item, rating }).await?;
    until(&mut ws, |m| {
        matches!(m, ServerMsg::Ratings { list } if list.contains(TRACK)).then_some(())
    })
    .await?;
    let mut ws = connect(&w.h).await?;
    assert_eq!(
        greeting(&mut ws).await?,
        [
            "welcome",
            "snapshot",
            "radios",
            "update",
            "room",
            "headphones",
            "settings",
            "cover_status",
            "lidarr",
            "fixes",
            "keep_playing",
            "library",
            "playlists",
            "automations",
            "readings",
            "ratings",
            "job tidy",
            "job trash",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_feed_change_after_the_start_reaches_the_client() -> TestResult {
    let w = wired().await?;
    let mut ws = connect(&w.h).await?;
    greeting(&mut ws).await?;

    let station = Box::new(StationDraft {
        name: "Example FM".into(),
        streams: vec!["http://radio.example/stream".into()],
        ..StationDraft::default()
    });
    command(&mut ws, Command::RadioAdd { station }).await?;
    until(&mut ws, |m| {
        matches!(m, ServerMsg::Radios(r) if r.stations.len() == 1).then_some(())
    })
    .await?;

    command(&mut ws, Command::UpdateCheck).await?;
    until(&mut ws, |m| matches!(m, ServerMsg::Update(_)).then_some(())).await?;

    let key = setting::ROOM_CUEMIX_URL.to_owned();
    let value = "http://cuemix.example.lan".to_owned();
    command(&mut ws, Command::SetSetting { key, value }).await?;
    let mut seen = (false, false);
    until(&mut ws, |m| {
        seen.0 |= matches!(m, ServerMsg::Settings(s)
            if s.values.get(setting::ROOM_CUEMIX_URL).is_some_and(|v| !v.is_empty()));
        seen.1 |= matches!(m, ServerMsg::Room(r) if r.configured);
        (seen == (true, true)).then_some(())
    })
    .await?;

    command(&mut ws, Command::LibraryRescan).await?;
    until(&mut ws, |m| {
        matches!(m, ServerMsg::Library(_)).then_some(())
    })
    .await?;

    let name = "Road trip".to_owned();
    command(&mut ws, Command::PlaylistCreate { name }).await?;
    until(&mut ws, |m| {
        matches!(m, ServerMsg::Playlists(p) if p.playlists.iter().any(|p| p.name == "Road trip"))
            .then_some(())
    })
    .await?;

    let device = Device {
        id: 0,
        name: "Coffee machine".into(),
        addr: "192.0.2.10".into(),
        channel: 0,
        model: String::new(),
        has_password: false,
    };
    let password = None;
    command(&mut ws, Command::DeviceSave { device, password }).await?;
    until(&mut ws, |m| {
        matches!(m, ServerMsg::Automations(a) if a.devices.len() == 1).then_some(())
    })
    .await?;

    let item = LibItem::Track {
        uri: TRACK.to_owned(),
    };
    let rating = Some(Rating::Dislike);
    command(&mut ws, Command::Rate { item, rating }).await?;
    until(&mut ws, |m| {
        matches!(m, ServerMsg::Ratings { list } if list.contains(TRACK)).then_some(())
    })
    .await?;
    Ok(())
}
