//! The Liked and Disliked lists and the trash over HTTP. Changes to the trash are gated like
//! the cover finder's writes; reading is not.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::ratings::{
    RemoveRequest, TrashDone, TrashIds, TrashJob, TrashName, TrashRequest,
};
use tonearm_proto::tidy::WorkStatus;

use super::guard::{Gate, no_store};
use super::server::AppState;

const GATE: Gate = Gate::new("trash changes need");
const MAX_IDS_JSON: usize = 4 * 1024 * 1024;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/ratings/list", get(list))
        .route("/api/ratings/export", get(export))
        .route("/api/trash", get(trash))
        .route("/api/trash/preview/{album}", get(preview))
        .route("/api/trash/remove", post(remove))
        .route("/api/trash/restore", post(restore))
        .route("/api/trash/restore-many", post(restore_many))
        .route("/api/trash/empty", post(empty))
        .route("/api/trash/stop", post(stop))
        .route("/api/trash/job", get(job))
        .route("/api/trash/retry", post(retry))
        .route("/api/trash/ghost/delete", post(ghost_delete))
}

/// A job that was started: 202 and its status. `GET /api/trash` follows it.
fn started(r: Result<WorkStatus, String>) -> Response {
    match r {
        Ok(job) => no_store((StatusCode::ACCEPTED, Json(job)).into_response()),
        Err(e) => no_store((StatusCode::CONFLICT, e).into_response()),
    }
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
    no_store(Json(app.trash.overview().await).into_response())
}

async fn preview(State(app): State<AppState>, Path(album): Path<u32>) -> Response {
    no_store(Json(app.trash.preview(album).await).into_response())
}

async fn remove(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: RemoveRequest = match GATE.json(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.remove(body.album, body.unmonitor).await }).await;
    answer(done.unwrap_or_else(|_| Err("The removal stopped".into())))
}

async fn restore(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: TrashRequest = match GATE.json(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.restore(body.id).await }).await;
    answer(done.unwrap_or_else(|_| Err("The restore stopped".into())))
}

async fn restore_many(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: TrashIds = match GATE.json_up_to(&app, peer, req, MAX_IDS_JSON).await {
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
    started(app.trash.restore_many(body.ids).await)
}

/// Starts emptying as the job: 202. Old pages read any 2xx as done.
async fn empty(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = GATE
        .json::<Option<TrashRequest>>(&app, peer, req, Some(None))
        .await
    {
        return r;
    }
    started(app.trash.start_empty().await)
}

/// Asks the running job to stop after the item it is on.
async fn stop(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, &headers) {
        return r;
    }
    app.trash.stop();
    no_store(StatusCode::NO_CONTENT.into_response())
}

async fn job(State(app): State<AppState>) -> Response {
    let list = app.trash.list();
    no_store(
        Json(TrashJob {
            job: list.job,
            retry: list.retry,
        })
        .into_response(),
    )
}

async fn retry(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, &headers) {
        return r;
    }
    started(app.trash.retry().await)
}

async fn ghost_delete(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: TrashName = match GATE.json(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let trash = app.trash.clone();
    let done = tokio::spawn(async move { trash.delete_ghost(body.name).await }).await;
    answer(done.unwrap_or_else(|_| Err("The deletion stopped".into())))
}
