//! Cover coverage dry run (PLAN M2/M7): which online source would find a cover for each album
//! that needs one. Read-only: it asks the public sources (steps 1 and 2 of the finder, the same
//! code) and fetches the best image of each source to check its size; it writes nothing into
//! any library.
//!
//! ```sh
//! curl -s https://tonearm.example.lan/api/covers > covers.json
//! cargo run --release --example cover_dry_run -- covers.json [--limit N] [--every K] > report.csv
//! ```
//!
//! `covers.json` is the answer of `GET /api/covers`. `--every K` takes one album in K (a sample
//! spread over the alphabet). The CSV goes to stdout, the summary to stderr.

use std::collections::BTreeMap;

use serde_json::Value;
use tonearm::covers::image;
use tonearm::covers::sources::{self, Found, Query, SourceUrls, Sources};
use tonearm::net::Fetcher;
use tonearm_proto::covers::LOW_RES_PX;

#[tokio::main(flavor = "current_thread")]
async fn main() {
    let mut args = std::env::args().skip(1);
    let file = args
        .next()
        .expect("usage: cover_dry_run covers.json [--limit N] [--every K]");
    let (mut limit, mut every) = (usize::MAX, 1usize);
    while let Some(a) = args.next() {
        let n = args.next().and_then(|v| v.parse().ok()).expect("a number");
        match a.as_str() {
            "--limit" => limit = n,
            "--every" => every = n.max(1),
            _ => panic!("unknown argument {a}"),
        }
    }
    let v: Value = serde_json::from_slice(&std::fs::read(&file).expect("read")).expect("json");
    let albums: Vec<&Value> = v["albums"]
        .as_array()
        .expect("albums")
        .iter()
        .filter(|a| a["state"] == "missing" || a["state"] == "low_res")
        .step_by(every)
        .take(limit)
        .collect();
    let src = Sources::new(Fetcher::new(None), SourceUrls::default());
    let mut per_source: BTreeMap<&str, usize> = BTreeMap::new();
    let mut first: BTreeMap<String, usize> = BTreeMap::new();
    println!("id,state,artist,title,query_album,caa,deezer,itunes,picked");
    for (i, a) in albums.iter().enumerate() {
        let artist = a["artist"].as_str().unwrap_or_default();
        let title = a["title"].as_str().unwrap_or_default();
        let (search_artist, search_album) = sources::search_names(artist, title);
        let q = Query {
            artist: search_artist,
            album: search_album,
            ..Query::default()
        };
        let floor = a["px"].as_u64().unwrap_or(0) as u32;
        let step = src.by_name(&q).await;
        let mut best: BTreeMap<&str, u32> = BTreeMap::new();
        for f in &step.found {
            if best.get(f.source).is_some_and(|px| *px >= LOW_RES_PX) {
                continue;
            }
            let px = size_of(&src, f).await;
            let e = best.entry(f.source).or_insert(0);
            *e = (*e).max(px);
        }
        let ok = |s: &str| {
            best.get(s)
                .is_some_and(|px| *px >= LOW_RES_PX && *px > floor)
        };
        let picked = [sources::CAA, sources::DEEZER, sources::ITUNES]
            .into_iter()
            .find(|s| ok(s))
            .unwrap_or("none");
        for s in [sources::CAA, sources::DEEZER, sources::ITUNES] {
            if ok(s) {
                *per_source.entry(s).or_default() += 1;
            }
        }
        *first.entry(picked.to_owned()).or_default() += 1;
        let cell = |s: &str| best.get(s).map_or(String::new(), u32::to_string);
        println!(
            "{},{},{},{},{},{},{},{},{}",
            a["id"].as_str().unwrap_or_default(),
            a["state"].as_str().unwrap_or_default(),
            csv(artist),
            csv(title),
            csv(&q.album),
            cell(sources::CAA),
            cell(sources::DEEZER),
            cell(sources::ITUNES),
            picked
        );
        if (i + 1) % 25 == 0 {
            eprintln!("{} / {}", i + 1, albums.len());
        }
    }
    let n = albums.len().max(1);
    eprintln!("\n{} albums checked", albums.len());
    for (s, c) in &per_source {
        eprintln!("{s:>18}: {c:>5} ({:.0} %)", 100.0 * *c as f64 / n as f64);
    }
    eprintln!("first usable source (the finder's pick):");
    for (s, c) in &first {
        eprintln!("{s:>18}: {c:>5} ({:.0} %)", 100.0 * *c as f64 / n as f64);
    }
}

/// The short side of the image a source offers, 0 when it cannot be fetched or read.
async fn size_of(src: &Sources, f: &Found) -> u32 {
    match src.fetch_image(&f.url).await {
        Ok(got) => image::dimensions(&got.body).map_or(0, |(w, h)| w.min(h)),
        Err(_) => 0,
    }
}

fn csv(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
