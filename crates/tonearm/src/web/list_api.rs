use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};

use super::guard::{self, Gate, no_store};
use super::server::AppState;

const GATE: Gate = Gate::new("saving the library list needs");

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    Router::new()
        .route("/api/library-list", guard::origin_layer(app, get(status)))
        .route("/api/library-list/save", GATE.layer(app, post(save)))
}

async fn status(State(app): State<AppState>) -> Response {
    no_store(Json(app.library_list.status()).into_response())
}

async fn save(State(app): State<AppState>) -> Response {
    no_store(if app.library_list.write_now() {
        StatusCode::ACCEPTED.into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            "The library is not available",
        )
            .into_response()
    })
}
