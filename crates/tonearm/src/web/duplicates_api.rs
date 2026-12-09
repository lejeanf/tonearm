//! The duplicate finder over HTTP; changes are gated like the cover finder's.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::de::DeserializeOwned;
use tonearm_proto::duplicates::{DupDismiss, DupDone, DupPaths};

use super::covers_api::{json_body_for, no_store};
use super::server::AppState;
use crate::duplicates::DupError;
use crate::duplicates::store::List;

/// How a refusal names this area.
const WHAT: &str = "duplicate changes";

async fn json_body<T: DeserializeOwned>(
    app: &AppState,
    peer: SocketAddr,
    req: Request,
    empty: Option<T>,
) -> Result<T, Response> {
    json_body_for(WHAT, app, peer, req, empty).await
}

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/duplicates", get(overview))
        .route("/api/duplicates/flagged", get(flagged))
        .route("/api/duplicates/aside", get(aside))
        .route("/api/duplicates/flag", post(flag))
        .route("/api/duplicates/unflag", post(unflag))
        .route("/api/duplicates/dismiss", post(dismiss))
        .route("/api/duplicates/set-aside", post(set_aside))
        .route("/api/duplicates/put-back", post(put_back))
        .route("/api/duplicates/empty", post(empty))
}

fn answer(r: Result<DupDone, DupError>) -> Response {
    match r {
        Ok(d) => no_store(Json(d).into_response()),
        Err(e) => no_store((StatusCode::CONFLICT, e.to_string()).into_response()),
    }
}

async fn overview(State(app): State<AppState>) -> Response {
    no_store(Json(app.duplicates.overview().await).into_response())
}

async fn flagged(State(app): State<AppState>) -> Response {
    no_store(Json(app.duplicates.list(List::Flagged)).into_response())
}

async fn aside(State(app): State<AppState>) -> Response {
    no_store(Json(app.duplicates.list(List::Aside)).into_response())
}

async fn paths(app: &AppState, peer: SocketAddr, req: Request) -> Result<Vec<String>, Response> {
    json_body::<DupPaths>(app, peer, req, None)
        .await
        .map(|b| b.paths)
}

async fn flag(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match paths(&app, peer, req).await {
        Ok(p) => answer(app.duplicates.flag(p).await),
        Err(r) => r,
    }
}

async fn unflag(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match paths(&app, peer, req).await {
        Ok(p) => answer(app.duplicates.unflag(p).await),
        Err(r) => r,
    }
}

async fn dismiss(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: DupDismiss = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.duplicates.dismiss(&body.id).await {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(e) => no_store((StatusCode::CONFLICT, e.to_string()).into_response()),
    }
}

/// Without a body: every exact copy that can be set aside now.
async fn set_aside(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let empty = Some(DupPaths { paths: Vec::new() });
    let wanted = match json_body::<DupPaths>(&app, peer, req, empty).await {
        Ok(b) => b.paths,
        Err(r) => return r,
    };
    answer(app.duplicates.set_aside(wanted).await)
}

async fn put_back(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    match paths(&app, peer, req).await {
        Ok(p) => answer(app.duplicates.put_back(p).await),
        Err(r) => r,
    }
}

async fn empty(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let empty = Some(DupPaths { paths: Vec::new() });
    if let Err(r) = json_body::<DupPaths>(&app, peer, req, empty).await {
        return r;
    }
    answer(app.duplicates.empty().await)
}
