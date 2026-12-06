//! Optional admin token (`[web] admin_token = true`, off by default).
//!
//! When it is on, only a *paired* device may use admin actions (later milestones: installing
//! updates, changing settings that decide where the server sends requests). Playback and
//! browsing stay open to the local network.
//!
//! - The token is 32 random bytes (64 hex characters), created on first start and kept in
//!   `secrets.json` under `admin_token` (or provisioned as the systemd credential of that
//!   name). It is never sent to a client that does not already hold it.
//! - Pairing link: `http://<hostname>.local:<port>/#pair=<token>`, printed by `tonearm --pair-link`
//!   (the log only says that a token exists: it never contains the token). The token is in the fragment, so
//!   it never reaches a server log or a `Referer`. The page posts it to `POST /api/admin/pair`,
//!   which answers with an `HttpOnly`, `SameSite=Strict` cookie.
//! - Scripts can send `Authorization: Bearer <token>` instead of the cookie.
//! - Comparisons run in constant time.

use anyhow::{Context, Result};
use axum::Json;
use axum::body::Bytes;
use axum::extract::{ConnectInfo, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::json;
use std::net::SocketAddr;

use super::body::{check_json_content_type, parse_json};
use super::server::{AppState, WebConfig, last_value, origin_allowed};
use crate::secrets::{Secret, Secrets};

/// Cookie that carries the token on a paired device.
pub const COOKIE: &str = "tonearm_admin";
/// Name of the token in the secrets.
pub const SECRET_NAME: &str = "admin_token";
/// Random bytes in a token.
const TOKEN_BYTES: usize = 32;
/// Cookie lifetime (one year; pairing again renews it).
const COOKIE_MAX_AGE: u32 = 365 * 24 * 3600;
/// Largest body of `POST /api/admin/pair`.
pub(super) const MAX_BODY_BYTES: usize = 256;

/// At most one WARN about wrong pairing tokens per this long (a guessing script cannot flood
/// the journal); the attempts in between are counted into the next one.
const FAILURE_LOG_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

/// Rate limit for the "wrong token" log line.
#[derive(Debug, Default)]
pub(super) struct FailureLog {
    state: std::sync::Mutex<(Option<std::time::Instant>, u32)>,
}

impl FailureLog {
    /// Records a failure at `now`. `Some(n)` when it should be logged (the first one, then at
    /// most once per window), with `n` the failures that were not logged since the last line.
    fn record(&self, now: std::time::Instant) -> Option<u32> {
        let mut state = self.state.lock().unwrap_or_else(|p| p.into_inner());
        let (window_start, skipped) = &mut *state;
        match window_start {
            Some(start) if now.duration_since(*start) < FAILURE_LOG_WINDOW => {
                *skipped = skipped.saturating_add(1);
                None
            }
            _ => {
                *window_start = Some(now);
                Some(std::mem::take(skipped))
            }
        }
    }
}

/// The admin token. `Debug` never prints it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdminToken(Secret);

impl AdminToken {
    /// A token as stored: exactly 64 lowercase hex characters.
    pub fn parse(text: &str) -> Option<Self> {
        let t = text.trim();
        (t.len() == TOKEN_BYTES * 2 && t.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
            .then(|| Self(Secret::new(t)))
    }

    /// A fresh random token.
    fn generate() -> Result<Self> {
        let mut bytes = [0u8; TOKEN_BYTES];
        getrandom::fill(&mut bytes).map_err(|e| anyhow::anyhow!("no system randomness: {e}"))?;
        let hex: String = bytes.iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self(Secret::new(hex)))
    }

    /// Constant-time comparison with what a client sent.
    pub fn matches(&self, given: &str) -> bool {
        self.0.matches(given)
    }

    /// The link that pairs a device (token in the fragment).
    pub fn pair_link(&self, hostname: &str, port: u16) -> String {
        format!("http://{hostname}.local:{port}/#pair={}", self.0.expose())
    }
}

/// The token in `secrets`; `Ok(None)` when there is none yet.
pub fn read_token(secrets: &Secrets) -> Result<Option<AdminToken>> {
    secrets
        .get(SECRET_NAME)
        .map(|s| {
            AdminToken::parse(s.expose()).with_context(|| {
                format!("the {SECRET_NAME} secret is not 64 lowercase hex characters; remove it to generate a new one")
            })
        })
        .transpose()
}

/// The token in `secrets`, created and saved when missing. The flag says whether it was just
/// created.
pub fn load_or_create(secrets: &mut Secrets) -> Result<(AdminToken, bool)> {
    if let Some(t) = read_token(secrets)? {
        return Ok((t, false));
    }
    let token = AdminToken::generate()?;
    secrets.set(SECRET_NAME, token.0.clone())?;
    Ok((token, true))
}

/// The token a request carries: `Authorization: Bearer`, else the cookie.
fn presented(headers: &HeaderMap) -> Option<&str> {
    if let Some(t) = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
    {
        return Some(t.trim());
    }
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .find_map(|c| c.trim().strip_prefix(COOKIE)?.strip_prefix('='))
}

/// Whether the request may do admin things: always when the token is off.
pub(super) fn is_admin(headers: &HeaderMap, cfg: &WebConfig) -> bool {
    match &cfg.admin_token {
        None => true,
        Some(token) => presented(headers).is_some_and(|t| token.matches(t)),
    }
}

fn no_store(mut resp: Response) -> Response {
    resp.headers_mut()
        .insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    resp
}

/// `GET /api/admin`: `{"required":bool,"paired":bool}`.
pub(super) async fn status(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if !origin_allowed(&headers, &app.cfg, trusted) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    no_store(
        Json(json!({
            "required": app.cfg.admin_token.is_some(),
            "paired": app.cfg.admin_token.is_some() && is_admin(&headers, &app.cfg),
        }))
        .into_response(),
    )
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct PairBody {
    token: String,
}

/// `Set-Cookie` value: the token (or nothing, to unpair), `Secure` behind an HTTPS proxy.
fn cookie(value: &str, max_age: u32, secure: bool) -> Option<HeaderValue> {
    let secure = if secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{COOKIE}={value}; Path=/; HttpOnly; SameSite=Strict; Max-Age={max_age}{secure}"
    ))
    .ok()
}

/// Whether the client reached the proxy over HTTPS (`trusted`: the peer is a trusted proxy).
fn behind_https(headers: &HeaderMap, trusted: bool) -> bool {
    trusted
        && headers
            .get("x-forwarded-proto")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|p| last_value(p).eq_ignore_ascii_case("https"))
}

/// `POST /api/admin/pair` with `{"token":"…"}`: on a match, the cookie that pairs this device.
pub(super) async fn pair(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if !origin_allowed(&headers, &app.cfg, trusted) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let Some(token) = &app.cfg.admin_token else {
        return (StatusCode::NOT_FOUND, "the admin token is not enabled").into_response();
    };
    if let Err(refused) = check_json_content_type(&headers) {
        return refused.into_response();
    }
    let PairBody { token: given } =
        match parse_json(&body, MAX_BODY_BYTES, "expected {\"token\": \"…\"}") {
            Ok(b) => b,
            Err(refused) => return refused.into_response(),
        };
    if !token.matches(given.trim()) {
        tracing::debug!("refused an admin pairing attempt with a wrong token");
        if let Some(earlier) = app.pair_failures.record(std::time::Instant::now()) {
            tracing::warn!(
                since_last_warning = earlier,
                "refused an admin pairing attempt with a wrong token (further attempts within {}s are counted, not logged each)",
                FAILURE_LOG_WINDOW.as_secs()
            );
        }
        return (StatusCode::FORBIDDEN, "wrong pairing token").into_response();
    }
    let Some(set) = cookie(
        given.trim(),
        COOKIE_MAX_AGE,
        behind_https(&headers, trusted),
    ) else {
        return StatusCode::INTERNAL_SERVER_ERROR.into_response();
    };
    tracing::info!("a device was paired as admin");
    let mut resp = Json(json!({"required": true, "paired": true})).into_response();
    resp.headers_mut().insert(header::SET_COOKIE, set);
    no_store(resp)
}

/// `POST /api/admin/unpair`: forget the cookie on this device.
pub(super) async fn unpair(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    headers: HeaderMap,
) -> Response {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    if !origin_allowed(&headers, &app.cfg, trusted) {
        return (StatusCode::FORBIDDEN, "origin not allowed").into_response();
    }
    let mut resp = Json(json!({
        "required": app.cfg.admin_token.is_some(),
        "paired": false,
    }))
    .into_response();
    if let Some(set) = cookie("", 0, behind_https(&headers, trusted)) {
        resp.headers_mut().insert(header::SET_COOKIE, set);
    }
    no_store(resp)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn token() -> AdminToken {
        AdminToken::parse(&"ab".repeat(32)).unwrap()
    }

    #[test]
    fn tokens_are_strict_and_never_printed() {
        assert!(AdminToken::parse(&"0f".repeat(32)).is_some());
        assert!(AdminToken::parse(&format!("{}\n", "0f".repeat(32))).is_some());
        for bad in [
            "",
            "abc",
            &"AB".repeat(32),
            &"0f".repeat(31),
            &"0g".repeat(32),
            &"0f".repeat(33),
        ] {
            assert!(AdminToken::parse(bad).is_none(), "{bad}");
        }
        assert!(!format!("{:?}", token()).contains("abab"));
        assert!(token().matches(&"ab".repeat(32)));
        assert!(!token().matches(&"ab".repeat(31)));
        assert!(!token().matches(&format!("{}ac", "ab".repeat(31))));
        assert_eq!(
            token().pair_link("tonearm", 8080),
            format!("http://tonearm.local:8080/#pair={}", "ab".repeat(32))
        );
    }

    #[test]
    fn the_token_comes_from_the_bearer_header_or_the_cookie() {
        let cfg = WebConfig {
            admin_token: Some(token()),
            ..WebConfig::default()
        };
        let with = |k: header::HeaderName, v: String| {
            let mut h = HeaderMap::new();
            h.insert(k, HeaderValue::from_str(&v).unwrap());
            h
        };
        let good = "ab".repeat(32);
        assert!(is_admin(
            &with(header::COOKIE, format!("a=1; {COOKIE}={good}; b=2")),
            &cfg
        ));
        assert!(is_admin(
            &with(header::AUTHORIZATION, format!("Bearer {good}")),
            &cfg
        ));
        assert!(!is_admin(&HeaderMap::new(), &cfg));
        assert!(!is_admin(
            &with(header::COOKIE, format!("{COOKIE}=00{}", &good[2..])),
            &cfg
        ));
        assert!(!is_admin(
            &with(header::COOKIE, format!("x{COOKIE}={good}")),
            &cfg
        ));
        // Off: everyone is admin.
        assert!(is_admin(&HeaderMap::new(), &WebConfig::default()));
    }

    #[test]
    fn the_secure_cookie_follows_the_rightmost_forwarded_proto_only_when_trusted() {
        let proto = |v: &str| {
            let mut h = HeaderMap::new();
            h.insert("x-forwarded-proto", HeaderValue::from_str(v).unwrap());
            h
        };
        assert!(behind_https(&proto("https"), true));
        assert!(behind_https(&proto("http, HTTPS "), true));
        assert!(!behind_https(&proto("https, http"), true));
        assert!(!behind_https(&HeaderMap::new(), true));
        assert!(!behind_https(&proto("https"), false));
    }

    #[test]
    fn wrong_token_warnings_are_rate_limited_and_counted() {
        let log = FailureLog::default();
        let t0 = std::time::Instant::now();
        let secs = std::time::Duration::from_secs;
        assert_eq!(log.record(t0), Some(0));
        assert_eq!(log.record(t0 + secs(1)), None);
        assert_eq!(log.record(t0 + secs(59)), None);
        assert_eq!(log.record(t0 + secs(60)), Some(2));
        assert_eq!(log.record(t0 + secs(61)), None);
        assert_eq!(log.record(t0 + secs(200)), Some(1));
    }

    #[test]
    fn the_token_is_created_once_stored_in_the_secrets_and_kept() {
        let dir = std::env::temp_dir().join(format!("tonearm-admin-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let (mut secrets, _) = Secrets::load(&dir, None).unwrap();
        assert!(read_token(&secrets).unwrap().is_none());
        let (first, created) = load_or_create(&mut secrets).unwrap();
        assert!(created);
        // A fresh load (a restart) finds the same token.
        let (mut secrets, _) = Secrets::load(&dir, None).unwrap();
        let (again, created) = load_or_create(&mut secrets).unwrap();
        assert!(!created);
        assert_eq!(first, again);
        // A malformed one is an error, never replaced silently.
        secrets.set(SECRET_NAME, Secret::new("garbage")).unwrap();
        assert!(load_or_create(&mut secrets).is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
