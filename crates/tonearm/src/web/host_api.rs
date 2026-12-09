//! `/api/host`: the music folder and the audio output. Reading is open; every change (and the
//! folder test, which reads the server's disk) is an admin action.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::host::{Accepted, FolderRequest, Output};

use super::covers_api::{gate_for, json_body_for, no_store};
use super::server::AppState;
use crate::host::Action;

const MAX_JSON: usize = 4 * 1024;
const WHAT: &str = "folder and audio output changes";

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/host", get(info))
        .route("/api/host/test", post(test))
        .route("/api/host/folder", post(folder))
        .route("/api/host/output", post(output))
        .route("/api/host/refresh", post(refresh))
        .layer(DefaultBodyLimit::max(MAX_JSON))
}

async fn info(State(app): State<AppState>) -> Response {
    no_store(Json(app.host.info()).into_response())
}

fn submit(app: &AppState, action: Action) -> Response {
    no_store(match app.host.submit(action) {
        Ok(id) => (StatusCode::ACCEPTED, Json(Accepted { id })).into_response(),
        Err(e) => (StatusCode::UNPROCESSABLE_ENTITY, e).into_response(),
    })
}

async fn test(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match json_body_for::<FolderRequest>(WHAT, &app, peer, req, None).await {
        Ok(b) => submit(&app, Action::Test { path: b.path }),
        Err(refused) => refused,
    }
}

async fn folder(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match json_body_for::<FolderRequest>(WHAT, &app, peer, req, None).await {
        Ok(b) => submit(&app, Action::Folder { path: b.path }),
        Err(refused) => refused,
    }
}

async fn output(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match json_body_for::<Output>(WHAT, &app, peer, req, None).await {
        Ok(output) => submit(&app, Action::Output { output }),
        Err(refused) => refused,
    }
}

async fn refresh(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match gate_for(WHAT, &app, peer, req.headers()) {
        Ok(()) => submit(&app, Action::Refresh),
        Err(refused) => refused,
    }
}
