//! Discover against a mock Lidarr and a mock ListenBrainz / image host on the loopback
//! address: new releases and their filtering, adding library artists unmonitored with the
//! exact body, the poster proxy's allowlist and size cap, and the suggestions (MusicBrainz
//! links and ListenBrainz, merged with their reasons). The mock MusicBrainz answers on the
//! same fake host as ListenBrainz and the image hosts; it also serves the projects of an
//! artist, label search and a label's artists.

mod support;

use std::net::SocketAddr;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::*;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tonearm::engine::{self, EngineConfig};
use tonearm::library::{self, LibraryConfig};
use tonearm::lidarr::discover::days_ago_iso;
use tonearm::mpd::fake::{FakeMpd, Server, demo_library};
use tonearm::mpd::{Client, Endpoint};
use tonearm::settings::Settings;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const KEY: &str = "0123456789abcdef0123456789abcdef";
const BAND: &str = "11111111-aaaa-4bbb-8ccc-000000000001";
const STRANGER: &str = "11111111-aaaa-4bbb-8ccc-000000000009";
const SUGGESTED: &str = "11111111-aaaa-4bbb-8ccc-00000000000a";
const COVER_OK: &str = "22222222-aaaa-4bbb-8ccc-000000000001";
const COVER_BIG: &str = "22222222-aaaa-4bbb-8ccc-000000000002";
const COVER_EVIL: &str = "22222222-aaaa-4bbb-8ccc-000000000003";
const UNKNOWN_ALBUM: &str = "22222222-aaaa-4bbb-8ccc-000000000004";
const MEMBER: &str = "44444444-aaaa-4bbb-8ccc-000000000001";
const SIDE_BAND: &str = "44444444-aaaa-4bbb-8ccc-000000000002";

fn mbid(n: u32) -> String {
    format!("33333333-aaaa-4bbb-8ccc-{n:012}")
}

type Log = Arc<Mutex<Vec<(String, String, String)>>>;

/// A tiny HTTP server: `handler(method, target) -> (status, content type, bytes)`.
async fn serve(
    log: Log,
    handler: impl Fn(&str, &str) -> (u16, &'static str, Vec<u8>) + Send + Sync + 'static,
) -> SocketAddr {
    let handler = Arc::new(handler);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut s, _)) = listener.accept().await else {
                return;
            };
            let (log, handler) = (log.clone(), handler.clone());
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
                let len: usize = head
                    .lines()
                    .find_map(|l| {
                        let (k, v) = l.split_once(':')?;
                        k.trim()
                            .eq_ignore_ascii_case("content-length")
                            .then(|| v.trim().parse().ok())?
                    })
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
                let keyed = head
                    .to_ascii_lowercase()
                    .contains(&format!("x-api-key: {KEY}"));
                log.lock()
                    .unwrap()
                    .push((method.clone(), target.clone(), body));
                let (status, ct, out) = if target.starts_with("/api/v1") && !keyed {
                    (401, "application/json", b"{}".to_vec())
                } else {
                    handler(&method, &target)
                };
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    out.len()
                );
                let _ = s.write_all(resp.as_bytes()).await;
                let _ = s.write_all(&out).await;
            });
        }
    });
    addr
}

fn png(len: usize) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.resize(len.max(8), 0);
    v
}

fn artist(id: i64, name: &str, mb: &str) -> Value {
    json!({"id": id, "artistName": name, "foreignArtistId": mb, "monitored": true,
           "monitorNewItems": "all"})
}

fn album(id: i64, mb: &str, title: &str, date: &str, artist_id: i64) -> Value {
    json!({"id": id, "title": title, "foreignAlbumId": mb, "albumType": "Album",
           "secondaryTypes": [], "releaseDate": format!("{date}T00:00:00Z"),
           "monitored": false, "artistId": artist_id,
           "statistics": {"trackFileCount": 0, "trackCount": 10, "totalTrackCount": 10},
           "images": []})
}

fn with_cover(mut a: Value, url: &str) -> Value {
    a["images"] = json!([{"coverType": "cover", "remoteUrl": url}]);
    a
}

struct Rig {
    web: Harness,
    settings: Arc<Settings>,
    lidarr: Log,
    other: Log,
    dir: std::path::PathBuf,
    _mpd: FakeMpd,
    _server: Server,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

static RIGS: AtomicU32 = AtomicU32::new(0);

async fn rig(
    lidarr_artists: Vec<Value>,
    albums: Vec<Value>,
    lookup: impl Fn(&str) -> Value + Send + Sync + 'static,
    similar: Value,
    links: Vec<(&'static str, Value)>,
) -> Result<Rig, Box<dyn std::error::Error>> {
    let dir = std::env::temp_dir().join(format!(
        "tonearm-discover-{}-{}",
        std::process::id(),
        RIGS.fetch_add(1, Ordering::SeqCst)
    ));
    let _ = std::fs::remove_dir_all(&dir);
    let state = dir.join("state");
    std::fs::create_dir_all(&state)?;
    let lidarr = Log::default();
    let other = Log::default();
    let lidarr_addr = serve(lidarr.clone(), move |m, t| {
        let path = t.split('?').next().unwrap_or_default();
        let ok = |v: Value| (200, "application/json", v.to_string().into_bytes());
        match (m, path) {
            ("GET", "/api/v1/artist") => ok(Value::Array(lidarr_artists.clone())),
            ("GET", "/api/v1/calendar") => ok(Value::Array(albums.clone())),
            ("GET", "/api/v1/rootfolder") => ok(json!([{"id": 1, "path": "/music"}])),
            ("GET", "/api/v1/qualityprofile") => ok(json!([{"id": 2, "name": "Any"}])),
            ("GET", "/api/v1/metadataprofile") => ok(json!([{"id": 3, "name": "Standard"}])),
            ("GET", "/api/v1/artist/lookup") => {
                ok(lookup(t.split("term=").nth(1).unwrap_or_default()))
            }
            ("POST", "/api/v1/artist") => ok(json!({"id": 99})),
            _ => (404, "application/json", b"{}".to_vec()),
        }
    })
    .await;
    let big = png(3 * 1024 * 1024);
    let small = png(64);
    let other_addr = serve(other.clone(), move |_, t| {
        if t.starts_with("/similar-artists/json") {
            (200, "application/json", similar.to_string().into_bytes())
        } else if t.starts_with("/ws/2/") {
            // The first fixture whose key is in the request (an artist id, "label/?query=", ...).
            match links.iter().find(|(k, _)| t.contains(k)) {
                Some((_, v)) => (200, "application/json", v.to_string().into_bytes()),
                None => (404, "application/json", b"{}".to_vec()),
            }
        } else if t.contains("big") {
            (200, "image/png", big.clone())
        } else {
            (200, "image/png", small.clone())
        }
    })
    .await;
    let mpd = FakeMpd::new(demo_library());
    let socket = dir.join("mpd.sock");
    let server = mpd.serve_unix(&socket)?;
    let client = Client::new(Endpoint::Unix(socket), None);
    let player = engine::spawn(EngineConfig {
        client: client.clone(),
        state_dir: None,
    });
    let library = library::spawn(LibraryConfig {
        client,
        state_dir: Some(state.clone()),
        music_root: None,
        photos: None,
    });
    let settings = Settings::in_memory(Default::default());
    settings.set("lidarr.url", &format!("http://{lidarr_addr}"))?;
    // On by default; off here so that only the tests about them ask the fake host.
    settings.set("discover.similar", "off")?;
    settings.set("discover.related", "off")?;
    let (st, se) = (state.clone(), settings.clone());
    let web = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.player = Some(player);
        cfg.library = Some(library);
        cfg.state_dir = Some(st);
        cfg.settings = se;
        cfg.discover_connect_to = Some(other_addr);
        cfg.listenbrainz_url = Some("http://labs.api.listenbrainz.org".to_owned());
        cfg.covers_connect_to = Some(other_addr);
        cfg.cover_urls.musicbrainz = "http://musicbrainz.org".to_owned();
    })
    .await?;
    let r = Rig {
        web,
        settings,
        lidarr,
        other,
        dir,
        _mpd: mpd,
        _server: server,
    };
    assert_eq!(r.post("/api/lidarr/key", json!({"key": KEY})).await?.0, 204);
    Ok(r)
}

impl Rig {
    async fn get(&self, path: &str) -> Result<(u16, Value), Box<dyn std::error::Error>> {
        let r = http_get(self.web.addr, path).await?;
        Ok((
            r.status,
            serde_json::from_slice(&r.body).unwrap_or(Value::Null),
        ))
    }

    async fn post(
        &self,
        path: &str,
        body: Value,
    ) -> Result<(u16, Value), Box<dyn std::error::Error>> {
        let r = http_request(
            self.web.addr,
            "POST",
            path,
            &[("Content-Type", "application/json")],
            Some(&body.to_string()),
        )
        .await?;
        Ok((
            r.status,
            serde_json::from_slice(&r.body).unwrap_or(Value::Null),
        ))
    }

    /// `discover`, repeated until `ready` (the library index and the background work).
    async fn discover(
        &self,
        ready: impl Fn(&Value) -> bool,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let t0 = Instant::now();
        loop {
            let (status, v) = self.get("/api/lidarr/discover").await?;
            if status == 200 && ready(&v) {
                return Ok(v);
            }
            assert!(
                t0.elapsed() < Duration::from_secs(15),
                "never ready: {status} {v}"
            );
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    }
}

fn library_ready(v: &Value) -> bool {
    v["artists"]["total"].as_u64() == Some(2)
}

#[tokio::test]
async fn new_releases_are_the_recent_and_upcoming_ones_of_library_artists_only() -> TestResult {
    let recent = days_ago_iso(30);
    let old = days_ago_iso(800);
    let mut asked = album(14, &mbid(14), "Already Asked", &recent, 1);
    asked["monitored"] = json!(true);
    let mut live = album(15, &mbid(15), "Live Thing", &recent, 1);
    live["secondaryTypes"] = json!(["Live"]);
    let r = rig(
        vec![
            artist(1, "The Example Band", BAND),
            artist(2, "Stranger Danger", STRANGER),
        ],
        vec![
            with_cover(
                album(10, &mbid(10), "New Thing", &recent, 1),
                "https://coverartarchive.org/a.jpg",
            ),
            album(11, &mbid(11), "Coming Soon", "2099-01-01", 1),
            album(12, &mbid(12), "First Light", &recent, 1),
            album(13, &mbid(13), "Ancient", &old, 1),
            asked,
            live,
            album(16, &mbid(16), "Not Mine", &recent, 2),
        ],
        |_| json!([]),
        json!([]),
        vec![],
    )
    .await?;
    let d = r.discover(library_ready).await?;
    let titles: Vec<&str> = d["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["title"].as_str().unwrap())
        .collect();
    assert_eq!(titles, ["Coming Soon", "New Thing"], "{d}");
    assert_eq!(d["releases"][0]["upcoming"], true);
    assert_eq!(d["releases"][1]["upcoming"], false);
    assert_eq!(d["releases"][1]["cover"], true);
    assert_eq!(d["artists"]["in_lidarr"], 1);
    assert_eq!(d["similar"], json!([]));
    assert!(
        r.other.lock().unwrap().is_empty(),
        "suggestions switched off: nothing asked"
    );
    Ok(())
}

#[tokio::test]
async fn library_artists_are_added_unmonitored_with_the_exact_body() -> TestResult {
    let r = rig(
        vec![],
        vec![],
        |term| {
            if term.contains("Example") {
                json!([{"artistName": "the example band", "foreignArtistId": BAND, "images": []}])
            } else {
                json!([{"artistName": "Someone Else", "foreignArtistId": STRANGER}])
            }
        },
        json!([]),
        vec![],
    )
    .await?;
    let d = r.discover(library_ready).await?;
    assert_eq!(d["artists"]["in_lidarr"], 0);
    let (status, job) = r
        .post("/api/lidarr/discover/add-artists", json!(null))
        .await?;
    assert_eq!(status, 202, "{job}");
    assert_eq!(job["total"], 2);
    let d = r
        .discover(|v| v["job"]["running"] == false && v["job"]["done"] == 2)
        .await?;
    assert_eq!(d["job"]["added"], 1, "{d}");
    assert_eq!(d["job"]["not_matched"], json!(["Sample Quartet"]));
    let posts: Vec<Value> = r
        .lidarr
        .lock()
        .unwrap()
        .iter()
        .filter(|(m, p, _)| m == "POST" && p == "/api/v1/artist")
        .map(|(_, _, b)| serde_json::from_str(b).unwrap())
        .collect();
    assert_eq!(posts.len(), 1);
    assert_eq!(
        posts[0],
        json!({
            "artistName": "the example band", "foreignArtistId": BAND, "images": [],
            "qualityProfileId": 2, "metadataProfileId": 3, "rootFolderPath": "/music",
            "monitored": false, "monitorNewItems": "none",
            "addOptions": {"monitor": "none", "searchForMissingAlbums": false}
        })
    );
    Ok(())
}

#[tokio::test]
async fn covers_come_only_from_listed_hosts_within_the_size_cap_and_are_kept() -> TestResult {
    let recent = days_ago_iso(30);
    let r = rig(
        vec![artist(1, "The Example Band", BAND)],
        vec![
            with_cover(
                album(10, COVER_OK, "A", &recent, 1),
                "http://coverartarchive.org/ok.png",
            ),
            with_cover(
                album(11, COVER_BIG, "B", &recent, 1),
                "http://assets.fanart.tv/big.png",
            ),
            with_cover(
                album(12, COVER_EVIL, "C", &recent, 1),
                "http://evil.example.com/x.png",
            ),
        ],
        |_| json!([]),
        json!([]),
        vec![],
    )
    .await?;
    r.discover(library_ready).await?;
    let got = http_get(r.web.addr, &format!("/api/lidarr/cover/{COVER_OK}")).await?;
    assert_eq!(got.status, 200);
    assert!(got.body.starts_with(b"\x89PNG"));
    let hits = r.other.lock().unwrap().len();
    assert_eq!(hits, 1);
    let again = http_get(r.web.addr, &format!("/api/lidarr/cover/{COVER_OK}")).await?;
    assert_eq!(again.status, 200);
    assert_eq!(r.other.lock().unwrap().len(), hits, "kept on disk");
    for id in [COVER_BIG, COVER_EVIL, UNKNOWN_ALBUM, "not-an-id"] {
        let gone = http_get(r.web.addr, &format!("/api/lidarr/cover/{id}")).await?;
        assert_eq!(gone.status, 404, "{id}");
    }
    assert_eq!(
        r.other.lock().unwrap().len(),
        hits + 1,
        "only the oversized one was fetched"
    );
    Ok(())
}

#[tokio::test]
async fn suggestions_merge_musicbrainz_links_and_listenbrainz_with_their_reasons() -> TestResult {
    let rel = |kind: &str, dir: &str, id: &str, name: &str| {
        json!({"type": kind, "direction": dir, "target-type": "artist",
               "artist": {"id": id, "name": name, "disambiguation": ""}})
    };
    let r = rig(
        vec![
            artist(1, "The Example Band", BAND),
            artist(2, "Stranger Danger", STRANGER),
        ],
        vec![],
        |_| json!([]),
        json!([
            {"artist_mbid": STRANGER, "name": "Stranger Danger", "comment": "", "score": 99},
            {"artist_mbid": SUGGESTED, "name": "Brand New", "comment": "band from Leeds", "score": 5},
            {"artist_mbid": SIDE_BAND, "name": "Side Band", "comment": "", "score": 4},
            {"artist_mbid": mbid(77), "name": "Sample Quartet", "comment": "", "score": 3}
        ]),
        vec![
            (
                BAND,
                json!({"relations": [
                    rel("member of band", "backward", MEMBER, "Pat Member"),
                    rel("collaboration", "forward", STRANGER, "Stranger Danger"),
                    {"type": "wikipedia", "target-type": "url", "url": {"resource": "x"}}
                ]}),
            ),
            (
                MEMBER,
                json!({"relations": [
                    rel("member of band", "forward", SIDE_BAND, "Side Band"),
                    rel("member of band", "forward", BAND, "The Example Band")
                ]}),
            ),
        ],
    )
    .await?;
    r.discover(library_ready).await?;
    assert!(r.other.lock().unwrap().is_empty());
    r.settings.set("discover.similar", "on")?;
    r.settings.set("discover.related", "on")?;
    let d = r
        .discover(|v| {
            v["similar"].as_array().is_some_and(|a| {
                a.len() == 3
                    && a.iter()
                        .any(|s| s["reasons"].as_array().map(Vec::len) == Some(2))
            })
        })
        .await?;
    let s = &d["similar"];
    let ids: Vec<&str> = (0..3).filter_map(|i| s[i]["id"].as_str()).collect();
    // Linked and similar; similar only; a member (half a point).
    assert_eq!(ids, [SIDE_BAND, SUGGESTED, MEMBER], "{d}");
    assert_eq!(
        s[0]["reasons"],
        json!([
            "Shares a member with The Example Band (Pat Member)",
            "Similar to The Example Band"
        ])
    );
    assert_eq!(s[1]["reasons"], json!(["Similar to The Example Band"]));
    assert_eq!(s[1]["comment"], "band from Leeds");
    assert_eq!(s[2]["reasons"], json!(["Member of The Example Band"]));
    let asked: Vec<String> = r
        .other
        .lock()
        .unwrap()
        .iter()
        .map(|x| x.1.clone())
        .collect();
    assert!(
        asked
            .iter()
            .any(|t| t.contains(&format!("artist_mbids={BAND}"))
                && t.contains("algorithm=session_based_days_1825"))
    );
    assert!(asked.contains(&format!("/ws/2/artist/{BAND}?inc=artist-rels&fmt=json")));
    assert!(asked.contains(&format!("/ws/2/artist/{MEMBER}?inc=artist-rels&fmt=json")));
    assert!(
        r.dir.join("state/musicbrainz-cache.json").exists(),
        "links kept"
    );
    Ok(())
}

#[tokio::test]
async fn label_mates_join_links_and_similar_artists_in_one_ranking() -> TestResult {
    const LABEL: &str = "66666666-aaaa-4bbb-8ccc-000000000009";
    const MATE: &str = "77777777-aaaa-4bbb-8ccc-000000000001";
    // A collaboration of 30 artists, one of them the band: too big to say anything.
    const MEGA: &str = "77777777-aaaa-4bbb-8ccc-000000000002";
    let crowd: Vec<Value> = (0..30)
        .map(|n| {
            json!({"type": "collaboration", "direction": "backward", "target-type": "artist",
                        "artist": {"id": mbid(200 + n), "name": format!("Artist {n}")}})
        })
        .collect();
    let on_label = |artists: &[(&str, &str)]| {
        json!({"label-info": [{"label": {"id": LABEL, "name": "Sunday Tapes"}}],
               "artist-credit": artists.iter().map(|(i, n)| json!({"artist": {"id": i, "name": n}})).collect::<Vec<_>>()})
    };
    let r = rig(
        vec![artist(1, "The Example Band", BAND)],
        vec![],
        |_| json!([]),
        json!([{"artist_mbid": SIDE_BAND, "name": "Side Band", "comment": "", "score": 4}]),
        vec![
            // Before BAND: this address names BAND too.
            (
                "release?artist=",
                json!({"releases": [on_label(&[]), on_label(&[])]}),
            ),
            (
                "release?label=",
                json!({"release-count": 4, "releases": [
                    on_label(&[(BAND, "The Example Band")]),
                    on_label(&[(MATE, "Label Mate")]),
                    on_label(&[(MATE, "Label Mate")]),
                    on_label(&[(SIDE_BAND, "Side Band")])
                ]}),
            ),
            (
                BAND,
                json!({"relations": [
                    {"type": "collaboration", "direction": "forward",
                     "target-type": "artist", "artist": {"id": SIDE_BAND, "name": "Side Band"}},
                    {"type": "collaboration", "direction": "forward",
                     "target-type": "artist", "artist": {"id": MEGA, "name": "Everyone Together"}}
                ]}),
            ),
            (MEGA, json!({"relations": crowd})),
        ],
    )
    .await?;
    r.discover(library_ready).await?;
    r.settings.set("discover.similar", "on")?;
    r.settings.set("discover.related", "on")?;
    let d = r
        .discover(|v| {
            v["similar"].as_array().is_some_and(|a| {
                a.len() == 2 && a[0]["reasons"].as_array().map(Vec::len) == Some(3)
            })
        })
        .await?;
    let s = &d["similar"];
    assert!(!d.to_string().contains("Everyone Together"), "{d}");
    // Linked, on the same label and similar; then on the same label only.
    assert_eq!(s[0]["id"], SIDE_BAND, "{d}");
    assert_eq!(
        s[0]["reasons"],
        json!([
            "Collaboration with The Example Band",
            "On Sunday Tapes with The Example Band",
            "Similar to The Example Band"
        ])
    );
    assert_eq!(s[1]["id"], MATE);
    assert_eq!(
        s[1]["reasons"],
        json!(["On Sunday Tapes with The Example Band"])
    );
    let asked: Vec<String> = r
        .other
        .lock()
        .unwrap()
        .iter()
        .map(|x| x.1.clone())
        .collect();
    assert!(
        asked
            .iter()
            .any(|t| t.starts_with(&format!("/ws/2/release?artist={BAND}&inc=labels"))),
        "{asked:?}"
    );
    Ok(())
}

#[tokio::test]
async fn a_labels_albums_and_eps_come_newest_first_saying_what_the_user_has() -> TestResult {
    const LABEL: &str = "66666666-aaaa-4bbb-8ccc-000000000007";
    let (quartet, newcomer) = (mbid(77), mbid(78));
    let (night, fresh, known, single, various) = (mbid(81), mbid(82), mbid(83), mbid(84), mbid(85));
    let release = |group: &str, title: &str, kind: &str, date: &str, artist: (&str, &str)| {
        json!({"label-info": [{"label": {"id": LABEL, "name": "Sunday Tapes"}}],
               "release-group": {"id": group, "title": title, "primary-type": kind,
                                 "first-release-date": date},
               "artist-credit": [{"artist": {"id": artist.0, "name": artist.1}}]})
    };
    let mut asked = album(5, &known, "Known", "2021-03-01", 1);
    asked["monitored"] = json!(true);
    let r = rig(
        vec![artist(1, "The Example Band", BAND)],
        vec![asked],
        |_| json!([]),
        json!([]),
        vec![
            (
                "label/?query=",
                json!({"labels": [{"id": LABEL, "name": "Sunday Tapes", "score": 100}]}),
            ),
            (
                "release?label=",
                json!({"release-count": 6, "releases": [
                    release(&night, "Night Trains", "Album", "2019", (&quartet, "Sample Quartet")),
                    release(&fresh, "Fresh One", "EP", "2024-05", (&newcomer, "Newcomer")),
                    release(&known, "Known", "Album", "2021-03-01", (BAND, "The Example Band")),
                    release(&fresh, "Fresh One", "EP", "2024-05", (&newcomer, "Newcomer")),
                    release(&single, "A Single", "Single", "2025", (&newcomer, "Newcomer")),
                    release(&various, "Sampler", "Album", "2025",
                            ("89ad4ac3-39f7-470e-963a-56509c546377", "Various Artists"))
                ]}),
            ),
        ],
    )
    .await?;
    r.discover(library_ready).await?;

    // Before the label is read, a search names it without counts.
    let (_, l) = r.get("/api/lidarr/labels?q=sunday%20tapes").await?;
    assert_eq!(l["labels"][0]["releases"], Value::Null, "{l}");

    let (status, p) = r
        .get(&format!("/api/lidarr/label/{LABEL}/releases"))
        .await?;
    assert_eq!(status, 200, "{p}");
    let rows: Vec<(String, String, String)> = p["releases"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| {
            (
                x["title"].as_str().unwrap_or_default().to_owned(),
                x["kind"].as_str().unwrap_or_default().to_owned(),
                x["presence"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    let row = |t: &str, k: &str, p: &str| (t.to_owned(), k.to_owned(), p.to_owned());
    assert_eq!(
        rows,
        [
            row("Fresh One", "ep", "new"),
            row("Known", "album", "requested"),
            row("Night Trains", "album", "in_library"),
        ]
    );
    assert_eq!(p["releases"][0]["artist_id"], newcomer.as_str());
    assert_eq!(p["releases"][0]["year"], 2024);
    assert_eq!(
        (p["page"].as_u64(), p["pages"].as_u64(), p["total"].as_u64()),
        (Some(0), Some(1), Some(3))
    );
    // A page past the end is the last one.
    assert_eq!(
        r.get(&format!("/api/lidarr/label/{LABEL}/releases?page=9"))
            .await?
            .1["page"],
        0
    );
    assert_eq!(r.get("/api/lidarr/label/nope/releases").await?.0, 422);

    // One browse: MusicBrainz has no more releases than that.
    let browses = r
        .other
        .lock()
        .unwrap()
        .iter()
        .filter(|x| x.1.starts_with("/ws/2/release?label="))
        .count();
    assert_eq!(browses, 1);

    let (_, d) = r.get(&format!("/api/lidarr/label/{LABEL}")).await?;
    assert_eq!(
        (d["artist_count"].as_u64(), d["releases"].as_u64()),
        (Some(3), Some(6)),
        "{d}"
    );
    let (_, l) = r.get("/api/lidarr/labels?q=sunday%20tapes").await?;
    assert_eq!(
        (
            l["labels"][0]["artists"].as_u64(),
            l["labels"][0]["releases"].as_u64()
        ),
        (Some(3), Some(6)),
        "{l}"
    );
    Ok(())
}

#[tokio::test]
async fn projects_and_labels_come_from_musicbrainz_saying_what_the_user_has() -> TestResult {
    const PERSON: &str = "55555555-aaaa-4bbb-8ccc-000000000001";
    const ALIAS: &str = "55555555-aaaa-4bbb-8ccc-000000000002";
    const LABEL: &str = "66666666-aaaa-4bbb-8ccc-000000000001";
    let rel = |kind: &str, dir: &str, id: &str, name: &str| {
        json!({"type": kind, "direction": dir, "target-type": "artist",
               "artist": {"id": id, "name": name}})
    };
    let quartet = mbid(77);
    let release = |artists: &[(&str, &str)]| {
        json!({"label-info": [{"label": {"id": LABEL, "name": "Sunday Tapes"}}],
               "artist-credit": artists.iter().map(|(i, n)| json!({"artist": {"id": i, "name": n}})).collect::<Vec<_>>()})
    };
    let r = rig(
        vec![artist(1, "The Example Band", BAND)],
        vec![],
        |_| json!([]),
        json!([]),
        vec![
            (
                PERSON,
                json!({"relations": [
                    rel("member of band", "forward", BAND, "The Example Band"),
                    rel("is person", "forward", ALIAS, "Ann Alias"),
                    rel("instrumental supporting musician", "forward", STRANGER, "Someone Else")
                ]}),
            ),
            (
                "label/?query=",
                json!({"labels": [
                    {"id": mbid(5), "name": "Sunday Tapes Records", "score": 100},
                    {"id": LABEL, "name": "Sunday Tapes", "score": 70, "type": "Original Production"},
                    {"id": mbid(6), "name": "Unrelated", "score": 30}
                ]}),
            ),
            (
                "release?label=",
                json!({"release-count": 3, "releases": [
                    release(&[(&quartet, "Sample Quartet")]),
                    release(&[(&quartet, "Sample Quartet"), (ALIAS, "Ann Alias")]),
                    release(&[("89ad4ac3-39f7-470e-963a-56509c546377", "Various Artists")])
                ]}),
            ),
        ],
    )
    .await?;
    r.discover(library_ready).await?;

    let (status, p) = r.get(&format!("/api/lidarr/projects/{PERSON}")).await?;
    assert_eq!(status, 200, "{p}");
    assert_eq!(
        p["projects"],
        json!([
            {"id": ALIAS, "name": "Ann Alias", "note": "Alias", "in_library": false, "in_lidarr": false},
            {"id": BAND, "name": "The Example Band", "note": "Band", "in_library": true, "in_lidarr": true}
        ])
    );
    assert_eq!(r.get("/api/lidarr/projects/nope").await?.0, 422);

    // One word typed for two: the label is still found, named first.
    let (status, l) = r.get("/api/lidarr/labels?q=sundaytapes").await?;
    assert_eq!(status, 200, "{l}");
    let names: Vec<&str> = l["labels"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|x| x["name"].as_str())
        .collect();
    assert_eq!(names, ["Sunday Tapes", "Sunday Tapes Records"]);
    let asked: Vec<String> = r
        .other
        .lock()
        .unwrap()
        .iter()
        .map(|x| x.1.clone())
        .collect();
    let search = asked
        .iter()
        .find(|t| t.starts_with("/ws/2/label/"))
        .unwrap();
    assert!(search.contains("sunday%20tapes"), "{search}");
    assert_eq!(r.get("/api/lidarr/labels?q=x").await?.0, 422);
    // The same words, typed apart or together, are answered from memory for an hour.
    let searches = |r: &Rig| {
        r.other
            .lock()
            .unwrap()
            .iter()
            .filter(|x| x.1.starts_with("/ws/2/label/"))
            .count()
    };
    let before = searches(&r);
    assert_eq!(r.get("/api/lidarr/labels?q=Sunday%20Tapes").await?.0, 200);
    assert_eq!(r.get("/api/lidarr/labels?q=sundaytapes").await?.1, l);
    assert_eq!(searches(&r), before);

    let (status, d) = r.get(&format!("/api/lidarr/label/{LABEL}")).await?;
    assert_eq!(status, 200, "{d}");
    assert_eq!(d["name"], "Sunday Tapes");
    assert_eq!(
        d["artists"],
        json!([
            {"id": mbid(77), "name": "Sample Quartet", "note": "2 releases", "in_library": true, "in_lidarr": false},
            {"id": ALIAS, "name": "Ann Alias", "note": "1 release", "in_library": false, "in_lidarr": false}
        ])
    );
    // Asked once: the second time comes from the cache.
    let before = r.other.lock().unwrap().len();
    assert_eq!(r.get(&format!("/api/lidarr/label/{LABEL}")).await?.0, 200);
    assert_eq!(
        r.get(&format!("/api/lidarr/projects/{PERSON}")).await?.0,
        200
    );
    assert_eq!(r.other.lock().unwrap().len(), before);
    Ok(())
}
