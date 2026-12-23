use axum::extract::{Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::podcasts::{FeedRef, KeysRequest};

use super::guard::{self, Gate, MAX_JSON, no_store};
use super::library_api::query_param;
use super::server::AppState;
use crate::podcasts::PodcastError;

const GATE: Gate = Gate::new("podcasts need");

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    let gated = |route| GATE.layer(app, route);
    Router::new()
        .route("/api/podcasts", get(list))
        .route("/api/podcasts/keys", get(keys).merge(gated(post(set_keys))))
        .route(
            "/api/podcasts/search",
            guard::origin_layer(app, get(search)),
        )
        .route("/api/podcasts/subscribe", gated(post(subscribe)))
        .route("/api/podcasts/unsubscribe", gated(post(unsubscribe)))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_JSON))
}

fn error(e: PodcastError) -> Response {
    let status = match &e {
        PodcastError::NoKey => StatusCode::CONFLICT,
        PodcastError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        PodcastError::Directory(_) => StatusCode::BAD_GATEWAY,
        PodcastError::NotFound => StatusCode::NOT_FOUND,
        PodcastError::Store(_) => StatusCode::INSUFFICIENT_STORAGE,
    };
    no_store((status, e.to_string()).into_response())
}

async fn list(State(app): State<AppState>) -> Response {
    no_store(Json(app.podcasts.list()).into_response())
}

async fn keys(State(app): State<AppState>) -> Response {
    no_store(Json(app.podcasts.keys_status()).into_response())
}

async fn set_keys(State(app): State<AppState>, req: Request) -> Response {
    let body: KeysRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.set_keys(body) {
        Ok(s) => no_store(Json(s).into_response()),
        Err(e) => error(e),
    }
}

async fn search(State(app): State<AppState>, uri: Uri) -> Response {
    let q = query_param(&uri, "q").unwrap_or_default();
    match app.podcasts.search(&q).await {
        Ok(found) => no_store(Json(found).into_response()),
        Err(e) => error(e),
    }
}

async fn subscribe(State(app): State<AppState>, req: Request) -> Response {
    let body: FeedRef = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.subscribe(body.feed_id).await {
        Ok(show) => no_store(Json(show).into_response()),
        Err(e) => error(e),
    }
}

async fn unsubscribe(State(app): State<AppState>, req: Request) -> Response {
    let body: FeedRef = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.unsubscribe(body.feed_id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => error(e),
    }
}
