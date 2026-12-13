//! A stand-in MPD for the browser tests and for trying the interface without a sound card.
//!
//!   cargo run -p tonearm --example fake_mpd -- --socket /tmp/fake-mpd.sock
//!   TONEARM_MPD_SOCKET=/tmp/fake-mpd.sock cargo run -p tonearm
//!
//! It serves a made-up library, with `--preload N` of its tracks already in the queue
//! (default 8), and plays by counting time: nothing is decoded, nothing is heard.
//! `--library demo` (default) is three small albums; `--library duplicates` adds two copies to
//! them (for the duplicate finder); `--library untagged` adds an album of untagged files;
//! `--library managed` is for renaming with Lidarr; `--library titles` is an album whose titles
//! repeat the number and artist, for the tag editor; `--library garbled` has tags that are UTF-16
//! read in the wrong byte order; `--library contact` has albums named with contact text;
//! `--library scale` is the generated library of the scale budgets
//! (3,000 albums, 40,000 tracks); `--library 300x4000` any other size.
//! `--no-mixer` leaves it without a volume. `--password PW` makes it ask for a password.
//! `--playlist "NAME=URI|URI"` (repeatable) starts it with that stored playlist. It stops on
//! SIGINT/SIGTERM.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use tonearm::mpd::fake::{
    FakeMpd, contact_library, demo_library, duplicate_library, garbled_library, generated_library,
    managed_library, numbered_titles_library, titles_library, untagged_library,
};

#[tokio::main]
async fn main() -> Result<()> {
    let mut socket: Option<PathBuf> = None;
    let mut tcp: Option<String> = None;
    let mut preload = 8usize;
    let mut password: Option<String> = None;
    let mut library = "demo".to_owned();
    let mut playlists: Vec<(String, Vec<String>)> = Vec::new();
    let mut mixer = true;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--socket" => socket = Some(args.next().context("--socket needs a path")?.into()),
            "--tcp" => tcp = Some(args.next().context("--tcp needs host:port")?),
            "--preload" => preload = args.next().context("--preload needs a number")?.parse()?,
            "--no-mixer" => mixer = false,
            "--password" => password = Some(args.next().context("--password needs a value")?),
            "--library" => library = args.next().context("--library needs demo, scale or AxT")?,
            "--playlist" => {
                let v = args.next().context("--playlist needs NAME=URI|URI")?;
                let (name, uris) = v.split_once('=').context("--playlist: NAME=URI|URI")?;
                let uris = uris.split('|').filter(|u| !u.is_empty()).map(str::to_owned);
                playlists.push((name.to_owned(), uris.collect()));
            }
            other => bail!(
                "unknown argument {other} (--socket PATH | --tcp ADDR) [--preload N] [--password PW] [--library demo|scale|AxT] [--playlist NAME=URI|URI]"
            ),
        }
    }
    let songs = match library.as_str() {
        "demo" => demo_library(),
        "duplicates" => duplicate_library(),
        "untagged" => untagged_library(),
        "managed" => managed_library(),
        "titles" => titles_library(),
        "garbled" => garbled_library(),
        "contact" => contact_library(),
        "scale" => generated_library(3000, 40_000),
        size => {
            let (titles, size) = match size.strip_prefix("titles:") {
                Some(rest) => (true, rest),
                None => (false, size),
            };
            let (a, t) = size
                .split_once('x')
                .context("--library: demo, scale or ALBUMSxTRACKS")?;
            let (a, t): (usize, usize) = (a.parse()?, t.parse()?);
            if a == 0 || t < a {
                bail!("--library: at least one album and one track per album");
            }
            if titles {
                numbered_titles_library(a, t)
            } else {
                generated_library(a, t)
            }
        }
    };
    let mut mpd = FakeMpd::new(songs);
    if let Some(p) = &password {
        mpd = mpd.with_password(p);
    }
    if !mixer {
        mpd = mpd.without_mixer();
    }
    for (name, uris) in &playlists {
        let uris: Vec<&str> = uris.iter().map(String::as_str).collect();
        mpd.add_stored_playlist(name, &uris);
    }
    mpd.preload(preload);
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
