use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::podcast_browse::{Filters, Grouping, Length, Recent};
use tonearm_proto::podcasts::{DiscoverKind, EpisodeRef, FeedRef, KeysRequest, PlayEpisode};

use super::guard::{self, Gate, MAX_JSON, no_store};
use super::library_api::query_param;
use super::server::AppState;
use crate::podcasts::{PodcastError, stream};

const GATE: Gate = Gate::new("podcasts need");

pub(super) fn routes(app: &AppState) -> Router<AppState> {
    let gated = |route| GATE.layer(app, route);
    Router::new()
        .route("/api/podcasts", get(list))
        .route("/api/podcasts/keys", get(keys).merge(gated(post(set_keys))))
        .route(
            "/api/podcasts/search",
            guard::origin_layer(app, get(search)),
        )
        .route("/api/podcasts/subscribe", gated(post(subscribe)))
        .route("/api/podcasts/unsubscribe", gated(post(unsubscribe)))
        .route(
            "/api/podcasts/episodes",
            guard::origin_layer(app, get(episodes)),
        )
        .route(
            "/api/podcasts/discover",
            guard::origin_layer(app, get(discover)),
        )
        .route(
            "/api/podcasts/discover/categories",
            guard::origin_layer(app, get(discover_categories)),
        )
        .route(
            "/api/podcasts/browse",
            guard::origin_layer(app, get(browse)),
        )
        .route("/api/podcasts/download", gated(post(download)))
        .route(
            "/api/podcasts/remove-download",
            gated(post(remove_download)),
        )
        .route("/api/podcasts/play", gated(post(play)))
        .route("/podcast-audio/{feed}/{id}", get(stream))
        .layer(axum::extract::DefaultBodyLimit::max(MAX_JSON))
}

fn error(e: PodcastError) -> Response {
    let status = match &e {
        PodcastError::NoKey => StatusCode::CONFLICT,
        PodcastError::Invalid(_) => StatusCode::UNPROCESSABLE_ENTITY,
        PodcastError::Directory(_) => StatusCode::BAD_GATEWAY,
        PodcastError::NotFound => StatusCode::NOT_FOUND,
        PodcastError::Player(_) => StatusCode::SERVICE_UNAVAILABLE,
        PodcastError::Store(_) => StatusCode::INSUFFICIENT_STORAGE,
    };
    no_store((status, e.to_string()).into_response())
}

async fn list(State(app): State<AppState>) -> Response {
    no_store(Json(app.podcasts.list()).into_response())
}

async fn keys(State(app): State<AppState>) -> Response {
    no_store(Json(app.podcasts.keys_status()).into_response())
}

async fn set_keys(State(app): State<AppState>, req: Request) -> Response {
    let body: KeysRequest = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.set_keys(body) {
        Ok(s) => no_store(Json(s).into_response()),
        Err(e) => error(e),
    }
}

async fn search(State(app): State<AppState>, uri: Uri) -> Response {
    let text = |key: &str| query_param(&uri, key).unwrap_or_default();
    match app
        .podcasts
        .search(&text("q"), text("category").trim(), text("language").trim())
        .await
    {
        Ok(found) => no_store(Json(found).into_response()),
        Err(e) => error(e),
    }
}

async fn subscribe(State(app): State<AppState>, req: Request) -> Response {
    let body: FeedRef = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.subscribe(body.feed_id).await {
        Ok(show) => no_store(Json(show).into_response()),
        Err(e) => error(e),
    }
}

async fn episodes(State(app): State<AppState>, uri: Uri) -> Response {
    let Some(feed_id) = query_param(&uri, "feed").and_then(|v| v.parse::<u64>().ok()) else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let refresh = query_param(&uri, "refresh").is_some_and(|v| v == "1");
    match app.podcasts.show_episodes(feed_id, refresh).await {
        Ok(list) => no_store(Json(list).into_response()),
        Err(e) => error(e),
    }
}

async fn discover(State(app): State<AppState>, uri: Uri) -> Response {
    let text = |key: &str| query_param(&uri, key).unwrap_or_default();
    let Some(kind) = DiscoverKind::from_key(&text("kind")) else {
        return error(PodcastError::Invalid("that list is not offered".into()));
    };
    match app
        .podcasts
        .discover(kind, text("category").trim(), text("language").trim())
        .await
    {
        Ok(found) => no_store(Json(found).into_response()),
        Err(e) => error(e),
    }
}

async fn discover_categories(State(app): State<AppState>) -> Response {
    match app.podcasts.discover_categories().await {
        Ok(found) => no_store(Json(found).into_response()),
        Err(e) => error(e),
    }
}

async fn stream(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path((feed_id, id)): Path<(u64, String)>,
    uri: Uri,
    headers: HeaderMap,
) -> Response {
    let key = query_param(&uri, "k").unwrap_or_default();
    if !stream::local_caller(peer.ip(), &headers) || !app.podcasts.stream_allows(&key) {
        return no_store(StatusCode::FORBIDDEN.into_response());
    }
    let range = stream::single_range(headers.get(header::RANGE).and_then(|v| v.to_str().ok()));
    match app
        .podcasts
        .open_stream(feed_id, &id, range.as_deref())
        .await
    {
        Ok((head, body)) => {
            let partial = head.status == 206;
            let mut resp = Response::new(stream::pipe(body));
            *resp.status_mut() = if partial {
                StatusCode::PARTIAL_CONTENT
            } else {
                StatusCode::OK
            };
            let out = resp.headers_mut();
            let mut put = |name, value: &str| {
                if let Ok(v) = HeaderValue::from_str(value) {
                    out.insert(name, v);
                }
            };
            put(
                header::CONTENT_TYPE,
                head.get("content-type")
                    .filter(|t| t.starts_with("audio/"))
                    .unwrap_or("audio/mpeg"),
            );
            put(header::ACCEPT_RANGES, "bytes");
            put(header::CACHE_CONTROL, "no-store");
            if head.get("transfer-encoding").is_none()
                && let Some(n) = head.content_length()
            {
                put(header::CONTENT_LENGTH, &n.to_string());
            }
            if partial && let Some(r) = head.get("content-range") {
                put(header::CONTENT_RANGE, r);
            }
            resp
        }
        Err(e) => error(e),
    }
}

async fn browse(State(app): State<AppState>, uri: Uri) -> Response {
    let text = |key: &str| query_param(&uri, key).unwrap_or_default();
    let flag = |key: &str| text(key) == "1";
    let filters = Filters {
        category: text("category"),
        language: text("language"),
        length: Length::from_key(&text("length")).unwrap_or_default(),
        recent: Recent::from_key(&text("recent")).unwrap_or_default(),
        hide_explicit: flag("hide_explicit"),
        downloaded: flag("downloaded"),
        unplayed: flag("unplayed"),
    };
    let grouping = Grouping::from_key(&text("group")).unwrap_or_default();
    no_store(Json(app.podcasts.browse(&filters, grouping)).into_response())
}

async fn download(State(app): State<AppState>, req: Request) -> Response {
    let body: EpisodeRef = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.start_download(body.feed_id, &body.id) {
        Ok(()) => StatusCode::ACCEPTED.into_response(),
        Err(e) => error(e),
    }
}

async fn remove_download(State(app): State<AppState>, req: Request) -> Response {
    let body: EpisodeRef = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.remove_download(body.feed_id, &body.id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

async fn play(State(app): State<AppState>, req: Request) -> Response {
    let body: PlayEpisode = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app
        .podcasts
        .play(body.feed_id, &body.id, body.from_start)
        .await
    {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(e) => error(e),
    }
}

async fn unsubscribe(State(app): State<AppState>, req: Request) -> Response {
    let body: FeedRef = match guard::json(req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.podcasts.unsubscribe(body.feed_id) {
        Ok(true) => StatusCode::NO_CONTENT.into_response(),
        Ok(false) => StatusCode::NOT_FOUND.into_response(),
        Err(e) => error(e),
    }
}
