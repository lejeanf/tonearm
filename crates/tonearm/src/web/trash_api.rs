use axum::extract::{Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::ratings::{RemoveRequest, TrashIds, TrashName, TrashRequest};

use super::guard::{self, Gate, no_store, reply};
use super::server::AppState;

const GATE: Gate = Gate::new("trash changes need");
const MAX_IDS_JSON: usize = 4 * 1024 * 1024;

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    let gated = |route| GATE.layer(app, route);
    Router::new()
        .route("/api/trash", get(trash))
        .route("/api/trash/preview/{album}", get(preview))
        .route("/api/trash/remove", gated(post(remove)))
        .route("/api/trash/restore", gated(post(restore)))
        .route("/api/trash/restore-many", gated(post(restore_many)))
        .route("/api/trash/empty", gated(post(empty)))
        .route("/api/trash/stop", gated(post(stop)))
        .route("/api/trash/retry", gated(post(retry)))
        .route("/api/trash/ghost/delete", gated(post(ghost_delete)))
}

async fn trash(State(app): State<AppState>) -> Response {
    no_store(Json(app.trash.overview().await).into_response())
}

async fn preview(State(app): State<AppState>, Path(album): Path<u32>) -> Response {
    no_store(Json(app.trash.preview(album).await).into_response())
}

async fn remove(State(app): State<AppState>, req: Request) -> Response {
    let body: RemoveRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.remove(body.album, body.unmonitor).await }).await;
    reply(
        done.unwrap_or_else(|_| Err("The removal stopped".into())),
        StatusCode::OK,
    )
}

async fn restore(State(app): State<AppState>, req: Request) -> Response {
    let body: TrashRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.restore(body.id).await }).await;
    reply(
        done.unwrap_or_else(|_| Err("The restore stopped".into())),
        StatusCode::OK,
    )
}

async fn restore_many(State(app): State<AppState>, req: Request) -> Response {
    let body: TrashIds = match guard::json_up_to(req, MAX_IDS_JSON).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    if body.ids.is_empty() || body.ids.len() > crate::trash::MAX_ENTRIES {
        let why = format!(
            "send between 1 and {} items at a time",
            crate::trash::MAX_ENTRIES
        );
        return no_store((StatusCode::BAD_REQUEST, why).into_response());
    }
    reply(app.trash.restore_many(body.ids).await, StatusCode::ACCEPTED)
}

async fn empty(State(app): State<AppState>, req: Request) -> Response {
    if let Err(r) = guard::json::<Option<TrashRequest>>(req, Some(None)).await {
        return r;
    }
    reply(app.trash.start_empty().await, StatusCode::ACCEPTED)
}

async fn stop(State(app): State<AppState>) -> Response {
    app.trash.stop();
    no_store(StatusCode::NO_CONTENT.into_response())
}

async fn retry(State(app): State<AppState>) -> Response {
    reply(app.trash.retry().await, StatusCode::ACCEPTED)
}

async fn ghost_delete(State(app): State<AppState>, req: Request) -> Response {
    let body: TrashName = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.delete_ghost(body.name).await }).await;
    reply(
        done.unwrap_or_else(|_| Err("The deletion stopped".into())),
        StatusCode::OK,
    )
}
