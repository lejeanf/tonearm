use axum::Json;
use axum::extract::State;
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};

use super::guard::no_store;
use super::library_api::query_param;
use super::server::AppState;
use crate::playlists::TracksError;

pub(super) async fn tracks(State(app): State<AppState>, uri: Uri) -> Response {
    let Some(playlists) = &app.cfg.playlists else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let name = query_param(&uri, "name").unwrap_or_default();
    if !tonearm_proto::playlist::existing_name_ok(&name) {
        return StatusCode::NOT_FOUND.into_response();
    }
    no_store(match playlists.tracks(&name, &playlists.index()).await {
        Ok(t) => Json(t).into_response(),
        Err(TracksError::NotFound) => (StatusCode::NOT_FOUND, "No such playlist").into_response(),
        Err(TracksError::Unavailable(why)) => {
            (StatusCode::SERVICE_UNAVAILABLE, why).into_response()
        }
    })
}
