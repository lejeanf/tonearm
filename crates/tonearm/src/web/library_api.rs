//! The library over HTTP (reads only; playing goes through the WebSocket commands). Answers
//! named by the current index hash or picture version are immutable (docs/ARCHITECTURE.md,
//! "Library HTTP caching").

use std::io::Read as _;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use tonearm_proto::library::{
    ArtistPictures, MAX_QUERY_CHARS, MAX_TRACK_HITS, TrackHit, TrackHits,
};

use super::guard::no_store;
use super::server::AppState;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn not_found() -> Response {
    no_store(StatusCode::NOT_FOUND.into_response())
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|e| {
            let mut parts = e.split(';');
            let name = parts.next().unwrap_or("").trim();
            let refused = parts.any(|p| {
                let p = p.trim().replace(' ', "");
                p == "q=0" || p == "q=0.0" || p == "q=0.00" || p == "q=0.000"
            });
            name.eq_ignore_ascii_case("gzip") && !refused
        })
}

/// One query parameter, percent-decoded (`+` is a space), control characters dropped.
pub(super) fn query_param(uri: &Uri, name: &str) -> Option<String> {
    let raw = uri.query()?.split('&').find_map(|kv| {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        (k == name).then_some(v)
    })?;
    let mut bytes = Vec::with_capacity(raw.len());
    let mut it = raw.bytes();
    while let Some(b) = it.next() {
        match b {
            b'%' => {
                let hex: Vec<u8> = it.by_ref().take(2).collect();
                match std::str::from_utf8(&hex)
                    .ok()
                    .and_then(|h| u8::from_str_radix(h, 16).ok())
                {
                    Some(v) => bytes.push(v),
                    None => bytes.push(b'?'),
                }
            }
            b'+' => bytes.push(b' '),
            other => bytes.push(other),
        }
    }
    Some(
        String::from_utf8_lossy(&bytes)
            .chars()
            .filter(|c| !c.is_control())
            .collect(),
    )
}

pub(super) async fn index(
    State(app): State<AppState>,
    Path(hash): Path<String>,
    headers: HeaderMap,
) -> Response {
    let Some(lib) = &app.cfg.library else {
        return not_found();
    };
    let copy = lib.browser_copy();
    if copy.hash.is_empty() || copy.hash != hash || copy.gzip.is_empty() {
        return not_found();
    }
    let mut resp = if accepts_gzip(&headers) {
        let mut r = copy.gzip.clone().into_response();
        r.headers_mut()
            .insert(header::CONTENT_ENCODING, HeaderValue::from_static("gzip"));
        r
    } else {
        let mut json = Vec::with_capacity(copy.json_len);
        if flate2::read::GzDecoder::new(&copy.gzip[..])
            .read_to_end(&mut json)
            .is_err()
        {
            return StatusCode::INTERNAL_SERVER_ERROR.into_response();
        }
        json.into_response()
    };
    let h = resp.headers_mut();
    h.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE));
    h.insert(header::VARY, HeaderValue::from_static("accept-encoding"));
    resp
}

pub(super) async fn album(State(app): State<AppState>, Path(id): Path<u32>, uri: Uri) -> Response {
    let Some(lib) = &app.cfg.library else {
        return not_found();
    };
    let Some(tracks) = lib.index().album_tracks(id) else {
        return not_found();
    };
    let current = query_param(&uri, "v").is_some_and(|v| v == lib.browser_copy().hash);
    let mut resp = Json(tracks).into_response();
    resp.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(if current { IMMUTABLE } else { "no-cache" }),
    );
    resp
}

/// `GET /api/library/album/{id}/check`: what the fixing pages would change in this album,
/// by their own rules. Read only, and only when the album page asks.
pub(super) async fn album_check(State(app): State<AppState>, Path(id): Path<u32>) -> Response {
    let sources = crate::fixes::Sources {
        covers: app.covers.clone(),
        tidy: app.tidy.clone(),
        duplicates: app.duplicates.clone(),
        library: app.cfg.library.clone(),
    };
    match sources.album_check(id).await {
        Some(check) => no_store(Json(check).into_response()),
        None => not_found(),
    }
}

/// `GET /api/library/track?uri=`: the id of the album a file belongs to, found by its path,
/// which tags cannot always tell.
pub(super) async fn track(State(app): State<AppState>, uri: Uri) -> Response {
    let found = app.cfg.library.as_ref().and_then(|lib| {
        let path = query_param(&uri, "uri")?;
        lib.index().track(&path).map(|(album, _)| album.id)
    });
    let Some(id) = found else {
        return not_found();
    };
    ([(header::CACHE_CONTROL, "no-cache")], Json(id)).into_response()
}

pub(super) async fn search(State(app): State<AppState>, uri: Uri) -> Response {
    let Some(lib) = &app.cfg.library else {
        return not_found();
    };
    let q: String = query_param(&uri, "q")
        .unwrap_or_default()
        .chars()
        .take(MAX_QUERY_CHARS)
        .collect();
    // One letter matches nearly every title: only from two on.
    let hits = if q.trim().chars().count() < 2 {
        Vec::new()
    } else {
        let index = lib.index();
        tokio::task::spawn_blocking(move || index.search_tracks(&q, MAX_TRACK_HITS))
            .await
            .unwrap_or_default()
    };
    let mut resp = Json(TrackHits {
        hits: hits
            .into_iter()
            .map(|(album, track)| TrackHit { album, track })
            .collect(),
    })
    .into_response();
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    resp
}

pub(super) async fn cover(
    State(app): State<AppState>,
    Path((album, size, v)): Path<(u32, u32, String)>,
) -> Response {
    let Some(lib) = app.cfg.library.clone() else {
        return not_found();
    };
    let t0 = std::time::Instant::now();
    let read = tokio::task::spawn_blocking(move || lib.thumb(album, size, &v))
        .await
        .ok()
        .flatten();
    match read {
        Some(r) => jpeg(r, t0),
        None => not_found(),
    }
}

/// A thumbnail with a `Server-Timing` entry: how long it took and whether it came from memory.
fn jpeg((bytes, memory): (axum::body::Bytes, bool), t0: std::time::Instant) -> Response {
    let timing = format!(
        "thumb;dur={:.2};desc={}",
        t0.elapsed().as_secs_f64() * 1000.0,
        if memory { "memory" } else { "disk" }
    );
    let mut r = (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, IMMUTABLE),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response();
    if let Ok(v) = HeaderValue::from_str(&timing) {
        r.headers_mut().insert("server-timing", v);
    }
    r
}

pub(super) async fn artist_pictures(State(app): State<AppState>) -> Response {
    let Some(lib) = app.cfg.library.clone() else {
        return Json(ArtistPictures::default()).into_response();
    };
    match tokio::task::spawn_blocking(move || lib.artist_pictures()).await {
        Ok(p) => no_store(Json(p).into_response()),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `GET /api/artist/{id}/{size}/{v}`: an artist's photo thumbnail; 404 unless `v` is the
/// artist's current photo or one offered to choose from (and photos are switched on).
pub(super) async fn artist_photo(
    State(app): State<AppState>,
    Path((id, size, v)): Path<(u32, u32, String)>,
) -> Response {
    let Some(lib) = app.cfg.library.clone() else {
        return not_found();
    };
    let t0 = std::time::Instant::now();
    let read = tokio::task::spawn_blocking(move || lib.artist_thumb(id, size, &v))
        .await
        .ok()
        .flatten();
    match read {
        Some(r) => jpeg(r, t0),
        None => not_found(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn query_parameters_are_decoded() {
        let uri: Uri = "/x?a=1&q=caf%C3%A9+song&z".parse().unwrap();
        assert_eq!(query_param(&uri, "q").as_deref(), Some("café song"));
        assert_eq!(query_param(&uri, "z").as_deref(), Some(""));
        assert_eq!(query_param(&uri, "nope"), None);
        let uri: Uri = "/x?q=a%00b%zz".parse().unwrap();
        assert_eq!(query_param(&uri, "q").as_deref(), Some("ab?"));
    }

    #[test]
    fn gzip_is_used_only_when_accepted() {
        let mut h = HeaderMap::new();
        assert!(!accepts_gzip(&h));
        h.insert(
            header::ACCEPT_ENCODING,
            "br, gzip, deflate".parse().unwrap(),
        );
        assert!(accepts_gzip(&h));
        h.insert(header::ACCEPT_ENCODING, "gzip;q=0, br".parse().unwrap());
        assert!(!accepts_gzip(&h));
        h.insert(header::ACCEPT_ENCODING, "GZIP; q=0.5".parse().unwrap());
        assert!(accepts_gzip(&h));
    }
}
