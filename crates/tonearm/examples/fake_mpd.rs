//! A stand-in MPD for the browser tests and for trying the interface without a sound card.
//!
//!   cargo run -p tonearm --example fake_mpd -- --socket /tmp/fake-mpd.sock
//!   TONEARM_MPD_SOCKET=/tmp/fake-mpd.sock cargo run -p tonearm
//!
//! It serves a made-up library, with `--preload N` of its tracks already in the queue
//! (default 8), and plays by counting time: nothing is decoded, nothing is heard.
//! `--library demo` (default) is three small albums; `--library scale` is the generated library
//! of the scale budgets (3,000 albums, 40,000 tracks); `--library 300x4000` any other size.
//! `--password PW` makes it ask for a password. It stops on SIGINT/SIGTERM.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use tonearm::mpd::fake::{FakeMpd, demo_library, generated_library};

#[tokio::main]
async fn main() -> Result<()> {
    let mut socket: Option<PathBuf> = None;
    let mut tcp: Option<String> = None;
    let mut preload = 8usize;
    let mut password: Option<String> = None;
    let mut library = "demo".to_owned();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = Some(args.next().context("--socket needs a path")?.into()),
            "--tcp" => tcp = Some(args.next().context("--tcp needs host:port")?),
            "--preload" => preload = args.next().context("--preload needs a number")?.parse()?,
            "--password" => password = Some(args.next().context("--password needs a value")?),
            "--library" => library = args.next().context("--library needs demo, scale or AxT")?,
            other => bail!(
                "unknown argument {other} (--socket PATH | --tcp ADDR) [--preload N] [--password PW] [--library demo|scale|AxT]"
            ),
        }
    }
    let songs = match library.as_str() {
        "demo" => demo_library(),
        "scale" => generated_library(3000, 40_000),
        size => {
            let (a, t) = size
                .split_once('x')
                .context("--library: demo, scale or ALBUMSxTRACKS")?;
            let (a, t): (usize, usize) = (a.parse()?, t.parse()?);
            if a == 0 || t < a {
                bail!("--library: at least one album and one track per album");
            }
            generated_library(a, t)
        }
    };
    let mut mpd = FakeMpd::new(songs);
    if let Some(p) = &password {
        mpd = mpd.with_password(p);
    }
    mpd.preload(preload);
    // Keep the server alive until the process ends.
    let _server = match (socket, tcp) {
        (Some(path), None) => mpd.serve_unix(&path)?,
        (None, Some(addr)) => mpd.serve_tcp(&addr).await?.0,
        _ => bail!("give exactly one of --socket PATH or --tcp ADDR"),
    };
    eprintln!("fake MPD ready");
    wait_for_signal().await;
    Ok(())
}

async fn wait_for_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        if let Ok(mut term) = signal(SignalKind::terminate()) {
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {}
                _ = term.recv() => {}
            }
            return;
        }
    }
    let _ = tokio::signal::ctrl_c().await;
}
