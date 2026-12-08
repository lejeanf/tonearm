//! The library over HTTP (reads only; playing goes through the WebSocket commands).
//!
//! - `GET /api/library/index/{hash}`: the browser copy of the index (artists and albums), gzip
//!   when the client accepts it. Only the current hash is served, so the response never
//!   changes and is cached as immutable; any other hash is a 404 and the interface asks
//!   again with the hash of the latest `Library` message.
//! - `GET /api/library/album/{id}[?v=<hash>]`: an album's tracks. With the current index hash
//!   in `v` the answer is immutable too.
//! - `GET /api/library/search?q=`: tracks whose title matches (artists and albums are
//!   searched in the browser).
//! - `GET /api/cover/{album}/{size}/{v}`: a thumbnail made by the server (JPEG), immutable;
//!   404 unless `v` is the album's current picture.
//! - `GET /api/artist/{id}/{size}/{v}`: the same for an artist's photo, or for one of the
//!   photos offered to choose from.
//! - `GET /api/artists/pictures`: the artists without a photo (`ArtistPictures`).

use std::io::Read as _;

use axum::Json;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use tonearm_proto::library::{
    ArtistPictures, MAX_QUERY_CHARS, MAX_TRACK_HITS, TrackHit, TrackHits,
};

use super::server::AppState;

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn not_found() -> Response {
    let mut r = StatusCode::NOT_FOUND.into_response();
    r.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    r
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
    let bytes = tokio::task::spawn_blocking(move || lib.thumb(album, size, &v))
        .await
        .ok()
        .flatten();
    let Some(bytes) = bytes else {
        return not_found();
    };
    jpeg(bytes)
}

fn jpeg(bytes: Vec<u8>) -> Response {
    (
        [
            (header::CONTENT_TYPE, "image/jpeg"),
            (header::CACHE_CONTROL, IMMUTABLE),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}

/// `GET /api/artists/pictures`: the artists without a photo.
pub(super) async fn artist_pictures(State(app): State<AppState>) -> Response {
    let Some(lib) = app.cfg.library.clone() else {
        return Json(ArtistPictures::default()).into_response();
    };
    match tokio::task::spawn_blocking(move || lib.artist_pictures()).await {
        Ok(p) => {
            let mut r = Json(p).into_response();
            r.headers_mut()
                .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
            r
        }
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
    let bytes = tokio::task::spawn_blocking(move || lib.artist_thumb(id, size, &v))
        .await
        .ok()
        .flatten();
    match bytes {
        Some(b) => jpeg(b),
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
