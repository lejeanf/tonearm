use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::duplicates::{DupDismiss, DupFix, DupPaths};

use super::guard::{self, Gate, no_store, reply};
use super::server::AppState;

const GATE: Gate = Gate::new("duplicate changes need");

const MAX_PATHS_JSON: usize = 8 * 1024 * 1024;

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    let gated = |route| GATE.layer(app, route);
    Router::new()
        .route("/api/duplicates", get(overview))
        .route("/api/duplicates/flagged", get(flagged))
        .route("/api/duplicates/flag", gated(post(flag)))
        .route("/api/duplicates/unflag", gated(post(unflag)))
        .route("/api/duplicates/dismiss", gated(post(dismiss)))
        .route("/api/duplicates/set-aside", gated(post(set_aside)))
        .route("/api/duplicates/fix", gated(post(fix)))
}

async fn overview(State(app): State<AppState>) -> Response {
    no_store(Json(app.duplicates.overview().await).into_response())
}

async fn flagged(State(app): State<AppState>) -> Response {
    no_store(Json(app.duplicates.flagged()).into_response())
}

async fn paths(req: Request) -> Result<Vec<String>, Response> {
    guard::json_up_to::<DupPaths>(req, MAX_PATHS_JSON)
        .await
        .map(|b| b.paths)
}

async fn flag(State(app): State<AppState>, req: Request) -> Response {
    match paths(req).await {
        Ok(p) => reply(app.duplicates.flag(p).await, StatusCode::OK),
        Err(r) => r,
    }
}

async fn unflag(State(app): State<AppState>, req: Request) -> Response {
    match paths(req).await {
        Ok(p) => reply(app.duplicates.unflag(p).await, StatusCode::OK),
        Err(r) => r,
    }
}

async fn dismiss(State(app): State<AppState>, req: Request) -> Response {
    let body: DupDismiss = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    reply(
        app.duplicates.dismiss(&body.id).await,
        StatusCode::NO_CONTENT,
    )
}

async fn set_aside(State(app): State<AppState>, req: Request) -> Response {
    let empty = Some(DupPaths { paths: Vec::new() });
    let wanted = match guard::json::<DupPaths>(req, empty).await {
        Ok(b) => b.paths,
        Err(r) => return r,
    };
    reply(app.duplicates.set_aside(wanted).await, StatusCode::ACCEPTED)
}

async fn fix(State(app): State<AppState>, req: Request) -> Response {
    match guard::json_up_to::<DupFix>(req, MAX_PATHS_JSON).await {
        Ok(b) => reply(
            app.duplicates.fix(b.flag, b.aside).await,
            StatusCode::ACCEPTED,
        ),
        Err(r) => r,
    }
}
