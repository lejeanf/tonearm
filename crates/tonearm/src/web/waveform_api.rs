//! `GET /api/waveform?uri=<path under the music root>`: the seek bar's peak envelope.
//!
//! - 200: [`BUCKETS`](crate::waveform::BUCKETS) bytes (0 to 255, the loudest slice is 255) with
//!   an `ETag` that changes when the file does, so a browser asks again cheaply and gets 304.
//! - 202 with `Retry-After`: being computed; ask again.
//! - 404: not an audio file under the music root, or a format that cannot be decoded.
//! - 503 with `Retry-After`: the decoder's queue is full.

use axum::extract::State;
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};

use super::library_api::query_param;
use super::server::AppState;
use crate::waveform::Lookup;

fn plain(status: StatusCode, retry_after: Option<&'static str>) -> Response {
    let mut r = status.into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    if let Some(s) = retry_after {
        h.insert(header::RETRY_AFTER, HeaderValue::from_static(s));
    }
    r
}

pub(super) async fn waveform(
    State(app): State<AppState>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let Some(path) = query_param(&uri, "uri") else {
        return plain(StatusCode::NOT_FOUND, None);
    };
    match app.waveforms.get(&path).await {
        Lookup::Unavailable => plain(StatusCode::NOT_FOUND, None),
        Lookup::Computing => plain(StatusCode::ACCEPTED, Some("2")),
        Lookup::Busy => plain(StatusCode::SERVICE_UNAVAILABLE, Some("5")),
        Lookup::Ready { key, bytes } => {
            let etag = format!("\"{key}\"");
            let fresh = headers
                .get_all(header::IF_NONE_MATCH)
                .iter()
                .filter_map(|v| v.to_str().ok())
                .flat_map(|v| v.split(','))
                .any(|t| t.trim() == etag);
            let mut resp = if fresh {
                StatusCode::NOT_MODIFIED.into_response()
            } else {
                bytes.to_vec().into_response()
            };
            let h = resp.headers_mut();
            if !fresh {
                h.insert(
                    header::CONTENT_TYPE,
                    HeaderValue::from_static("application/octet-stream"),
                );
            }
            if let Ok(v) = HeaderValue::from_str(&etag) {
                h.insert(header::ETAG, v);
            }
            h.insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("private, max-age=86400"),
            );
            h.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            resp
        }
    }
}
