#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tonearm::assets;
use tonearm::config::{self, Config};
use tonearm::engine::{self, EngineConfig};
use tonearm::mpd::{Client, Endpoint};
use tonearm::secrets::Secrets;
use tonearm::settings::Settings;
use tonearm::web::admin::{self, AdminToken};
use tonearm::web::server::{self, WebConfig};
use tracing_subscriber::EnvFilter;

/// The secret that holds MPD's password (`secrets.json` or the systemd credential of that name).
const MPD_PASSWORD_SECRET: &str = "mpd_password";

struct Args {
    config: Option<PathBuf>,
    pair_link: bool,
    /// `tonearm import-mympd <file> [--dry-run]`: the file and the dry-run flag.
    import: Option<(PathBuf, bool)>,
    /// `tonearm update-apply`: the root installer helper (tonearm-update.service).
    update_apply: bool,
    /// `tonearm host-apply`: the root helper of Settings (tonearm-host.service).
    host_apply: bool,
    /// `tonearm mixer`: one connection to tonearm-mixer.socket (tonearm-mixer@.service).
    mixer: bool,
    /// `tonearm setup …`: the installer's questions; the words after `setup`.
    setup: Option<Vec<String>>,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args_os().skip(1);
    let mut config = None;
    let mut pair_link = false;
    let mut importing = false;
    let mut import_file: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut update_apply = false;
    let mut host_apply = false;
    let mut mixer = false;
    let mut setup = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config" | "-c") => match args.next() {
                Some(p) => config = Some(PathBuf::from(p)),
                None => bail!("--config requires a path"),
            },
            Some("--pair-link") => pair_link = true,
            Some("import-mympd") if !importing => importing = true,
            Some("update-apply") if !importing => update_apply = true,
            Some("host-apply") if !importing => host_apply = true,
            Some("mixer") if !importing => mixer = true,
            Some("setup") if !importing => {
                // Everything after it belongs to the command, paths with spaces included.
                let rest: Option<Vec<String>> =
                    args.by_ref().map(|a| a.into_string().ok()).collect();
                setup = Some(rest.context("setup: an argument is not valid text")?);
            }
            Some("--dry-run") if importing => dry_run = true,
            Some(path) if importing && import_file.is_none() && !path.starts_with('-') => {
                import_file = Some(PathBuf::from(path));
            }
            Some("--version" | "-V") => {
                println!("tonearm {}", env!("CARGO_PKG_VERSION"));
                std::process::exit(0);
            }
            Some("--help" | "-h") => {
                println!(
                    "Usage: tonearm [--config <path>] [--pair-link]\n\
                     \x20      tonearm import-mympd <file> [--config <path>] [--dry-run]\n\
                     \x20      tonearm update-apply [--config <path>]\n\
                     \x20      tonearm host-apply [--config <path>]\n\
                     \x20      tonearm mixer\n\
                     \x20      tonearm [--config <path>] setup <command>\n\
                     --config: configuration file (default: $TONEARM_CONFIG, else {})\n\
                     --pair-link: print the admin pairing link ([web] admin_token = true) and exit\n\
                     import-mympd: add the stations of a myMPD favourites file (webradio_favorites.mpack)\n\
                     \x20 or of an .m3u/.m3u8/.pls playlist to the radio favourites; --dry-run only lists them\n\
                     update-apply: the root installer helper, started by tonearm-update.service: runs the\n\
                     \x20 install or rollback asked for in the interface, then reports in update-status.json\n\
                     host-apply: the root helper started by tonearm-host.service: changes the music folder\n\
                     \x20 or the audio output asked for in Settings, then reports in host-status.json\n\
                     mixer: one connection to tonearm-mixer.socket, which turns a sound card's volume\n\
                     setup: used by the installer (`tonearm setup help` lists its commands)\n\
                     Env: TONEARM_CONFIG, TONEARM_BIND, TONEARM_ALLOWED_HOSTS, TONEARM_TRUSTED_PROXIES,\n\
                     TONEARM_STATE_DIR, TONEARM_MPD_SOCKET, TONEARM_MPD_TCP,\n\
                     TONEARM_STATE_DIR, TONEARM_CUEMIX_URL, TONEARM_UPDATE_API_URL,\n\
                     TONEARM_LOG_LEVEL, TONEARM_ADMIN_TOKEN, RUST_LOG",
                    config::DEFAULT_CONFIG_PATH
                );
                std::process::exit(0);
            }
            _ => bail!("unknown argument {arg:?} (try --help)"),
        }
    }
    let import = match (importing, import_file) {
        (true, Some(file)) => Some((file, dry_run)),
        (true, None) => bail!("import-mympd needs a file: tonearm import-mympd <file> [--dry-run]"),
        (false, _) => None,
    };
    Ok(Args {
        config,
        pair_link,
        import,
        update_apply,
        host_apply,
        mixer,
        setup,
    })
}

/// `RUST_LOG` wins over `[log] level`. No timestamps under systemd: the journal adds its own.
fn init_logging(level: &str) -> Result<()> {
    let filter = match EnvFilter::try_from_default_env() {
        Ok(f) => f,
        Err(_) => EnvFilter::try_new(level)
            .with_context(|| format!("[log] level {level:?} is not a valid filter"))?,
    };
    let builder = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_ansi(false)
        .with_target(false);
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        builder.without_time().init();
    } else {
        builder.init();
    }
    Ok(())
}

async fn termination() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut term) => {
                tokio::select! {
                    _ = tokio::signal::ctrl_c() => {}
                    _ = term.recv() => {}
                }
            }
            Err(e) => {
                tracing::warn!(error = %e, "SIGTERM handler unavailable");
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}

fn ensure_state_dir(dir: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o750);
    }
    builder.create(dir)
}

fn load_secrets(config: &Config) -> Result<(Secrets, Vec<String>)> {
    let credentials = std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from);
    Secrets::load(&config.storage.state_dir, credentials.as_deref())
}

fn custom_cover_sources(config: &Path) -> Vec<tonearm::covers::custom::CustomSource> {
    let Some(dir) = config
        .parent()
        .map(|d| d.join(tonearm::covers::custom::DIR))
    else {
        return Vec::new();
    };
    let (sources, warnings) = tonearm::covers::custom::load(&dir);
    for w in warnings {
        tracing::warn!("custom cover source ignored: {w}");
    }
    for s in &sources {
        tracing::info!(name = %s.name.trim(), "custom cover source added");
    }
    sources
}

async fn update_apply(config: &Config) -> Result<()> {
    use tonearm::update::apply::{self, Helper};
    use tonearm::update::verify::{INSTALLED_KEY, TrustedKey};
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } != 0 {
            bail!("update-apply must run as root (it is started by tonearm-update.service)");
        }
    }
    apply::ensure_keep_dir(Path::new(apply::KEEP_DIR))
        .with_context(|| format!("cannot create {}", apply::KEEP_DIR))?;
    let helper = Helper {
        bin: PathBuf::from(apply::BIN),
        keep_dir: PathBuf::from(apply::KEEP_DIR),
        state_dir: config.storage.state_dir.clone(),
        current: env!("CARGO_PKG_VERSION").to_owned(),
        key: TrustedKey::trusted(Path::new(INSTALLED_KEY)),
        health: apply::health_addr(config.web.bind),
        health_timeout: apply::HEALTH_TIMEOUT,
        restart: Box::new(apply::systemctl_restart),
    };
    match helper.run().await {
        Ok(()) => Ok(()),
        Err(e) => {
            tracing::error!("update not applied: {e}");
            std::process::exit(1);
        }
    }
}

/// The password MPD asks of a client: the installer's file (root only), else `secrets.json`.
fn helper_mpd_password(config: &Config) -> Option<tonearm::secrets::Secret> {
    if let Ok(text) = std::fs::read_to_string("/etc/tonearm/mpd_password") {
        return Some(tonearm::secrets::Secret::new(text.trim()));
    }
    let (secrets, _) = Secrets::load(&config.storage.state_dir, None).ok()?;
    secrets.get(MPD_PASSWORD_SECRET).cloned()
}

fn mpd_endpoint(config: &Config) -> Endpoint {
    match &config.mpd.tcp {
        Some(addr) => Endpoint::Tcp(addr.clone()),
        None => Endpoint::Unix(config.mpd.socket.clone()),
    }
}

async fn host_apply(config: &Config, path: &Path) -> Result<()> {
    use tonearm::host::apply;
    #[cfg(unix)]
    {
        // SAFETY: geteuid has no preconditions and cannot fail.
        if unsafe { libc::geteuid() } != 0 {
            bail!("host-apply must run as root (it is started by tonearm-host.service)");
        }
    }
    let helper = apply::Helper {
        config: path.to_path_buf(),
        mpd_conf: PathBuf::from(apply::MPD_CONF),
        unit_dropin: PathBuf::from(apply::UNIT_DROPIN),
        mpd_dropin: PathBuf::from(apply::MPD_DROPIN),
        state_dir: config.storage.state_dir.clone(),
        system: apply::Machine {
            mixer: tonearm::mixer::Socket::new(config.mpd.mixer_socket.clone()),
        },
    };
    let rescan = match helper.run() {
        Ok(rescan) => rescan,
        Err(e) => {
            tracing::error!("not applied: {e}");
            std::process::exit(1);
        }
    };
    if rescan {
        let client = Client::new(mpd_endpoint(config), helper_mpd_password(config));
        // `rescan`, not `update`: another folder may hold other files under the same names.
        if let Err(e) = client.run("rescan").await {
            tracing::warn!("MPD did not start a rescan: {e}; use Rescan in Tonearm");
        }
    }
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    if args.mixer {
        tonearm::mixer::run();
        return Ok(());
    }
    let path = config::config_path(args.config.as_deref(), std::env::var_os("TONEARM_CONFIG"));
    if let Some(command) = &args.setup {
        // The folder is also checked as the `mpd` user, which cannot read the configuration:
        // only the commands that touch the state directory load it.
        let config = if tonearm::host::setup::needs_config(command) {
            Config::load(&path, |k| std::env::var(k).ok())?.config
        } else {
            Config::default()
        };
        let (text, code) = tonearm::host::setup::run(command, &config)?;
        if !text.is_empty() {
            println!("{text}");
        }
        std::process::exit(code);
    }
    let loaded = Config::load(&path, |k| std::env::var(k).ok())?;
    let config = loaded.config;

    if args.host_apply {
        init_logging(&config.log.level)?;
        return host_apply(&config, &path).await;
    }

    if let Some((file, dry_run)) = &args.import {
        // Safe while the service runs: the list is replaced atomically and re-read on change.
        print!(
            "{}",
            tonearm::radio::cli::run_import(file, &config.storage.state_dir, *dry_run)?
        );
        return Ok(());
    }

    if args.update_apply {
        init_logging(&config.log.level)?;
        return update_apply(&config).await;
    }

    if args.pair_link {
        let (secrets, _) = load_secrets(&config)?;
        let Some(token) = admin::read_token(&secrets)? else {
            bail!(
                "there is no admin token yet: set [web] admin_token = true and start tonearm once"
            );
        };
        println!(
            "{}",
            token.pair_link(&config.web.hostname, config.web.bind.port())
        );
        println!(
            "Open it on the device to pair (another host name or IP works too: keep the #pair=… part)."
        );
        return Ok(());
    }

    init_logging(&config.log.level)?;
    for w in &loaded.warnings {
        tracing::warn!("{w}");
    }
    // A missing file was already warned about by `Config::load`.
    if let Some(p) = &loaded.source {
        tracing::info!(path = %p.display(), "configuration loaded");
    }

    if let Err(e) = ensure_state_dir(&config.storage.state_dir) {
        tracing::warn!(dir = %config.storage.state_dir.display(), error = %e, "cannot create the state directory");
    }
    let (mut secrets, warnings) = load_secrets(&config)?;
    for w in warnings {
        tracing::warn!("{w}");
    }

    // Fail before anything starts: a server meant to be locked never runs open.
    let admin_token: Option<AdminToken> = if config.web.admin_token {
        let (token, created) = admin::load_or_create(&mut secrets)?;
        if created {
            // The token is a credential: it never goes to the journal.
            tracing::warn!(
                "admin token created: run `tonearm --pair-link` to print the pairing link, then open it once on each device that may use admin actions"
            );
        } else {
            tracing::info!("admin token on: only paired devices may use admin actions");
        }
        Some(token)
    } else {
        None
    };

    // Bind first so configuration errors fail fast.
    let listener = tokio::net::TcpListener::bind(config.web.bind)
        .await
        .with_context(|| format!("cannot bind HTTP on {}", config.web.bind))?;
    tracing::info!(http = %config.web.bind, "tonearm {} running", env!("CARGO_PKG_VERSION"));

    let endpoint = mpd_endpoint(&config);
    let password = secrets.get(MPD_PASSWORD_SECRET).cloned();
    tracing::info!(mpd = %endpoint, password = password.is_some(), "player: connecting to MPD in the background");
    let client = Client::new(endpoint, password);
    let player = engine::spawn(EngineConfig {
        client: client.clone(),
        state_dir: Some(config.storage.state_dir.clone()),
    });
    let (saved_settings, warnings) =
        Settings::load_with_room(&config.storage.state_dir, &config.room.cuemix_url)?;
    for w in warnings {
        tracing::warn!("{w}");
    }
    let secrets = std::sync::Arc::new(std::sync::Mutex::new(secrets));
    let fetcher = tonearm::net::Fetcher::new(None);
    let photos = config.library.cover_sources.then(|| {
        let key_store = secrets.clone();
        let mut p = tonearm::library::PhotosConfig::new(
            fetcher.clone(),
            tonearm::covers::sources::SourceUrls::default(),
            saved_settings.clone(),
        );
        p.fanart_key = std::sync::Arc::new(move || tonearm::covers::fanart_key(&key_store));
        p
    });
    // The library reads MPD on connections of its own (the pool is shared, the reads are not).
    let library = tonearm::library::spawn(tonearm::library::LibraryConfig {
        client: client.clone(),
        state_dir: Some(config.storage.state_dir.clone()),
        music_root: Some(config.library.music_root.clone()),
        photos,
    });
    let mpd = client.clone();
    let playlists = tonearm::playlists::spawn(tonearm::playlists::PlaylistsConfig {
        client,
        player: player.clone(),
        library: Some(library.clone()),
    });
    let updater = tonearm::update::Updater::start(
        tonearm::update::UpdaterConfig::new(
            Some(config.storage.state_dir.clone()),
            config.update.api_url.clone(),
            tonearm::update::verify::TrustedKey::trusted(Path::new(
                tonearm::update::verify::INSTALLED_KEY,
            )),
        ),
        saved_settings.clone(),
    );
    let mut web_cfg = WebConfig::from_config(&config, admin_token, saved_settings)?;
    web_cfg.player = Some(player);
    web_cfg.updater = Some(updater);
    web_cfg.library = Some(library);
    web_cfg.playlists = Some(playlists);
    web_cfg.secrets = Some(secrets);
    web_cfg.fetcher = Some(fetcher);
    web_cfg.mpd = Some(mpd);
    web_cfg.custom_cover_sources = custom_cover_sources(&path);
    server::serve(listener, web_cfg, assets::embedded(), async {
        termination().await;
        tracing::info!("shutdown requested");
    })
    .await?;
    tracing::info!("bye");
    Ok(())
}
