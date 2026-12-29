use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tonearm::web::admin::AdminToken;
use tonearm::web::server::{WebConfig, router};

use crate::TestResult;
use crate::app::Error;
use crate::support::{Harness, TempDir, fixture_assets, harness_tuned, http_request_within};

const PATIENCE: Duration = Duration::from_secs(20);
const FOREIGN: &str = "http://evil.example";
const SAME: &str = "http://localhost";
const ORIGIN_REFUSED: &str = "origin not allowed";
const NOT_JSON: &str = "Content-Type must be application/json";
const NOT_AN_IMAGE: &str = "upload a JPEG, PNG or WebP image";
const LOOKUP: &str =
    "Looking up an address needs a paired device: open the pairing link on this device first.";

const REQUESTS: &str = "requests need";
const COVERS: &str = "covers need";
const IMPORT: &str = "importing needs";
const TIDY: &str = "tag and file name changes need";
const DUPLICATES: &str = "duplicate changes need";
const TRASH: &str = "trash changes need";
const HOST: &str = "folder and audio output changes need";
const LIBRARY_LIST: &str = "saving the library list needs";
const PODCASTS: &str = "podcasts need";

const ALBUM: &str = "a1";
const MB: &str = "0f3a1c64-1f0a-4b8e-9a52-6f0f3e1d2c11";

#[derive(Clone, Copy)]
enum Guard {
    Open,
    Origin,
    Paired(&'static str),
    PairedForAnAddress,
}

#[derive(Clone, Copy)]
enum Body {
    Nothing,
    Json(&'static str),
    Raw(&'static str, &'static str),
}

struct Row {
    method: &'static str,
    route: &'static str,
    path: String,
    guard: Guard,
    body: Body,
    allowed: u16,
}

const KEY_BODY: &str = concat!(
    r#"{"key":""#,
    "01234567",
    "89abcdef",
    "01234567",
    "89abcdef",
    r#""}"#
);

fn row(
    method: &'static str,
    route: &'static str,
    path: impl Into<String>,
    guard: Guard,
    body: Body,
    allowed: u16,
) -> Row {
    Row {
        method,
        route,
        path: path.into(),
        guard,
        body,
        allowed,
    }
}

fn get(route: &'static str, path: impl Into<String>, guard: Guard, allowed: u16) -> Row {
    row("GET", route, path, guard, Body::Nothing, allowed)
}

fn post(
    route: &'static str,
    path: impl Into<String>,
    guard: Guard,
    body: Body,
    allowed: u16,
) -> Row {
    row("POST", route, path, guard, body, allowed)
}

fn open_routes() -> Vec<Row> {
    use Guard::Open;
    let mut rows = vec![
        get("/api/health", "/api/health", Open, 200),
        get("/api/outputs", "/api/outputs", Open, 200),
        get("/api/radio/logo/{id}", "/api/radio/logo/1", Open, 404),
        get(
            "/api/library/index/{hash}",
            "/api/library/index/00",
            Open,
            404,
        ),
        get("/api/library/album/{id}", "/api/library/album/1", Open, 404),
        get(
            "/api/library/album/{id}/check",
            "/api/library/album/1/check",
            Open,
            404,
        ),
        get("/api/library/search", "/api/library/search?q=ab", Open, 404),
        get("/api/library/track", "/api/library/track?uri=a", Open, 404),
        get(
            "/api/playlists/tracks",
            "/api/playlists/tracks?name=a",
            Open,
            404,
        ),
        get(
            "/api/cover/{album}/{size}/{v}",
            "/api/cover/1/64/a",
            Open,
            404,
        ),
        get("/api/waveform", "/api/waveform?uri=a.flac", Open, 404),
        get(
            "/api/artist/{id}/{size}/{v}",
            "/api/artist/1/64/a",
            Open,
            404,
        ),
        get("/api/artists/pictures", "/api/artists/pictures", Open, 200),
        get("/api/covers", "/api/covers", Open, 200),
        get("/api/covers/keys", "/api/covers/keys", Open, 200),
        get(
            "/api/covers/candidate/{id}",
            "/api/covers/candidate/a1",
            Open,
            404,
        ),
        get(
            "/api/covers/album/{id}",
            format!("/api/covers/album/{ALBUM}"),
            Open,
            404,
        ),
        get(
            "/api/covers/album/{id}/search",
            format!("/api/covers/album/{ALBUM}/search"),
            Open,
            404,
        ),
        get("/api/lidarr", "/api/lidarr", Open, 200),
        get("/api/tidy", "/api/tidy", Open, 503),
        get("/api/tidy/album/{id}", "/api/tidy/album/a1", Open, 503),
        get("/api/tidy/artists", "/api/tidy/artists", Open, 503),
        get("/api/tidy/names", "/api/tidy/names", Open, 503),
        get("/api/tidy/names/{id}", "/api/tidy/names/a1", Open, 503),
        get("/api/tidy/lidarr", "/api/tidy/lidarr", Open, 200),
        get("/api/tidy/work", "/api/tidy/work", Open, 200),
        get("/api/tidy/log", "/api/tidy/log", Open, 200),
        get("/api/tidy/batches", "/api/tidy/batches?before=1", Open, 200),
        get("/api/tidy/batch/{id}", "/api/tidy/batch/1", Open, 404),
        get("/api/duplicates", "/api/duplicates", Open, 200),
        get(
            "/api/duplicates/flagged",
            "/api/duplicates/flagged",
            Open,
            200,
        ),
        get("/api/ratings/list", "/api/ratings/list", Open, 200),
        get("/api/ratings/export", "/api/ratings/export", Open, 200),
        get("/api/trash", "/api/trash", Open, 200),
        get(
            "/api/trash/preview/{album}",
            "/api/trash/preview/1",
            Open,
            200,
        ),
        get("/api/host", "/api/host", Open, 200),
        get(
            "/api/updates/notes/{version}",
            "/api/updates/notes/1.0.0",
            Open,
            404,
        ),
    ];
    rows.extend(origin_routes());
    rows
}

fn origin_routes() -> Vec<Row> {
    use Body::{Json, Nothing};
    use Guard::{Origin, PairedForAnAddress};
    vec![
        get("/ws", "/ws", Origin, 101),
        get("/api/admin", "/api/admin", Origin, 200),
        get("/api/library-list", "/api/library-list", Origin, 200),
        get("/api/music-map", "/api/music-map", Origin, 200),
        post(
            "/api/admin/pair",
            "/api/admin/pair",
            Origin,
            Json(r#"{"token":"7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c7c"}"#),
            200,
        ),
        post(
            "/api/admin/unpair",
            "/api/admin/unpair",
            Origin,
            Nothing,
            200,
        ),
        get("/api/radio/search", "/api/radio/search?q=jazz", Origin, 502),
        get("/api/radio/filters", "/api/radio/filters", Origin, 502),
        get(
            "/api/radio/search",
            "/api/radio/search?q=http%3A%2F%2F127.0.0.1%2Fa",
            PairedForAnAddress,
            422,
        ),
    ]
}

fn radio_and_cover_routes() -> Vec<Row> {
    use Body::{Json, Nothing, Raw};
    use Guard::Paired;
    let album = |tail: &str| format!("/api/covers/album/{ALBUM}/{tail}");
    vec![
        post(
            "/api/radio/import/mympd",
            "/api/radio/import/mympd?name=a.m3u",
            Paired(IMPORT),
            Raw("audio/x-mpegurl", "http://192.0.2.1/a.mp3\n"),
            200,
        ),
        post(
            "/api/radio/import/commit",
            "/api/radio/import/commit",
            Paired(IMPORT),
            Json(r#"{"stations":[]}"#),
            200,
        ),
        post(
            "/api/covers/keys",
            "/api/covers/keys",
            Paired(COVERS),
            Json("{}"),
            200,
        ),
        post(
            "/api/covers/bulk",
            "/api/covers/bulk",
            Paired(COVERS),
            Json(r#"{"action":"approve","albums":[]}"#),
            204,
        ),
        post(
            "/api/covers/album/{id}/search",
            album("search"),
            Paired(COVERS),
            Json("{}"),
            404,
        ),
        post(
            "/api/covers/album/{id}/url",
            album("url"),
            Paired(COVERS),
            Json(r#"{"url":"http://127.0.0.1/a.jpg"}"#),
            404,
        ),
        post(
            "/api/covers/album/{id}/upload",
            album("upload"),
            Paired(COVERS),
            Raw("image/png", "not a picture"),
            404,
        ),
        post(
            "/api/covers/album/{id}/save",
            album("save"),
            Paired(COVERS),
            Json(r#"{"candidate":"0000000000000000"}"#),
            404,
        ),
        post(
            "/api/covers/album/{id}/undo",
            album("undo"),
            Paired(COVERS),
            Nothing,
            404,
        ),
        post(
            "/api/covers/album/{id}/mark",
            album("mark"),
            Paired(COVERS),
            Json(r#"{"mark":"wanted"}"#),
            404,
        ),
    ]
}

fn lidarr_routes() -> Vec<Row> {
    use Body::{Json, Nothing};
    let gate = Guard::Paired(REQUESTS);
    let read = |route: &'static str, path: String, allowed| get(route, path, gate, allowed);
    let write =
        |route: &'static str, path: &str, body, allowed| post(route, path, gate, body, allowed);
    let follow = r#"{"id":"0f3a1c64-1f0a-4b8e-9a52-6f0f3e1d2c11"}"#;
    vec![
        write("/api/lidarr/key", "/api/lidarr/key", Json(KEY_BODY), 204),
        write("/api/lidarr/test", "/api/lidarr/test", Nothing, 200),
        read("/api/lidarr/options", "/api/lidarr/options".into(), 409),
        read("/api/lidarr/search", "/api/lidarr/search?q=a".into(), 409),
        read(
            "/api/lidarr/artist/{id}",
            format!("/api/lidarr/artist/{MB}"),
            409,
        ),
        write(
            "/api/lidarr/artist/{id}/add",
            &format!("/api/lidarr/artist/{MB}/add"),
            Nothing,
            409,
        ),
        read(
            "/api/lidarr/projects/{id}",
            format!("/api/lidarr/projects/{MB}"),
            502,
        ),
        read("/api/lidarr/labels", "/api/lidarr/labels?q=a".into(), 422),
        read(
            "/api/lidarr/label/{id}",
            format!("/api/lidarr/label/{MB}"),
            502,
        ),
        read(
            "/api/lidarr/label/{id}/releases",
            format!("/api/lidarr/label/{MB}/releases"),
            502,
        ),
        read("/api/lidarr/discover", "/api/lidarr/discover".into(), 409),
        write(
            "/api/lidarr/discover/add-artists",
            "/api/lidarr/discover/add-artists",
            Nothing,
            409,
        ),
        read(
            "/api/lidarr/cover/{id}",
            format!("/api/lidarr/cover/{MB}"),
            404,
        ),
        write(
            "/api/lidarr/request",
            "/api/lidarr/request",
            Json(
                r#"{"kind":"album","artist":"0f3a1c64-1f0a-4b8e-9a52-6f0f3e1d2c11","album":"0f3a1c64-1f0a-4b8e-9a52-6f0f3e1d2c11"}"#,
            ),
            409,
        ),
        write("/api/lidarr/retry", "/api/lidarr/retry", Json(follow), 422),
        read("/api/lidarr/why", "/api/lidarr/why".into(), 200),
        read(
            "/api/lidarr/complete/{album}",
            "/api/lidarr/complete/1".into(),
            422,
        ),
        read(
            "/api/lidarr/releases/{id}",
            format!("/api/lidarr/releases/{MB}"),
            422,
        ),
        write(
            "/api/lidarr/grab",
            "/api/lidarr/grab",
            Json(r#"{"id":"a","guid":"b","indexer_id":1}"#),
            422,
        ),
        write(
            "/api/lidarr/blocklist",
            "/api/lidarr/blocklist",
            Json(follow),
            422,
        ),
        write(
            "/api/lidarr/link",
            "/api/lidarr/link",
            Json(r#"{"kind":"torrent","id":"a","url":"magnet:?xt=a","format":"flac"}"#),
            422,
        ),
        write(
            "/api/lidarr/slskd-key",
            "/api/lidarr/slskd-key",
            Json(KEY_BODY),
            204,
        ),
        write(
            "/api/lidarr/dismiss",
            "/api/lidarr/dismiss",
            Json(follow),
            422,
        ),
    ]
}

fn file_routes() -> Vec<Row> {
    use Body::{Json, Nothing};
    let tidy = |route: &'static str, path: &str, body, allowed| {
        post(route, path, Guard::Paired(TIDY), body, allowed)
    };
    let dup = |route: &'static str, body, allowed| {
        post(route, route, Guard::Paired(DUPLICATES), body, allowed)
    };
    let trash = |route: &'static str, body, allowed| {
        post(route, route, Guard::Paired(TRASH), body, allowed)
    };
    let host =
        |route: &'static str, body, allowed| post(route, route, Guard::Paired(HOST), body, allowed);
    vec![
        tidy(
            "/api/tidy/lookup",
            "/api/tidy/lookup",
            Json(r#"{"action":"cancel"}"#),
            204,
        ),
        tidy(
            "/api/tidy/album/{id}/search",
            "/api/tidy/album/a1/search",
            Nothing,
            409,
        ),
        tidy(
            "/api/tidy/lidarr/apply",
            "/api/tidy/lidarr/apply",
            Nothing,
            502,
        ),
        tidy(
            "/api/tidy/album/{id}/apply",
            "/api/tidy/album/a1/apply",
            Json(r#"{"version":"1","candidate":0}"#),
            503,
        ),
        tidy(
            "/api/tidy/apply-confident",
            "/api/tidy/apply-confident",
            Json(r#"{"albums":[]}"#),
            503,
        ),
        tidy(
            "/api/tidy/artists/lookup",
            "/api/tidy/artists/lookup",
            Json(r#"{"action":"cancel"}"#),
            204,
        ),
        tidy(
            "/api/tidy/artists/link",
            "/api/tidy/artists/link",
            Json(r#"{"artists":[]}"#),
            503,
        ),
        tidy(
            "/api/tidy/set",
            "/api/tidy/set",
            Json(r#"{"albums":["a1"],"field":"Genre","value":"Folk"}"#),
            503,
        ),
        tidy(
            "/api/tidy/spelling",
            "/api/tidy/spelling",
            Json(r#"{"name":"a"}"#),
            503,
        ),
        tidy(
            "/api/tidy/spellings",
            "/api/tidy/spellings",
            Json(r#"{"names":[]}"#),
            503,
        ),
        tidy(
            "/api/tidy/tags",
            "/api/tidy/tags",
            Json(r#"{"files":[]}"#),
            503,
        ),
        tidy(
            "/api/tidy/edit",
            "/api/tidy/edit",
            Json(r#"{"changes":[]}"#),
            409,
        ),
        tidy(
            "/api/tidy/rename",
            "/api/tidy/rename",
            Json(r#"{"album":null}"#),
            503,
        ),
        tidy(
            "/api/tidy/batch/{id}/undo",
            "/api/tidy/batch/1/undo",
            Nothing,
            404,
        ),
        tidy(
            "/api/tidy/run/{id}/undo",
            "/api/tidy/run/1/undo",
            Nothing,
            404,
        ),
        tidy("/api/tidy/stop", "/api/tidy/stop", Nothing, 409),
        tidy("/api/tidy/retry", "/api/tidy/retry", Nothing, 409),
        dup("/api/duplicates/flag", Json(r#"{"paths":["a.flac"]}"#), 200),
        dup(
            "/api/duplicates/unflag",
            Json(r#"{"paths":["a.flac"]}"#),
            200,
        ),
        dup("/api/duplicates/dismiss", Json(r#"{"id":"a"}"#), 409),
        dup("/api/duplicates/set-aside", Json(r#"{"paths":[]}"#), 409),
        dup("/api/duplicates/fix", Json(r#"{"aside":[]}"#), 409),
        trash("/api/trash/remove", Json(r#"{"album":1}"#), 409),
        trash("/api/trash/restore", Json(r#"{"id":1}"#), 409),
        trash("/api/trash/restore-many", Json(r#"{"ids":[1]}"#), 202),
        trash("/api/trash/empty", Json(r#"{"id":1}"#), 202),
        trash("/api/trash/stop", Nothing, 204),
        trash("/api/trash/retry", Nothing, 409),
        trash("/api/trash/ghost/delete", Json(r#"{"name":"a"}"#), 409),
        host("/api/host/test", Json(r#"{"path":"/a"}"#), 202),
        host("/api/host/folder", Json(r#"{"path":"/a"}"#), 422),
        host("/api/host/output", Json(r#"{"kind":"null"}"#), 422),
        host("/api/host/refresh", Nothing, 422),
        post(
            "/api/library-list/save",
            "/api/library-list/save",
            Guard::Paired(LIBRARY_LIST),
            Nothing,
            503,
        ),
    ]
}

fn podcast_routes() -> Vec<Row> {
    use Body::Json;
    use Guard::{Open, Origin, Paired};
    let episode = r#"{"feed_id":1,"id":"0123456789abcdef"}"#;
    vec![
        get("/api/podcasts", "/api/podcasts", Open, 200),
        get("/api/podcasts/keys", "/api/podcasts/keys", Open, 200),
        get(
            "/api/podcasts/search",
            "/api/podcasts/search?q=a",
            Origin,
            200,
        ),
        get(
            "/api/podcasts/episodes",
            "/api/podcasts/episodes?feed=1",
            Origin,
            404,
        ),
        get("/api/podcasts/browse", "/api/podcasts/browse", Origin, 200),
        get(
            "/podcast-audio/{feed}/{id}",
            "/podcast-audio/1/0123456789abcdef",
            Open,
            403,
        ),
        get(
            "/api/podcasts/discover",
            "/api/podcasts/discover?kind=trending",
            Origin,
            200,
        ),
        get(
            "/api/podcasts/discover/categories",
            "/api/podcasts/discover/categories",
            Origin,
            200,
        ),
        post(
            "/api/podcasts/keys",
            "/api/podcasts/keys",
            Paired(PODCASTS),
            Json("{}"),
            200,
        ),
        post(
            "/api/podcasts/subscribe",
            "/api/podcasts/subscribe",
            Paired(PODCASTS),
            Json(r#"{"feed_id":1}"#),
            409,
        ),
        post(
            "/api/podcasts/unsubscribe",
            "/api/podcasts/unsubscribe",
            Paired(PODCASTS),
            Json(r#"{"feed_id":1}"#),
            404,
        ),
        post(
            "/api/podcasts/download",
            "/api/podcasts/download",
            Paired(PODCASTS),
            Json(episode),
            404,
        ),
        post(
            "/api/podcasts/remove-download",
            "/api/podcasts/remove-download",
            Paired(PODCASTS),
            Json(episode),
            404,
        ),
        post(
            "/api/podcasts/play",
            "/api/podcasts/play",
            Paired(PODCASTS),
            Json(episode),
            503,
        ),
    ]
}

fn table() -> Vec<Row> {
    let mut rows = open_routes();
    rows.extend(podcast_routes());
    rows.extend(radio_and_cover_routes());
    rows.extend(lidarr_routes());
    rows.extend(file_routes());
    rows
}

fn config(dir: &TempDir) -> impl FnOnce(&mut WebConfig) {
    let music = dir.join("music");
    let state = dir.join("state");
    move |c| {
        c.music_root = music;
        c.state_dir = Some(state);
        c.cover_sources = false;
        c.directory_url = "http://127.0.0.1:1".to_owned();
        c.musicbrainz_mirror = "http://127.0.0.1:1".to_owned();
        c.listenbrainz_url = Some("http://127.0.0.1:1".to_owned());
        c.request_timeout = PATIENCE;
    }
}

fn secret() -> String {
    "7c".repeat(32)
}

async fn serve(dir: &TempDir) -> Result<Harness, Error> {
    std::fs::create_dir_all(dir.join("music"))?;
    std::fs::create_dir_all(dir.join("state"))?;
    let h = harness_tuned(AdminToken::parse(&secret()), fixture_assets(), config(dir)).await?;
    startup_check_over(&h).await?;
    Ok(h)
}

async fn startup_check_over(h: &Harness) -> Result<(), Error> {
    let started = Instant::now();
    loop {
        let r = http_request_within(PATIENCE, h.addr, "GET", "/api/trash", &[], None).await?;
        let trash: serde_json::Value = serde_json::from_slice(&r.body)?;
        if trash["job"]["running"] == false {
            return Ok(());
        }
        if started.elapsed() > PATIENCE {
            return Err(format!("the startup trash check never ended: {trash}").into());
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[derive(Clone, Copy)]
enum As {
    Unpaired,
    UnpairedInPlainText,
    Foreign,
    PlainText,
    Allowed,
}

async fn answer(h: &Harness, row: &Row, who: As) -> Result<(u16, String), Error> {
    let bearer = format!("Bearer {}", secret());
    let (origin, paired) = match who {
        As::Unpaired | As::UnpairedInPlainText => (SAME, false),
        As::Foreign => (FOREIGN, true),
        As::PlainText | As::Allowed => (SAME, true),
    };
    let plain = matches!(who, As::UnpairedInPlainText | As::PlainText);
    if row.route == "/ws" {
        let mut req = format!("ws://{}/ws", h.addr).into_client_request()?;
        req.headers_mut().insert("origin", origin.parse()?);
        req.headers_mut().insert("host", "localhost".parse()?);
        if paired {
            req.headers_mut().insert("authorization", bearer.parse()?);
        }
        let status = match tokio::time::timeout(PATIENCE, connect_async(req)).await? {
            Ok((_, resp)) => resp.status().as_u16(),
            Err(WsError::Http(resp)) => resp.status().as_u16(),
            Err(e) => return Err(e.into()),
        };
        return Ok((status, String::new()));
    }
    let mut headers = vec![("Origin", origin)];
    if paired {
        headers.push(("Authorization", bearer.as_str()));
    }
    let body = match row.body {
        Body::Nothing => None,
        Body::Json(text) => {
            let kind = if plain {
                "text/plain"
            } else {
                "application/json"
            };
            headers.push(("Content-Type", kind));
            Some(text)
        }
        Body::Raw(kind, text) => {
            headers.push(("Content-Type", if plain { "text/plain" } else { kind }));
            Some(text)
        }
    };
    let r = http_request_within(
        PATIENCE,
        h.addr,
        row.method,
        &row.path,
        &headers,
        body.map(str::as_bytes),
    )
    .await?;
    Ok((r.status, String::from_utf8_lossy(&r.body).into_owned()))
}

fn refusal(needs: &str) -> String {
    format!("{needs} a paired device: open the pairing link on this device first")
}

fn expected(row: &Row, who: As) -> Option<(u16, Option<String>)> {
    let open = Some((row.allowed, None));
    let origin = Some((403, (row.route != "/ws").then(|| ORIGIN_REFUSED.to_owned())));
    let typed = match row.body {
        Body::Json(_) => Some((415, Some(NOT_JSON.to_owned()))),
        Body::Raw(kind, _) if kind.starts_with("image/") => {
            Some((415, Some(NOT_AN_IMAGE.to_owned())))
        }
        _ => None,
    };
    match (who, row.guard) {
        (As::Allowed, _) | (As::Unpaired, Guard::Open | Guard::Origin) => open,
        (As::Foreign, Guard::Open) => open,
        (As::Foreign, _) => origin,
        (As::UnpairedInPlainText, _) if matches!(row.body, Body::Nothing) => None,
        (As::Unpaired | As::UnpairedInPlainText, Guard::Paired(needs)) => {
            Some((403, Some(refusal(needs))))
        }
        (As::Unpaired, Guard::PairedForAnAddress) => Some((403, Some(LOOKUP.to_owned()))),
        (As::UnpairedInPlainText, _) => None,
        (As::PlainText, _) => typed,
    }
}

#[tokio::test]
async fn every_route_answers_each_caller_as_listed() -> TestResult {
    let who = [
        (As::Unpaired, "unpaired"),
        (As::UnpairedInPlainText, "unpaired, plain text"),
        (As::Foreign, "another site"),
        (As::PlainText, "plain text"),
        (As::Allowed, "allowed"),
    ];
    let rows = table();
    let mut wrong = Vec::new();
    let mut examined = 0;
    for row in &rows {
        let dir = TempDir::new("guard-gate")?;
        let h = serve(&dir).await?;
        for (caller, name) in who {
            let Some((status, text)) = expected(row, caller) else {
                continue;
            };
            let (got, body) = answer(&h, row, caller).await?;
            examined += 1;
            if got != status || text.as_ref().is_some_and(|t| *t != body) {
                wrong.push(format!(
                    "{} {} as {name}: expected {status}, got {got} {}",
                    row.method,
                    row.path,
                    body.chars().take(150).collect::<String>()
                ));
            }
        }
    }
    println!("{} rows, {examined} answers examined", rows.len());
    assert!(
        wrong.is_empty(),
        "the gate answers differently:\n{}",
        wrong.join("\n")
    );
    Ok(())
}

fn registered_paths(debug: &str) -> Result<Vec<String>, Error> {
    let (_, mut rest) = debug
        .split_once("Node { paths: {")
        .ok_or("the router no longer prints its paths")?;
    let mut paths = Vec::new();
    while rest.starts_with("RouteId(") {
        let (_, after) = rest.split_once('"').ok_or("a path without a start")?;
        let (path, after) = after.split_once('"').ok_or("a path without an end")?;
        paths.push(path.to_owned());
        rest = after.strip_prefix(", ").unwrap_or(after);
    }
    if !rest.starts_with('}') {
        return Err("the router's paths were not all read".into());
    }
    Ok(paths)
}

fn concrete(route: &str) -> String {
    route
        .split('/')
        .map(|part| if part.starts_with('{') { "1" } else { part })
        .collect::<Vec<_>>()
        .join("/")
}

#[tokio::test]
async fn every_route_of_the_router_is_listed() -> TestResult {
    let dir = TempDir::new("guard-routes")?;
    let h = serve(&dir).await?;
    let mut cfg = WebConfig::default();
    config(&dir)(&mut cfg);
    let paths = registered_paths(&format!("{:?}", router(cfg, fixture_assets())))?;
    let mut registered = BTreeSet::new();
    for path in &paths {
        let r = http_request_within(PATIENCE, h.addr, "PROBE", &concrete(path), &[], None).await?;
        let allow = r.header("allow").unwrap_or_default();
        if r.status != 405 || allow.is_empty() {
            return Err(format!("{path}: no list of methods ({} {allow})", r.status).into());
        }
        registered.extend(
            allow
                .split(',')
                .map(str::trim)
                .filter(|m| *m != "HEAD")
                .map(|m| format!("{m} {path}")),
        );
    }
    let listed: BTreeSet<String> = table()
        .iter()
        .map(|r| format!("{} {}", r.method, r.route))
        .collect();
    println!(
        "{} routes registered, {} listed",
        registered.len(),
        listed.len()
    );
    let new: Vec<&String> = registered.difference(&listed).collect();
    let gone: Vec<&String> = listed.difference(&registered).collect();
    assert!(
        new.is_empty() && gone.is_empty(),
        "list in tests/guards/gate.rs what each caller is answered: {new:?}; \
         listed and not registered: {gone:?}"
    );
    Ok(())
}
