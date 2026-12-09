//! The cover finder over HTTP (`/api/covers…`). Reads are open; everything that fetches, writes
//! or changes something is an admin action and refuses cross-site requests.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use tonearm_proto::covers::{
    BulkRequest, KeysRequest, MarkRequest, SaveRequest, SearchRequest, UrlRequest,
};

use super::body::{check_json_content_type, parse_json, refuse};
use super::server::{AppState, origin_allowed};
use crate::covers::{CoverError, image, valid_album_id};

const MAX_JSON: usize = 16 * 1024;
pub(super) const MAX_UPLOAD: usize = image::MAX_INPUT_BYTES;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/covers", get(overview))
        .route("/api/covers/keys", get(keys).post(set_keys))
        .route("/api/covers/bulk", post(bulk))
        .route("/api/covers/candidate/{id}", get(thumb))
        .route("/api/covers/album/{id}", get(album))
        .route("/api/covers/album/{id}/search", get(latest).post(search))
        .route("/api/covers/album/{id}/url", post(url))
        .route(
            "/api/covers/album/{id}/upload",
            post(upload).layer(DefaultBodyLimit::max(MAX_UPLOAD)),
        )
        .route("/api/covers/album/{id}/save", post(save))
        .route("/api/covers/album/{id}/undo", post(undo))
        .route("/api/covers/album/{id}/mark", post(mark))
        .layer(DefaultBodyLimit::max(MAX_JSON))
}

pub(super) fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

fn error(e: CoverError) -> Response {
    let status = match &e {
        CoverError::NotFound(_) => StatusCode::NOT_FOUND,
        CoverError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        CoverError::Exists => StatusCode::CONFLICT,
        CoverError::Busy(_) => StatusCode::TOO_MANY_REQUESTS,
        CoverError::Failed(_) => StatusCode::BAD_GATEWAY,
        CoverError::ReadOnly => StatusCode::FORBIDDEN,
    };
    no_store((status, e.to_string()).into_response())
}

fn gate(app: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Result<(), Response> {
    gate_for("covers", app, peer, headers)
}

/// Origin and admin checks of a changing route; `what` names the area in the refusal.
pub(super) fn gate_for(
    what: &str,
    app: &AppState,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if !origin_allowed(headers, &app.cfg, trusted) {
        return Err((StatusCode::FORBIDDEN, "origin not allowed").into_response());
    }
    if !super::admin::is_admin(headers, &app.cfg) {
        return Err((
            StatusCode::FORBIDDEN,
            format!("{what} need a paired device: open the pairing link on this device first"),
        )
            .into_response());
    }
    Ok(())
}

fn check_id(id: &str) -> Result<(), Response> {
    if valid_album_id(id) {
        Ok(())
    } else {
        Err(error(CoverError::NotFound(
            "that album is not in the library".into(),
        )))
    }
}

/// `json_body_for` with a larger limit and no default.
pub(super) async fn json_body_up_to<T: DeserializeOwned>(
    what: &str,
    app: &AppState,
    peer: SocketAddr,
    req: Request,
    max: usize,
) -> Result<T, Response> {
    gate_for(what, app, peer, req.headers())?;
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, max).await.map_err(|_| {
        refuse(StatusCode::PAYLOAD_TOO_LARGE, "the body is too large").into_response()
    })?;
    check_json_content_type(&parts.headers).map_err(IntoResponse::into_response)?;
    parse_json(&bytes, max, "unexpected request body").map_err(IntoResponse::into_response)
}

async fn json_body<T: DeserializeOwned>(
    app: &AppState,
    peer: SocketAddr,
    req: Request,
    empty: Option<T>,
) -> Result<T, Response> {
    json_body_for("covers", app, peer, req, empty).await
}

/// Gate, id and a typed JSON body (an empty body is the default value when `T` has one).
pub(super) async fn json_body_for<T: DeserializeOwned>(
    what: &str,
    app: &AppState,
    peer: SocketAddr,
    req: Request,
    empty: Option<T>,
) -> Result<T, Response> {
    gate_for(what, app, peer, req.headers())?;
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, MAX_JSON).await.map_err(|_| {
        refuse(StatusCode::PAYLOAD_TOO_LARGE, "the body is too large").into_response()
    })?;
    if bytes.is_empty()
        && let Some(v) = empty
    {
        return Ok(v);
    }
    check_json_content_type(&parts.headers).map_err(IntoResponse::into_response)?;
    parse_json(&bytes, MAX_JSON, "unexpected request body").map_err(IntoResponse::into_response)
}

async fn overview(State(app): State<AppState>) -> Response {
    no_store(Json(app.covers.overview_blocking().await).into_response())
}

async fn album(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    match app.covers.album(&id) {
        Some(a) => no_store(Json(a).into_response()),
        None => error(CoverError::NotFound(
            "that album is not in the library".into(),
        )),
    }
}

/// `GET /api/covers/album/{id}/search`: the latest results (also pushed on the WebSocket).
async fn latest(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    match app.covers.latest_search(&id) {
        Some(s) => no_store(Json(s).into_response()),
        None => error(CoverError::NotFound("no search for this album yet".into())),
    }
}

/// `POST /api/covers/album/{id}/search`: starts a search; `{"search": n}` comes back at once.
async fn search(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    let body: SearchRequest = match json_body(&app, peer, req, Some(SearchRequest::default())).await
    {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.covers.start_search(&id, body) {
        Ok(n) => no_store(
            (
                StatusCode::ACCEPTED,
                Json(serde_json::json!({ "search": n })),
            )
                .into_response(),
        ),
        Err(e) => error(e),
    }
}

/// `POST /api/covers/album/{id}/url` with `{"url": …}`: the image becomes a candidate.
async fn url(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    let body: UrlRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.covers.add_url(&id, &body.url).await {
        Ok(c) => no_store(Json(c).into_response()),
        Err(e) => error(e),
    }
}

/// The crop of an upload from `?x=&y=&zoom=` (all optional; none = the whole image).
fn crop_of(query: Option<&str>) -> Result<Option<image::Crop>, String> {
    let mut x = None;
    let mut y = None;
    let mut zoom = None;
    for kv in query
        .unwrap_or_default()
        .split('&')
        .filter(|s| !s.is_empty())
    {
        let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
        let parsed: f32 = v
            .parse()
            .map_err(|_| format!("the crop value {k} is not a number"))?;
        match k {
            "x" => x = Some(parsed),
            "y" => y = Some(parsed),
            "zoom" => zoom = Some(parsed),
            _ => return Err(format!("unknown parameter {k}")),
        }
    }
    if x.is_none() && y.is_none() && zoom.is_none() {
        return Ok(None);
    }
    image::Crop::new(x.unwrap_or(0.5), y.unwrap_or(0.5), zoom.unwrap_or(1.0))
        .map(Some)
        .ok_or_else(|| "the crop is not valid".to_owned())
}

/// `POST /api/covers/album/{id}/upload?x=&y=&zoom=`: the raw image as the body.
async fn upload(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let declared = req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(crate::net::Kind::from_header)
        .filter(|k| image::KINDS.contains(k));
    if declared.is_none() {
        return refuse(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "upload a JPEG, PNG or WebP image",
        )
        .into_response();
    }
    if req
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<usize>().ok())
        .is_some_and(|n| n > MAX_UPLOAD)
    {
        return too_big();
    }
    let crop = match crop_of(req.uri().query()) {
        Ok(c) => c,
        Err(why) => return refuse(StatusCode::BAD_REQUEST, why).into_response(),
    };
    let bytes = match axum::body::to_bytes(req.into_body(), MAX_UPLOAD).await {
        Ok(b) => b,
        Err(_) => return too_big(),
    };
    match app.covers.add_upload(&id, bytes.to_vec(), crop).await {
        Ok(c) => no_store(Json(c).into_response()),
        Err(e) => error(e),
    }
}

fn too_big() -> Response {
    refuse(
        StatusCode::PAYLOAD_TOO_LARGE,
        format!("the image is larger than {} MB", MAX_UPLOAD / (1024 * 1024)),
    )
    .into_response()
}

/// `GET /api/covers/candidate/{id}`: a candidate's review thumbnail (a JPEG Tonearm made).
async fn thumb(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    match app.covers.thumb(&id).await {
        Some(bytes) => (
            [
                (header::CONTENT_TYPE, "image/jpeg"),
                (header::CACHE_CONTROL, "private, max-age=3600, immutable"),
            ],
            bytes,
        )
            .into_response(),
        None => StatusCode::NOT_FOUND.into_response(),
    }
}

/// `POST /api/covers/album/{id}/save` with `{"candidate": …, "replace": bool}`.
async fn save(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    let body: SaveRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.covers.save(&id, &body.candidate, body.replace).await {
        Ok(r) => no_store(Json(r).into_response()),
        Err(e) => error(e),
    }
}

async fn undo(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = check_id(&id).and_then(|()| gate(&app, peer, &headers)) {
        return r;
    }
    match app.covers.undo(&id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `POST /api/covers/album/{id}/mark` with `{"mark": "wanted" | "no_cover" | "clear"}`.
async fn mark(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = check_id(&id) {
        return r;
    }
    let body: MarkRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.covers.mark(&id, body.mark) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `POST /api/covers/bulk` with `{"action": …}`.
async fn bulk(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: BulkRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let ids_ok = match &body {
        BulkRequest::Approve { albums } | BulkRequest::Dismiss { albums } => {
            albums.len() <= 5000 && albums.iter().all(|a| valid_album_id(a))
        }
        _ => true,
    };
    if !ids_ok {
        return refuse(StatusCode::BAD_REQUEST, "unexpected album ids").into_response();
    }
    match app.covers.bulk(body).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `GET /api/covers/keys`: which optional keys are set (never the keys).
async fn keys(State(app): State<AppState>) -> Response {
    no_store(Json(app.covers.keys_status()).into_response())
}

/// `POST /api/covers/keys`: sets or clears keys; answers which are set.
async fn set_keys(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: KeysRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.covers.set_keys(body) {
        Ok(s) => no_store(Json(s).into_response()),
        Err(e) => error(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn crops_come_from_the_query() {
        assert_eq!(crop_of(None), Ok(None));
        assert_eq!(crop_of(Some("")), Ok(None));
        let c = crop_of(Some("x=0.25&y=1&zoom=2")).unwrap().unwrap();
        assert_eq!((c.x, c.y, c.zoom), (0.25, 1.0, 2.0));
        let c = crop_of(Some("zoom=50")).unwrap().unwrap();
        assert_eq!((c.x, c.y, c.zoom), (0.5, 0.5, 8.0));
        assert!(crop_of(Some("x=abc")).is_err());
        assert!(crop_of(Some("x=NaN")).is_err());
        assert!(crop_of(Some("path=/etc")).is_err());
    }
}
