//! Tags and names over HTTP (`/api/tidy…`). Reading is open like the rest of the interface;
//! asking MusicBrainz is gated like the cover finder's fetches. Nothing here writes to the
//! library.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::tidy::{BulkAction, BulkLookup};

use super::covers_api::{gate, json_body, no_store};
use super::server::AppState;
use crate::tidy::TidyError;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tidy", get(overview))
        .route("/api/tidy/lookup", post(lookup_all))
        .route("/api/tidy/album/{id}", get(album))
        .route("/api/tidy/album/{id}/search", post(search))
        .route("/api/tidy/names/{offset}", get(names))
        .route("/api/tidy/lidarr", get(lidarr))
        .layer(DefaultBodyLimit::max(1024))
}

fn error(e: TidyError) -> Response {
    let status = match &e {
        TidyError::NotFound => StatusCode::NOT_FOUND,
        TidyError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        TidyError::Busy(_) => StatusCode::CONFLICT,
    };
    no_store((status, e.to_string()).into_response())
}

fn answer<T: serde::Serialize>(r: Result<T, TidyError>) -> Response {
    match r {
        Ok(v) => no_store(Json(v).into_response()),
        Err(e) => error(e),
    }
}

async fn overview(State(app): State<AppState>) -> Response {
    answer(app.tidy.overview().await)
}

async fn album(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    answer(app.tidy.album(&id).await)
}

async fn names(State(app): State<AppState>, Path(offset): Path<u32>) -> Response {
    answer(app.tidy.names(offset as usize).await)
}

async fn search(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = gate(&app, peer, req.headers()) {
        return r;
    }
    match app.tidy.search(&id).await {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(e) => error(e),
    }
}

async fn lookup_all(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: BulkLookup = match json_body(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    let done = match body.action {
        BulkAction::Start => app.tidy.start_all().await,
        BulkAction::Cancel => {
            app.tidy.cancel_all();
            Ok(())
        }
    };
    match done {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(e) => error(e),
    }
}

async fn lidarr(State(app): State<AppState>) -> Response {
    no_store(
        Json(crate::tidy::naming::lidarr_naming(
            app.lidarr.naming().await,
        ))
        .into_response(),
    )
}
