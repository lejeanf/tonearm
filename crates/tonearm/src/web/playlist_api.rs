//! `GET /api/playlists/tracks?name=`: the tracks of one stored playlist, matched with the
//! library index (the list of playlists itself is pushed over the WebSocket).

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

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
    let mut resp = match playlists.tracks(&name, &playlists.index()).await {
        Ok(t) => Json(t).into_response(),
        Err(TracksError::NotFound) => (StatusCode::NOT_FOUND, "No such playlist").into_response(),
        Err(TracksError::Unavailable(why)) => {
            (StatusCode::SERVICE_UNAVAILABLE, why).into_response()
        }
    };
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}
