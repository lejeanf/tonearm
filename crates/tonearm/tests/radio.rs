//! Radio favourites over the wire: the WebSocket commands and snapshots, and the import
//! endpoints (preview, commit, admin and size rules).

mod support;

use futures_util::SinkExt;
use serde_json::{Value, json};
use support::*;
use tokio_tungstenite::tungstenite::Message;
use tonearm::web::admin::AdminToken;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn cmd(id: u32, c: Value) -> Message {
    Message::text(json!({"type":"command","id":id,"cmd":c}).to_string())
}

fn station(name: &str) -> Value {
    json!({"name": name, "streams": [format!("https://stream.example.com/{name}")]})
}

/// A connected client that has consumed `welcome` and the first `radios` frame.
async fn client(h: &Harness) -> Result<(Ws, Value), Box<dyn std::error::Error>> {
    let mut ws = connect(h).await?;
    assert_eq!(next_json(&mut ws).await?["type"], "welcome");
    let radios = next_json(&mut ws).await?;
    assert_eq!(radios["type"], "radios");
    // The room, settings, covers and automations follow; they are not what these tests are about.
    assert_eq!(next_json(&mut ws).await?["type"], "room");
    assert_eq!(next_json(&mut ws).await?["type"], "settings");
    assert_eq!(next_json(&mut ws).await?["type"], "cover_status");
    assert_eq!(next_json(&mut ws).await?["type"], "lidarr");
    assert_eq!(next_json(&mut ws).await?["type"], "automations");
    assert_eq!(next_json(&mut ws).await?["type"], "readings");
    Ok((ws, radios))
}

fn names(radios: &Value) -> Vec<String> {
    radios["stations"]
        .as_array()
        .map(|a| {
            a.iter()
                .map(|s| s["name"].as_str().unwrap_or_default().to_owned())
                .collect()
        })
        .unwrap_or_default()
}

/// The next `ack` and the next `radios` frame, in whatever order they arrive.
async fn ack_and_radios(ws: &mut Ws) -> Result<(Value, Option<Value>), Box<dyn std::error::Error>> {
    let (mut ack, mut radios) = (None, None);
    for _ in 0..2 {
        let m = next_json(ws).await?;
        match m["type"].as_str() {
            Some("ack") => ack = Some(m),
            Some("radios") => radios = Some(m),
            other => return Err(format!("unexpected {other:?}").into()),
        }
        if ack.is_some() && radios.is_some() {
            break;
        }
        // A refused command sends no list: do not wait for a second frame that never comes.
        if ack.as_ref().is_some_and(|a| a["error"].is_string()) {
            break;
        }
    }
    Ok((ack.ok_or("no ack")?, radios))
}

#[tokio::test]
async fn commands_change_the_list_and_every_client_hears_about_it() -> TestResult {
    let h = harness().await?;
    let (mut a, first) = client(&h).await?;
    let (mut b, _) = client(&h).await?;
    assert!(names(&first).is_empty());

    a.send(cmd(
        1,
        json!({"cmd":"radio_add","station":station("alpha")}),
    ))
    .await?;
    let (ack, radios) = ack_and_radios(&mut a).await?;
    assert_eq!(ack["id"], 1);
    assert!(ack.get("error").is_none(), "{ack}");
    assert_eq!(names(&radios.ok_or("no list")?), ["alpha"]);
    // The other client got the new list without asking.
    assert_eq!(names(&next_json(&mut b).await?), ["alpha"]);

    a.send(cmd(
        2,
        json!({"cmd":"radio_add","station":station("bravo")}),
    ))
    .await?;
    ack_and_radios(&mut a).await?;
    next_json(&mut b).await?;
    a.send(cmd(3, json!({"cmd":"radio_move","id":2,"delta":-1})))
        .await?;
    let (ack, radios) = ack_and_radios(&mut a).await?;
    assert!(ack.get("error").is_none(), "{ack}");
    let radios = radios.ok_or("no list")?;
    assert_eq!(names(&radios), ["bravo", "alpha"]);
    assert_eq!(radios["stations"][0]["id"], 2);
    assert_eq!(names(&next_json(&mut b).await?), ["bravo", "alpha"]);

    a.send(cmd(4, json!({"cmd":"radio_remove","id":2}))).await?;
    let (_, radios) = ack_and_radios(&mut a).await?;
    assert_eq!(names(&radios.ok_or("no list")?), ["alpha"]);
    assert_eq!(names(&next_json(&mut b).await?), ["alpha"]);

    // A client that connects later starts from the current list.
    let (_c, now) = client(&h).await?;
    assert_eq!(names(&now), ["alpha"]);
    Ok(())
}

#[tokio::test]
async fn refused_commands_get_an_error_ack_and_change_nothing() -> TestResult {
    let h = harness().await?;
    let (mut ws, _) = client(&h).await?;
    ws.send(cmd(
        1,
        json!({"cmd":"radio_add","station":station("alpha")}),
    ))
    .await?;
    ack_and_radios(&mut ws).await?;
    let local = json!({"name":"Local","streams":["http://localhost:8000/live"]});
    let cases = [
        (10, json!({"cmd":"radio_add","station":local}), "local"),
        (
            11,
            json!({"cmd":"radio_add","station":station("alpha")}),
            "already",
        ),
        (
            12,
            json!({"cmd":"radio_add","station":{"name":"","streams":["https://stream.example.com/x"]}}),
            "no name",
        ),
        (
            13,
            json!({"cmd":"radio_add","station":{"name":"x","streams":[]}}),
            "no stream",
        ),
        (
            14,
            json!({"cmd":"radio_remove","id":99}),
            "not in your favourites",
        ),
        (
            15,
            json!({"cmd":"radio_move","id":99,"delta":1}),
            "not in your favourites",
        ),
        (
            16,
            json!({"cmd":"radio_play","id":99}),
            "not in your favourites",
        ),
        (
            17,
            json!({"cmd":"radio_play","id":1}),
            "player is not available",
        ),
    ];
    for (id, c, expect) in cases {
        ws.send(cmd(id, c)).await?;
        let (ack, radios) = ack_and_radios(&mut ws).await?;
        assert_eq!(ack["id"], id);
        assert!(
            ack["error"].as_str().is_some_and(|e| e.contains(expect)),
            "{ack}"
        );
        assert!(radios.is_none(), "a refused command publishes nothing");
    }
    let (_, now) = client(&h).await?;
    assert_eq!(names(&now), ["alpha"]);
    Ok(())
}

fn temp_dir(tag: &str) -> std::path::PathBuf {
    let d = std::env::temp_dir().join(format!("tonearm-it-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[tokio::test]
async fn the_list_survives_a_server_restart() -> TestResult {
    let dir = temp_dir("restart");
    for round in 0..2 {
        let d = dir.clone();
        let h = harness_tuned(None, fixture_assets(), move |c| c.state_dir = Some(d)).await?;
        let (mut ws, first) = client(&h).await?;
        if round == 0 {
            assert!(names(&first).is_empty());
            ws.send(cmd(
                1,
                json!({"cmd":"radio_add","station":station("alpha")}),
            ))
            .await?;
            ack_and_radios(&mut ws).await?;
        } else {
            assert_eq!(names(&first), ["alpha"]);
        }
    }
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

fn mpack() -> Vec<u8> {
    use rmpv::Value as V;
    let s = |v: &str| V::String(v.into());
    let entry = |name: &str, uri: &str| {
        V::Map(vec![
            (s("Name"), s(name)),
            (s("Image"), s("https://pics.example.org/a.webp")),
            (s("Homepage"), s("")),
            (s("Country"), s("France")),
            (s("Genres"), V::Array(vec![s("Jazz")])),
            (
                s("Streams"),
                V::Array(vec![V::Map(vec![
                    (s("Uri"), s(uri)),
                    (s("Codec"), s("AAC")),
                    (s("Bitrate"), V::from(192u64)),
                ])]),
            ),
        ])
    };
    let list = V::Array(vec![
        entry("Glass Wave", "http://stream.example.com/glass.aac"),
        entry("Harbour FM", "https://stream.example.com/harbour"),
        entry("On The Lan", "http://nas/stream"),
    ]);
    let mut out = Vec::new();
    rmpv::encode::write_value(&mut out, &list).unwrap();
    out
}

const PREVIEW: &str = "/api/radio/import/mympd?name=webradio_favorites.mpack";
const COMMIT: &str = "/api/radio/import/commit";

#[tokio::test]
async fn import_previews_first_and_saves_only_what_is_committed() -> TestResult {
    let h = harness().await?;
    let (mut ws, _) = client(&h).await?;
    let r = http_request_bytes(h.addr, "POST", PREVIEW, &[], Some(&mpack())).await?;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    assert_eq!(r.header("cache-control").as_deref(), Some("no-store"));
    let p: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(p["format"], "mympd");
    assert_eq!(p["items"].as_array().map(Vec::len), Some(2));
    assert_eq!(p["items"][0]["station"]["name"], "Glass Wave");
    assert_eq!(p["items"][0]["station"]["bitrate"], 192);
    assert_eq!(p["items"][0]["duplicate"], false);
    assert_eq!(p["problems"][0]["label"], "On The Lan");

    // Nothing was saved by looking.
    let (_, now) = client(&h).await?;
    assert!(names(&now).is_empty());

    // Commit one of the two.
    let body = json!({"stations": [p["items"][1]["station"]]}).to_string();
    let json_ct = [("Content-Type", "application/json")];
    let r = http_request(h.addr, "POST", COMMIT, &json_ct, Some(&body)).await?;
    assert_eq!(r.status, 200, "{}", String::from_utf8_lossy(&r.body));
    let res: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(
        (res["added"].clone(), res["skipped"].clone()),
        (json!(1), json!(0))
    );
    // The connected client was told.
    assert_eq!(names(&next_json(&mut ws).await?), ["Harbour FM"]);

    // The same file again: the saved one is marked, and committing it adds nothing.
    let r = http_request_bytes(h.addr, "POST", PREVIEW, &[], Some(&mpack())).await?;
    let p2: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(p2["items"][0]["duplicate"], false);
    assert_eq!(p2["items"][1]["duplicate"], true);
    let r = http_request(h.addr, "POST", COMMIT, &json_ct, Some(&body)).await?;
    let res: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(
        (res["added"].clone(), res["skipped"].clone()),
        (json!(0), json!(1))
    );
    Ok(())
}

#[tokio::test]
async fn playlists_import_the_same_way() -> TestResult {
    let h = harness().await?;
    let pls = "[playlist]\nFile1=https://ice1.example.com/groove\nTitle1=Groove Salad\n\
               File2=https://ice2.example.com/groove\nTitle2=Groove Salad\n";
    let r = http_request(
        h.addr,
        "POST",
        "/api/radio/import/mympd?name=somafm.pls",
        &[],
        Some(pls),
    )
    .await?;
    assert_eq!(r.status, 200);
    let p: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(p["format"], "pls");
    assert_eq!(
        p["items"][0]["station"]["streams"].as_array().map(Vec::len),
        Some(2)
    );
    Ok(())
}

#[tokio::test]
async fn import_endpoints_refuse_bad_requests() -> TestResult {
    let h = harness().await?;
    let json_ct = [("Content-Type", "application/json")];
    // Not a recognised file.
    let r = http_request(
        h.addr,
        "POST",
        "/api/radio/import/mympd?name=x.txt",
        &[],
        Some("hello"),
    )
    .await?;
    assert_eq!(r.status, 422);
    // Broken mpack.
    let r = http_request_bytes(h.addr, "POST", PREVIEW, &[], Some(&mpack()[..20])).await?;
    assert_eq!(r.status, 422);
    // Too big.
    let big = vec![b'a'; 2 * 1024 * 1024 + 1];
    let r = http_request_bytes(h.addr, "POST", PREVIEW, &[], Some(&big)).await?;
    assert_eq!(r.status, 413);
    // Wrong method.
    assert_eq!(
        http_get(h.addr, "/api/radio/import/mympd").await?.status,
        405
    );
    assert_eq!(http_get(h.addr, COMMIT).await?.status, 405);
    // A cross-site page may not drive the import.
    let evil = [("Origin", "https://evil.example.net")];
    let r = http_request_bytes(h.addr, "POST", PREVIEW, &evil, Some(&mpack())).await?;
    assert_eq!(r.status, 403);
    let evil_json = [
        ("Origin", "https://evil.example.net"),
        ("Content-Type", "application/json"),
    ];
    let r = http_request(
        h.addr,
        "POST",
        COMMIT,
        &evil_json,
        Some(r#"{"stations":[]}"#),
    )
    .await?;
    assert_eq!(r.status, 403);
    // Commit: content type, shape, unknown fields.
    let r = http_request(h.addr, "POST", COMMIT, &[], Some(r#"{"stations":[]}"#)).await?;
    assert_eq!(r.status, 415);
    for bad in [
        "not json",
        r#"{"stations":"x"}"#,
        r#"{"stations":[],"extra":1}"#,
        "{}",
    ] {
        let r = http_request(h.addr, "POST", COMMIT, &json_ct, Some(bad)).await?;
        assert_eq!(r.status, 400, "{bad}");
    }
    // Commit re-checks every station: an address on the local network is reported, not saved.
    let body = json!({"stations": [
        {"name":"Bad","streams":["http://localhost/x"]},
        {"name":"Good","streams":["https://stream.example.com/good"]},
    ]})
    .to_string();
    let r = http_request(h.addr, "POST", COMMIT, &json_ct, Some(&body)).await?;
    assert_eq!(r.status, 200);
    let res: Value = serde_json::from_slice(&r.body)?;
    assert_eq!(res["added"], 1);
    assert_eq!(res["problems"][0]["label"], "Bad");
    let (_, now) = client(&h).await?;
    assert_eq!(names(&now), ["Good"]);
    Ok(())
}

#[tokio::test]
async fn import_needs_a_paired_device_when_the_admin_token_is_on() -> TestResult {
    let token = AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let h = harness_with(Some(token), fixture_assets()).await?;
    let json_ct = [("Content-Type", "application/json")];
    let r = http_request_bytes(h.addr, "POST", PREVIEW, &[], Some(&mpack())).await?;
    assert_eq!(r.status, 403);
    assert!(String::from_utf8_lossy(&r.body).contains("pair"));
    let r = http_request(h.addr, "POST", COMMIT, &json_ct, Some(r#"{"stations":[]}"#)).await?;
    assert_eq!(r.status, 403);
    // A wrong token is no better.
    let wrong = format!("Bearer {}", "cd".repeat(32));
    let r = http_request_bytes(
        h.addr,
        "POST",
        PREVIEW,
        &[("Authorization", &wrong)],
        Some(&mpack()),
    )
    .await?;
    assert_eq!(r.status, 403);
    // The paired device (cookie or bearer) can.
    let bearer = format!("Bearer {}", "ab".repeat(32));
    let r = http_request_bytes(
        h.addr,
        "POST",
        PREVIEW,
        &[("Authorization", &bearer)],
        Some(&mpack()),
    )
    .await?;
    assert_eq!(r.status, 200);
    let cookie = format!("tonearm_admin={}", "ab".repeat(32));
    let both = [
        ("Cookie", cookie.as_str()),
        ("Content-Type", "application/json"),
    ];
    let r = http_request(h.addr, "POST", COMMIT, &both, Some(r#"{"stations":[]}"#)).await?;
    assert_eq!(r.status, 200);
    Ok(())
}

// ------------------------------------------------------------------ the logo proxy ---

const PNG_BYTES: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x01\0\0\0\x01";

/// A two-picture ICO (16 and 32 pixels), like a site's `favicon.ico`.
fn ico_bytes() -> Vec<u8> {
    use image::codecs::ico::{IcoEncoder, IcoFrame};
    let frame = |side: u32| {
        let rgba = image::RgbaImage::from_pixel(side, side, image::Rgba([10, 10, 10, 255]));
        IcoFrame::as_png(rgba.as_raw(), side, side, image::ExtendedColorType::Rgba8).unwrap()
    };
    let mut out = Vec::new();
    IcoEncoder::new(&mut out)
        .encode_images(&[frame(16), frame(32)])
        .unwrap();
    out
}

/// A fake image server on the loopback address. Paths: `/ok.png` (a PNG), `/lie.png` (HTML
/// sent as `image/png`), `/vector.svg` (SVG), `/huge.png` (a PNG over the size cap),
/// `/moved.png` (a redirect without an address), `/old/favicon.ico` (a 301 to `/favicon.ico`
/// on another name of the same site), `/favicon.ico` (an ICO), `/home` (a page listing
/// `/touch.png` as its `apple-touch-icon`), `/touch.png` (a PNG). Counts the requests it
/// answers.
async fn image_server() -> (
    std::net::SocketAddr,
    std::sync::Arc<std::sync::atomic::AtomicUsize>,
) {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let hits = std::sync::Arc::new(AtomicUsize::new(0));
    let counter = hits.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let mut extra = String::new();
                let (status, ctype, body): (&str, &str, Vec<u8>) = match path.as_str() {
                    "/ok.png" => ("200 OK", "image/png", PNG_BYTES.to_vec()),
                    "/lie.png" => ("200 OK", "image/png", b"<html>no</html>".to_vec()),
                    "/vector.svg" => ("200 OK", "image/svg+xml", b"<svg/>".to_vec()),
                    "/huge.png" => {
                        let mut b = PNG_BYTES.to_vec();
                        b.resize(600 * 1024, 0);
                        ("200 OK", "image/png", b)
                    }
                    "/moved.png" => ("302 Found", "image/png", Vec::new()),
                    "/old/favicon.ico" => {
                        extra = format!(
                            "Location: http://www.logos.example.com:{}/favicon.ico\r\n",
                            addr.port()
                        );
                        ("301 Moved Permanently", "text/html", b"moved".to_vec())
                    }
                    "/favicon.ico" => ("200 OK", "image/x-icon", ico_bytes()),
                    "/home" => (
                        "200 OK",
                        "text/html; charset=utf-8",
                        b"<html><head><link rel=\"mask-icon\" href=\"/pin.svg\">\
                          <link rel=\"apple-touch-icon\" sizes=\"180x180\" href=\"/touch.png\">\
                          </head><body>radio</body></html>"
                            .to_vec(),
                    ),
                    "/touch.png" => ("200 OK", "image/png", PNG_BYTES.to_vec()),
                    _ => ("404 Not Found", "text/plain", b"no".to_vec()),
                };
                let head = format!(
                    "HTTP/1.0 {status}\r\nContent-Type: {ctype}\r\n{extra}Content-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    (addr, hits)
}

async fn add_with_logo(ws: &mut Ws, id: u32, name: &str, logo: &str) -> TestResult {
    let mut st = station(name);
    st["logo"] = json!(logo);
    ws.send(cmd(id, json!({"cmd":"radio_add","station":st})))
        .await?;
    let (ack, _) = ack_and_radios(ws).await?;
    assert!(ack.get("error").is_none(), "{ack}");
    Ok(())
}

#[tokio::test]
async fn a_logo_is_fetched_checked_cached_and_served_from_here() -> TestResult {
    let (img, hits) = image_server().await;
    let dir = temp_dir("logo");
    let d = dir.clone();
    let h = harness_tuned(None, fixture_assets(), move |c| {
        c.state_dir = Some(d);
        c.logo_connect_to = Some(img);
    })
    .await?;
    let (mut ws, _) = client(&h).await?;
    // The names are public-looking; the test hook sends every connection to the fake server.
    for (i, p) in [
        "ok.png",
        "lie.png",
        "vector.svg",
        "huge.png",
        "moved.png",
        "gone.png",
    ]
    .iter()
    .enumerate()
    {
        add_with_logo(
            &mut ws,
            i as u32 + 1,
            &format!("s{i}"),
            &format!("http://logos.example.com:{}/{p}", img.port()),
        )
        .await?;
    }
    // A logo on the local network cannot even be saved.
    let mut local = station("local");
    local["logo"] = json!("http://localhost/x.png");
    ws.send(cmd(7, json!({"cmd":"radio_add","station":local})))
        .await?;
    let (ack, _) = ack_and_radios(&mut ws).await?;
    assert!(ack["error"].is_string(), "{ack}");

    let ok = http_get(h.addr, "/api/radio/logo/1?v=abc").await?;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body, PNG_BYTES);
    assert_eq!(ok.header("content-type").as_deref(), Some("image/png"));
    assert_eq!(
        ok.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert!(
        ok.header("cache-control")
            .unwrap()
            .contains("max-age=31536000")
    );
    assert!(
        ok.header("content-security-policy")
            .unwrap()
            .contains("img-src 'self' data:")
    );
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);

    // A second request is served from the state directory.
    let again = http_get(h.addr, "/api/radio/logo/1").await?;
    assert_eq!(again.body, PNG_BYTES);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 1);
    let files = std::fs::read_dir(dir.join("radio-logos"))?.count();
    assert_eq!(files, 1, "one file, no temp files left");

    // Bad content, wrong type, too big, a redirect, a missing file, an unknown station: 404.
    for id in [2, 3, 4, 5, 6, 99] {
        let r = http_get(h.addr, &format!("/api/radio/logo/{id}")).await?;
        assert_eq!(r.status, 404, "station {id}");
        assert!(r.body.len() < 16);
    }
    // Not a number, and the host allowlist applies like on every other route.
    assert_eq!(http_get(h.addr, "/api/radio/logo/x").await?.status, 400);
    let r = http_request(
        h.addr,
        "GET",
        "/api/radio/logo/1",
        &[("Host", "evil.example.org")],
        None,
    )
    .await?;
    assert_eq!(r.status, 421);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

/// Regression (beta review): a station whose logo is `http://.../favicon.ico` showed only its
/// initials, because the address redirects and the file is an ICO.
#[tokio::test]
async fn a_redirected_favicon_ico_is_followed_and_kept_as_a_png() -> TestResult {
    let (img, _) = image_server().await;
    let dir = temp_dir("logo-ico");
    let d = dir.clone();
    let h = harness_tuned(None, fixture_assets(), move |c| {
        c.state_dir = Some(d);
        c.logo_connect_to = Some(img);
    })
    .await?;
    let (mut ws, _) = client(&h).await?;
    let port = img.port();
    add_with_logo(
        &mut ws,
        1,
        "ico",
        &format!("http://logos.example.com:{port}/old/favicon.ico"),
    )
    .await?;
    // A dead logo address, but the home page lists an icon.
    let mut st = station("home");
    st["logo"] = json!(format!("http://logos.example.com:{port}/gone.png"));
    st["homepage"] = json!(format!("http://radio.example.com:{port}/home"));
    ws.send(cmd(2, json!({"cmd":"radio_add","station":st})))
        .await?;
    let (ack, _) = ack_and_radios(&mut ws).await?;
    assert!(ack.get("error").is_none(), "{ack}");
    // A small favicon, and a home page with a bigger icon: the bigger one wins.
    let mut st = station("both");
    st["logo"] = json!(format!(
        "http://www.logos.example.com:{port}/old/favicon.ico"
    ));
    st["homepage"] = json!(format!("http://radio.example.com:{port}/home"));
    ws.send(cmd(3, json!({"cmd":"radio_add","station":st})))
        .await?;
    let (ack, _) = ack_and_radios(&mut ws).await?;
    assert!(ack.get("error").is_none(), "{ack}");

    let ico = http_get(h.addr, "/api/radio/logo/1").await?;
    assert_eq!(ico.status, 200);
    assert_eq!(ico.header("content-type").as_deref(), Some("image/png"));
    assert!(ico.body.starts_with(b"\x89PNG\r\n\x1a\n"));
    let picture = image::load_from_memory(&ico.body)?;
    assert_eq!(picture.width(), 32, "the largest picture of the icon");

    let home = http_get(h.addr, "/api/radio/logo/2").await?;
    assert_eq!(home.status, 200);
    assert_eq!(home.body, PNG_BYTES);
    let both = http_get(h.addr, "/api/radio/logo/3").await?;
    assert_eq!(both.body, PNG_BYTES);
    assert_eq!(std::fs::read_dir(dir.join("radio-logos"))?.count(), 3);
    std::fs::remove_dir_all(dir)?;
    Ok(())
}

#[tokio::test]
async fn a_logo_address_that_does_not_pass_the_guard_is_never_contacted() -> TestResult {
    let (img, hits) = image_server().await;
    // No test hook here: the real resolver is used, so the fake server sees nothing.
    let h = harness().await?;
    let (mut ws, _) = client(&h).await?;
    let mut st = station("alpha");
    st["logo"] = json!(format!("http://localhost:{}/ok.png", img.port()));
    ws.send(cmd(1, json!({"cmd":"radio_add","station":st})))
        .await?;
    let (ack, _) = ack_and_radios(&mut ws).await?;
    assert!(
        ack["error"].is_string(),
        "the store refuses it already: {ack}"
    );
    add_with_logo(
        &mut ws,
        2,
        "bravo",
        &format!("http://logos.invalid:{}/ok.png", img.port()),
    )
    .await?;
    assert_eq!(http_get(h.addr, "/api/radio/logo/1").await?.status, 404);
    assert_eq!(hits.load(std::sync::atomic::Ordering::SeqCst), 0);
    Ok(())
}
