//! Requests through Lidarr over HTTP (`/api/lidarr…`). All but the state need a paired device
//! when the admin token is on and refuse cross-site requests. The API key is write-only: it is
//! never sent back.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use tonearm_proto::lidarr::{FollowRequest, KeyRequest, RequestBody};
use tonearm_proto::unstick::{GrabRequest, LinkRequest};

use super::covers_api::{gate_for, json_body_for, no_store};
use super::library_api::query_param;
use super::server::AppState;
use crate::lidarr::LidarrError;

const WHAT: &str = "requests";

fn gate(app: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Result<(), Response> {
    gate_for(WHAT, app, peer, headers)
}

async fn json_body<T: DeserializeOwned>(
    app: &AppState,
    peer: SocketAddr,
    req: Request,
    empty: Option<T>,
) -> Result<T, Response> {
    json_body_for(WHAT, app, peer, req, empty).await
}

pub(super) const MAX_BODY: usize = 16 * 1024;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/lidarr", get(state))
        .route("/api/lidarr/key", post(set_key))
        .route("/api/lidarr/test", post(test))
        .route("/api/lidarr/options", get(options))
        .route("/api/lidarr/search", get(search))
        .route("/api/lidarr/artist/{id}", get(artist))
        .route("/api/lidarr/artist/{id}/add", post(add_artist))
        .route("/api/lidarr/projects/{id}", get(projects))
        .route("/api/lidarr/labels", get(labels))
        .route("/api/lidarr/label/{id}", get(label))
        .route("/api/lidarr/label/{id}/releases", get(label_releases))
        .route("/api/lidarr/discover", get(discover))
        .route("/api/lidarr/discover/add-artists", post(add_artists))
        .route("/api/lidarr/cover/{id}", get(cover))
        .route("/api/lidarr/request", post(request))
        .route("/api/lidarr/retry", post(retry))
        .route("/api/lidarr/why", get(why))
        .route("/api/lidarr/complete/{album}", get(complete))
        .route("/api/lidarr/releases/{id}", get(releases))
        .route("/api/lidarr/grab", post(grab))
        .route("/api/lidarr/blocklist", post(blocklist))
        .route("/api/lidarr/link", post(link))
        .route("/api/lidarr/slskd-key", post(slskd_key))
        .route("/api/lidarr/dismiss", post(dismiss))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

fn error(e: LidarrError) -> Response {
    if matches!(
        e,
        LidarrError::Unreachable(_)
            | LidarrError::Slow
            | LidarrError::Unauthorized
            | LidarrError::Refused(_)
            | LidarrError::NotLidarr
    ) {
        return no_store((StatusCode::BAD_GATEWAY, Json(e.problem())).into_response());
    }
    let status = match &e {
        LidarrError::NotConfigured => StatusCode::CONFLICT,
        LidarrError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        _ => StatusCode::BAD_GATEWAY,
    };
    no_store((status, e.to_string()).into_response())
}

fn answer<T: serde::Serialize>(r: Result<T, LidarrError>) -> Response {
    match r {
        Ok(v) => no_store(Json(v).into_response()),
        Err(e) => error(e),
    }
}

/// `GET /api/lidarr`: the same state the WebSocket pushes.
async fn state(State(app): State<AppState>) -> Response {
    no_store(Json(app.lidarr.subscribe().borrow().clone()).into_response())
}

/// `POST /api/lidarr/key` with `{"key": …}`: stores (or, empty, clears) the API key.
async fn set_key(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: KeyRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.lidarr.set_key(&body.key) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `POST /api/lidarr/test`: asks Lidarr for its version with the saved address and key.
async fn test(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    no_store(Json(app.lidarr.test().await).into_response())
}

/// `GET /api/lidarr/options`: root folders and profiles.
async fn options(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    answer(app.lidarr.options().await)
}

async fn search(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let uri: &Uri = req.uri();
    let q = query_param(uri, "q").unwrap_or_default();
    answer(app.lidarr.search(&q).await)
}

async fn artist(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    answer(app.lidarr.artist(&id).await)
}

/// `GET /api/lidarr/projects/{id}`: an artist's bands, duos and aliases (MusicBrainz).
async fn projects(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    answer(app.lidarr.projects(&id).await)
}

/// `GET /api/lidarr/labels?q=`: record labels named like the search (MusicBrainz).
async fn labels(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let q = query_param(req.uri(), "q").unwrap_or_default();
    answer(app.lidarr.labels(&q).await)
}

/// `GET /api/lidarr/label/{id}`: a label and the artists of its releases (MusicBrainz).
async fn label(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    answer(app.lidarr.label(&id).await)
}

/// `GET /api/lidarr/label/{id}/releases?page=`: a page of the label's albums and EPs.
async fn label_releases(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let page = query_param(req.uri(), "page")
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    answer(app.lidarr.label_releases(&id, page).await)
}

/// `POST /api/lidarr/artist/{id}/add`: puts the artist in Lidarr with nothing monitored.
async fn add_artist(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    answer(app.lidarr.add_artist(&id).await)
}

/// `POST /api/lidarr/request`: an album, or albums of an artist.
async fn request(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: RequestBody = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.lidarr.request(body).await {
        Ok(n) => no_store(
            (
                StatusCode::ACCEPTED,
                Json(serde_json::json!({ "requested": n })),
            )
                .into_response(),
        ),
        Err(e) => error(e),
    }
}

/// `POST /api/lidarr/retry` with `{"id": …}`
async fn retry(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: FollowRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.search_again(&body.id).await)
}

fn done(r: Result<(), LidarrError>) -> Response {
    match r {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `GET /api/lidarr/why`: why the requests that have not arrived are waiting.
async fn why(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    no_store(Json(app.lidarr.why().await).into_response())
}

/// `GET /api/lidarr/complete/{album}`: the release a library album comes from, looked up once.
async fn complete(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(album): Path<u32>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    answer(app.lidarr.complete(album).await)
}

/// `GET /api/lidarr/releases/{id}[?refresh=1]`: what the indexers offer for a request.
async fn releases(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let refresh = query_param(req.uri(), "refresh").is_some_and(|v| v == "1");
    answer(app.lidarr.releases(&id, refresh).await)
}

/// `POST /api/lidarr/grab`
async fn grab(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: GrabRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.grab(&body).await)
}

/// `POST /api/lidarr/blocklist` with `{"id": …}`
async fn blocklist(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: FollowRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.blocklist(&body.id).await)
}

/// `POST /api/lidarr/link`
async fn link(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: LinkRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.link(body).await)
}

/// `POST /api/lidarr/slskd-key` with `{"key": …}`: stores (or, empty, clears) slskd's key.
async fn slskd_key(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: KeyRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.set_slskd_key(&body.key))
}

/// `POST /api/lidarr/dismiss` with `{"id": …}`
async fn dismiss(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: FollowRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.lidarr.dismiss(&body.id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

/// `GET /api/lidarr/discover[?refresh=1]`: new releases, library artists in Lidarr,
/// suggestions, and the state of the add job.
async fn discover(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    let refresh = query_param(req.uri(), "refresh").is_some_and(|v| v == "1");
    answer(app.lidarr.discover(refresh).await)
}

/// `POST /api/lidarr/discover/add-artists`: adds the library artists Lidarr lacks, unmonitored.
async fn add_artists(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    match app.lidarr.add_library_artists().await {
        Ok(job) => no_store((StatusCode::ACCEPTED, Json(job)).into_response()),
        Err(e) => error(e),
    }
}

/// `GET /api/lidarr/cover/{id}`: the cover of an album (a MusicBrainz release group id).
async fn cover(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    headers: axum::http::HeaderMap,
) -> Response {
    if let Err(r) = gate(&app, peer, &headers) {
        return r;
    }
    let Some((kind, bytes)) = app.lidarr.cover(&id).await else {
        return StatusCode::NOT_FOUND.into_response();
    };
    (
        [
            (axum::http::header::CONTENT_TYPE, kind.content_type()),
            (
                axum::http::header::CACHE_CONTROL,
                "private, max-age=2592000, immutable",
            ),
            (axum::http::header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        bytes,
    )
        .into_response()
}
