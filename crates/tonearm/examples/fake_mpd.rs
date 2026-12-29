use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use tonearm::mpd::fake::{
    FakeMpd, FakeSong, demo_library, generated_library, titles_library, wrong_byte_order,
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
        "swapped" => swapped_library(),
        "undated" => undated_library(),
        "genres" => genres_library(),
        "scale" => generated_library(3000, 40_000),
        size if size.starts_with("copies:") => copies_library(size[7..].parse()?),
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

fn duplicate_library() -> Vec<FakeSong> {
    let mut out = demo_library();
    out.push(
        FakeSong::new(
            "Downloads/The Example Band/First Light/01 Opening.flac",
            "Opening",
            "The Example Band",
            "First Light",
            200,
        )
        .track(1)
        .date("2001"),
    );
    out.push(
        FakeSong::new(
            "The Example Band/Best Of/03 Paper Moon.mp3",
            "Paper Moon (Remastered 2011)",
            "The Example Band",
            "Best Of",
            235,
        )
        .track(3)
        .date("2011"),
    );
    out
}

fn copies_library(songs: u16) -> Vec<FakeSong> {
    (1..=songs)
        .flat_map(|n| {
            ["", "Downloads/"].map(|top| {
                let path = format!("{top}Ada Mono/Hundred/{n:04} Song {n}.flac");
                FakeSong::new(&path, &format!("Song {n}"), "Ada Mono", "Hundred", 1).track(n)
            })
        })
        .collect()
}

fn genres_library() -> Vec<FakeSong> {
    let titles = ["Opening", "Harbour", "Paper Moon", "Siding", "Terminus"];
    let artists = [
        ("Glass Wave", "Krautrock", 1973),
        ("Lumen Park", "Krautrock", 1975),
        ("Orla Keene", "Krautrock", 1977),
        ("Sample Quartet", "Jazz", 1961),
        ("Ada Mono", "Free Jazz", 1968),
        ("The Example Band", "Deep House", 1996),
        ("Night Desk", "House", 1994),
        ("Paper Harbour", "House", 1998),
        ("Kestrel Fields", "Folk", 1971),
        ("Cedar Trio", "Folk", 1974),
        ("Hollow Signals", "Ambient", 1978),
        ("Marlowe Rooms", "Ambient", 1982),
    ];
    let mut out = Vec::new();
    for (artist, genre, year) in artists {
        for (n, album) in ["First Light", "Night Trains"].iter().enumerate() {
            for (t, title) in titles.iter().enumerate() {
                let title = if n == 0 {
                    (*title).to_owned()
                } else {
                    format!("{title} II")
                };
                out.push(
                    FakeSong::new(
                        &format!("{artist}/{album}/{:02} {title}.flac", t + 1),
                        &title,
                        artist,
                        album,
                        200 + (t as u32) * 17,
                    )
                    .track(t as u16 + 1)
                    .date(&(year + n).to_string())
                    .genre(genre)
                    .art(300, false),
                );
            }
        }
    }
    out
}

fn untagged_library() -> Vec<FakeSong> {
    let mut out = demo_library();
    for (no, title) in [(1, "Statued"), (2, "Launch Yourself")] {
        out.push(
            FakeSong::new(
                &format!("Loose/Home Recordings/{no:02} {title}.flac"),
                title,
                "Ada Mono",
                "",
                216,
            )
            .track(no),
        );
    }
    out
}

fn managed_library() -> Vec<FakeSong> {
    let song = |uri: &str, title: &str, artist: &str, album: &str| {
        FakeSong::new(uri, title, artist, album, 200).date("2001")
    };
    vec![
        song(
            "Old Name/Winter Songs/01 Frost.flac",
            "Frost",
            "Renamed Artist",
            "Winter Songs",
        )
        .track(1),
        song(
            "Old Name/Loose Tracks/Thaw.flac",
            "Thaw",
            "Renamed Artist",
            "Loose Tracks",
        ),
        song(
            "Sample Quartet/Night Trains/01 Platform.flac",
            "Platform",
            "Sample Quartet",
            "Night Trains",
        )
        .track(1),
    ]
}

fn numbered_titles_library(albums: usize, tracks: usize) -> Vec<FakeSong> {
    (1..=albums)
        .flat_map(|a| {
            (1..=tracks / albums).map(move |n| {
                FakeSong::new(
                    &format!("Adem/Set {a:02}/{n:02}.flac"),
                    &format!("{n:02} - ADEM - Song {n}"),
                    "Adem",
                    &format!("Set {a:02}"),
                    200,
                )
            })
        })
        .collect()
}

fn garbled_library() -> Vec<FakeSong> {
    let (artist, album) = (
        wrong_byte_order("Piet Stevens"),
        wrong_byte_order("Warm Rooms"),
    );
    let lost =
        "\u{7dcb}\u{6978}\u{7400}\u{2000}\u{5300}\u{7400}\u{6500}\u{7600}\u{6500}\u{6e00}\u{7300}";
    let mut out = Vec::new();
    for (dir, artist, album) in [
        ("Piet Stevens/Warm Rooms", artist.as_str(), album.as_str()),
        ("Unknown/Half Gone", lost, "Half Gone"),
    ] {
        for (i, title) in ["First", "Second"].iter().enumerate() {
            let n = i + 1;
            out.push(
                FakeSong::new(&format!("{dir}/{n:02}.flac"), title, artist, album, 200)
                    .album_artist(artist),
            );
        }
    }
    out
}

fn swapped_library() -> Vec<FakeSong> {
    let song = |dir: &str, track: u16, title: &str, album: &str, secs: u32| {
        FakeSong::new(&format!("!!!/{dir}/01.flac"), title, "!!!", album, secs)
            .track(track)
            .date("2008")
            .genre("Pop")
    };
    vec![
        song("2004 - Loud Hall", 1, "Doorway", "Loud Hall", 200),
        song("2008 - Slow River", 2, "Paper Boats", "Slow River", 210),
        song("2008 - Tin Roof", 3, "Paper Boats", "Tin Roof", 220),
        song("2008 - Last Bus", 4, "Paper Boats", "Last Bus", 230),
    ]
}

fn undated_library() -> Vec<FakeSong> {
    let titles = ["Paper Moon", "Low Tide", "Lantern"];
    let mut out = Vec::new();
    for album in [
        "First Light",
        "Harbour",
        "Siding",
        "Terminus",
        "Winter Maps",
    ] {
        for (n, title) in (1..).zip(titles) {
            let uri = format!("Nova/{album}/{n:02}.flac");
            out.push(
                FakeSong::new(&uri, title, "Nova", album, 200)
                    .album_artist("Nova")
                    .track(n)
                    .genre("Folk"),
            );
        }
    }
    out
}

fn contact_library() -> Vec<FakeSong> {
    let mut out = Vec::new();
    for (dir, artist, album) in [
        (
            "Sample Quartet/Night Train",
            "Sample Quartet",
            "booking@example.com",
        ),
        (
            "Sample Band/Station Mix",
            "Sample Band",
            "Booking: +1 555 0100",
        ),
    ] {
        for (i, title) in ["First", "Second"].iter().enumerate() {
            let n = i + 1;
            out.push(
                FakeSong::new(&format!("{dir}/{n:02}.flac"), title, artist, album, 200)
                    .album_artist(artist),
            );
        }
    }
    out
}
