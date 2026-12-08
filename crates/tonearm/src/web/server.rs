//! Axum HTTP + JSON WebSocket server.
//!
//! - `GET /ws` upgrades to a WebSocket carrying JSON text frames ([`super::ws`]).
//! - `GET /api/health` returns [`tonearm_proto::Health`].
//! - `/api/admin*`: the optional admin token ([`super::admin`]).
//! - every other `GET` serves the embedded interface ([`crate::assets`]); unknown paths that
//!   ask for HTML fall back to `index.html` (client-side routes), anything else is a 404.
//!   Only embedded names are ever served, so path traversal is impossible.
//! - the client IP used in logs and limits is the peer address, or the rightmost
//!   `X-Forwarded-For` entry (appended by the proxy) when `trust_forwarded_headers` is on *and*
//!   the TCP peer is in `trusted_proxies` ([`WebConfig::trusts_forwarded_from`]); the same
//!   condition decides whether `X-Forwarded-Host` / `-Proto` count. A direct client's
//!   forwarded headers are ignored.
//! - every request must name a known host (DNS-rebinding guard, [`host_allowed`]): an IP
//!   literal, `localhost`, a `.local` name, the configured hostname, or an entry of
//!   `allowed_hosts` / `allowed_origins`. Anything else gets 421 before any route runs.
//! - `GET /api/waveform?uri=` is the seek bar's peak envelope ([`super::waveform_api`]).
//! - `/ws` and `/api/admin*` reject cross-site browser requests (403): an `Origin` header must
//!   match the request host or an entry of `allowed_origins`.
//! - every response carries a Content-Security-Policy (no framing, no inline code except the
//!   hashed loader), `X-Frame-Options: DENY`, `X-Content-Type-Options: nosniff`,
//!   `Referrer-Policy: no-referrer`, `Cross-Origin-Opener-Policy: same-origin` and
//!   `Cross-Origin-Resource-Policy: same-origin` ([`security_headers`]).
//! - a client gets [`HEADER_READ_TIMEOUT`] to send its request headers (slow-header attacks;
//!   this also bounds an idle keep-alive connection) and [`REQUEST_TIMEOUT`] to deliver the
//!   rest of a non-WebSocket request (slow-body attacks, answered 408); `/api/lidarr/*` reads its
//!   body within that time too, then gets [`LIDARR_REQUEST_TIMEOUT`] to answer, because
//!   Lidarr's searches and lookups ask its metadata server (up to 45 s each). At most
//!   [`MAX_CONNECTIONS`] HTTP connections are served at once, and WebSockets are capped at
//!   [`MAX_WS_TOTAL`], [`MAX_WS_PER_IP`] per client address (503 beyond).

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::{Health, HealthStatus};

use super::cidr::Cidr;
use super::ws::WsSlots;
use crate::assets::{self, AssetSet};
use crate::config::Config;
use crate::room::Room;
use crate::settings::{Settings, Values};

/// Time a client has to send a request's headers (also how long an idle keep-alive connection
/// stays open).
pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
/// Time a request (body read and handler) may take once its headers are in; WebSocket upgrades
/// are exempt (the upgraded socket is not a request).
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// Time a `/api/lidarr/*` request may take once its body is read: longer than two of the
/// Lidarr client's long calls (45 s each: an artist and an album lookup in one request).
pub const LIDARR_REQUEST_TIMEOUT: Duration = Duration::from_secs(100);
/// HTTP connections served at once (WebSockets are counted separately once upgraded).
pub const MAX_CONNECTIONS: usize = 256;
/// Open WebSockets, in total and per client address.
pub const MAX_WS_TOTAL: usize = 64;
pub const MAX_WS_PER_IP: usize = 16;

/// Web server settings.
#[derive(Debug, Clone)]
pub struct WebConfig {
    /// Trust `X-Forwarded-For` / `X-Forwarded-Host` / `X-Forwarded-Proto` (behind a proxy), from
    /// peers in [`Self::trusted_proxies`] only.
    pub trust_forwarded_headers: bool,
    /// The proxies whose forwarded headers are believed; empty = none, whatever the flag says.
    pub trusted_proxies: Vec<Cidr>,
    /// See [`REQUEST_TIMEOUT`] (a field so tests can shorten it).
    pub request_timeout: Duration,
    /// See [`LIDARR_REQUEST_TIMEOUT`] (a field so tests can shorten it).
    pub lidarr_request_timeout: Duration,
    /// Extra origins (`scheme://host[:port]`) allowed to open `/ws`.
    pub allowed_origins: Vec<String>,
    /// Extra host names the interface is reached by, on top of IP literals, `localhost`,
    /// `.local` names and [`Self::hostname`].
    pub allowed_hosts: Vec<String>,
    /// `[web] hostname` (accepted bare and as `<name>.local`).
    pub hostname: String,
    /// The admin token when it is on (see [`super::admin`]); `None` = off.
    pub admin_token: Option<super::admin::AdminToken>,
    /// Where `radios.json` lives; `None` keeps the favourites in memory only (tests).
    pub state_dir: Option<std::path::PathBuf>,
    /// Tests only: the logo proxy connects here whatever the logo's host name resolves to (the
    /// fake image server is on the loopback address, which the SSRF guard refuses). The
    /// address text is still checked.
    #[doc(hidden)]
    pub logo_connect_to: Option<SocketAddr>,
    /// `[radio] directory_url`: a radio-browser mirror of the administrator's choice (a
    /// private address is allowed); empty uses radio-browser's own servers.
    pub directory_url: String,
    /// Tests only: the directory's servers, checked like any other address, and where every
    /// connection of the directory and the address resolver goes.
    #[doc(hidden)]
    pub directory_servers: Vec<String>,
    #[doc(hidden)]
    pub directory_connect_to: Option<SocketAddr>,
    /// The player engine (M1); `None` in tests that do not need one.
    pub player: Option<crate::engine::Handle>,
    /// The music library (M2); `None` in tests that do not need one.
    pub library: Option<crate::library::Handle>,
    /// The stored playlists (M4); `None` in tests that do not need them.
    pub playlists: Option<crate::playlists::Handle>,
    /// `[library] music_root`: the only place `cover.jpg` is ever written.
    pub music_root: std::path::PathBuf,
    /// `[library] cover_sources`: whether the cover finder may ask online sources.
    pub cover_sources: bool,
    /// The player, for the tag scan, which reads its database.
    pub mpd: Option<crate::mpd::Client>,
    /// Tests: the album source the cover finder works on, in place of `library` (with neither,
    /// it scans the folders of `music_root`).
    pub albums: Option<crate::covers::Library>,
    /// Where the optional cover-source keys are kept; `None` keeps them in memory (tests).
    pub secrets: Option<Arc<std::sync::Mutex<crate::secrets::Secrets>>>,
    /// Tests only: where the cover sources answer, and the address every cover fetch
    /// connects to (like [`Self::logo_connect_to`]).
    #[doc(hidden)]
    pub cover_urls: crate::covers::sources::SourceUrls,
    /// `[library] musicbrainz_url`: a MusicBrainz mirror for Requests; empty: musicbrainz.org.
    pub musicbrainz_mirror: String,
    #[doc(hidden)]
    pub covers_connect_to: Option<SocketAddr>,
    /// The outbound fetcher shared by the cover finder, the artist photo pass and Discover's
    /// MusicBrainz lookups, so its pacing (one request a second per host) holds across all
    /// three. Unset: one made here.
    pub fetcher: Option<Arc<crate::net::Fetcher>>,
    /// Tests only: how often Lidarr is polled while a download is in flight.
    #[doc(hidden)]
    pub lidarr_poll: Option<Duration>,
    /// Tests only: the cover and ListenBrainz fetches connect here; ListenBrainz's address.
    #[doc(hidden)]
    pub discover_connect_to: Option<SocketAddr>,
    #[doc(hidden)]
    pub listenbrainz_url: Option<String>,
    /// Settings changed from the interface (and the room link that follows them).
    pub settings: Arc<Settings>,
    /// The updater; `None` in tests that do not need one (the interface then shows the
    /// running version only).
    pub updater: Option<Arc<crate::update::Updater>>,
    /// Tests only: accept devices on the loopback address (a fake Shelly), the clock rules
    /// are checked against, and faster polling.
    #[doc(hidden)]
    pub shelly_allow_loopback: bool,
    #[doc(hidden)]
    pub automation_clock: Option<crate::automation::ClockRef>,
    #[doc(hidden)]
    pub automation_timing: crate::automation::Timing,
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            trust_forwarded_headers: false,
            trusted_proxies: Vec::new(),
            request_timeout: REQUEST_TIMEOUT,
            lidarr_request_timeout: LIDARR_REQUEST_TIMEOUT,
            allowed_origins: Vec::new(),
            allowed_hosts: Vec::new(),
            hostname: String::new(),
            admin_token: None,
            state_dir: None,
            logo_connect_to: None,
            directory_url: String::new(),
            directory_servers: Vec::new(),
            directory_connect_to: None,
            player: None,
            library: None,
            playlists: None,
            music_root: std::path::PathBuf::from("/srv/music"),
            cover_sources: true,
            mpd: None,
            albums: None,
            secrets: None,
            cover_urls: crate::covers::sources::SourceUrls::default(),
            musicbrainz_mirror: String::new(),
            covers_connect_to: None,
            fetcher: None,
            lidarr_poll: None,
            discover_connect_to: None,
            listenbrainz_url: None,
            settings: Settings::in_memory(Values::new()),
            updater: None,
            shelly_allow_loopback: false,
            automation_clock: None,
            automation_timing: crate::automation::Timing::default(),
        }
    }
}

impl WebConfig {
    /// The settings of `cfg`; the token is loaded by `main` (it may have to create it).
    pub fn from_config(
        cfg: &Config,
        admin_token: Option<super::admin::AdminToken>,
        settings: Arc<Settings>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            trust_forwarded_headers: cfg.web.trust_forwarded_headers,
            trusted_proxies: cfg.web.parse_trusted_proxies()?,
            request_timeout: REQUEST_TIMEOUT,
            lidarr_request_timeout: LIDARR_REQUEST_TIMEOUT,
            allowed_origins: cfg.web.allowed_origins.clone(),
            allowed_hosts: cfg.web.allowed_hosts.clone(),
            hostname: cfg.web.hostname.clone(),
            admin_token,
            state_dir: Some(cfg.storage.state_dir.clone()),
            logo_connect_to: None,
            directory_url: cfg.radio.directory_url.trim().to_owned(),
            directory_servers: Vec::new(),
            directory_connect_to: None,
            player: None,
            library: None,
            playlists: None,
            music_root: cfg.library.music_root.clone(),
            cover_sources: cfg.library.cover_sources,
            mpd: None,
            albums: None,
            secrets: None,
            cover_urls: crate::covers::sources::SourceUrls::default(),
            musicbrainz_mirror: cfg.library.musicbrainz_url.trim().to_owned(),
            covers_connect_to: None,
            fetcher: None,
            lidarr_poll: None,
            discover_connect_to: None,
            listenbrainz_url: None,
            settings,
            updater: None,
            shelly_allow_loopback: false,
            automation_clock: None,
            automation_timing: crate::automation::Timing::default(),
        })
    }

    /// Whether forwarded headers of a request whose TCP peer is `peer` are believed: the flag is
    /// on and the peer is one of the configured proxies.
    pub fn trusts_forwarded_from(&self, peer: IpAddr) -> bool {
        self.trust_forwarded_headers && self.trusted_proxies.iter().any(|p| p.contains(peer))
    }
}

/// Shared by every handler. Later milestones add the player and library handles here.
#[derive(Clone)]
pub(super) struct AppState {
    pub(super) cfg: Arc<WebConfig>,
    pub(super) assets: &'static AssetSet,
    pub(super) started: tokio::time::Instant,
    pub(super) ws_slots: Arc<WsSlots>,
    pub(super) pair_failures: Arc<super::admin::FailureLog>,
    pub(super) radios: Arc<crate::radio::RadioStore>,
    pub(super) logos: Arc<crate::radio::logo::Logos>,
    pub(super) directory: Arc<crate::radio::directory::Directory>,
    pub(super) room: Room,
    pub(super) covers: Arc<crate::covers::Covers>,
    pub(super) automations: crate::automation::Automations,
    pub(super) lidarr: crate::lidarr::Lidarr,
    pub(super) waveforms: Arc<crate::waveform::Waveforms>,
    pub(super) tidy: Arc<crate::tidy::Tidy>,
    pub(super) duplicates: Arc<crate::duplicates::Duplicates>,
}

/// How the station directory is reached: the test servers, else the configured mirror, else
/// radio-browser's own.
fn directory_config(cfg: &WebConfig) -> crate::radio::directory::DirectoryConfig {
    let (servers, trusted) = if !cfg.directory_servers.is_empty() {
        (cfg.directory_servers.clone(), false)
    } else if !cfg.directory_url.is_empty() {
        (vec![cfg.directory_url.clone()], true)
    } else {
        (Vec::new(), false)
    };
    crate::radio::directory::DirectoryConfig {
        servers,
        trusted,
        connect_to: cfg.directory_connect_to,
    }
}

/// Build the router (HTTP + WebSocket). Starts the room link, so it needs a Tokio runtime.
pub fn router(cfg: WebConfig, assets: &'static AssetSet) -> Router {
    let radios = crate::radio::RadioStore::open(cfg.state_dir.as_deref());
    let logos = crate::radio::logo::Logos::new(cfg.state_dir.as_deref(), cfg.logo_connect_to);
    let directory = crate::radio::directory::Directory::new(directory_config(&cfg));
    let room = Room::start(cfg.settings.clone());
    // The cover finder works on the library index; without one (tests, no MPD), on a scan of
    // the music root's folders.
    let library: Arc<dyn crate::covers::AlbumSource> = match (&cfg.albums, &cfg.library) {
        (Some(l), _) => l.0.clone(),
        (None, Some(lib)) => Arc::new(crate::covers::LibrarySource(lib.clone())),
        (None, None) => Arc::new(crate::covers::ScanSource(crate::covers::FolderScan::start(
            cfg.music_root.clone(),
        ))),
    };
    let fetcher = cfg
        .fetcher
        .clone()
        .unwrap_or_else(|| crate::net::Fetcher::new(cfg.covers_connect_to));
    let covers = crate::covers::Covers::start(crate::covers::CoversConfig {
        music_root: cfg.music_root.clone(),
        state_dir: cfg.state_dir.clone(),
        library,
        http: fetcher.clone(),
        urls: cfg.cover_urls.clone(),
        online: cfg.cover_sources,
        secrets: cfg.secrets.clone(),
        activity: cfg.player.clone(),
    });
    let automations = crate::automation::Automations::start(crate::automation::Config {
        state_dir: cfg.state_dir.clone(),
        room: room.clone(),
        player: cfg.player.clone(),
        playlists: cfg.playlists.clone(),
        radios: radios.clone(),
        secrets: cfg.secrets.clone(),
        clock: cfg.automation_clock.clone().map_or_else(
            || std::sync::Arc::new(crate::automation::SystemClock::new()) as _,
            |c| c.0,
        ),
        timing: cfg.automation_timing,
        policy: crate::automation::shelly::Policy {
            allow_loopback: cfg.shelly_allow_loopback,
        },
    });
    let lidarr = crate::lidarr::Lidarr::start(crate::lidarr::LidarrConfig {
        settings: cfg.settings.clone(),
        secrets: cfg.secrets.clone(),
        state_dir: cfg.state_dir.clone(),
        library: cfg.library.clone(),
        music_root: cfg.music_root.clone(),
        poll: cfg.lidarr_poll,
        connect_to: cfg.discover_connect_to,
        listenbrainz_url: cfg.listenbrainz_url.clone(),
        musicbrainz: fetcher.clone(),
        musicbrainz_url: if cfg.musicbrainz_mirror.is_empty() {
            cfg.cover_urls.musicbrainz.clone()
        } else {
            cfg.musicbrainz_mirror.clone()
        },
        musicbrainz_mirror: !cfg.musicbrainz_mirror.is_empty(),
    });
    let waveforms =
        crate::waveform::Waveforms::new(cfg.music_root.clone(), cfg.state_dir.as_deref());
    if let Some(player) = &cfg.player {
        crate::waveform::spawn_prefetch(waveforms.clone(), player.clone());
    }
    if let Some(library) = &cfg.library {
        library.use_artist_images(std::sync::Arc::new(lidarr.clone()));
    }
    let tidy = crate::tidy::Tidy::new(crate::tidy::Config {
        mpd: cfg.mpd.clone(),
        music_root: Some(cfg.music_root.clone()),
        state_dir: cfg.state_dir.clone(),
        http: fetcher,
        musicbrainz: cfg.cover_urls.musicbrainz.clone(),
        online: cfg.cover_sources,
        lidarr: Some(lidarr.clone()),
    });
    let duplicates = crate::duplicates::Duplicates::start(crate::duplicates::Config {
        library: cfg.library.clone(),
        music_root: cfg.music_root.clone(),
        state_dir: cfg.state_dir.clone(),
        mpd: cfg.mpd.clone(),
    });
    let state = AppState {
        duplicates,
        room,
        automations,
        covers,
        lidarr,
        waveforms,
        tidy,
        cfg: Arc::new(cfg),
        assets,
        started: tokio::time::Instant::now(),
        ws_slots: Arc::default(),
        pair_failures: Arc::default(),
        radios,
        logos,
        directory,
    };
    Router::new()
        .route("/ws", get(super::ws::handler))
        .route("/api/health", get(health))
        .route("/api/admin", get(super::admin::status))
        .route(
            "/api/admin/pair",
            post(super::admin::pair).layer(DefaultBodyLimit::max(super::admin::MAX_BODY_BYTES)),
        )
        .route("/api/admin/unpair", post(super::admin::unpair))
        .route(
            "/api/radio/import/mympd",
            post(super::radio_api::preview)
                .layer(DefaultBodyLimit::max(super::radio_api::MAX_BODY_BYTES)),
        )
        .route(
            "/api/radio/import/commit",
            post(super::radio_api::commit)
                .layer(DefaultBodyLimit::max(super::radio_api::MAX_BODY_BYTES)),
        )
        .route("/api/radio/logo/{id}", get(super::radio_api::logo))
        .route("/api/radio/search", get(super::radio_api::search))
        .route("/api/radio/filters", get(super::radio_api::filters))
        .route("/api/library/index/{hash}", get(super::library_api::index))
        .route("/api/library/album/{id}", get(super::library_api::album))
        .route("/api/library/search", get(super::library_api::search))
        .route("/api/playlists/tracks", get(super::playlist_api::tracks))
        .route(
            "/api/cover/{album}/{size}/{v}",
            get(super::library_api::cover),
        )
        .route("/api/waveform", get(super::waveform_api::waveform))
        .route(
            "/api/artist/{id}/{size}/{v}",
            get(super::library_api::artist_photo),
        )
        .route(
            "/api/artists/pictures",
            get(super::library_api::artist_pictures),
        )
        .merge(super::covers_api::routes())
        .merge(super::lidarr_api::routes())
        .merge(super::tidy_api::routes())
        .merge(super::duplicates_api::routes())
        .fallback(get(static_handler))
        // Inside the host guard, so a 408 carries the security headers too.
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            request_timeout,
        ))
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            host_guard,
        ))
        .with_state(state)
}

/// Serve until `shutdown` completes, then let open requests finish (upgraded WebSockets are
/// not waited for).
pub async fn serve(
    listener: tokio::net::TcpListener,
    cfg: WebConfig,
    assets: &'static AssetSet,
    shutdown: impl Future<Output = ()>,
) -> anyhow::Result<()> {
    tracing::info!(
        hosts = %accepted_hosts(&cfg),
        "answering for these host names (others get 421; add yours to [web] allowed_hosts)"
    );
    let app = router(cfg, assets);
    // Each connection task holds a receiver; closing the sender asks them to finish.
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(());
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
                    // Out of file descriptors and the like: back off instead of spinning.
                    tracing::warn!(error = %e, "cannot accept a connection");
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    continue;
                }
            },
            () = &mut shutdown => break,
        };
        let Ok(permit) = slots.clone().try_acquire_owned() else {
            tracing::debug!(peer = %peer.ip(), "too many connections, closing a new one");
            continue;
        };
        let app = app.clone();
        let mut stop = stop_rx.clone();
        tokio::spawn(async move {
            serve_connection(stream, peer, app, &mut stop).await;
            drop(permit);
        });
    }
    drop(listener);
    drop(stop_rx);
    stop_tx.send_replace(());
    let _ = tokio::time::timeout(Duration::from_secs(5), stop_tx.closed()).await;
    Ok(())
}

/// One HTTP/1 connection: headers must arrive within [`HEADER_READ_TIMEOUT`], the peer address
/// is passed to handlers as `ConnectInfo`, and a change on `stop` starts a graceful close.
async fn serve_connection(
    stream: tokio::net::TcpStream,
    peer: SocketAddr,
    app: Router,
    stop: &mut tokio::sync::watch::Receiver<()>,
) {
    use hyper_util::rt::{TokioIo, TokioTimer};
    use hyper_util::service::TowerToHyperService;
    use tower::ServiceExt;

    let service = app.map_request(move |req: axum::http::Request<hyper::body::Incoming>| {
        let mut req = req.map(axum::body::Body::new);
        req.extensions_mut().insert(ConnectInfo(peer));
        req
    });
    let conn = hyper::server::conn::http1::Builder::new()
        .timer(TokioTimer::new())
        .header_read_timeout(HEADER_READ_TIMEOUT)
        .serve_connection(TokioIo::new(stream), TowerToHyperService::new(service))
        .with_upgrades();
    let mut conn = std::pin::pin!(conn);
    let mut stopping = false;
    loop {
        tokio::select! {
            result = conn.as_mut() => {
                if let Err(e) = result {
                    tracing::trace!(error = %e, "connection ended with an error");
                }
                break;
            }
            changed = stop.changed(), if !stopping => {
                let _ = changed;
                stopping = true;
                conn.as_mut().graceful_shutdown();
            }
        }
    }
}

/// Gives a request [`WebConfig::request_timeout`] (body read included: handlers read the body
/// inside `next`). On expiry: 408 and a closed connection, so a trickled body frees its slot.
/// Only a WebSocket upgrade on `GET /ws` is exempt: any other `Upgrade` header must not
/// switch the timeout off, or a trickled body could hold a connection slot for ever.
/// `/api/lidarr/*` reads its body within that time, then gets
/// [`WebConfig::lidarr_request_timeout`] to answer (Lidarr asks its metadata server).
async fn request_timeout(State(app): State<AppState>, req: Request, next: Next) -> Response {
    if is_websocket_upgrade(req.method(), req.uri().path(), req.headers()) {
        return next.run(req).await;
    }
    let (req, limit) = if is_lidarr(req.uri().path()) {
        let (parts, body) = req.into_parts();
        let read = axum::body::to_bytes(body, super::lidarr_api::MAX_BODY);
        match tokio::time::timeout(app.cfg.request_timeout, read).await {
            Ok(Ok(bytes)) => (
                Request::from_parts(parts, axum::body::Body::from(bytes)),
                app.cfg.lidarr_request_timeout,
            ),
            Ok(Err(_)) => return StatusCode::PAYLOAD_TOO_LARGE.into_response(),
            Err(_) => return timed_out(),
        }
    } else {
        (req, app.cfg.request_timeout)
    };
    match tokio::time::timeout(limit, next.run(req)).await {
        Ok(resp) => resp,
        Err(_) => timed_out(),
    }
}

fn is_lidarr(path: &str) -> bool {
    path.starts_with("/api/lidarr/")
}

fn timed_out() -> Response {
    tracing::debug!("request timed out");
    let mut resp = (StatusCode::REQUEST_TIMEOUT, "request timed out").into_response();
    resp.headers_mut()
        .insert(header::CONNECTION, HeaderValue::from_static("close"));
    resp
}

/// A WebSocket handshake: `GET /ws` with `Upgrade: websocket`. The WebSocket itself is
/// bounded by its own limits ([`super::ws`]); nothing else escapes the request timeout.
fn is_websocket_upgrade(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    method == Method::GET
        && path == "/ws"
        && headers
            .get(header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
}

async fn health(State(app): State<AppState>) -> Json<Health> {
    let mpd_connected = app.cfg.player.as_ref().map(|p| p.mpd_connected());
    Json(Health {
        // MPD being away is a degraded state, not a failure: the interface still works and
        // the updater reads this field to decide about a rollback.
        status: if mpd_connected == Some(false) {
            HealthStatus::Degraded
        } else {
            HealthStatus::Ok
        },
        version: env!("CARGO_PKG_VERSION").to_owned(),
        uptime_s: app.started.elapsed().as_secs(),
        mpd_connected,
        beta: crate::beta_build().map(str::to_owned),
    })
}

// ------------------------------------------------------------ host guard ---

/// The host part of a `Host` / `X-Forwarded-Host` value (`name`, `name:port`, `[v6]:port`),
/// lowercase, without a trailing dot. IPv6 literals keep their brackets. `None` when the value
/// is not a plain authority.
pub(super) fn host_part(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty()
        || raw.len() > 300
        || raw
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/?#@\\,\"<>".contains(c))
    {
        return None;
    }
    let valid_port = |p: &str| {
        !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) && p.parse::<u16>().is_ok()
    };
    if let Some(v6) = raw.strip_prefix('[') {
        let (addr, tail) = v6.split_once(']')?;
        if !(tail.is_empty() || tail.strip_prefix(':').is_some_and(valid_port)) {
            return None;
        }
        addr.parse::<Ipv6Addr>().ok()?;
        return Some(format!("[{}]", addr.to_ascii_lowercase()));
    }
    let host = match raw.split_once(':') {
        Some((h, p)) if valid_port(p) => h,
        Some(_) => return None,
        None => raw,
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    (!host.is_empty()).then_some(host)
}

/// Whether a request for `host` (from [`host_part`]) may be served. A DNS-rebinding page always
/// names its own public domain, so only names an outside attacker cannot own are accepted: IP
/// literals, `localhost`, `.local` names (mDNS, never served by public DNS), the configured
/// hostname, and the names listed in `allowed_hosts` / `allowed_origins`.
pub(super) fn host_allowed(host: &str, cfg: &WebConfig) -> bool {
    if host.starts_with('[') || host.parse::<Ipv4Addr>().is_ok() || host == "localhost" {
        return true;
    }
    if host.len() > ".local".len() && host.ends_with(".local") {
        return true;
    }
    let own = cfg.hostname.trim().to_ascii_lowercase();
    if !own.is_empty() && host == own {
        return true;
    }
    extra_hosts(cfg).any(|h| h == host)
}

/// Host names listed in `allowed_hosts` and `allowed_origins`.
fn extra_hosts(cfg: &WebConfig) -> impl Iterator<Item = String> + '_ {
    cfg.allowed_hosts.iter().filter_map(|h| host_part(h)).chain(
        cfg.allowed_origins
            .iter()
            .filter_map(|o| parse_origin(o))
            .map(|(_, h, _)| h),
    )
}

/// The rightmost entry of a comma-separated forwarded header (the one our proxy appended),
/// trimmed.
pub(super) fn last_value(v: &str) -> &str {
    v.rsplit(',').next().unwrap_or(v).trim()
}

/// The authority the client asked for: the rightmost `X-Forwarded-Host` when the request came
/// through a trusted proxy (`trusted`), else `Host`, else the request URI's authority (HTTP/2).
/// A header that is not text comes back as `"\0"`, which [`host_part`] refuses.
fn requested_host<'a>(headers: &'a HeaderMap, uri: &'a Uri, trusted: bool) -> Option<&'a str> {
    let forwarded = trusted.then(|| headers.get("x-forwarded-host")).flatten();
    match forwarded.or_else(|| headers.get(header::HOST)) {
        Some(v) => Some(v.to_str().map(last_value).unwrap_or("\u{0}")),
        None => uri.authority().map(|a| a.as_str()),
    }
}

/// The accepted host names, for the startup log.
fn accepted_hosts(cfg: &WebConfig) -> String {
    let mut names = vec![
        "IP addresses".to_owned(),
        "localhost".to_owned(),
        "*.local".to_owned(),
    ];
    let own = cfg.hostname.trim().to_ascii_lowercase();
    if !own.is_empty() {
        names.push(own);
    }
    names.extend(extra_hosts(cfg));
    names.dedup();
    names.join(", ")
}

/// The `Content-Security-Policy` value. `host` is the authority the client used (already
/// checked by [`host_guard`]), so this server's own WebSocket is the only `connect-src` besides
/// `'self'` (older Safari does not count `ws:` as `'self'`). The only inline code allowed is
/// what `build.rs` hashed in `index.html`; there is no `'unsafe-inline'`.
pub(super) fn content_security_policy(host: Option<&str>, assets: &AssetSet) -> String {
    let ws = host
        .filter(|h| {
            !h.is_empty()
                && h.bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"-.:[]_".contains(&b))
        })
        .map(|h| format!(" ws://{h} wss://{h}"))
        .unwrap_or_default();
    let hashes = |list: &[&str]| list.iter().map(|h| format!(" '{h}'")).collect::<String>();
    format!(
        "default-src 'self'; script-src 'self' 'wasm-unsafe-eval'{}; style-src 'self'{}; \
         worker-src 'self'; connect-src 'self'{ws}; img-src 'self' data:; manifest-src 'self'; \
         object-src 'none'; frame-ancestors 'none'; base-uri 'none'; form-action 'none'",
        hashes(assets.script_hashes),
        hashes(assets.style_hashes),
    )
}

/// Security headers of every response.
pub(super) fn security_headers(headers: &mut HeaderMap, host: Option<&str>, assets: &AssetSet) {
    if let Ok(v) = HeaderValue::from_str(&content_security_policy(host, assets)) {
        headers.insert(header::CONTENT_SECURITY_POLICY, v);
    }
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    headers.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    headers.insert(
        HeaderName::from_static("cross-origin-opener-policy"),
        HeaderValue::from_static("same-origin"),
    );
    // Other sites may not embed our files (no-cors `<img>`, `<script>`): same-origin only.
    headers.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
}

/// Runs before every route: refuses unknown host names (421), then adds [`security_headers`].
async fn host_guard(
    State(app): State<AppState>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    req: Request,
    next: Next,
) -> Response {
    let trusted = app.cfg.trusts_forwarded_from(peer.ip());
    let raw = requested_host(req.headers(), req.uri(), trusted).map(str::to_owned);
    if let Some(raw) = &raw
        && !host_part(raw).is_some_and(|h| host_allowed(&h, &app.cfg))
    {
        // Untrusted text: cut and escaped before it reaches the log.
        let shown: String = raw
            .chars()
            .take(64)
            .flat_map(char::escape_default)
            .collect();
        tracing::info!(host = %shown, "refused a request for an unknown host name (add it to [web] allowed_hosts if it is yours)");
        let mut resp = (
            StatusCode::MISDIRECTED_REQUEST,
            "unknown host name: add it to [web] allowed_hosts in config.toml",
        )
            .into_response();
        security_headers(resp.headers_mut(), None, app.assets);
        return resp;
    }
    let mut resp = next.run(req).await;
    security_headers(resp.headers_mut(), raw.as_deref(), app.assets);
    resp
}

// ---------------------------------------------------------------- static ---

async fn static_handler(State(app): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(asset) = app.assets.get(path) {
        return assets::respond(asset, &headers);
    }
    // A client-side route: only a browser navigation gets the shell, and never under /api or
    // /ws (a missing API path must stay a 404 for scripts and for the service worker).
    let reserved = ["api", "ws"]
        .iter()
        .any(|p| path == *p || path.strip_prefix(p).is_some_and(|r| r.starts_with('/')));
    let wants_html = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.to_ascii_lowercase().contains("text/html"));
    if !reserved
        && wants_html
        && let Some(index) = app.assets.get("index.html")
    {
        return assets::respond(index, &headers);
    }
    StatusCode::NOT_FOUND.into_response()
}

// --------------------------------------------------------------- origins ---

/// The client address: the rightmost `X-Forwarded-For` entry when `trusted` (the peer is a
/// trusted proxy), else the TCP peer.
pub(super) fn client_ip(peer: SocketAddr, headers: &HeaderMap, trusted: bool) -> IpAddr {
    if trusted
        && let Some(ip) = headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| last_value(v).parse::<IpAddr>().ok())
    {
        return ip;
    }
    peer.ip()
}

/// Canonical `(scheme, host, port)` of a strict `scheme://host[:port]` origin.
fn parse_origin(raw: &str) -> Option<(String, String, u16)> {
    let (scheme, rest) = raw.split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return None,
    };
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| c.is_whitespace() || c.is_control() || "/?#@\\".contains(c))
    {
        return None;
    }
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        let (addr, tail) = v6.split_once(']')?;
        let port = match tail {
            "" => default_port,
            t => t.strip_prefix(':')?.parse().ok()?,
        };
        (format!("[{}]", addr.to_ascii_lowercase()), port)
    } else {
        match rest.split_once(':') {
            Some((h, p)) => (h.to_ascii_lowercase(), p.parse().ok()?),
            None => (rest.to_ascii_lowercase(), default_port),
        }
    };
    if host.is_empty() || host == "[]" {
        return None;
    }
    Some((scheme, host, port))
}

/// Whether a request with these headers may proceed: no `Origin` (not a browser), the same
/// origin as the request host, or one of `allowed_origins`.
/// `trusted`: the request came through a trusted proxy ([`WebConfig::trusts_forwarded_from`]).
pub(super) fn origin_allowed(headers: &HeaderMap, cfg: &WebConfig, trusted: bool) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true; // non-browser client
    };
    let Some(parsed) = origin.to_str().ok().and_then(parse_origin) else {
        return false;
    };
    let (scheme, host, port) = &parsed;
    let request_host = if trusted {
        headers
            .get("x-forwarded-host")
            .or_else(|| headers.get(header::HOST))
    } else {
        headers.get(header::HOST)
    }
    .and_then(|v| v.to_str().ok())
    // Only the rightmost forwarded host (appended by our proxy) counts.
    .map(|h| last_value(h).to_ascii_lowercase());
    if let Some(h) = request_host {
        let default_port = matches!((scheme.as_str(), *port), ("http", 80) | ("https", 443));
        if h == format!("{host}:{port}") || (default_port && h == *host) {
            return true;
        }
    }
    cfg.allowed_origins
        .iter()
        .filter_map(|o| parse_origin(o))
        .any(|allowed| allowed == parsed)
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: AssetSet = AssetSet {
        files: &[],
        script_hashes: &["sha256-AAAA", "sha256-BBBB"],
        style_hashes: &["sha256-CCCC"],
    };

    #[test]
    fn only_a_websocket_handshake_on_ws_escapes_the_request_timeout() {
        let up = |v: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(header::UPGRADE, HeaderValue::from_static(v));
            h
        };
        assert!(is_websocket_upgrade(&Method::GET, "/ws", &up("websocket")));
        assert!(is_websocket_upgrade(&Method::GET, "/ws", &up("WebSocket")));
        // Any other Upgrade header, method or path keeps the slow-body timeout.
        assert!(!is_websocket_upgrade(&Method::GET, "/ws", &up("foo")));
        assert!(!is_websocket_upgrade(
            &Method::POST,
            "/api/admin/pair",
            &up("websocket")
        ));
        assert!(!is_websocket_upgrade(
            &Method::POST,
            "/ws",
            &up("websocket")
        ));
        assert!(!is_websocket_upgrade(
            &Method::GET,
            "/api/health",
            &up("websocket")
        ));
        assert!(!is_websocket_upgrade(
            &Method::GET,
            "/ws",
            &HeaderMap::new()
        ));
    }

    #[test]
    fn client_ip_prefers_forwarded_only_when_trusted() {
        let peer: SocketAddr = "192.0.2.1:5000".parse().unwrap();
        let mut h = HeaderMap::new();
        h.insert(
            "x-forwarded-for",
            HeaderValue::from_static("203.0.113.9, 198.51.100.7"),
        );
        assert_eq!(client_ip(peer, &h, true).to_string(), "198.51.100.7");
        assert_eq!(client_ip(peer, &h, false).to_string(), "192.0.2.1");
        h.insert("x-forwarded-for", HeaderValue::from_static("garbage"));
        assert_eq!(client_ip(peer, &h, true).to_string(), "192.0.2.1");
    }

    fn hm(pairs: &[(&'static str, &'static str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.insert(*k, HeaderValue::from_static(v));
        }
        h
    }

    #[test]
    fn origin_rules() {
        let cfg = WebConfig {
            trust_forwarded_headers: false,
            allowed_origins: vec!["https://Player.Example.com".into()],
            ..WebConfig::default()
        };
        let ok = |p: &[(&'static str, &'static str)]| origin_allowed(&hm(p), &cfg, false);
        assert!(ok(&[("host", "pi.local:8080")]));
        assert!(ok(&[
            ("host", "pi.local:8080"),
            ("origin", "http://pi.local:8080")
        ]));
        assert!(ok(&[
            ("host", "PI.local"),
            ("origin", "http://pi.LOCAL:80")
        ]));
        assert!(!ok(&[
            ("host", "pi.local:8080"),
            ("origin", "http://evil.example")
        ]));
        assert!(!ok(&[
            ("host", "pi.local:8080"),
            ("origin", "http://pi.local")
        ]));
        assert!(ok(&[
            ("host", "x"),
            ("origin", "https://player.example.com")
        ]));
        assert!(!ok(&[
            ("host", "x"),
            ("origin", "http://player.example.com")
        ]));
        assert!(!ok(&[("host", "x"), ("origin", "null")]));
        assert!(!ok(&[("host", "x"), ("origin", "http://x/path")]));
        assert!(!ok(&[("host", "x"), ("origin", "ftp://x")]));
        assert!(!ok(&[("host", "x"), ("origin", "http://")]));
        // X-Forwarded-Host is ignored unless trusted.
        let fwd = [
            ("host", "internal"),
            ("x-forwarded-host", "pub.example"),
            ("origin", "https://pub.example"),
        ];
        assert!(!ok(&fwd));
        let trusted = WebConfig {
            trust_forwarded_headers: true,
            ..cfg
        };
        assert!(origin_allowed(&hm(&fwd), &trusted, true));
        // The flag alone is not enough: the peer must be a trusted proxy.
        assert!(!origin_allowed(&hm(&fwd), &trusted, false));
    }

    #[test]
    fn host_names_an_outside_attacker_could_own_are_refused() {
        let cfg = WebConfig {
            hostname: "Tonearm".into(),
            allowed_hosts: vec!["player.example.net".into(), "Proxy.Example.org:443".into()],
            allowed_origins: vec!["https://studio.example.com:8443".into()],
            ..WebConfig::default()
        };
        let ok = |raw: &str| host_part(raw).is_some_and(|h| host_allowed(&h, &cfg));
        for good in [
            "192.0.2.10:8080",
            "127.0.0.1",
            "[::1]:8080",
            "[FE80::1]",
            "localhost:8080",
            "tonearm.local",
            "TONEARM.LOCAL.:8080",
            "other-box.local",
            "tonearm",
            "player.example.net:8080",
            "proxy.example.org",
            "studio.example.com",
        ] {
            assert!(ok(good), "{good}");
        }
        for bad in [
            "rebind.attacker.example",
            "rebind.attacker.example:8080",
            "tonearm.local.attacker.example",
            "localhost.attacker.example",
            ".local",
            "local",
            "127.0.0.1.nip.io",
            "player.example.net.attacker.example",
            "",
            "a b",
            "x:y:z",
            "127.0.0.1:70000",
            "127.0.0.1:",
            "[::1",
            "[::1]x",
            "[nothex]",
            "u@127.0.0.1",
            "127.0.0.1/x",
            "\u{0}",
        ] {
            assert!(!ok(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_policy_hashes_the_inline_code_and_names_only_this_server_for_websockets() {
        let csp = content_security_policy(Some("tonearm.local:8080"), &FIXTURE);
        for part in [
            "default-src 'self';",
            "script-src 'self' 'wasm-unsafe-eval' 'sha256-AAAA' 'sha256-BBBB';",
            "style-src 'self' 'sha256-CCCC';",
            "worker-src 'self';",
            "connect-src 'self' ws://tonearm.local:8080 wss://tonearm.local:8080;",
            "img-src 'self' data:;",
            "manifest-src 'self';",
            "frame-ancestors 'none';",
            "base-uri 'none';",
            "form-action 'none'",
        ] {
            assert!(csp.contains(part), "{part} not in {csp}");
        }
        assert!(!csp.contains("unsafe-inline"), "{csp}");
        // A strange value never reaches the policy.
        let csp = content_security_policy(Some("x; script-src *"), &FIXTURE);
        assert!(csp.contains("connect-src 'self';"), "{csp}");
        assert!(!csp.contains("script-src *"), "{csp}");
        let mut h = HeaderMap::new();
        security_headers(&mut h, None, &FIXTURE);
        assert_eq!(h[header::X_FRAME_OPTIONS], "DENY");
        assert_eq!(h[header::X_CONTENT_TYPE_OPTIONS], "nosniff");
        assert_eq!(h[header::REFERRER_POLICY], "no-referrer");
        assert_eq!(h["cross-origin-opener-policy"], "same-origin");
        assert_eq!(h["cross-origin-resource-policy"], "same-origin");
    }

    #[test]
    fn forwarded_headers_need_the_flag_and_a_trusted_peer() {
        let cfg = |flag: bool, proxies: &[&str]| WebConfig {
            trust_forwarded_headers: flag,
            trusted_proxies: proxies.iter().map(|p| p.parse().unwrap()).collect(),
            ..WebConfig::default()
        };
        let ip = |s: &str| s.parse::<IpAddr>().unwrap();
        let on = cfg(true, &["192.0.2.0/28", "::1"]);
        assert!(on.trusts_forwarded_from(ip("192.0.2.5")));
        assert!(on.trusts_forwarded_from(ip("::1")));
        assert!(on.trusts_forwarded_from(ip("::ffff:192.0.2.5")));
        assert!(!on.trusts_forwarded_from(ip("192.0.2.99")));
        assert!(!on.trusts_forwarded_from(ip("203.0.113.9")));
        // Flag off, or no proxies listed: never.
        assert!(!cfg(false, &["192.0.2.0/28"]).trusts_forwarded_from(ip("192.0.2.5")));
        assert!(!cfg(true, &[]).trusts_forwarded_from(ip("192.0.2.5")));
    }
}
