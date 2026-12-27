use axum::Json;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};

use super::guard::no_store;
use super::server::AppState;

pub(super) async fn notes(State(app): State<AppState>, Path(version): Path<String>) -> Response {
    let notes = app.cfg.updater.as_ref().and_then(|u| u.notes(&version));
    no_store(match notes {
        Some(text) => Json(text).into_response(),
        None => (
            StatusCode::NOT_FOUND,
            "The notes of this version are not here yet: check for updates first",
        )
            .into_response(),
    })
}
