use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{ConnectInfo, DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use tonearm_proto::{Health, HealthStatus};

use super::ws::WsSlots;
use crate::assets::{self, AssetSet};
use crate::config::Config;
use crate::net::cidr::Cidr;
use crate::room::Room;
use crate::settings::{Settings, Values};

pub const HEADER_READ_TIMEOUT: Duration = Duration::from_secs(10);
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
pub const LIDARR_REQUEST_TIMEOUT: Duration = Duration::from_secs(100);
pub const MAX_CONNECTIONS: usize = 256;
pub const MAX_WS_TOTAL: usize = 64;
pub const MAX_WS_PER_IP: usize = 16;

#[derive(Debug, Clone)]
pub struct WebConfig {
    pub trust_forwarded_headers: bool,
    pub trusted_proxies: Vec<Cidr>,
    pub request_timeout: Duration,
    pub lidarr_request_timeout: Duration,
    pub allowed_origins: Vec<String>,
    pub allowed_hosts: Vec<String>,
    pub hostname: String,
    pub admin_token: Option<super::admin::AdminToken>,
    pub state_dir: Option<std::path::PathBuf>,
    pub mixer_socket: std::path::PathBuf,
    #[doc(hidden)]
    pub logo_connect_to: Option<SocketAddr>,
    pub directory_url: String,
    #[doc(hidden)]
    pub directory_servers: Vec<String>,
    #[doc(hidden)]
    pub directory_connect_to: Option<SocketAddr>,
    pub player: Option<crate::engine::Handle>,
    pub library: Option<crate::library::Handle>,
    pub playlists: Option<crate::playlists::Handle>,
    pub music_root: std::path::PathBuf,
    pub cover_sources: bool,
    pub custom_cover_sources: Vec<crate::covers::custom::CustomSource>,
    pub mpd: Option<crate::mpd::Client>,
    pub secrets: Option<Arc<std::sync::Mutex<crate::secrets::Secrets>>>,
    #[doc(hidden)]
    pub cover_urls: crate::covers::sources::SourceUrls,
    pub musicbrainz_mirror: String,
    #[doc(hidden)]
    pub covers_connect_to: Option<SocketAddr>,
    pub fetcher: Option<Arc<crate::net::Fetcher>>,
    #[doc(hidden)]
    pub lidarr_poll: Option<Duration>,
    #[doc(hidden)]
    pub lidarr_disk: Option<tokio::sync::watch::Receiver<crate::space::Disk>>,
    #[doc(hidden)]
    pub lidarr_arrival_wait: Option<Duration>,
    #[doc(hidden)]
    pub lidarr_turn_limits: Option<crate::lidarr::TurnLimits>,
    pub lidarr_import: Option<(std::path::PathBuf, String)>,
    pub list_dir: Option<std::path::PathBuf>,
    pub list_settle: Duration,
    #[doc(hidden)]
    pub discover_connect_to: Option<SocketAddr>,
    pub podcasts_base: Option<String>,
    #[doc(hidden)]
    pub podcast_stream_base: Option<String>,
    #[doc(hidden)]
    pub podcast_stream_key: Option<String>,
    #[doc(hidden)]
    pub listenbrainz_url: Option<String>,
    pub map_pause: Option<Duration>,
    pub blissify: Option<PathBuf>,
    pub settings: Arc<Settings>,
    pub updater: Option<Arc<crate::update::Updater>>,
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
            mixer_socket: std::path::PathBuf::new(),
            logo_connect_to: None,
            directory_url: String::new(),
            directory_servers: Vec::new(),
            directory_connect_to: None,
            player: None,
            library: None,
            playlists: None,
            music_root: std::path::PathBuf::from("/srv/music"),
            cover_sources: true,
            custom_cover_sources: Vec::new(),
            mpd: None,
            secrets: None,
            cover_urls: crate::covers::sources::SourceUrls::default(),
            musicbrainz_mirror: String::new(),
            covers_connect_to: None,
            fetcher: None,
            lidarr_poll: None,
            lidarr_disk: None,
            lidarr_arrival_wait: None,
            lidarr_turn_limits: None,
            lidarr_import: None,
            list_dir: None,
            list_settle: crate::library::list::SETTLE,
            discover_connect_to: None,
            podcasts_base: None,
            podcast_stream_base: None,
            podcast_stream_key: None,
            listenbrainz_url: None,
            map_pause: None,
            blissify: crate::map::sound::blissify(),
            settings: Settings::in_memory(Values::new()),
            updater: None,
            shelly_allow_loopback: false,
            automation_clock: None,
            automation_timing: crate::automation::Timing::default(),
        }
    }
}

impl WebConfig {
    pub fn from_config(
        cfg: &Config,
        admin_token: Option<super::admin::AdminToken>,
        settings: Arc<Settings>,
    ) -> anyhow::Result<Self> {
        Ok(Self {
            trust_forwarded_headers: cfg.web.trust_forwarded_headers,
            trusted_proxies: cfg.web.parse_trusted_proxies()?,
            allowed_origins: cfg.web.allowed_origins.clone(),
            allowed_hosts: cfg.web.allowed_hosts.clone(),
            hostname: cfg.web.hostname.clone(),
            admin_token,
            state_dir: Some(cfg.storage.state_dir.clone()),
            mixer_socket: cfg.mpd.mixer_socket.clone(),
            directory_url: cfg.radio.directory_url.trim().to_owned(),
            podcasts_base: Some(cfg.podcasts.directory_url.trim().to_owned())
                .filter(|u| !u.is_empty()),
            podcast_stream_base: None,
            podcast_stream_key: None,
            music_root: cfg.library.music_root.clone(),
            cover_sources: cfg.library.cover_sources,
            musicbrainz_mirror: cfg.library.musicbrainz_url.trim().to_owned(),
            lidarr_import: cfg.lidarr.import(),
            list_dir: cfg.library.list_folder(),
            settings,
            ..Self::default()
        })
    }

    pub fn trusts_forwarded_from(&self, peer: IpAddr) -> bool {
        self.trust_forwarded_headers && self.trusted_proxies.iter().any(|p| p.contains(peer))
    }
}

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
    pub(super) podcasts: Arc<crate::podcasts::Podcasts>,
    pub(super) automations: crate::automation::Automations,
    pub(super) lidarr: crate::lidarr::Lidarr,
    pub(super) waveforms: Arc<crate::waveform::Waveforms>,
    pub(super) tidy: Arc<crate::tidy::Tidy>,
    pub(super) duplicates: Arc<crate::duplicates::Duplicates>,
    pub(super) fixes: crate::fixes::Fixes,
    pub(super) ratings: Arc<crate::ratings::Ratings>,
    pub(super) trash: Arc<crate::trash::Trash>,
    pub(super) host: Arc<crate::host::Host>,
    pub(super) library_list: crate::library::list::LibraryList,
    pub(super) headphones: crate::headphones::Headphones,
    pub(super) keep_playing: crate::autofill::KeepPlaying,
    pub(super) map: crate::map::Map,
}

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

const STATE_WRITE_LIMIT: Duration = Duration::from_secs(3600);

fn sweep_unfinished(root: std::path::PathBuf, state: Option<std::path::PathBuf>) {
    let started = std::time::SystemTime::now();
    std::thread::spawn(move || {
        if let Some(state) = state {
            let gone = crate::tidy::files::sweep_state(&state, started - STATE_WRITE_LIMIT);
            if gone > 0 {
                tracing::info!("removed {gone} unfinished writes from the state folder");
            }
        }
        let (gone, kept) = crate::tidy::files::sweep(&root, started);
        if gone > 0 {
            tracing::info!("removed {gone} unfinished files from the music folder");
        }
        const SHOWN: usize = 20;
        if kept.len() > SHOWN {
            let more = kept.len() - SHOWN;
            tracing::warn!("and {more} more temporary files in the music folder");
        }
        for path in kept.iter().take(SHOWN) {
            tracing::warn!(
                "a temporary file was left for you to check: {}",
                path.display()
            );
        }
    });
}

pub fn router(cfg: WebConfig, assets: &'static AssetSet) -> Router {
    routes(services(cfg, assets))
}

fn services(cfg: WebConfig, assets: &'static AssetSet) -> AppState {
    let radios = crate::radio::RadioStore::open(cfg.state_dir.as_deref());
    let logos = crate::radio::logo::Logos::new(cfg.state_dir.as_deref(), cfg.logo_connect_to);
    let directory = crate::radio::directory::Directory::new(directory_config(&cfg));
    let room = Room::start(cfg.settings.clone());
    let library: Arc<dyn crate::covers::AlbumSource> = match &cfg.library {
        Some(lib) => Arc::new(crate::covers::LibrarySource(lib.clone())),
        None => Arc::new(crate::covers::ScanSource(crate::covers::FolderScan::start(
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
        custom: cfg.custom_cover_sources.clone(),
        online: cfg.cover_sources,
        secrets: cfg.secrets.clone(),
        activity: cfg.player.clone(),
    });
    let podcasts = Arc::new(crate::podcasts::Podcasts::new(
        fetcher.clone(),
        cfg.state_dir.as_deref(),
        cfg.secrets.clone(),
        cfg.podcasts_base.as_deref(),
        cfg.music_root.clone(),
        cfg.player.clone(),
    ));
    if let Some(base) = cfg.podcast_stream_base.clone() {
        podcasts.set_stream(base, cfg.podcast_stream_key.clone());
    }
    podcasts.watch();
    let clock = cfg.automation_clock.clone().map_or_else(
        || std::sync::Arc::new(crate::automation::SystemClock::new()) as _,
        |c| c.0,
    );
    let host = Arc::new(crate::host::Host::new(
        cfg.state_dir.clone(),
        cfg.music_root.clone(),
    ));
    let headphones = crate::headphones::Headphones::start(host.clone(), cfg.mixer_socket.clone());
    let ratings = crate::ratings::Ratings::start(cfg.library.clone(), cfg.state_dir.clone());
    let bin = crate::trash::Bin::open(cfg.music_root.clone(), cfg.state_dir.as_deref());
    let duplicates = crate::duplicates::Duplicates::start(crate::duplicates::Config {
        library: cfg.library.clone(),
        music_root: cfg.music_root.clone(),
        state_dir: cfg.state_dir.clone(),
        mpd: cfg.mpd.clone(),
        trash: bin.clone(),
        activity: cfg.player.clone(),
    });
    let lidarr = crate::lidarr::Lidarr::start(crate::lidarr::LidarrConfig {
        settings: cfg.settings.clone(),
        secrets: cfg.secrets.clone(),
        state_dir: cfg.state_dir.clone(),
        library: cfg.library.clone(),
        music_root: cfg.music_root.clone(),
        poll: cfg.lidarr_poll,
        disk: cfg.lidarr_disk.clone(),
        connect_to: cfg.discover_connect_to,
        listenbrainz_url: cfg.listenbrainz_url.clone(),
        musicbrainz: fetcher.clone(),
        musicbrainz_url: if cfg.musicbrainz_mirror.is_empty() {
            cfg.cover_urls.musicbrainz.clone()
        } else {
            cfg.musicbrainz_mirror.clone()
        },
        musicbrainz_mirror: !cfg.musicbrainz_mirror.is_empty(),
        activity: cfg.player.clone(),
        import: cfg.lidarr_import.clone(),
        duplicates: Some(duplicates.clone()),
        arrival_wait: cfg.lidarr_arrival_wait,
        turn_limits: cfg.lidarr_turn_limits,
    });
    let map = crate::map::Map::start(crate::map::Config {
        settings: cfg.settings.clone(),
        library: cfg.library.clone(),
        ratings: ratings.clone(),
        lidarr: lidarr.clone(),
        state_dir: cfg.state_dir.clone(),
        pause: cfg.map_pause,
        player: cfg.player.clone(),
        blissify: cfg.blissify.clone(),
        look_every: cfg.map_pause,
    });
    let keep_playing = crate::autofill::KeepPlaying::start(crate::autofill::Config {
        player: cfg.player.clone(),
        library: cfg.library.clone(),
        ratings: ratings.clone(),
        settings: cfg.settings.clone(),
        room: room.clone(),
        headphones: headphones.subscribe(),
        clock: Arc::clone(&clock),
        map: map.clone(),
        state_dir: cfg.state_dir.clone(),
    });
    let automations = crate::automation::Automations::start(crate::automation::Config {
        state_dir: cfg.state_dir.clone(),
        room: room.clone(),
        player: cfg.player.clone(),
        playlists: cfg.playlists.clone(),
        radios: radios.clone(),
        secrets: cfg.secrets.clone(),
        clock,
        keep_playing: keep_playing.clone(),
        timing: cfg.automation_timing,
        policy: crate::automation::shelly::Policy {
            allow_loopback: cfg.shelly_allow_loopback,
        },
    });
    let waveforms =
        crate::waveform::Waveforms::new(cfg.music_root.clone(), cfg.state_dir.as_deref());
    if let Some(player) = &cfg.player {
        crate::waveform::spawn_prefetch(waveforms.clone(), player.clone());
        crate::playback::spawn(cfg.settings.clone(), player.clone());
    }
    if let Some(library) = &cfg.library {
        library.use_artist_images(std::sync::Arc::new(lidarr.clone()));
    }
    if let Some(player) = &cfg.player {
        crate::ratings::spawn_skip(ratings.clone(), player.clone());
    }
    if let Some(playlists) = &cfg.playlists {
        playlists.use_ratings(ratings.clone());
    }
    lidarr.use_ratings(ratings.clone());
    duplicates.use_lidarr(lidarr.clone());
    let trash = crate::trash::Trash::new(crate::trash::Config {
        library: cfg.library.clone(),
        bin: bin.clone(),
        mpd: cfg.mpd.clone(),
        lidarr: lidarr.clone(),
        ratings: ratings.clone(),
        activity: cfg.player.clone(),
    });
    tokio::spawn(crate::trash::migrate::run(
        bin.clone(),
        duplicates.clone(),
        cfg.player.clone(),
    ));
    let tidy = crate::tidy::Tidy::new(crate::tidy::Config {
        mpd: cfg.mpd.clone(),
        music_root: Some(cfg.music_root.clone()),
        state_dir: cfg.state_dir.clone(),
        http: fetcher,
        musicbrainz: cfg.cover_urls.musicbrainz.clone(),
        online: cfg.cover_sources,
        lidarr: Some(lidarr.clone()),
        activity: cfg.player.clone(),
        duplicates: Some(duplicates.clone()),
    });
    sweep_unfinished(cfg.music_root.clone(), cfg.state_dir.clone());
    let fixes = crate::fixes::spawn(crate::fixes::Sources {
        covers: covers.clone(),
        tidy: tidy.clone(),
        duplicates: duplicates.clone(),
        library: cfg.library.clone(),
    });
    let library_list = crate::library::list::LibraryList::start(crate::library::list::Config {
        places: crate::library::list::Places {
            state: cfg.state_dir.clone(),
            folder: cfg.list_dir.clone(),
            music_root: cfg.music_root.clone(),
        },
        library: cfg.library.clone(),
        player: cfg.player.clone(),
        settle: cfg.list_settle,
    });
    AppState {
        fixes,
        library_list,
        headphones,
        keep_playing,
        map,
        host,
        duplicates,
        ratings,
        trash,
        room,
        automations,
        covers,
        podcasts,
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
    }
}

fn routes(state: AppState) -> Router {
    Router::new()
        .route("/ws", get(super::ws::handler))
        .route("/api/health", get(health))
        .route("/api/outputs", get(outputs))
        .route("/api/admin", get(super::admin::status))
        .route(
            "/api/admin/pair",
            post(super::admin::pair).layer(DefaultBodyLimit::max(super::admin::MAX_BODY_BYTES)),
        )
        .route("/api/admin/unpair", post(super::admin::unpair))
        .route(
            "/api/radio/import/mympd",
            super::radio_api::GATE
                .layer(&state, post(super::radio_api::preview))
                .layer(DefaultBodyLimit::max(super::radio_api::MAX_BODY_BYTES)),
        )
        .route(
            "/api/radio/import/commit",
            super::radio_api::GATE
                .layer(&state, post(super::radio_api::commit))
                .layer(DefaultBodyLimit::max(super::radio_api::MAX_BODY_BYTES)),
        )
        .route("/api/radio/logo/{id}", get(super::radio_api::logo))
        .route(
            "/api/radio/search",
            super::guard::origin_layer(&state, get(super::radio_api::search)),
        )
        .route(
            "/api/radio/filters",
            super::guard::origin_layer(&state, get(super::radio_api::filters)),
        )
        .route(
            "/api/updates/notes/{version}",
            get(super::update_api::notes),
        )
        .route("/api/library/index/{hash}", get(super::library_api::index))
        .route("/api/library/album/{id}", get(super::library_api::album))
        .route(
            "/api/library/album/{id}/check",
            get(super::library_api::album_check),
        )
        .route("/api/library/search", get(super::library_api::search))
        .route("/api/library/track", get(super::library_api::track))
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
        .merge(super::covers_api::routes(&state))
        .merge(super::podcast_api::routes(&state))
        .merge(super::lidarr_api::routes(&state))
        .merge(super::tidy_api::routes(&state))
        .merge(super::duplicates_api::routes(&state))
        .merge(super::ratings_api::routes())
        .merge(super::trash_api::routes(&state))
        .merge(super::host_api::routes(&state))
        .merge(super::list_api::routes(&state))
        .merge(super::map_api::routes(&state))
        .fallback(get(static_handler))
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

pub async fn serve(
    listener: tokio::net::TcpListener,
    mut cfg: WebConfig,
    assets: &'static AssetSet,
    shutdown: impl Future<Output = ()>,
) -> anyhow::Result<()> {
    tracing::info!(
        hosts = %accepted_hosts(&cfg),
        "answering for these host names (others get 421; add yours to [web] allowed_hosts)"
    );
    if cfg.podcast_stream_base.is_none()
        && let Ok(at) = listener.local_addr()
    {
        cfg.podcast_stream_base = crate::podcasts::stream::base_for(at);
    }
    let app = router(cfg, assets);
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(());
    let slots = Arc::new(tokio::sync::Semaphore::new(MAX_CONNECTIONS));
    let mut shutdown = std::pin::pin!(shutdown);
    loop {
        let (stream, peer) = tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(pair) => pair,
                Err(e) => {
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

fn is_websocket_upgrade(method: &Method, path: &str, headers: &HeaderMap) -> bool {
    method == Method::GET
        && path == "/ws"
        && headers
            .get(header::UPGRADE)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.trim().eq_ignore_ascii_case("websocket"))
}

async fn outputs(State(app): State<AppState>) -> Json<Vec<String>> {
    Json(match &app.cfg.player {
        Some(p) => p.outputs().await,
        None => Vec::new(),
    })
}

async fn health(State(app): State<AppState>) -> Json<Health> {
    let mpd_connected = app.cfg.player.as_ref().map(|p| p.mpd_connected());
    Json(Health {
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

fn extra_hosts(cfg: &WebConfig) -> impl Iterator<Item = String> + '_ {
    cfg.allowed_hosts.iter().filter_map(|h| host_part(h)).chain(
        cfg.allowed_origins
            .iter()
            .filter_map(|o| parse_origin(o))
            .map(|(_, h, _)| h),
    )
}

pub(super) fn last_value(v: &str) -> &str {
    v.rsplit(',').next().unwrap_or(v).trim()
}

fn requested_host<'a>(headers: &'a HeaderMap, uri: &'a Uri, trusted: bool) -> Option<&'a str> {
    let forwarded = trusted.then(|| headers.get("x-forwarded-host")).flatten();
    match forwarded.or_else(|| headers.get(header::HOST)) {
        Some(v) => Some(v.to_str().map(last_value).unwrap_or("\u{0}")),
        None => uri.authority().map(|a| a.as_str()),
    }
}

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
    headers.insert(
        HeaderName::from_static("cross-origin-resource-policy"),
        HeaderValue::from_static("same-origin"),
    );
}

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

async fn static_handler(State(app): State<AppState>, uri: Uri, headers: HeaderMap) -> Response {
    let path = uri.path().trim_start_matches('/');
    let path = if path.is_empty() { "index.html" } else { path };
    if let Some(asset) = app.assets.get(path) {
        return assets::respond(asset, &headers);
    }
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

pub(super) fn origin_allowed(headers: &HeaderMap, cfg: &WebConfig, trusted: bool) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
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
    fn from_config_carries_every_configured_field() {
        let mut cfg = Config::default();
        cfg.web.trust_forwarded_headers = true;
        cfg.web.trusted_proxies = vec!["192.0.2.0/24".into()];
        cfg.web.allowed_origins = vec!["http://origin.example".into()];
        cfg.web.allowed_hosts = vec!["host.example".into()];
        cfg.web.hostname = "deck".into();
        cfg.storage.state_dir = "/tmp/state".into();
        cfg.mpd.mixer_socket = "/tmp/mixer.sock".into();
        cfg.radio.directory_url = " http://192.0.2.9 ".into();
        cfg.library.music_root = "/tmp/music".into();
        cfg.library.cover_sources = false;
        cfg.library.musicbrainz_url = " http://192.0.2.10 ".into();
        cfg.lidarr.import_dir = std::env::temp_dir();
        cfg.lidarr.import_dir_in_lidarr = "/downloads".into();
        let token = super::super::admin::AdminToken::parse(&"a".repeat(64)).unwrap();
        let settings = Settings::in_memory(Values::new());

        let web = WebConfig::from_config(&cfg, Some(token), settings.clone()).unwrap();

        assert!(web.trust_forwarded_headers);
        assert!(web.trusts_forwarded_from("192.0.2.7".parse().unwrap()));
        assert_eq!(web.allowed_origins, ["http://origin.example"]);
        assert_eq!(web.allowed_hosts, ["host.example"]);
        assert_eq!(web.hostname, "deck");
        assert!(web.admin_token.is_some());
        assert_eq!(web.state_dir, Some("/tmp/state".into()));
        assert_eq!(web.mixer_socket, std::path::Path::new("/tmp/mixer.sock"));
        assert_eq!(web.directory_url, "http://192.0.2.9");
        assert_eq!(web.music_root, std::path::Path::new("/tmp/music"));
        assert!(!web.cover_sources);
        assert_eq!(web.musicbrainz_mirror, "http://192.0.2.10");
        assert_eq!(
            web.lidarr_import,
            Some((std::env::temp_dir(), "/downloads".to_owned()))
        );
        assert!(Arc::ptr_eq(&web.settings, &settings));
        assert_eq!(web.request_timeout, REQUEST_TIMEOUT);
        assert_eq!(web.lidarr_request_timeout, LIDARR_REQUEST_TIMEOUT);
    }

    #[test]
    fn only_a_websocket_handshake_on_ws_escapes_the_request_timeout() {
        let up = |v: &'static str| {
            let mut h = HeaderMap::new();
            h.insert(header::UPGRADE, HeaderValue::from_static(v));
            h
        };
        assert!(is_websocket_upgrade(&Method::GET, "/ws", &up("websocket")));
        assert!(is_websocket_upgrade(&Method::GET, "/ws", &up("WebSocket")));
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
        assert!(!cfg(false, &["192.0.2.0/28"]).trusts_forwarded_from(ip("192.0.2.5")));
        assert!(!cfg(true, &[]).trusts_forwarded_from(ip("192.0.2.5")));
    }
}
