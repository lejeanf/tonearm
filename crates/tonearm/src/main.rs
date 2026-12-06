//! `tonearm` entry point: config, secrets, logging, the web server, clean shutdown.

#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use tonearm::assets;
use tonearm::config::{self, Config};
use tonearm::secrets::Secrets;
use tonearm::web::admin::{self, AdminToken};
use tonearm::web::server::{self, WebConfig};
use tracing_subscriber::EnvFilter;

/// Command line: the config path, whether to print the admin pairing link and exit, or the
/// `import-mympd` subcommand.
struct Args {
    config: Option<PathBuf>,
    pair_link: bool,
    /// `tonearm import-mympd <file> [--dry-run]`: the file and the dry-run flag.
    import: Option<(PathBuf, bool)>,
}

fn parse_args() -> Result<Args> {
    let mut args = std::env::args_os().skip(1);
    let mut config = None;
    let mut pair_link = false;
    let mut importing = false;
    let mut import_file: Option<PathBuf> = None;
    let mut dry_run = false;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config" | "-c") => match args.next() {
                Some(p) => config = Some(PathBuf::from(p)),
                None => bail!("--config requires a path"),
            },
            Some("--pair-link") => pair_link = true,
            Some("import-mympd") if !importing => importing = true,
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
                     --config: configuration file (default: $TONEARM_CONFIG, else {})\n\
                     --pair-link: print the admin pairing link ([web] admin_token = true) and exit\n\
                     import-mympd: add the stations of a myMPD favourites file (webradio_favorites.mpack)\n\
                     \x20 or of an .m3u/.m3u8/.pls playlist to the radio favourites; --dry-run only lists them\n\
                     Env: TONEARM_CONFIG, TONEARM_BIND, TONEARM_ALLOWED_HOSTS, TONEARM_TRUSTED_PROXIES,\n\
                     TONEARM_STATE_DIR,\n\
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
    })
}

/// Logging to stdout, which systemd sends to the journal: one line per event. `RUST_LOG` wins
/// over `[log] level`. The journal adds its own timestamps, so none are printed under systemd.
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

/// Resolves when SIGINT or SIGTERM arrives.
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

/// The state directory, created (private) when missing.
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

#[tokio::main]
async fn main() -> Result<()> {
    let args = parse_args()?;
    let path = config::config_path(args.config.as_deref(), std::env::var_os("TONEARM_CONFIG"));
    let loaded = Config::load(&path, |k| std::env::var(k).ok())?;
    let config = loaded.config;

    if let Some((file, dry_run)) = &args.import {
        // No server and no logging: the report goes to stdout. Safe while the service runs:
        // the list is replaced atomically and the server re-reads it when it changes.
        print!(
            "{}",
            tonearm::radio::cli::run_import(file, &config.storage.state_dir, *dry_run)?
        );
        return Ok(());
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
            // The token is a credential: it never goes to the journal. The operator prints the
            // link on demand.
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

    let web_cfg = WebConfig::from_config(&config, admin_token)?;
    server::serve(listener, web_cfg, assets::embedded(), async {
        termination().await;
        tracing::info!("shutdown requested");
    })
    .await?;
    tracing::info!("bye");
    Ok(())
}
