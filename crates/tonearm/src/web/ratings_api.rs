use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use super::guard::no_store;
use super::server::AppState;

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/ratings/list", get(list))
        .route("/api/ratings/export", get(export))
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
