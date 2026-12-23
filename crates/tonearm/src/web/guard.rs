use std::fmt::Display;
use std::net::SocketAddr;

use axum::Json;
use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::middleware::{Next, from_fn_with_state};
use axum::response::{IntoResponse, Response};
use axum::routing::MethodRouter;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::admin::is_admin;
use super::body::{check_json_content_type, parse_json, refuse};
use super::server::{AppState, origin_allowed};

pub(super) const MAX_JSON: usize = 16 * 1024;

pub(super) fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

pub(super) fn reply<T: Serialize, E: Display>(r: Result<T, E>, ok: StatusCode) -> Response {
    no_store(match r {
        Ok(_) if ok == StatusCode::NO_CONTENT => ok.into_response(),
        Ok(v) => (ok, Json(v)).into_response(),
        Err(e) => (StatusCode::CONFLICT, e.to_string()).into_response(),
    })
}

pub(super) fn check_origin(
    app: &AppState,
    peer: SocketAddr,
    headers: &HeaderMap,
) -> Result<(), Response> {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if origin_allowed(headers, &app.cfg, trusted) {
        Ok(())
    } else {
        Err((StatusCode::FORBIDDEN, "origin not allowed").into_response())
    }
}

pub(super) struct Gate {
    needs: &'static str,
}

impl Gate {
    pub(super) const fn new(needs: &'static str) -> Self {
        Self { needs }
    }

    pub(super) fn layer(
        &'static self,
        app: &AppState,
        route: MethodRouter<AppState>,
    ) -> MethodRouter<AppState> {
        route.route_layer(from_fn_with_state((app.clone(), self), paired))
    }

    fn check(&self, app: &AppState, peer: SocketAddr, headers: &HeaderMap) -> Result<(), Response> {
        check_origin(app, peer, headers)?;
        if is_admin(headers, &app.cfg) {
            return Ok(());
        }
        Err((
            StatusCode::FORBIDDEN,
            format!(
                "{} a paired device: open the pairing link on this device first",
                self.needs
            ),
        )
            .into_response())
    }
}

async fn paired(
    State((app, gate)): State<(AppState, &'static Gate)>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    match gate.check(&app, peer, req.headers()) {
        Ok(()) => next.run(req).await,
        Err(refused) => refused,
    }
}

pub(super) fn origin_layer(
    app: &AppState,
    route: MethodRouter<AppState>,
) -> MethodRouter<AppState> {
    route.route_layer(from_fn_with_state(app.clone(), same_origin))
}

async fn same_origin(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    match check_origin(&app, peer, req.headers()) {
        Ok(()) => next.run(req).await,
        Err(refused) => refused,
    }
}

pub(super) async fn json<T: DeserializeOwned>(
    req: Request,
    empty: Option<T>,
) -> Result<T, Response> {
    body(req, MAX_JSON, empty).await
}

pub(super) async fn json_up_to<T: DeserializeOwned>(
    req: Request,
    max: usize,
) -> Result<T, Response> {
    body(req, max, None).await
}

async fn body<T: DeserializeOwned>(
    req: Request,
    max: usize,
    empty: Option<T>,
) -> Result<T, Response> {
    let (parts, body) = req.into_parts();
    let bytes = axum::body::to_bytes(body, max).await.map_err(|_| {
        refuse(StatusCode::PAYLOAD_TOO_LARGE, "the body is too large").into_response()
    })?;
    if bytes.is_empty()
        && let Some(v) = empty
    {
        return Ok(v);
    }
    check_json_content_type(&parts.headers).map_err(IntoResponse::into_response)?;
    parse_json(&bytes, max, "unexpected request body").map_err(IntoResponse::into_response)
}
