use axum::extract::{DefaultBodyLimit, Path, Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::lidarr::{FollowRequest, KeyRequest, RequestBody};
use tonearm_proto::unstick::{GrabRequest, LinkRequest};

use super::guard::{self, Gate, no_store};
use super::library_api::query_param;
use super::server::AppState;
use crate::lidarr::LidarrError;

const GATE: Gate = Gate::new("requests need");

pub(super) const MAX_BODY: usize = 16 * 1024;

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    let gated = |route| GATE.layer(app, route);
    Router::new()
        .route("/api/lidarr", get(state))
        .route("/api/lidarr/key", gated(post(set_key)))
        .route("/api/lidarr/test", gated(post(test)))
        .route("/api/lidarr/options", gated(get(options)))
        .route("/api/lidarr/search", gated(get(search)))
        .route("/api/lidarr/artist/{id}", gated(get(artist)))
        .route("/api/lidarr/artist/{id}/add", gated(post(add_artist)))
        .route("/api/lidarr/projects/{id}", gated(get(projects)))
        .route("/api/lidarr/labels", gated(get(labels)))
        .route("/api/lidarr/label/{id}", gated(get(label)))
        .route(
            "/api/lidarr/label/{id}/releases",
            gated(get(label_releases)),
        )
        .route("/api/lidarr/discover", gated(get(discover)))
        .route("/api/lidarr/discover/add-artists", gated(post(add_artists)))
        .route("/api/lidarr/cover/{id}", gated(get(cover)))
        .route("/api/lidarr/request", gated(post(request)))
        .route("/api/lidarr/retry", gated(post(retry)))
        .route("/api/lidarr/why", gated(get(why)))
        .route("/api/lidarr/complete/{album}", gated(get(complete)))
        .route("/api/lidarr/releases/{id}", gated(get(releases)))
        .route("/api/lidarr/grab", gated(post(grab)))
        .route("/api/lidarr/blocklist", gated(post(blocklist)))
        .route("/api/lidarr/link", gated(post(link)))
        .route("/api/lidarr/slskd-key", gated(post(slskd_key)))
        .route("/api/lidarr/dismiss", gated(post(dismiss)))
        .layer(DefaultBodyLimit::max(MAX_BODY))
}

fn error(e: LidarrError) -> Response {
    if e.is_connection() {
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

async fn state(State(app): State<AppState>) -> Response {
    no_store(Json(app.lidarr.subscribe().borrow().clone()).into_response())
}

async fn set_key(State(app): State<AppState>, req: Request) -> Response {
    let body: KeyRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.lidarr.set_key(&body.key) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

async fn test(State(app): State<AppState>) -> Response {
    no_store(Json(app.lidarr.test().await).into_response())
}

async fn options(State(app): State<AppState>) -> Response {
    answer(app.lidarr.options().await)
}

async fn search(State(app): State<AppState>, uri: Uri) -> Response {
    let q = query_param(&uri, "q").unwrap_or_default();
    answer(app.lidarr.search(&q).await)
}

async fn artist(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    answer(app.lidarr.artist(&id).await)
}

async fn projects(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    answer(app.lidarr.projects(&id).await)
}

async fn labels(State(app): State<AppState>, uri: Uri) -> Response {
    let q = query_param(&uri, "q").unwrap_or_default();
    answer(app.lidarr.labels(&q).await)
}

async fn label(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    answer(app.lidarr.label(&id).await)
}

async fn label_releases(State(app): State<AppState>, Path(id): Path<String>, uri: Uri) -> Response {
    let page = query_param(&uri, "page")
        .and_then(|p| p.parse().ok())
        .unwrap_or(0);
    answer(app.lidarr.label_releases(&id, page).await)
}

async fn add_artist(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    answer(app.lidarr.add_artist(&id).await)
}

async fn request(State(app): State<AppState>, req: Request) -> Response {
    let body: RequestBody = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.lidarr.request(body).await {
        Ok(n) => {
            let waiting = n > 0 && app.lidarr.waits_for_space().await;
            let in_line = n > 0 && !waiting && app.lidarr.waits_in_line();
            let said =
                serde_json::json!({ "requested": n, "waiting": waiting, "in_line": in_line });
            no_store((StatusCode::ACCEPTED, Json(said)).into_response())
        }
        Err(e) => error(e),
    }
}

async fn retry(State(app): State<AppState>, req: Request) -> Response {
    let body: FollowRequest = match guard::json(req, None).await {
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

async fn why(State(app): State<AppState>) -> Response {
    no_store(Json(app.lidarr.why().await).into_response())
}

async fn complete(State(app): State<AppState>, Path(album): Path<u32>) -> Response {
    answer(app.lidarr.complete(album).await)
}

async fn releases(State(app): State<AppState>, Path(id): Path<String>, uri: Uri) -> Response {
    let refresh = query_param(&uri, "refresh").is_some_and(|v| v == "1");
    answer(app.lidarr.releases(&id, refresh).await)
}

async fn grab(State(app): State<AppState>, req: Request) -> Response {
    let body: GrabRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.grab(&body).await)
}

async fn blocklist(State(app): State<AppState>, req: Request) -> Response {
    let body: FollowRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.blocklist(&body.id).await)
}

async fn link(State(app): State<AppState>, req: Request) -> Response {
    let body: LinkRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.link(body).await)
}

async fn slskd_key(State(app): State<AppState>, req: Request) -> Response {
    let body: KeyRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.lidarr.set_slskd_key(&body.key))
}

async fn dismiss(State(app): State<AppState>, req: Request) -> Response {
    let body: FollowRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.lidarr.dismiss(&body.id) {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

async fn discover(State(app): State<AppState>, uri: Uri) -> Response {
    let refresh = query_param(&uri, "refresh").is_some_and(|v| v == "1");
    answer(app.lidarr.discover(refresh).await)
}

async fn add_artists(State(app): State<AppState>) -> Response {
    match app.lidarr.add_library_artists().await {
        Ok(job) => no_store((StatusCode::ACCEPTED, Json(job)).into_response()),
        Err(e) => error(e),
    }
}

async fn cover(State(app): State<AppState>, Path(id): Path<String>) -> Response {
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
