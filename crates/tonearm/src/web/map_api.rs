use axum::extract::State;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};

use super::guard::{self, no_store};
use super::server::AppState;

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    Router::new().route("/api/music-map", guard::origin_layer(app, get(status)))
}

async fn status(State(app): State<AppState>) -> Response {
    no_store(Json(app.map.status()).into_response())
}
