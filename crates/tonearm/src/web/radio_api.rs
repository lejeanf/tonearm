//! Radio over HTTP.
//!
//! - `GET /api/radio/search` and `GET /api/radio/filters`: the radio-browser directory, and a
//!   pasted address resolved to a station (see [`crate::radio::directory`] and
//!   [`crate::radio::resolve`]).
//! - `POST /api/radio/import/mympd` reads an uploaded file and answers with a *preview*
//!   (nothing is saved); `POST /api/radio/import/commit` saves the stations the user ticked.
//!   Both are admin actions when the admin token is on (they accept an upload and write the
//!   state). The upload is the raw file as the request body, with its name in `?name=` (the
//!   name picks the format and names an untitled playlist; the content is checked either way).
//! - `GET /api/radio/logo/{id}`: a favourite's logo.
//!
//! Every route refuses cross-site requests like the other `/api` routes; bodies are capped.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Json;
use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use tonearm_proto::{ImportCommit, looks_like_url};

use super::body::{check_json_content_type, parse_json, refuse};
use super::library_api::query_param;
use super::server::{AppState, origin_allowed};
use crate::radio::directory::SearchQuery;
use crate::radio::store::RadioError;
use crate::radio::{import, resolve};

/// Largest request body of both routes.
pub(super) const MAX_BODY_BYTES: usize = import::MAX_FILE_BYTES;

/// Cross-site requests are refused.
fn check_origin(app: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Result<(), Response> {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if origin_allowed(headers, &app.cfg, trusted) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "origin not allowed").into_response())
    }
}

/// Origin and admin checks shared by both import routes.
fn gate(app: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Result<(), Response> {
    check_origin(app, peer, headers)?;
    if !super::admin::is_admin(headers, &app.cfg) {
        return Err((
            StatusCode::FORBIDDEN,
            "importing needs a paired device: open the pairing link on this device first",
        )
            .into_response());
    }
    Ok(())
}

/// The `name` query parameter, percent-decoded and cut to a sane length.
fn file_name(query: Option<&str>) -> String {
    let raw = query
        .unwrap_or_default()
        .split('&')
        .find_map(|kv| kv.strip_prefix("name="))
        .unwrap_or_default();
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
    String::from_utf8_lossy(&bytes)
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect()
}

async fn read_body(
    req: Request,
) -> Result<(HeaderMap, Option<String>, axum::body::Bytes), Response> {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_BODY_BYTES)
        .await
        .map_err(|_| {
            refuse(
                StatusCode::PAYLOAD_TOO_LARGE,
                format!(
                    "the upload is larger than {} MB",
                    MAX_BODY_BYTES / (1024 * 1024)
                ),
            )
            .into_response()
        })?;
    Ok((parts.headers, parts.uri.query().map(str::to_owned), bytes))
}

/// `POST /api/radio/import/mympd?name=<file name>`: the preview of an uploaded file.
pub(super) async fn preview(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let (_, query, bytes) = match read_body(req).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    let name = file_name(query.as_deref());
    let radios = app.radios.clone();
    // Decoding is cheap, but it is untrusted input: keep it off the async workers.
    let result = tokio::task::spawn_blocking(move || {
        import::parse(&bytes, &name).map(|parsed| import::preview(parsed, &radios))
    })
    .await;
    match result {
        Ok(Ok(preview)) => no_store(Json(preview).into_response()),
        Ok(Err(why)) => refuse(StatusCode::UNPROCESSABLE_ENTITY, why).into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// `POST /api/radio/import/commit` with `{"stations":[…]}`: saves what was ticked.
pub(super) async fn commit(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let (headers, _, bytes) = match read_body(req).await {
        Ok(x) => x,
        Err(r) => return r,
    };
    if let Err(refused) = check_json_content_type(&headers) {
        return refused.into_response();
    }
    let body: ImportCommit =
        match parse_json(&bytes, MAX_BODY_BYTES, "expected {\"stations\": […]}") {
            Ok(b) => b,
            Err(refused) => return refused.into_response(),
        };
    if body.stations.len() > import::MAX_ENTRIES {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "too many stations").into_response();
    }
    match app.radios.add_many(body.stations) {
        Ok(result) => {
            tracing::info!(
                added = result.added,
                skipped = result.skipped,
                "radio import committed"
            );
            no_store(Json(result).into_response())
        }
        Err(e @ RadioError::Blocked(_)) => {
            refuse(StatusCode::CONFLICT, e.to_string()).into_response()
        }
        Err(e) => refuse(StatusCode::BAD_REQUEST, e.to_string()).into_response(),
    }
}

/// `GET /api/radio/logo/{id}`: the station's logo, fetched and kept by the server. Anything
/// that goes wrong is a plain 404 and the interface shows the initials instead. `?v=` only
/// keys the browser's cache; the server ignores it.
pub(super) async fn logo(State(app): State<AppState>, Path(id): Path<u32>) -> Response {
    let (url, homepage) = match app.radios.get(id) {
        Some(s) if !s.station.logo.is_empty() => (s.station.logo, s.station.homepage),
        _ => return StatusCode::NOT_FOUND.into_response(),
    };
    let Some(logo) = app.logos.get(&url, &homepage).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (axum::http::header::CONTENT_TYPE, logo.kind.content_type()),
            (
                axum::http::header::CACHE_CONTROL,
                "public, max-age=31536000, immutable",
            ),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        logo.bytes,
    )
        .into_response()
}

/// What the search says when the directory cannot be reached (the cause is in the debug log).
const DIRECTORY_DOWN: &str = "The station directory did not answer. Try again in a moment.";
/// Opening a pasted address, redirects and a playlist's streams included.
const RESOLVE_BUDGET: Duration = Duration::from_secs(30);

fn bad_gateway(message: &str) -> Response {
    refuse(StatusCode::BAD_GATEWAY, message).into_response()
}

/// `GET /api/radio/search?q=&tag=&country=&language=&limit=`: stations of the radio-browser
/// directory. When `q` is an address, the server opens it (through the SSRF guard) and answers
/// with the one station it is; that needs a paired device when the admin token is on, since it
/// makes the server contact a host the user named.
pub(super) async fn search(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = check_origin(&app, peer, &headers) {
        return r;
    }
    let param = |name: &str| query_param(&uri, name).unwrap_or_default();
    let q = param("q");
    if let Some(address) = looks_like_url(&q) {
        if !super::admin::is_admin(&headers, &app.cfg) {
            return refuse(
                StatusCode::FORBIDDEN,
                "Looking up an address needs a paired device: open the pairing link on this device first.",
            )
            .into_response();
        }
        let resolved =
            tokio::time::timeout(RESOLVE_BUDGET, resolve::resolve(&app.directory, &address)).await;
        return match resolved {
            Ok(Ok(found)) => no_store(Json(found).into_response()),
            Ok(Err(why)) => refuse(StatusCode::UNPROCESSABLE_ENTITY, why).into_response(),
            Err(_) => refuse(
                StatusCode::UNPROCESSABLE_ENTITY,
                "That address took too long to answer.",
            )
            .into_response(),
        };
    }
    let query = SearchQuery {
        q,
        tag: param("tag"),
        country: param("country"),
        language: param("language"),
        limit: param("limit").parse().unwrap_or(0),
    };
    match app.directory.search(&query).await {
        Ok(found) => no_store(Json(found).into_response()),
        Err(why) => {
            tracing::debug!(%why, "station search failed");
            bad_gateway(DIRECTORY_DOWN)
        }
    }
}

/// `GET /api/radio/filters`: the most used genres, countries and languages.
pub(super) async fn filters(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = check_origin(&app, peer, &headers) {
        return r;
    }
    match app.directory.filters().await {
        Ok(lists) => no_store(Json(&*lists).into_response()),
        Err(why) => {
            tracing::debug!(%why, "station filters not fetched");
            bad_gateway(DIRECTORY_DOWN)
        }
    }
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut().insert(
        axum::http::header::CACHE_CONTROL,
        axum::http::HeaderValue::from_static("no-store"),
    );
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_file_name_is_decoded_and_cleaned() {
        assert_eq!(file_name(None), "");
        assert_eq!(file_name(Some("name=a.m3u")), "a.m3u");
        assert_eq!(file_name(Some("x=1&name=Soma%20FM%2Epls")), "Soma FM.pls");
        assert_eq!(file_name(Some("name=a%00b%0Ac")), "abc");
        assert_eq!(file_name(Some("name=%zz")), "?");
        assert_eq!(file_name(Some("name=%C3%A9t%C3%A9.m3u")), "été.m3u");
        assert_eq!(
            file_name(Some(&format!("name={}", "a".repeat(500)))).len(),
            200
        );
    }
}
