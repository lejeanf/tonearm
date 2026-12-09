//! The Liked and Disliked lists and the album trash over HTTP. Changes to the trash are gated
//! like the cover finder's writes.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::ratings::{RemoveRequest, TrashDone, TrashRequest};

use super::covers_api::{json_body_for, no_store};
use super::server::AppState;

const WHAT: &str = "ratings";

async fn json_body<T: serde::de::DeserializeOwned>(
    app: &AppState,
    peer: SocketAddr,
    req: Request,
    empty: Option<T>,
) -> Result<T, Response> {
    json_body_for(WHAT, app, peer, req, empty).await
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/ratings/list", get(list))
        .route("/api/ratings/export", get(export))
        .route("/api/trash", get(trash))
        .route("/api/trash/preview/{album}", get(preview))
        .route("/api/trash/remove", post(remove))
        .route("/api/trash/restore", post(restore))
        .route("/api/trash/empty", post(empty))
}

fn answer(r: Result<TrashDone, String>) -> Response {
    match r {
        Ok(d) => no_store(Json(d).into_response()),
        Err(e) => no_store((StatusCode::CONFLICT, e).into_response()),
    }
}

async fn list(State(app): State<AppState>) -> Response {
    let ratings = app.ratings.clone();
    match tokio::task::spawn_blocking(move || ratings.list()).await {
        Ok(l) => no_store(Json(l).into_response()),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn export(State(app): State<AppState>) -> Response {
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        (
            header::CONTENT_DISPOSITION,
            "attachment; filename=\"tonearm-ratings.json\"",
        ),
    ];
    no_store((headers, app.ratings.export()).into_response())
}

async fn trash(State(app): State<AppState>) -> Response {
    no_store(Json(app.trash.list()).into_response())
}

async fn preview(State(app): State<AppState>, Path(album): Path<u32>) -> Response {
    no_store(Json(app.trash.preview(album).await).into_response())
}

async fn remove(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: RemoveRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    // Not dropped with the request: a half-done move must finish or be undone.
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.remove(body.album, body.unmonitor).await }).await;
    answer(done.unwrap_or_else(|_| Err("The removal stopped".into())))
}

async fn restore(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: TrashRequest = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.restore(body.id).await }).await;
    answer(done.unwrap_or_else(|_| Err("The restore stopped".into())))
}

async fn empty(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = json_body::<Option<TrashRequest>>(&app, peer, req, Some(None)).await {
        return r;
    }
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.empty().await }).await;
    answer(done.unwrap_or_else(|_| Err("Emptying stopped".into())))
}
