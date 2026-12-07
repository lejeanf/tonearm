//! A pasted address in the Discover search box: what is it, and which station is it?
//!
//! In order: the address passes the outbound guard ([`ssrf`]); radio-browser is asked whether
//! it lists a station under exactly this stream address; otherwise the address is opened once
//! (headers and the first [`PROBE_BYTES`] only) and is either
//! - a stream (`audio/*`, Ogg, an HLS playlist, or any answer with Icecast `icy-*` headers):
//!   the station is described by what the stream announces (`icy-name`, `icy-genre`,
//!   `icy-br`, `icy-url`) and its content type; or
//! - a playlist (`.m3u`, `.pls`, `.xspf`): its first streams that open are taken instead, and
//!   the directory is asked about them too.
//!
//! Every address the user typed or a playlist named goes through [`crate::net::Fetcher`]
//! (http/https only, no local network, redirects re-checked, size and time limits). The
//! browser never contacts the stream.

use std::time::Duration;

use tonearm_proto::{RadioHit, RadioSearch};

use super::directory::{Directory, clean};
use super::import;
use super::ssrf;
use crate::net::{Fetched, Fetcher, Request};

/// How much of an address is read to tell what it is.
const PROBE_BYTES: usize = 16 * 1024;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);
/// Streams of a playlist tried before giving up.
const MAX_CANDIDATES: usize = 3;
const REDIRECTS: u8 = 5;

/// What an address turned out to be.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Content {
    /// A live stream (or an HLS playlist, which MPD plays as one).
    Stream,
    Playlist,
    Other,
}

/// The text the user sees, first letter capitalised, with a full stop.
fn sentence(why: &str) -> String {
    let mut c = why.trim().chars();
    match c.next() {
        Some(f) => format!("{}.", f.to_uppercase().chain(c).collect::<String>()),
        None => String::new(),
    }
}

/// Resolves `input` (see [`tonearm_proto::looks_like_url`]). The `Err` text is for the user.
pub async fn resolve(dir: &Directory, input: &str) -> Result<RadioSearch, String> {
    let input = input.trim();
    let _slot = dir.probe_slot().await;
    let candidates: Vec<String> = if input.contains("://") {
        vec![input.to_owned()]
    } else {
        vec![format!("https://{input}"), format!("http://{input}")]
    };
    let mut why = String::new();
    for url in &candidates {
        match resolve_one(dir, url).await {
            Ok(hit) => {
                return Ok(RadioSearch {
                    hits: vec![hit],
                    from_url: true,
                });
            }
            Err(e) => {
                if why.is_empty() {
                    why = e;
                }
            }
        }
    }
    Err(sentence(&why))
}

async fn resolve_one(dir: &Directory, url: &str) -> Result<RadioHit, String> {
    let parsed = ssrf::check_url(url)?;
    if let Some(hit) = known(dir, url).await {
        return Ok(hit);
    }
    let fetched = probe(dir.fetcher(), url).await?;
    match classify(&fetched) {
        Content::Stream => Ok(describe_stream(url, &fetched, &parsed.host, "")),
        Content::Other => Err("this address is neither an audio stream nor a playlist".into()),
        Content::Playlist => {
            let entries = playlist_entries(&fetched.body);
            if entries.is_empty() {
                return Err("the playlist holds no addresses".into());
            }
            let mut last = String::new();
            for (stream, title) in entries.into_iter().take(MAX_CANDIDATES) {
                match resolve_stream(dir, &stream, &title, url).await {
                    Ok(hit) => return Ok(hit),
                    Err(e) => last = e,
                }
            }
            Err(format!("none of the playlist's streams opened ({last})"))
        }
    }
}

/// A station radio-browser lists under this exact address, if it answers and has one.
async fn known(dir: &Directory, url: &str) -> Option<RadioHit> {
    dir.by_url(url).await.ok()?.into_iter().next()
}

/// One stream named by a playlist: the directory's station for it, or what it announces.
async fn resolve_stream(
    dir: &Directory,
    stream: &str,
    title: &str,
    playlist: &str,
) -> Result<RadioHit, String> {
    let parsed = ssrf::check_url(stream)?;
    let with_origin = |mut hit: RadioHit| {
        hit.resolved_from = playlist.to_owned();
        hit
    };
    if let Some(hit) = known(dir, stream).await {
        return Ok(with_origin(hit));
    }
    let fetched = probe(dir.fetcher(), stream).await?;
    match classify(&fetched) {
        Content::Stream => {
            let mut hit = describe_stream(stream, &fetched, &parsed.host, playlist);
            if hit.name == parsed.host && !title.is_empty() {
                hit.name = clean(title, 100);
            }
            Ok(hit)
        }
        Content::Playlist => Err("a playlist inside a playlist".into()),
        Content::Other => Err("not an audio stream".into()),
    }
}

async fn probe(http: &Fetcher, url: &str) -> Result<Fetched, String> {
    let req = Request {
        accept: "audio/*, application/x-mpegurl, audio/x-scpls, application/xspf+xml;q=0.8, */*;q=0.1",
        redirects: REDIRECTS,
        truncate: true,
        ..Request::json(url, PROBE_BYTES, PROBE_TIMEOUT)
    };
    http.get(&req).await
}

// ------------------------------------------------------------------- reading it ---

fn content_type(f: &Fetched) -> String {
    f.header("content-type")
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
}

fn body_start(f: &Fetched) -> String {
    let n = f.body.len().min(2048);
    String::from_utf8_lossy(&f.body[..n])
        .trim_start_matches('\u{feff}')
        .trim_start()
        .to_owned()
}

fn classify(f: &Fetched) -> Content {
    let ct = content_type(f);
    let start = body_start(f);
    let head = start.to_ascii_lowercase();
    // An HLS playlist is a stream: MPD plays it, so it is kept as it is.
    if head.starts_with("#extm3u") && head.contains("#ext-x-") {
        return Content::Stream;
    }
    let playlist_type = matches!(
        ct.as_str(),
        "audio/x-mpegurl"
            | "audio/mpegurl"
            | "application/x-mpegurl"
            | "application/vnd.apple.mpegurl"
            | "audio/x-scpls"
            | "application/pls+xml"
            | "application/xspf+xml"
    );
    let playlist_body = head.starts_with("#extm3u")
        || head.starts_with("[playlist]")
        || (head.contains("<playlist") && head.contains("xspf"));
    if playlist_type || playlist_body {
        return Content::Playlist;
    }
    let icy = f.headers.iter().any(|(k, _)| k.starts_with("icy-"));
    if ct.starts_with("audio/") || ct == "application/ogg" || icy {
        return Content::Stream;
    }
    Content::Other
}

/// The codec a content type names; empty for one that names none.
fn codec_of(content_type: &str, hls: bool) -> &'static str {
    if hls {
        return "HLS";
    }
    match content_type {
        "audio/mpeg" | "audio/mp3" => "MP3",
        "audio/aac" | "audio/aacp" | "audio/x-aac" => "AAC",
        "audio/mp4" | "audio/x-m4a" => "AAC",
        "audio/ogg" | "application/ogg" | "audio/vorbis" => "OGG",
        "audio/opus" => "OPUS",
        "audio/flac" | "audio/x-flac" => "FLAC",
        "audio/wav" | "audio/x-wav" => "WAV",
        _ => "",
    }
}

fn describe_stream(url: &str, f: &Fetched, host: &str, playlist: &str) -> RadioHit {
    let hls = body_start(f).to_ascii_lowercase().starts_with("#extm3u");
    let name = f
        .header("icy-name")
        .map(|n| clean(n, 100))
        .unwrap_or_default();
    let bitrate = f
        .header("icy-br")
        .and_then(|b| b.split([',', ' ']).next())
        .and_then(|b| b.trim().parse::<u32>().ok())
        .filter(|b| (1..=10_000).contains(b))
        .unwrap_or(0);
    let tags: Vec<String> = f
        .header("icy-genre")
        .unwrap_or_default()
        .split([',', ';', '/'])
        .map(|t| clean(t, 40))
        .filter(|t| !t.is_empty())
        .take(10)
        .collect();
    let homepage = f
        .header("icy-url")
        .map(str::trim)
        .filter(|u| ssrf::check_url(u).is_ok())
        .unwrap_or_default()
        .to_owned();
    RadioHit {
        name: if name.is_empty() {
            host.to_owned()
        } else {
            name
        },
        url: url.to_owned(),
        homepage,
        codec: codec_of(&content_type(f), hls).to_owned(),
        bitrate,
        tags,
        resolved_from: playlist.to_owned(),
        ..RadioHit::default()
    }
}

// ------------------------------------------------------------------- playlists ---

/// (stream address, title) of each entry, in order.
fn playlist_entries(body: &[u8]) -> Vec<(String, String)> {
    let text = String::from_utf8_lossy(body);
    if text.to_ascii_lowercase().contains("<playlist") && text.contains('<') {
        return xspf_entries(&text);
    }
    match import::parse(body, "") {
        Ok(parsed) => parsed
            .entries
            .into_iter()
            .flat_map(|e| {
                let name = e.draft.name;
                e.draft.streams.into_iter().map(move |s| (s, name.clone()))
            })
            .collect(),
        Err(_) => Vec::new(),
    }
}

/// `<location>` and `<title>` of each `<track>` of an XSPF file.
fn xspf_entries(text: &str) -> Vec<(String, String)> {
    let lower = text.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut at = 0;
    while let Some(start) = lower[at..].find("<track") {
        let from = at + start;
        at = from + 6;
        // `<tracklist>` also starts with `<track`.
        let after = lower.as_bytes().get(from + 6).copied();
        if !matches!(after, Some(b'>' | b' ' | b'\t' | b'\r' | b'\n')) {
            continue;
        }
        let end = lower[from..]
            .find("</track>")
            .map_or(lower.len(), |e| from + e);
        at = end;
        let block = &text[from..end];
        if let Some(location) = tag_text(block, "location") {
            out.push((location, tag_text(block, "title").unwrap_or_default()));
        }
    }
    out
}

/// The text inside the first `<name>…</name>`, with XML entities decoded.
fn tag_text(block: &str, name: &str) -> Option<String> {
    let lower = block.to_ascii_lowercase();
    let open = lower.find(&format!("<{name}>"))? + name.len() + 2;
    let close = lower[open..].find(&format!("</{name}>"))? + open;
    let raw = block[open..close].trim();
    let raw = raw
        .strip_prefix("<![CDATA[")
        .and_then(|r| r.strip_suffix("]]>"))
        .unwrap_or(raw);
    Some(
        raw.replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
            .replace("&amp;", "&"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::radio::directory::DirectoryConfig;

    fn fetched(content_type: &str, icy: &[(&str, &str)], body: &[u8]) -> Fetched {
        let mut headers = vec![("content-type".to_owned(), content_type.to_owned())];
        headers.extend(icy.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())));
        Fetched {
            url: "https://stream.example.com/x".into(),
            kind: None,
            headers,
            body: body.to_vec(),
        }
    }

    #[test]
    fn streams_playlists_and_pages_are_told_apart() {
        assert_eq!(
            classify(&fetched("audio/mpeg", &[], b"\xff\xfb\x90")),
            Content::Stream
        );
        assert_eq!(
            classify(&fetched("application/ogg", &[], b"OggS")),
            Content::Stream
        );
        assert_eq!(
            classify(&fetched(
                "application/octet-stream",
                &[("icy-name", "x")],
                b"\0"
            )),
            Content::Stream
        );
        assert_eq!(
            classify(&fetched("audio/x-mpegurl", &[], b"http://a.example.com/s")),
            Content::Playlist
        );
        assert_eq!(
            classify(&fetched(
                "text/plain",
                &[],
                b"[playlist]\nFile1=http://a.example.com/s\n"
            )),
            Content::Playlist
        );
        assert_eq!(
            classify(&fetched("text/xml", &[], b"<?xml version=\"1.0\"?><playlist xmlns=\"http://xspf.org/ns/0/\"><trackList/></playlist>")),
            Content::Playlist
        );
        assert_eq!(
            classify(&fetched(
                "application/vnd.apple.mpegurl",
                &[],
                b"#EXTM3U\n#EXT-X-VERSION:3\n#EXT-X-STREAM-INF:BANDWIDTH=1\nlow.m3u8\n"
            )),
            Content::Stream,
            "HLS is played as it is"
        );
        assert_eq!(
            classify(&fetched("text/html", &[], b"<html></html>")),
            Content::Other
        );
    }

    #[test]
    fn a_stream_is_described_by_what_it_announces() {
        let f = fetched(
            "audio/mpeg",
            &[
                ("icy-name", "  Glass\u{7} Wave  "),
                ("icy-br", "128"),
                ("icy-genre", "Jazz, Ambient; Chill"),
                ("icy-url", "https://www.example.com/glass"),
            ],
            b"\xff\xfb",
        );
        let hit = describe_stream(
            "https://stream.example.com/glass",
            &f,
            "stream.example.com",
            "",
        );
        assert_eq!(hit.name, "Glass Wave");
        assert_eq!((hit.codec.as_str(), hit.bitrate), ("MP3", 128));
        assert_eq!(hit.tags, ["Jazz", "Ambient", "Chill"]);
        assert_eq!(hit.homepage, "https://www.example.com/glass");
        assert!(hit.stationuuid.is_empty());
        let bare = describe_stream(
            "https://stream.example.com/x",
            &fetched("audio/aacp", &[("icy-url", "http://localhost/x")], b""),
            "stream.example.com",
            "https://stream.example.com/list.pls",
        );
        assert_eq!(bare.name, "stream.example.com");
        assert_eq!(bare.codec, "AAC");
        assert_eq!(bare.homepage, "", "a local address is not kept");
        assert_eq!(bare.resolved_from, "https://stream.example.com/list.pls");
    }

    #[test]
    fn playlists_give_their_streams_in_order() {
        let pls = b"[playlist]\nNumberOfEntries=2\nFile1=http://a.example.com/one\nTitle1=One\nFile2=http://b.example.com/two\nTitle2=Two\nVersion=2\n";
        assert_eq!(
            playlist_entries(pls),
            [
                ("http://a.example.com/one".to_owned(), "One".to_owned()),
                ("http://b.example.com/two".to_owned(), "Two".to_owned())
            ]
        );
        let m3u = b"#EXTM3U\n#EXTINF:-1,Glass Wave\nhttps://a.example.com/glass\n";
        assert_eq!(
            playlist_entries(m3u),
            [(
                "https://a.example.com/glass".to_owned(),
                "Glass Wave".to_owned()
            )]
        );
        let xspf = br#"<?xml version="1.0" encoding="UTF-8"?>
            <playlist version="1" xmlns="http://xspf.org/ns/0/"><title>List</title><trackList>
            <track><location>https://a.example.com/s?a=1&amp;b=2</location><title>Soma &amp; Co</title></track>
            <track><title>No address</title></track>
            <track><location><![CDATA[http://b.example.com/two]]></location></track>
            </trackList></playlist>"#;
        assert_eq!(
            playlist_entries(xspf),
            [
                (
                    "https://a.example.com/s?a=1&b=2".to_owned(),
                    "Soma & Co".to_owned()
                ),
                ("http://b.example.com/two".to_owned(), String::new())
            ]
        );
        assert!(playlist_entries(b"nothing useful").is_empty());
    }

    #[test]
    fn the_reason_is_a_sentence() {
        assert_eq!(
            sentence("local network addresses are refused"),
            "Local network addresses are refused."
        );
        assert_eq!(sentence(""), "");
    }

    #[tokio::test]
    async fn an_address_on_the_local_network_is_refused_without_a_connection() {
        let dir = Directory::new(DirectoryConfig::default());
        for url in [
            "http://localhost:8000/live.mp3",
            "http://127.0.0.1/live",
            "https://printer.local/stream.pls",
            "ftp://stream.example.com/live.mp3",
            "http://user:pw@stream.example.com/live",
        ] {
            let why = resolve(&dir, url).await.unwrap_err();
            assert!(why.ends_with('.') && !why.is_empty(), "{url}: {why}");
        }
        let why = resolve(&dir, "http://localhost:8000/live.mp3")
            .await
            .unwrap_err();
        assert_eq!(why, "Local network addresses are refused.");
    }
}
