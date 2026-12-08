//! The cover finder end to end, against fake sources on the loopback address and a temporary
//! music root: search, review, save, undo, upload with a crop, pasted addresses, marks, the
//! bulk job, the keys, and the refusals (traversal, sizes, types, other albums).

mod support;

use std::io::Cursor;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::covers::album::folder_id;
use tonearm::covers::custom::CustomSource;
use tonearm::covers::sources::SourceUrls;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const MBID: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";
/// A second release group of the same album (a reissue), with its own picture.
const MBID2: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ac";

fn picture(w: u32, h: u32, format: image::ImageFormat) -> Vec<u8> {
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        image::Rgb([(x % 200) as u8, (y % 200) as u8, 40])
    });
    let mut out = Cursor::new(Vec::new());
    image::DynamicImage::ImageRgb8(img)
        .write_to(&mut out, format)
        .unwrap();
    out.into_inner()
}

fn jpeg_size(bytes: &[u8]) -> (u32, u32) {
    image::ImageReader::with_format(Cursor::new(bytes), image::ImageFormat::Jpeg)
        .into_dimensions()
        .unwrap()
}

/// The fake sources: MusicBrainz, the Cover Art Archive (redirecting like the real one),
/// and plain image hosts. Every request is counted by path.
async fn fake_sources() -> (SocketAddr, Arc<std::sync::Mutex<Vec<String>>>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let port = addr.port();
    let seen = Arc::new(std::sync::Mutex::new(Vec::new()));
    let log = seen.clone();
    let caa = Arc::new(picture(1200, 1200, image::ImageFormat::Jpeg));
    let reissue = Arc::new(picture(1000, 1000, image::ImageFormat::Png));
    let pasted = Arc::new(picture(600, 600, image::ImageFormat::Jpeg));
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let (log, caa, reissue, pasted) =
                (log.clone(), caa.clone(), reissue.clone(), pasted.clone());
            tokio::spawn(async move {
                let mut buf = vec![0u8; 8192];
                let n = s.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let host = req
                    .lines()
                    .find_map(|l| l.strip_prefix("Host: "))
                    .unwrap_or_default()
                    .to_owned();
                assert!(
                    req.contains("User-Agent: Tonearm/"),
                    "a generic client name is sent: {req}"
                );
                log.lock().unwrap().push(format!("{host}{path}"));
                let json = |v: Value| {
                    (
                        "200 OK",
                        "application/json",
                        v.to_string().into_bytes(),
                        String::new(),
                    )
                };
                let (status, ctype, body, extra): (&str, &str, Vec<u8>, String) = if path
                    .starts_with("/ws/2/release-group/")
                    && path.contains("Second")
                {
                    json(json!({"release-groups": []}))
                } else if path.starts_with("/ws/2/release-group/") {
                    json(json!({"release-groups": [
                        {"id": MBID, "score": 100, "title": "Album", "artist-credit": [{"name": "Artist"}],
                         "first-release-date": "1999-01-01"},
                        {"id": MBID2, "score": 95, "title": "Album", "artist-credit": [{"name": "Artist"}],
                         "first-release-date": "2009-01-01"},
                        {"id": "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ad", "score": 95, "title": "Elsewhere", "artist-credit": [{"name": "Artist"}]}
                    ]}))
                } else if path == format!("/release-group/{MBID}/front-1200") {
                    (
                        "307 Temporary Redirect",
                        "text/plain",
                        Vec::new(),
                        format!(
                            "Location: http://archive.example.org:{port}/download/front.jpg\r\n"
                        ),
                    )
                } else if path == "/download/front.jpg" {
                    ("200 OK", "image/jpeg", caa.to_vec(), String::new())
                } else if path == format!("/release-group/{MBID2}/front-1200") {
                    ("200 OK", "image/png", reissue.to_vec(), String::new())
                } else if path == "/pasted.jpg" {
                    ("200 OK", "image/jpeg", pasted.to_vec(), String::new())
                } else if path.starts_with("/custom/search?q=Second") {
                    json(json!({"hits": [
                        {"who": "Someone Else", "what": "Second", "art": format!("http://img.example.net:{port}/thumb/pasted.jpg")},
                        {"who": "Artist", "what": "Second", "art": "http://127.0.0.1/thumb/inside.jpg"},
                        {"who": "Artist", "what": "Second", "art": "http://192.0.2.10/thumb/inside.jpg"},
                        {"who": "Artist", "what": "Second", "art": format!("http://img.example.net:{port}/thumb/pasted.jpg")}
                    ]}))
                } else if path == "/fake.jpg" {
                    (
                        "200 OK",
                        "image/jpeg",
                        b"<svg onload=alert(1)>".to_vec(),
                        String::new(),
                    )
                } else {
                    ("404 Not Found", "text/plain", b"no".to_vec(), String::new())
                };
                let head = format!(
                    "HTTP/1.0 {status}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\n{extra}\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            });
        }
    });
    (addr, seen)
}

struct Rig {
    h: Harness,
    root: PathBuf,
    state: PathBuf,
    album: String,
    seen: Arc<std::sync::Mutex<Vec<String>>>,
    port: u16,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(self.root.parent().unwrap_or(&self.root));
    }
}

static RIGS: AtomicUsize = AtomicUsize::new(0);

/// The server's request timeout, and how long these tests wait for an answer. Fetching,
/// pacing and re-encoding pictures in a debug build takes seconds on a busy runner, so the
/// short default of the other tests does not fit.
const PATIENCE: Duration = Duration::from_secs(20);

async fn http_request_bytes(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&[u8]>,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request_within(PATIENCE, addr, method, path, headers, body).await
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request_bytes(addr, method, path, headers, body.map(str::as_bytes)).await
}

/// A server with a music root holding `Artist/Album` (no cover) and `Artist/Second`.
async fn rig(
    admin: Option<tonearm::web::admin::AdminToken>,
) -> Result<Rig, Box<dyn std::error::Error>> {
    rig_with(admin, |_| Vec::new()).await
}

/// [`rig`] with the custom sources `custom` makes from the fake's port.
async fn rig_with(
    admin: Option<tonearm::web::admin::AdminToken>,
    custom: impl FnOnce(u16) -> Vec<CustomSource>,
) -> Result<Rig, Box<dyn std::error::Error>> {
    let base = std::env::temp_dir().join(format!(
        "tonearm-covers-{}-{}",
        std::process::id(),
        RIGS.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&base);
    let root = base.join("music");
    let state = base.join("state");
    for album in ["Artist/Album", "Artist/Second"] {
        std::fs::create_dir_all(root.join(album))?;
        std::fs::write(root.join(album).join("01 Track.flac"), b"audio")?;
    }
    std::fs::create_dir_all(&state)?;
    let (fake, seen) = fake_sources().await;
    let port = fake.port();
    // The fake speaks plain HTTP (the real sources are https).
    let urls = SourceUrls {
        musicbrainz: format!("http://musicbrainz.example.com:{port}"),
        caa: format!("http://caa.example.com:{port}"),
        fanart: format!("http://fanart.example.com:{port}"),
        discogs: format!("http://discogs.example.com:{port}"),
        lastfm: format!("http://lastfm.example.com:{port}"),
    };
    let (r, s, custom) = (root.clone(), state.clone(), custom(port));
    let h = harness_tuned(admin, fixture_assets(), move |c| {
        c.custom_cover_sources = custom;
        c.music_root = r;
        c.state_dir = Some(s);
        c.cover_urls = urls;
        c.covers_connect_to = Some(fake);
        c.request_timeout = PATIENCE;
    })
    .await?;
    let album = folder_id(Path::new("Artist/Album"));
    let rig = Rig {
        h,
        root,
        state,
        album,
        seen,
        port,
    };
    // The first scan runs in the background.
    for _ in 0..100 {
        if get_json(&rig, "/api/covers").await?["ready"] == true {
            return Ok(rig);
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Err("the library was never ready".into())
}

async fn get_json(r: &Rig, path: &str) -> Result<Value, Box<dyn std::error::Error>> {
    let resp = http_get(r.h.addr, path).await?;
    if resp.status != 200 {
        return Err(format!(
            "{path}: {} {}",
            resp.status,
            String::from_utf8_lossy(&resp.body)
        )
        .into());
    }
    Ok(serde_json::from_slice(&resp.body)?)
}

async fn post_json(
    r: &Rig,
    path: &str,
    body: Value,
) -> Result<HttpResp, Box<dyn std::error::Error>> {
    http_request(
        r.h.addr,
        "POST",
        path,
        &[("Content-Type", "application/json")],
        Some(&body.to_string()),
    )
    .await
}

/// Starts a search and waits for its final result.
async fn search(r: &Rig, body: Value) -> Result<Value, Box<dyn std::error::Error>> {
    let resp = post_json(r, &format!("/api/covers/album/{}/search", r.album), body).await?;
    assert_eq!(resp.status, 202, "{}", String::from_utf8_lossy(&resp.body));
    let n = serde_json::from_slice::<Value>(&resp.body)?["search"].clone();
    let started = std::time::Instant::now();
    while started.elapsed() < PATIENCE * 3 {
        let s = get_json(r, &format!("/api/covers/album/{}/search", r.album)).await?;
        if s["search"] == n && s["running"] == false {
            return Ok(s);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Err("the search never finished".into())
}

/// The next JSON frame, waiting up to `limit` (the sources are paced, so gaps are long).
async fn next_within(ws: &mut Ws, limit: Duration) -> Result<Value, Box<dyn std::error::Error>> {
    use futures_util::StreamExt as _;
    use tokio_tungstenite::tungstenite::Message;
    loop {
        let msg = tokio::time::timeout(limit, ws.next())
            .await?
            .ok_or("socket closed")??;
        if let Message::Text(t) = msg {
            return Ok(serde_json::from_str(t.as_ref())?);
        }
    }
}

fn cover_path(r: &Rig) -> PathBuf {
    r.root.join("Artist/Album/cover.jpg")
}

#[tokio::test]
async fn a_missing_cover_is_found_reviewed_saved_and_undone() -> TestResult {
    let r = rig(None).await?;
    let overview = get_json(&r, "/api/covers").await?;
    assert_eq!(overview["counts"]["missing"], 2);
    let s = search(&r, json!({})).await?;
    let cands = s["candidates"].as_array().ok_or("no candidates")?;
    let summary: Vec<(String, u64)> = cands
        .iter()
        .map(|c| {
            (
                c["source"].as_str().unwrap().to_owned(),
                c["source_width"].as_u64().unwrap(),
            )
        })
        .collect();
    // Best first, each with its real size and source; the unrelated album is skipped.
    assert_eq!(
        summary,
        vec![
            ("Cover Art Archive".to_owned(), 1200),
            ("Cover Art Archive".to_owned(), 1000),
        ]
    );
    let seen = r.seen.lock().unwrap().clone();
    assert!(
        seen.iter().any(|p| p.starts_with("archive.example.org")),
        "the redirect was followed: {seen:?}"
    );
    assert!(!seen.iter().any(|p| p.contains("0123456789ad")), "{seen:?}");

    // The thumbnail is a small JPEG served from here.
    let best = cands[0]["id"].as_str().unwrap().to_owned();
    let thumb = http_get(r.h.addr, &format!("/api/covers/candidate/{best}")).await?;
    assert_eq!(thumb.status, 200);
    assert_eq!(thumb.header("content-type").as_deref(), Some("image/jpeg"));
    assert_eq!(jpeg_size(&thumb.body), (300, 300));

    let save = |replace: bool, cand: String| {
        let r = &r;
        async move {
            post_json(
                r,
                &format!("/api/covers/album/{}/save", r.album),
                json!({"candidate": cand, "replace": replace}),
            )
            .await
        }
    };
    let resp = save(false, best.clone()).await?;
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    let written = std::fs::read(cover_path(&r))?;
    assert_eq!(jpeg_size(&written), (1200, 1200));
    // Nothing else appeared in the album folder.
    let names: Vec<String> = std::fs::read_dir(r.root.join("Artist/Album"))?
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let overview = get_json(&r, "/api/covers").await?;
    assert_eq!(overview["counts"]["missing"], 1);

    // A second cover needs confirmation; the replaced one is kept and undo puts it back.
    let other = cands[1]["id"].as_str().unwrap().to_owned();
    assert_eq!(save(false, other.clone()).await?.status, 409);
    assert_eq!(save(true, other).await?.status, 200);
    assert_eq!(jpeg_size(&std::fs::read(cover_path(&r))?), (1000, 1000));
    assert_eq!(std::fs::read_dir(r.state.join("cover-backups"))?.count(), 1);
    let undo = http_request(
        r.h.addr,
        "POST",
        &format!("/api/covers/album/{}/undo", r.album),
        &[],
        None,
    )
    .await?;
    assert_eq!(undo.status, 204);
    assert_eq!(std::fs::read(cover_path(&r))?, written);
    Ok(())
}

#[tokio::test]
async fn a_source_the_admin_added_is_asked_when_the_others_find_nothing() -> TestResult {
    let r = rig_with(None, |port| {
        vec![
            serde_json::from_value(json!({
                "name": "Example Images",
                "search": format!("http://images.example.net:{port}/custom/search?q={{album}}"),
                "results": "/hits",
                "image": "/art",
                "artist": "/who",
                "album": "/what",
                "rewrite": {"from": "/thumb/", "to": "/"}
            }))
            .unwrap(),
        ]
    })
    .await?;
    let s = search(&r, json!({"album": "Second"})).await?;
    let cands = s["candidates"].as_array().ok_or("no candidates")?;
    assert_eq!(cands.len(), 1, "{s}");
    assert_eq!(cands[0]["source"], "Example Images");
    assert_eq!(cands[0]["label"], "Artist – Second");
    assert_eq!(cands[0]["source_width"], 600);
    let seen = r.seen.lock().unwrap().clone();
    assert!(
        seen.iter()
            .any(|p| p.starts_with("images.example.net") && p.contains("/custom/search?q=Second")),
        "{seen:?}"
    );
    // The address was rewritten before it was fetched.
    assert!(
        seen.iter()
            .any(|p| p.ends_with("/pasted.jpg") && p.starts_with("img.example.net"))
    );
    assert!(!seen.iter().any(|p| p.contains("/thumb/")), "{seen:?}");
    // A result pointing inside the network is refused by the guard, never fetched.
    assert!(!seen.iter().any(|p| p.contains("inside")), "{seen:?}");

    // It is asked last: when the built-in sources find a cover, never.
    r.seen.lock().unwrap().clear();
    search(&r, json!({})).await?;
    assert!(
        !r.seen
            .lock()
            .unwrap()
            .iter()
            .any(|p| p.contains("/custom/"))
    );
    Ok(())
}

#[tokio::test]
async fn search_results_are_pushed_on_the_websocket() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.h).await?;
    // The counts arrive with the greeting, and again as soon as the first scan is done.
    loop {
        let m = next_json(&mut ws).await?;
        if m["type"] == "cover_status" && m["counts"]["missing"] == 2 {
            break;
        }
    }
    let resp = post_json(
        &r,
        &format!("/api/covers/album/{}/search", r.album),
        json!({}),
    )
    .await?;
    assert_eq!(resp.status, 202);
    loop {
        let m = next_within(&mut ws, Duration::from_secs(15)).await?;
        if m["type"] == "cover_search" && m["running"] == false {
            assert_eq!(m["album"], r.album.as_str());
            assert_eq!(m["candidates"].as_array().map(Vec::len), Some(2));
            break;
        }
    }
    Ok(())
}

#[tokio::test]
async fn uploads_are_capped_typed_by_content_and_cropped() -> TestResult {
    let r = rig(None).await?;
    let path = format!("/api/covers/album/{}/upload", r.album);
    let png = picture(800, 400, image::ImageFormat::Png);
    // Declared type is required, and it must be an image type.
    let resp = http_request_bytes(
        r.h.addr,
        "POST",
        &path,
        &[("Content-Type", "text/html")],
        Some(&png),
    )
    .await?;
    assert_eq!(resp.status, 415);
    let resp = http_request_bytes(r.h.addr, "POST", &path, &[], Some(&png)).await?;
    assert_eq!(resp.status, 415);
    // The declared type does not decide: the bytes do.
    for bad in [
        &b"<svg xmlns=\"http://www.w3.org/2000/svg\"/>"[..],
        b"GIF89a\x01\0\x01\0\0\0\0;",
        b"\xff\xd8\xffjunk",
    ] {
        let resp = http_request_bytes(
            r.h.addr,
            "POST",
            &path,
            &[("Content-Type", "image/jpeg")],
            Some(bad),
        )
        .await?;
        assert_eq!(resp.status, 422, "{bad:?}");
    }
    // Over the cap: refused from the declared length, before the body is read.
    let mut s = tokio::net::TcpStream::connect(r.h.addr).await?;
    s.write_all(
        format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            16 * 1024 * 1024
        )
        .as_bytes(),
    )
    .await?;
    let mut raw = Vec::new();
    tokio::time::timeout(T, s.read_to_end(&mut raw)).await??;
    assert!(
        String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 413"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    // A body without a declared length is cut at the cap while it is read.
    let mut s = tokio::net::TcpStream::connect(r.h.addr).await?;
    s.write_all(
        format!(
            "POST {path} HTTP/1.1\r\nHost: localhost\r\nContent-Type: image/png\r\n\
             Transfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    )
    .await?;
    let chunk = vec![0u8; 1024 * 1024];
    for _ in 0..17 {
        let head = format!("{:x}\r\n", chunk.len());
        if s.write_all(head.as_bytes()).await.is_err()
            || s.write_all(&chunk).await.is_err()
            || s.write_all(b"\r\n").await.is_err()
        {
            break;
        }
    }
    let _ = s.write_all(b"0\r\n\r\n").await;
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(T, s.read_to_end(&mut raw)).await;
    assert!(
        String::from_utf8_lossy(&raw).starts_with("HTTP/1.1 413"),
        "{}",
        String::from_utf8_lossy(&raw)
    );
    // A bad crop is refused.
    let resp = http_request_bytes(
        r.h.addr,
        "POST",
        &format!("{path}?x=left"),
        &[("Content-Type", "image/png")],
        Some(&png),
    )
    .await?;
    assert_eq!(resp.status, 400);
    // A good upload, cropped to the right half's square.
    let resp = http_request_bytes(
        r.h.addr,
        "POST",
        &format!("{path}?x=1&y=0.5&zoom=1"),
        &[("Content-Type", "image/png")],
        Some(&png),
    )
    .await?;
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    let cand: Value = serde_json::from_slice(&resp.body)?;
    assert_eq!(
        (cand["width"].as_u64(), cand["height"].as_u64()),
        (Some(400), Some(400))
    );
    assert_eq!(cand["source"], "Your upload");
    let resp = post_json(
        &r,
        &format!("/api/covers/album/{}/save", r.album),
        json!({"candidate": cand["id"]}),
    )
    .await?;
    assert_eq!(resp.status, 200);
    assert_eq!(jpeg_size(&std::fs::read(cover_path(&r))?), (400, 400));
    Ok(())
}

#[tokio::test]
async fn pasted_addresses_go_through_the_guard() -> TestResult {
    let r = rig(None).await?;
    let path = format!("/api/covers/album/{}/url", r.album);
    for local in [
        "http://localhost/cover.jpg",
        "http://127.0.0.1/cover.jpg",
        "http://tonearm.example.lan/cover.jpg",
        "file:///etc/passwd",
        "http://192.0.2.10/cover.jpg",
    ] {
        let resp = post_json(&r, &path, json!({"url": local})).await?;
        assert_eq!(resp.status, 422, "{local}");
    }
    let fake_port = r.port;
    let resp = post_json(
        &r,
        &path,
        json!({"url": format!("http://images.example.com:{fake_port}/fake.jpg")}),
    )
    .await?;
    assert_eq!(resp.status, 502, "{}", String::from_utf8_lossy(&resp.body));
    let resp = post_json(
        &r,
        &path,
        json!({"url": format!("http://images.example.com:{fake_port}/pasted.jpg")}),
    )
    .await?;
    assert_eq!(resp.status, 200, "{}", String::from_utf8_lossy(&resp.body));
    let cand: Value = serde_json::from_slice(&resp.body)?;
    assert_eq!(cand["source"], "Your link");
    // It is offered first in the album's results.
    let s = get_json(&r, &format!("/api/covers/album/{}/search", r.album)).await?;
    assert_eq!(s["candidates"][0]["id"], cand["id"]);
    Ok(())
}

#[tokio::test]
async fn ids_and_candidates_cannot_be_turned_against_the_library() -> TestResult {
    let r = rig(None).await?;
    for bad in ["..%2F..%2Fetc", "nope", "a%00b", "Artist%2FAlbum"] {
        let resp = post_json(
            &r,
            &format!("/api/covers/album/{bad}/save"),
            json!({"candidate": "0123456789abcdef"}),
        )
        .await?;
        assert_eq!(resp.status, 404, "{bad}");
    }
    let s = search(&r, json!({})).await?;
    let cand = s["candidates"][0]["id"].as_str().unwrap().to_owned();
    // A candidate of one album cannot be written into another.
    let second = folder_id(Path::new("Artist/Second"));
    let resp = post_json(
        &r,
        &format!("/api/covers/album/{second}/save"),
        json!({"candidate": cand}),
    )
    .await?;
    assert_eq!(resp.status, 422);
    let resp = post_json(
        &r,
        &format!("/api/covers/album/{}/save", r.album),
        json!({"candidate": "../../x"}),
    )
    .await?;
    assert_eq!(resp.status, 404);
    assert_eq!(
        http_get(r.h.addr, "/api/covers/candidate/..%2F..%2Fsecrets.json")
            .await?
            .status,
        404
    );
    // Bodies are strict JSON.
    let resp = http_request(
        r.h.addr,
        "POST",
        &format!("/api/covers/album/{}/save", r.album),
        &[("Content-Type", "text/plain")],
        Some("{}"),
    )
    .await?;
    assert_eq!(resp.status, 415);
    let resp = post_json(
        &r,
        &format!("/api/covers/album/{}/save", r.album),
        json!({"candidate": cand, "path": "/etc"}),
    )
    .await?;
    assert_eq!(resp.status, 400);
    // A cross-site page cannot trigger anything.
    let resp = http_request(
        r.h.addr,
        "POST",
        &format!("/api/covers/album/{}/save", r.album),
        &[
            ("Content-Type", "application/json"),
            ("Origin", "http://evil.example"),
        ],
        Some(&json!({"candidate": cand}).to_string()),
    )
    .await?;
    assert_eq!(resp.status, 403);
    assert!(!cover_path(&r).exists());
    Ok(())
}

#[tokio::test]
async fn changing_routes_need_a_paired_device_when_the_token_is_on() -> TestResult {
    let token = tonearm::web::admin::AdminToken::parse(&"ab".repeat(32)).ok_or("token")?;
    let r = rig(Some(token)).await?;
    let resp = post_json(
        &r,
        &format!("/api/covers/album/{}/search", r.album),
        json!({}),
    )
    .await?;
    assert_eq!(resp.status, 403);
    // Reading stays open.
    assert_eq!(http_get(r.h.addr, "/api/covers").await?.status, 200);
    Ok(())
}

#[tokio::test]
async fn marks_move_albums_between_the_lists() -> TestResult {
    let r = rig(None).await?;
    let mark = |m: &'static str| {
        let r = &r;
        async move {
            post_json(
                r,
                &format!("/api/covers/album/{}/mark", r.album),
                json!({"mark": m}),
            )
            .await
        }
    };
    assert_eq!(mark("wanted").await?.status, 204);
    let o = get_json(&r, "/api/covers").await?;
    assert_eq!(
        (
            o["counts"]["missing"].as_u64(),
            o["counts"]["wanted"].as_u64()
        ),
        (Some(1), Some(1))
    );
    assert_eq!(mark("no_cover").await?.status, 204);
    let o = get_json(&r, "/api/covers").await?;
    assert_eq!(
        (
            o["counts"]["wanted"].as_u64(),
            o["counts"]["no_cover"].as_u64()
        ),
        (Some(0), Some(1))
    );
    // Saved in the state directory.
    let saved = std::fs::read_to_string(r.state.join("covers.json"))?;
    assert!(saved.contains(&r.album));
    assert_eq!(mark("clear").await?.status, 204);
    assert_eq!(get_json(&r, "/api/covers").await?["counts"]["missing"], 2);
    assert_eq!(mark("bogus").await?.status, 400);
    Ok(())
}

#[tokio::test]
async fn the_bulk_job_suggests_and_writes_only_what_is_approved() -> TestResult {
    let r = rig(None).await?;
    let resp = post_json(&r, "/api/covers/bulk", json!({"action": "start"})).await?;
    assert_eq!(resp.status, 204);
    let mut ws = connect(&r.h).await?;
    let status = loop {
        let m = next_within(&mut ws, Duration::from_secs(30)).await?;
        if m["type"] == "cover_status" && m["bulk"]["running"] == false && m["bulk"]["total"] == 2 {
            break m;
        }
    };
    assert_eq!(status["bulk"]["done"], 2);
    // Both fake albums are called "Album" by the sources only for the first one; the second
    // matches nothing and goes on the Wanted list.
    let suggestions = status["bulk"]["suggestions"]
        .as_array()
        .ok_or("no suggestions")?;
    assert_eq!(suggestions.len(), 1);
    assert_eq!(status["bulk"]["not_found"], 1);
    assert_eq!(status["counts"]["wanted"], 1);
    assert!(
        !cover_path(&r).exists(),
        "nothing is written before approval"
    );
    let resp = post_json(
        &r,
        "/api/covers/bulk",
        json!({"action": "approve", "albums": [r.album]}),
    )
    .await?;
    assert_eq!(resp.status, 204, "{}", String::from_utf8_lossy(&resp.body));
    // Approving runs in the background (hundreds of covers outlast a request): the status
    // counts down and then says it is written.
    let done = loop {
        let m = next_within(&mut ws, Duration::from_secs(30)).await?;
        if m["type"] == "cover_status" && m["bulk"]["written"] == 1 && m["bulk"]["writing"] == 0 {
            break m;
        }
    };
    assert!(
        done["bulk"]["suggestions"]
            .as_array()
            .is_some_and(Vec::is_empty)
    );
    assert!(done["bulk"].get("failed").is_none());
    assert_eq!(jpeg_size(&std::fs::read(cover_path(&r))?), (1200, 1200));
    Ok(())
}

#[tokio::test]
async fn an_approved_cover_that_cannot_be_written_is_reported_and_kept() -> TestResult {
    let r = rig(None).await?;
    let mut ws = connect(&r.h).await?;
    post_json(&r, "/api/covers/bulk", json!({"action": "start"})).await?;
    loop {
        let m = next_within(&mut ws, Duration::from_secs(30)).await?;
        if m["type"] == "cover_status" && m["bulk"]["running"] == false && m["bulk"]["total"] == 2 {
            break;
        }
    }
    // Someone put a cover.jpg there since the search: it is not replaced without asking.
    std::fs::write(cover_path(&r), b"theirs")?;
    let resp = post_json(
        &r,
        "/api/covers/bulk",
        json!({"action": "approve", "albums": [r.album]}),
    )
    .await?;
    assert_eq!(resp.status, 204);
    let done = loop {
        let m = next_within(&mut ws, Duration::from_secs(30)).await?;
        if m["type"] == "cover_status"
            && m["bulk"]["writing"] == 0
            && m["bulk"]["failed"].is_array()
        {
            break m;
        }
    };
    let failed = done["bulk"]["failed"].as_array().ok_or("no failures")?;
    assert_eq!(failed.len(), 1);
    assert!(
        failed[0]
            .as_str()
            .is_some_and(|f| f.contains("confirm to replace")),
        "{failed:?}"
    );
    assert_eq!(
        done["bulk"]["suggestions"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(done["bulk"]["written"], 0);
    assert_eq!(std::fs::read(cover_path(&r))?, b"theirs");
    Ok(())
}

#[tokio::test]
async fn keys_are_write_only() -> TestResult {
    let r = rig(None).await?;
    assert_eq!(get_json(&r, "/api/covers/keys").await?["discogs"], false);
    let resp = post_json(&r, "/api/covers/keys", json!({"discogs": "s3cr3t-token"})).await?;
    assert_eq!(resp.status, 200);
    assert!(!String::from_utf8_lossy(&resp.body).contains("s3cr3t"));
    let status = http_get(r.h.addr, "/api/covers/keys").await?;
    assert!(!String::from_utf8_lossy(&status.body).contains("s3cr3t"));
    assert_eq!(
        serde_json::from_slice::<Value>(&status.body)?["discogs"],
        true
    );
    let resp = post_json(&r, "/api/covers/keys", json!({"lastfm": "bad\nkey"})).await?;
    assert_eq!(resp.status, 422);
    assert_eq!(
        post_json(&r, "/api/covers/keys", json!({"discogs": ""}))
            .await?
            .status,
        200
    );
    assert_eq!(get_json(&r, "/api/covers/keys").await?["discogs"], false);
    Ok(())
}

/// One album known by MusicBrainz id and name, for the real-source check.
struct OneAlbum(tonearm::covers::AlbumInfo);

impl tonearm::covers::AlbumSource for OneAlbum {
    fn album(&self, id: &str) -> Option<tonearm::covers::AlbumInfo> {
        (id == self.0.id).then(|| self.0.clone())
    }
    fn albums_missing_covers(&self) -> Vec<tonearm::covers::AlbumInfo> {
        vec![self.0.clone()]
    }
    fn cover_changed(&self, _: &str) {}
}

/// Against the real sources, over the internet: `TONEARM_REAL_SOURCES=1 cargo test -p tonearm
/// --test covers real_sources -- --ignored --nocapture`. Not run in CI (no network there, and
/// the sources' rate limits are for people, not for every push).
#[tokio::test]
#[ignore = "needs the internet; run by hand"]
async fn real_sources() -> TestResult {
    use tonearm::covers::{AlbumInfo, CoverFlag, Covers, CoversConfig};
    if std::env::var_os("TONEARM_REAL_SOURCES").is_none() {
        return Ok(());
    }
    let cases = [
        // (artist, album, MusicBrainz release id)
        (
            "Radiohead",
            "OK Computer",
            Some("0b6b4ba0-d36f-47bd-b4ea-6a5b91842d29"),
        ),
        ("Daft Punk", "Discovery", None),
        ("Björk", "Homogenic", None),
    ];
    // One client for all, as in the server: the pacing per host is shared.
    let http = tonearm::net::Fetcher::new(None);
    for (artist, title, mbid) in cases {
        let base = std::env::temp_dir().join(format!(
            "tonearm-real-{}-{}",
            std::process::id(),
            RIGS.fetch_add(1, Ordering::SeqCst)
        ));
        let root = base.join("music");
        let dir = PathBuf::from(format!("{artist}/{title}"));
        std::fs::create_dir_all(root.join(&dir))?;
        let album = AlbumInfo {
            id: "real".into(),
            artist: artist.into(),
            title: title.into(),
            dir: dir.clone(),
            mb_release_id: mbid.map(str::to_owned),
            mb_release_group_id: None,
            cover: CoverFlag::Missing,
        };
        let covers = Covers::new(CoversConfig {
            music_root: root.clone(),
            state_dir: None,
            library: Arc::new(OneAlbum(album)),
            http: http.clone(),
            urls: SourceUrls::default(),
            custom: Vec::new(),
            online: true,
            secrets: None,
            activity: None,
        });
        let mut rx = covers.subscribe_searches();
        let t0 = std::time::Instant::now();
        covers.start_search("real", Default::default())?;
        let result = loop {
            let s = tokio::time::timeout(Duration::from_secs(120), rx.recv()).await??;
            if !s.running {
                break s;
            }
        };
        println!("{artist} – {title}: {:.1} s", t0.elapsed().as_secs_f32());
        for c in &result.candidates {
            println!(
                "  {:<18} {:>4} × {:<4} → {:>4} × {:<4} by_id={} {}",
                c.source, c.source_width, c.source_height, c.width, c.height, c.by_id, c.label
            );
        }
        for n in &result.notes {
            println!("  note: {n}");
        }
        assert!(
            !result.candidates.is_empty(),
            "nothing found for {artist} – {title}"
        );
        let best = &result.candidates[0];
        covers
            .save("real", &best.id, false)
            .await
            .map_err(|e| e.to_string())?;
        let written = std::fs::read(root.join(&dir).join("cover.jpg"))?;
        println!(
            "  wrote cover.jpg: {} bytes, {:?}",
            written.len(),
            jpeg_size(&written)
        );
        std::fs::remove_dir_all(base)?;
    }
    Ok(())
}
