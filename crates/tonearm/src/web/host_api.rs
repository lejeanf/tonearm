use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::host::{Accepted, FolderRequest, Output};

use super::guard::{self, Gate, no_store};
use super::server::AppState;
use crate::host::Action;

const MAX_JSON: usize = 4 * 1024;
const GATE: Gate = Gate::new("folder and audio output changes need");

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    let gated = |route| GATE.layer(app, route);
    Router::new()
        .route("/api/host", get(info))
        .route("/api/host/test", gated(post(test)))
        .route("/api/host/folder", gated(post(folder)))
        .route("/api/host/output", gated(post(output)))
        .route("/api/host/refresh", gated(post(refresh)))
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

async fn test(State(app): State<AppState>, req: Request) -> Response {
    match guard::json::<FolderRequest>(req, None).await {
        Ok(b) => submit(&app, Action::Test { path: b.path }),
        Err(refused) => refused,
    }
}

async fn folder(State(app): State<AppState>, req: Request) -> Response {
    match guard::json::<FolderRequest>(req, None).await {
        Ok(b) => submit(&app, Action::Folder { path: b.path }),
        Err(refused) => refused,
    }
}

async fn output(State(app): State<AppState>, req: Request) -> Response {
    match guard::json::<Output>(req, None).await {
        Ok(output) => submit(&app, Action::Output { output }),
        Err(refused) => refused,
    }
}

async fn refresh(State(app): State<AppState>) -> Response {
    submit(&app, Action::Refresh)
}
