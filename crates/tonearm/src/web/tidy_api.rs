use std::net::SocketAddr;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Path, Request, State};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::tidy::{
    ApplyConfident, ApplyFix, BulkAction, BulkLookup, EditTags, RenameRequest, Respell, RespellAll,
    TagsOf,
};

use super::guard::{Gate, no_store};
use super::server::AppState;
use crate::fileerror::FileError;
use crate::fsutil::off;
use crate::tidy::TidyError;

const MAX_PICKS: usize = 512 * 1024;
const MAX_EDIT: usize = 4 * 1024 * 1024;

const GATE: Gate = Gate::new("tag and file name changes need");

pub(super) fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/tidy", get(overview))
        .route("/api/tidy/lookup", post(lookup_all))
        .route("/api/tidy/album/{id}", get(album))
        .route("/api/tidy/album/{id}/search", post(search))
        .route("/api/tidy/names", get(names))
        .route("/api/tidy/names/{id}", get(renames))
        .route("/api/tidy/lidarr", get(lidarr))
        .route("/api/tidy/lidarr/apply", post(apply_lidarr))
        .route("/api/tidy/work", get(work))
        .route("/api/tidy/log", get(run_log))
        .route("/api/tidy/batches", get(batches))
        .route("/api/tidy/album/{id}/apply", post(apply))
        .route("/api/tidy/apply-confident", post(apply_confident))
        .route("/api/tidy/spelling", post(spelling))
        .route("/api/tidy/spellings", post(spellings))
        .route("/api/tidy/tags", post(tags))
        .route("/api/tidy/edit", post(edit))
        .route("/api/tidy/rename", post(rename))
        .route("/api/tidy/batch/{id}", get(batch))
        .route("/api/tidy/batch/{id}/undo", post(undo))
        .route("/api/tidy/run/{id}/undo", post(undo_run))
        .route("/api/tidy/stop", post(stop))
        .route("/api/tidy/retry", post(retry))
        .layer(DefaultBodyLimit::max(1024))
}

fn error(e: TidyError) -> Response {
    let status = match &e {
        TidyError::NotFound => StatusCode::NOT_FOUND,
        TidyError::Unavailable(_) => StatusCode::SERVICE_UNAVAILABLE,
        TidyError::Busy(_) | TidyError::Refused(_) => StatusCode::CONFLICT,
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

async fn names(State(app): State<AppState>) -> Response {
    answer(app.tidy.names().await)
}

async fn renames(State(app): State<AppState>, Path(id): Path<String>) -> Response {
    answer(app.tidy.renames_of(&id).await)
}

async fn search(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, req.headers()) {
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
    let body: BulkLookup = match GATE.json(&app, peer, req, None).await {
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

fn done(r: Result<(), TidyError>) -> Response {
    match r {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(e) => error(e),
    }
}

async fn work(State(app): State<AppState>) -> Response {
    let tidy = app.tidy.clone();
    match off(move || Ok::<_, FileError>(tidy.work())).await {
        Ok(w) => no_store(Json(w).into_response()),
        Err(e) => error(TidyError::Unavailable(e.to_string())),
    }
}

fn number(uri: &Uri, name: &str) -> Option<u64> {
    super::library_api::query_param(uri, name)?.parse().ok()
}

async fn run_log(State(app): State<AppState>, uri: Uri) -> Response {
    let after = number(&uri, "after").unwrap_or(0);
    no_store(Json(app.tidy.run_log(after)).into_response())
}

async fn batches(State(app): State<AppState>, uri: Uri) -> Response {
    let Some(before) = number(&uri, "before") else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let tidy = app.tidy.clone();
    match tokio::task::spawn_blocking(move || tidy.older_changes(before)).await {
        Ok(b) => no_store(Json(b).into_response()),
        Err(e) => error(TidyError::Unavailable(e.to_string())),
    }
}

async fn batch(State(app): State<AppState>, Path(id): Path<u64>) -> Response {
    let tidy = app.tidy.clone();
    match tokio::task::spawn_blocking(move || tidy.batch(id)).await {
        Ok(found) => answer(found.ok_or(TidyError::NotFound)),
        Err(e) => error(TidyError::Unavailable(e.to_string())),
    }
}

async fn apply(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<String>,
    req: Request,
) -> Response {
    let body: ApplyFix = match GATE.json(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.tidy.fix(&id, &body.version, body.candidate).await)
}

async fn apply_confident(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: ApplyConfident = match GATE.json_up_to(&app, peer, req, MAX_PICKS).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.tidy.fix_confident(&body.albums).await)
}

async fn tags(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: TagsOf = match GATE.json_up_to(&app, peer, req, MAX_PICKS).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    match app.tidy.tags(&body.files).await {
        Ok(t) => no_store(Json(t).into_response()),
        Err(e) => error(e),
    }
}

async fn edit(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: EditTags = match GATE.json_up_to(&app, peer, req, MAX_EDIT).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.tidy.edit(body.changes).await)
}

async fn spelling(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: Respell = match GATE.json(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.tidy.respell(&body.name).await)
}

async fn spellings(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: RespellAll = match GATE.json_up_to(&app, peer, req, MAX_PICKS).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.tidy.respell_all(&body.names).await)
}

async fn rename(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    let body: RenameRequest = match GATE.json(&app, peer, req, None).await {
        Ok(b) => b,
        Err(r) => return r,
    };
    done(app.tidy.rename(body.album.as_deref()).await)
}

async fn undo(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<u64>,
    req: Request,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, req.headers()) {
        return r;
    }
    done(app.tidy.undo(id).await)
}

async fn stop(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, req.headers()) {
        return r;
    }
    done(app.tidy.stop())
}

async fn retry(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, req.headers()) {
        return r;
    }
    done(app.tidy.retry().await)
}

async fn undo_run(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Path(id): Path<u64>,
    req: Request,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, req.headers()) {
        return r;
    }
    done(app.tidy.undo_run(id).await)
}

async fn apply_lidarr(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
) -> Response {
    if let Err(r) = GATE.check(&app, peer, req.headers()) {
        return r;
    }
    match app
        .lidarr
        .set_naming(crate::tidy::naming::lidarr_values())
        .await
    {
        Ok(()) => no_store(StatusCode::NO_CONTENT.into_response()),
        Err(e) => no_store((StatusCode::BAD_GATEWAY, e.problem().words()).into_response()),
    }
}
