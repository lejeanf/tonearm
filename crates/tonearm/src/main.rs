#![cfg_attr(not(test), deny(clippy::unwrap_used, clippy::expect_used))]

use std::ffi::OsString;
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

const MPD_PASSWORD_SECRET: &str = "mpd_password";

#[derive(Debug, PartialEq)]
struct Cli {
    config: Option<PathBuf>,
    command: Command,
}

#[derive(Debug, PartialEq)]
enum Command {
    Serve,
    PairLink,
    Mixer,
    Setup(Vec<String>),
    HostApply,
    Listen,
    UpdateApply,
    ImportMympd { file: PathBuf, dry_run: bool },
    Help,
    Version,
}

fn parse(args: Vec<OsString>) -> Result<Cli, String> {
    let mut args = args.into_iter();
    let mut config = None;
    let mut pair_link = false;
    let mut importing = false;
    let mut import_file: Option<PathBuf> = None;
    let mut dry_run = false;
    let mut update_apply = false;
    let mut host_apply = false;
    let mut listen = false;
    let mut mixer = false;
    let mut setup = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--config" | "-c") => match args.next() {
                Some(p) => config = Some(PathBuf::from(p)),
                None => return Err("--config requires a path".to_owned()),
            },
            Some("--pair-link") => pair_link = true,
            Some("import-mympd") if !importing => importing = true,
            Some("update-apply") if !importing => update_apply = true,
            Some("host-apply") if !importing => host_apply = true,
            Some("listen") if !importing => listen = true,
            Some("mixer") if !importing => mixer = true,
            Some("setup") if !importing => {
                let rest: Option<Vec<String>> =
                    args.by_ref().map(|a| a.into_string().ok()).collect();
                setup = Some(rest.ok_or("setup: an argument is not valid text")?);
            }
            Some("--dry-run") if importing => dry_run = true,
            Some(path) if importing && import_file.is_none() && !path.starts_with('-') => {
                import_file = Some(PathBuf::from(path));
            }
            Some("--version" | "-V") => {
                let command = Command::Version;
                return Ok(Cli { config, command });
            }
            Some("--help" | "-h") => {
                let command = Command::Help;
                return Ok(Cli { config, command });
            }
            _ => return Err(format!("unknown argument {arg:?} (try --help)")),
        }
    }
    let import = match (importing, import_file) {
        (true, Some(file)) => Some(Command::ImportMympd { file, dry_run }),
        (true, None) => {
            return Err(
                "import-mympd needs a file: tonearm import-mympd <file> [--dry-run]".to_owned(),
            );
        }
        (false, _) => None,
    };
    let command = if mixer {
        Command::Mixer
    } else if let Some(rest) = setup {
        Command::Setup(rest)
    } else if host_apply {
        Command::HostApply
    } else if listen {
        Command::Listen
    } else if let Some(import) = import {
        import
    } else if update_apply {
        Command::UpdateApply
    } else if pair_link {
        Command::PairLink
    } else {
        Command::Serve
    };
    Ok(Cli { config, command })
}

fn usage() -> String {
    format!(
        "Usage: tonearm [--config <path>] [--pair-link]\n\
         \x20      tonearm import-mympd <file> [--config <path>] [--dry-run]\n\
         \x20      tonearm update-apply [--config <path>]\n\
         \x20      tonearm host-apply [--config <path>]\n\
         \x20      tonearm listen [--config <path>]\n\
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
         listen: started by tonearm-listen.service: runs blissify, a separate program, over\n\
         \x20 the music folder while nothing plays, and keeps its numbers for Radio\n\
         mixer: one connection to tonearm-mixer.socket, which turns a sound card's volume\n\
         setup: used by the installer (`tonearm setup help` lists its commands)\n\
         Env: TONEARM_CONFIG, TONEARM_BIND, TONEARM_ALLOWED_HOSTS, TONEARM_TRUSTED_PROXIES,\n\
         TONEARM_STATE_DIR, TONEARM_MPD_SOCKET, TONEARM_MPD_TCP,\n\
         TONEARM_STATE_DIR, TONEARM_CUEMIX_URL, TONEARM_UPDATE_API_URL,\n\
         TONEARM_LOG_LEVEL, TONEARM_ADMIN_TOKEN, RUST_LOG",
        config::DEFAULT_CONFIG_PATH
    )
}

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
    use tonearm::update::verify::TrustedKey;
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
        key: TrustedKey::trusted(),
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
        if let Err(e) = client.run("rescan").await {
            tracing::warn!("MPD did not start a rescan: {e}; use Rescan in Tonearm");
        }
    }
    Ok(())
}

async fn listen(config: &Config) -> Result<()> {
    use tonearm::map::{listen::Helper, sound};
    let Some(program) = sound::blissify() else {
        bail!("blissify is not installed (see docs/INSTALL.md)");
    };
    let (secrets, _) = load_secrets(config)?;
    let (host, mpd_port) = match &config.mpd.tcp {
        Some(tcp) => match tcp.rsplit_once(':') {
            Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
            None => (tcp.clone(), None),
        },
        None => (config.mpd.socket.display().to_string(), None),
    };
    let mpd_host = match secrets.get(MPD_PASSWORD_SECRET) {
        Some(password) => format!("{}@{host}", password.expose()),
        None => host,
    };
    let helper = Helper {
        program,
        state_dir: config.storage.state_dir.clone(),
        music_root: config.library.music_root.clone(),
        mpd_host,
        mpd_port,
        look_every: std::time::Duration::from_secs(1),
    };
    helper.run().await
}

fn load(path: &Path) -> Result<config::Loaded> {
    Config::load(path, |k| std::env::var(k).ok())
}

fn setup(command: &[String], path: &Path) -> Result<()> {
    let config = if tonearm::host::setup::needs_config(command) {
        load(path)?.config
    } else {
        Config::default()
    };
    let (text, code) = tonearm::host::setup::run(command, &config)?;
    if !text.is_empty() {
        println!("{text}");
    }
    std::process::exit(code);
}

fn pair_link(config: &Config) -> Result<()> {
    let (secrets, _) = load_secrets(config)?;
    let Some(token) = admin::read_token(&secrets)? else {
        bail!("there is no admin token yet: set [web] admin_token = true and start tonearm once");
    };
    println!(
        "{}",
        token.pair_link(&config.web.hostname, config.web.bind.port())
    );
    println!(
        "Open it on the device to pair (another host name or IP works too: keep the #pair=… part)."
    );
    Ok(())
}

async fn serve(loaded: config::Loaded, path: &Path) -> Result<()> {
    tonearm::contain_panics();
    let config = loaded.config;
    init_logging(&config.log.level)?;
    for w in &loaded.warnings {
        tracing::warn!("{w}");
    }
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

    let admin_token: Option<AdminToken> = if config.web.admin_token {
        let (token, created) = admin::load_or_create(&mut secrets)?;
        if created {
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

    let listener = tokio::net::TcpListener::bind(config.web.bind)
        .await
        .with_context(|| format!("cannot bind HTTP on {}", config.web.bind))?;
    tracing::info!(http = %config.web.bind, "tonearm {} running", env!("CARGO_PKG_VERSION"));
    let (cut_short, _running) = tonearm::Running::start(&config.storage.state_dir);

    let endpoint = mpd_endpoint(&config);
    let password = secrets.get(MPD_PASSWORD_SECRET).cloned();
    tracing::info!(mpd = %endpoint, password = password.is_some(), "player: connecting to MPD in the background");
    let client = Client::new(endpoint, password);
    let player = engine::spawn(EngineConfig {
        client: client.clone(),
        state_dir: Some(config.storage.state_dir.clone()),
    });
    if cut_short {
        tracing::warn!("the server ended without shutting down the last time");
        player
            .log(engine::activity::NewEntry::new(
                tonearm_proto::Severity::Warn,
                tonearm_proto::Source::System,
                "server.cut_short",
                "Tonearm stopped without warning and started again. If it ran out of memory, the system journal says so (journalctl -u tonearm).",
            ))
            .await;
    }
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
            tonearm::update::verify::TrustedKey::trusted(),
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
    web_cfg.custom_cover_sources = custom_cover_sources(path);
    server::serve(listener, web_cfg, assets::embedded(), async {
        termination().await;
        tracing::info!("shutdown requested");
    })
    .await?;
    tracing::info!("bye");
    Ok(())
}

#[tokio::main]
async fn main() -> Result<()> {
    let cli = parse(std::env::args_os().skip(1).collect()).map_err(anyhow::Error::msg)?;
    let path = config::config_path(cli.config.as_deref(), std::env::var_os("TONEARM_CONFIG"));
    match cli.command {
        Command::Help => println!("{}", usage()),
        Command::Version => println!("tonearm {}", env!("CARGO_PKG_VERSION")),
        Command::Mixer => tonearm::mixer::run(),
        Command::Setup(command) => setup(&command, &path)?,
        Command::HostApply => {
            let config = load(&path)?.config;
            init_logging(&config.log.level)?;
            host_apply(&config, &path).await?;
        }
        Command::ImportMympd { file, dry_run } => {
            let config = load(&path)?.config;
            print!(
                "{}",
                tonearm::radio::cli::run_import(&file, &config.storage.state_dir, dry_run)?
            );
        }
        Command::UpdateApply => {
            let config = load(&path)?.config;
            init_logging(&config.log.level)?;
            update_apply(&config).await?;
        }
        Command::Listen => {
            let config = load(&path)?.config;
            init_logging(&config.log.level)?;
            listen(&config).await?;
        }
        Command::PairLink => pair_link(&load(&path)?.config)?,
        Command::Serve => serve(load(&path)?, &path).await?,
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(line: &[&str]) -> Result<Cli, String> {
        parse(line.iter().map(OsString::from).collect())
    }

    fn command(line: &[&str]) -> Command {
        cli(line).unwrap().command
    }

    fn import(file: &str, dry_run: bool) -> Command {
        Command::ImportMympd {
            file: file.into(),
            dry_run,
        }
    }

    fn setup_with(rest: &[&str]) -> Command {
        Command::Setup(rest.iter().map(|a| (*a).to_owned()).collect())
    }

    #[test]
    fn every_subcommand_is_read_with_and_without_a_config_file() {
        let cases: [(&[&str], Command); 9] = [
            (&[], Command::Serve),
            (&["--pair-link"], Command::PairLink),
            (&["mixer"], Command::Mixer),
            (&["setup"], setup_with(&[])),
            (&["host-apply"], Command::HostApply),
            (&["listen"], Command::Listen),
            (&["update-apply"], Command::UpdateApply),
            (&["import-mympd", "a.mpack"], import("a.mpack", false)),
            (
                &["import-mympd", "--dry-run", "a.m3u"],
                import("a.m3u", true),
            ),
        ];
        for (line, want) in cases {
            let got = cli(line).unwrap();
            assert_eq!((got.config, &got.command), (None, &want), "{line:?}");
            for flag in ["--config", "-c"] {
                let line = [&[flag, "/tmp/t.toml"], line].concat();
                let got = cli(&line).unwrap();
                assert_eq!(got.config, Some("/tmp/t.toml".into()), "{line:?}");
                assert_eq!(got.command, want, "{line:?}");
            }
        }
    }

    #[test]
    fn setup_takes_every_argument_after_it() {
        assert_eq!(
            command(&["setup", "--help", "--config", "x", "mixer"]),
            setup_with(&["--help", "--config", "x", "mixer"])
        );
        assert_eq!(cli(&["setup", "--config", "x"]).unwrap().config, None);
    }

    #[test]
    fn help_and_version_stop_the_reading_where_they_are() {
        for flag in ["--help", "-h"] {
            assert_eq!(command(&["mixer", flag, "nonsense"]), Command::Help);
        }
        for flag in ["--version", "-V"] {
            assert_eq!(command(&["import-mympd", flag]), Command::Version);
        }
        assert!(cli(&["nonsense", "--help"]).is_err());
        for word in [
            "--pair-link",
            "import-mympd",
            "update-apply",
            "host-apply",
            "mixer",
            "setup",
            config::DEFAULT_CONFIG_PATH,
        ] {
            assert!(usage().contains(word), "{word}");
        }
    }

    #[test]
    fn mistakes_are_errors_that_say_what_is_wrong() {
        for (line, want) in [
            (&["--nope"][..], "unknown argument \"--nope\" (try --help)"),
            (
                &["--dry-run"],
                "unknown argument \"--dry-run\" (try --help)",
            ),
            (&["--config"], "--config requires a path"),
            (&["import-mympd"], "import-mympd needs a file"),
            (&["mixer", "import-mympd"], "import-mympd needs a file"),
            (&["import-mympd", "a", "b"], "unknown argument \"b\""),
            (&["import-mympd", "--x"], "unknown argument \"--x\""),
        ] {
            let got = cli(line).unwrap_err();
            assert!(got.starts_with(want), "{line:?}: {got}");
        }
        for name in [
            "import-mympd",
            "mixer",
            "update-apply",
            "host-apply",
            "setup",
        ] {
            assert_eq!(
                command(&["import-mympd", name]),
                import(name, false),
                "after import-mympd a subcommand's name is the file"
            );
        }
    }

    #[test]
    fn of_several_subcommands_the_first_in_this_order_wins() {
        let ranked: [(&[&str], Command); 7] = [
            (&["mixer"], Command::Mixer),
            (&["host-apply"], Command::HostApply),
            (&["listen"], Command::Listen),
            (&["import-mympd", "f"], import("f", false)),
            (&["update-apply"], Command::UpdateApply),
            (&["--pair-link"], Command::PairLink),
            (&[], Command::Serve),
        ];
        for (i, (high, want)) in ranked.iter().enumerate() {
            for (low, _) in &ranked[i + 1..] {
                let low_first: Vec<&str> = if low.first() == Some(&"import-mympd") {
                    [*high, *low].concat()
                } else {
                    [*low, *high].concat()
                };
                assert_eq!(command(&low_first), *want, "{low_first:?}");
            }
        }
        assert_eq!(command(&["mixer", "setup"]), Command::Mixer);
        for first in ["host-apply", "update-apply", "--pair-link"] {
            assert_eq!(command(&[first, "setup", "x"]), setup_with(&["x"]));
        }
    }
}
