//! The station-logo proxy: the server fetches a station's logo once, checks it, keeps it in
//! the state directory and serves it from there, so the browser never contacts the logo's
//! host (the content security policy allows `img-src 'self' data:` and stays that way).
//!
//! The fetch goes through the guarded client in [`crate::net::fetch`] (SSRF checks on the text
//! and on the resolved addresses of every hop, HTTP/1.0 with no encodings, a time limit), with
//! the logo's own limits:
//! - at most [`REDIRECTS`] redirects (`http` to `https`, a CDN), each one checked again, and
//!   never from `https` back to `http`;
//! - a size cap ([`MAX_BYTES`]);
//! - the bytes must be a PNG, JPEG, WebP, GIF or ICO by their first bytes (SVG can carry script
//!   and is refused) and the `Content-Type` must name one of them; the type served is the
//!   sniffed one. An ICO (`favicon.ico`) is decoded and kept as a PNG of its largest picture;
//! - when the logo address gives nothing usable, or only a small picture (a favicon), the
//!   station's home page (or the site of the logo address) is read for the icons it lists:
//!   `apple-touch-icon`, `icon` links, then `og:image`; the first one that passes the same
//!   checks is kept, under the logo address (the small picture when none does);
//! - a failed fetch is remembered for a while, so a dead logo address is not hammered.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tokio::sync::Semaphore;

pub use crate::net::Kind;
use crate::net::fetch::{join_url, origin};
use crate::net::{Fetcher, Request};

/// Largest logo accepted.
pub const MAX_BYTES: usize = 512 * 1024;
/// One fetch: connecting, the TLS handshake, the request and the whole body together.
pub const TIMEOUT: Duration = Duration::from_secs(10);
/// The whole search for one logo, the home page and its icons included.
const BUDGET: Duration = Duration::from_secs(25);
/// Redirects followed for one address.
pub const REDIRECTS: u8 = 3;
/// The part of a home page read for its icon links (they are in the `<head>`).
const PAGE_BYTES: usize = 256 * 1024;
/// Icons from the home page tried, best first.
const PAGE_ICONS: usize = 3;
/// A logo smaller than this (a 16 to 48 pixel favicon) is replaced by a home page icon when
/// there is one.
const SMALL_SIDE: u32 = 96;
/// Largest side of an ICO picture decoded (the format stops at 256).
const ICO_SIDE: u32 = 512;
/// Fetches running at once (a list of stations asks for all its logos together).
const PARALLEL: usize = 4;
/// How long a failed address is not tried again.
const RETRY_AFTER: Duration = Duration::from_secs(15 * 60);
/// Failed addresses remembered.
const MAX_FAILED: usize = 1024;
/// Folder inside the state directory.
pub const DIR_NAME: &str = "radio-logos";
/// The formats a logo may be.
const KINDS: &[Kind] = &[Kind::Png, Kind::Jpeg, Kind::Webp, Kind::Gif, Kind::Ico];
/// The `Accept` header of a logo fetch.
const ACCEPT: &str = "image/png, image/jpeg, image/webp, image/gif, image/x-icon";

/// A checked logo.
#[derive(Debug, Clone)]
pub struct Logo {
    pub kind: Kind,
    pub bytes: Vec<u8>,
}

/// The fetcher and its cache.
pub struct Logos {
    /// `<state>/radio-logos`; `None` fetches every time and keeps nothing (tests).
    dir: Option<PathBuf>,
    /// The guarded client (see [`crate::net::fetch`]).
    http: Arc<Fetcher>,
    slots: Semaphore,
    failed: Mutex<HashMap<String, Instant>>,
}

impl Logos {
    pub fn new(state_dir: Option<&std::path::Path>, connect_to: Option<SocketAddr>) -> Arc<Self> {
        Arc::new(Self {
            dir: state_dir.map(|d| d.join(DIR_NAME)),
            http: Fetcher::new(connect_to),
            slots: Semaphore::new(PARALLEL),
            failed: Mutex::new(HashMap::new()),
        })
    }

    /// The logo at `url`: from the cache, else fetched and cached; when `url` gives nothing
    /// usable, an icon listed by `homepage` (or by the site of `url` when there is no home
    /// page). `None` on any failure (the reason goes to the log at debug level only).
    pub async fn get(&self, url: &str, homepage: &str) -> Option<Logo> {
        let key = cache_key(url);
        if let Some(logo) = self.read_cached(&key).await {
            return Some(logo);
        }
        if self.recently_failed(url) {
            return None;
        }
        let _slot = self.slots.acquire().await.ok()?;
        // Another request may have fetched it while this one waited.
        if let Some(logo) = self.read_cached(&key).await {
            return Some(logo);
        }
        let fetched = tokio::time::timeout(BUDGET, self.find(url, homepage)).await;
        match fetched {
            Ok(Ok(logo)) => {
                self.write_cached(&key, &logo.bytes).await;
                Some(logo)
            }
            Ok(Err(why)) => {
                tracing::debug!(%why, "station logo not fetched");
                self.remember_failure(url);
                None
            }
            Err(_) => {
                tracing::debug!("station logo fetch timed out");
                self.remember_failure(url);
                None
            }
        }
    }

    fn recently_failed(&self, url: &str) -> bool {
        let failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        failed.get(url).is_some_and(|t| t.elapsed() < RETRY_AFTER)
    }

    fn remember_failure(&self, url: &str) {
        let mut failed = self.failed.lock().unwrap_or_else(|e| e.into_inner());
        if failed.len() >= MAX_FAILED {
            failed.retain(|_, t| t.elapsed() < RETRY_AFTER);
            if failed.len() >= MAX_FAILED {
                failed.clear();
            }
        }
        failed.insert(url.to_owned(), Instant::now());
    }

    async fn read_cached(&self, key: &str) -> Option<Logo> {
        let path = self.dir.as_ref()?.join(key);
        let bytes = tokio::fs::read(path).await.ok()?;
        if bytes.len() > MAX_BYTES {
            return None;
        }
        // A damaged file is a miss: it is fetched again and replaced.
        Some(Logo {
            kind: Kind::sniff(&bytes)?,
            bytes,
        })
    }

    /// Temp file, then rename: a crash leaves the old file or the new one.
    async fn write_cached(&self, key: &str, bytes: &[u8]) {
        let Some(dir) = &self.dir else { return };
        let result = async {
            tokio::fs::create_dir_all(dir).await?;
            let tmp = dir.join(format!(".tmp-{key}-{}", std::process::id()));
            tokio::fs::write(&tmp, bytes).await?;
            tokio::fs::rename(&tmp, dir.join(key)).await
        }
        .await;
        if let Err(e) = result {
            tracing::warn!(error = %e, "cannot keep a station logo");
        }
    }

    /// The logo address, then the icons of the home page.
    async fn find(&self, url: &str, homepage: &str) -> Result<Logo, String> {
        let (small, first) = match self.fetch(url).await {
            Ok(logo) if !is_small(&logo.bytes) => return Ok(logo),
            Ok(logo) => (Some(logo), String::new()),
            Err(why) => (None, why),
        };
        match self.page_logo(url, homepage, &first).await {
            Ok(logo) => Ok(logo),
            Err(why) => small.ok_or(why),
        }
    }

    /// The first usable icon the home page lists.
    async fn page_logo(&self, url: &str, homepage: &str, first: &str) -> Result<Logo, String> {
        let page = if homepage.trim().is_empty() {
            format!("{}/", origin(url.trim()))
        } else {
            homepage.trim().to_owned()
        };
        let icons = self
            .page_icons(&page)
            .await
            .map_err(|why| format!("{first}; the home page gave no icon either ({why})"))?;
        for icon in icons
            .iter()
            .filter(|i| i.as_str() != url.trim())
            .take(PAGE_ICONS)
        {
            match self.fetch(icon).await {
                Ok(logo) => return Ok(logo),
                Err(why) => tracing::debug!(%why, "home page icon not usable"),
            }
        }
        Err(format!("{first}; no icon of the home page is usable"))
    }

    async fn fetch(&self, url: &str) -> Result<Logo, String> {
        let mut req = Request::image(url, KINDS, MAX_BYTES, TIMEOUT);
        req.accept = ACCEPT;
        req.redirects = REDIRECTS;
        let fetched = self.http.get(&req).await?;
        match fetched.kind.ok_or("not an image")? {
            Kind::Ico => Ok(Logo {
                kind: Kind::Png,
                bytes: ico_to_png(&fetched.body)?,
            }),
            kind => Ok(Logo {
                kind,
                bytes: fetched.body,
            }),
        }
    }

    /// The icon addresses a page lists, best first.
    async fn page_icons(&self, page: &str) -> Result<Vec<String>, String> {
        let req = Request {
            url: page,
            accept: "text/html",
            max_bytes: PAGE_BYTES,
            redirects: REDIRECTS,
            images: None,
            timeout: TIMEOUT,
            pace: None,
            headers: &[],
            truncate: true,
            trusted: false,
        };
        let fetched = self.http.get(&req).await?;
        let html = String::from_utf8_lossy(&fetched.body);
        let icons = icon_links(&html, &fetched.url);
        if icons.is_empty() {
            return Err("it lists no icon".into());
        }
        Ok(icons)
    }
}

/// Whether a logo is smaller than [`SMALL_SIDE`] (unknown sizes are not).
fn is_small(bytes: &[u8]) -> bool {
    image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .ok()
        .and_then(|r| r.into_dimensions().ok())
        .is_some_and(|(w, h)| w.max(h) < SMALL_SIDE)
}

/// An ICO's largest picture as a PNG.
fn ico_to_png(bytes: &[u8]) -> Result<Vec<u8>, String> {
    use image::{ImageFormat, ImageReader, Limits};
    let mut reader = ImageReader::with_format(std::io::Cursor::new(bytes), ImageFormat::Ico);
    let mut limits = Limits::default();
    limits.max_image_width = Some(ICO_SIDE);
    limits.max_image_height = Some(ICO_SIDE);
    limits.max_alloc = Some(16 * 1024 * 1024);
    reader.limits(limits);
    let picture = reader
        .decode()
        .map_err(|e| format!("the icon cannot be read: {e}"))?;
    let mut png = Vec::new();
    picture
        .write_to(&mut std::io::Cursor::new(&mut png), ImageFormat::Png)
        .map_err(|e| format!("the icon cannot be turned into a PNG: {e}"))?;
    if png.len() > MAX_BYTES {
        return Err("the icon is too big".into());
    }
    Ok(png)
}

/// The icons an HTML page lists, as absolute addresses, best first: `apple-touch-icon`, then
/// `icon` links (largest `sizes` first), then `og:image`. SVG and `mask-icon` are left out;
/// what is not `http`/`https` is dropped. Only a scan for tags, not an HTML parser: what it
/// returns is fetched through the same checks as any logo address.
pub fn icon_links(html: &str, base: &str) -> Vec<String> {
    let mut found: Vec<(u32, String)> = Vec::new();
    let lower = html.to_ascii_lowercase();
    let mut at = 0;
    while let Some(start) = lower[at..].find('<').map(|i| at + i) {
        let end = lower[start..].find('>').map_or(lower.len(), |i| start + i);
        let tag = &html[start..end];
        at = end.max(start + 1);
        let closing = tag[1..].starts_with('/');
        let name = tag[1..]
            .trim_start_matches('/')
            .split(|c: char| c.is_ascii_whitespace() || c == '/')
            .next()
            .unwrap_or_default()
            .to_ascii_lowercase();
        if (closing && name == "head") || name == "body" {
            break;
        }
        let (rank, address) = match name.as_str() {
            "link" => {
                let rel = attribute(tag, "rel")
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                let rels: Vec<&str> = rel.split_ascii_whitespace().collect();
                let size = attribute(tag, "sizes").map_or(0, |s| largest_size(&s));
                let rank = if rels.contains(&"apple-touch-icon")
                    || rels.contains(&"apple-touch-icon-precomposed")
                {
                    3000 + size.min(999)
                } else if rels.contains(&"icon") {
                    1000 + size.min(999)
                } else {
                    continue;
                };
                let svg =
                    attribute(tag, "type").is_some_and(|t| t.to_ascii_lowercase().contains("svg"));
                if svg {
                    continue;
                }
                (rank, attribute(tag, "href"))
            }
            "meta" => {
                let property = attribute(tag, "property")
                    .or_else(|| attribute(tag, "name"))
                    .unwrap_or_default()
                    .to_ascii_lowercase();
                if property != "og:image" && property != "og:image:url" {
                    continue;
                }
                (500, attribute(tag, "content"))
            }
            _ => continue,
        };
        let Some(address) = address else { continue };
        let address = address.trim().replace("&amp;", "&");
        let path = address.split(['?', '#']).next().unwrap_or_default();
        if address.is_empty() || path.to_ascii_lowercase().ends_with(".svg") {
            continue;
        }
        let Ok(absolute) = join_url(base, &address) else {
            continue;
        };
        if !found.iter().any(|(_, a)| *a == absolute) {
            found.push((rank, absolute));
        }
    }
    found.sort_by_key(|a| std::cmp::Reverse(a.0));
    found.into_iter().map(|(_, a)| a).collect()
}

/// An attribute's value in a tag's text (quoted with `"` or `'`, or bare).
fn attribute(tag: &str, name: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(i) = lower[from..].find(name).map(|i| from + i) {
        from = i + name.len();
        let before = lower[..i].chars().next_back();
        if !before.is_some_and(|c| c.is_ascii_whitespace()) {
            continue;
        }
        let rest = tag[from..].trim_start();
        let Some(rest) = rest.strip_prefix('=') else {
            continue;
        };
        let rest = rest.trim_start();
        let value = match rest.chars().next() {
            Some(q @ ('"' | '\'')) => rest[1..].split(q).next().unwrap_or_default(),
            _ => rest
                .split(|c: char| c.is_ascii_whitespace() || c == '/')
                .next()
                .unwrap_or_default(),
        };
        return Some(value.to_owned());
    }
    None
}

/// The largest side in a `sizes` value (`"180x180"`, `"16x16 32x32"`, `"any"`).
fn largest_size(sizes: &str) -> u32 {
    sizes
        .split_ascii_whitespace()
        .filter_map(|s| s.split(['x', 'X']).next()?.parse::<u32>().ok())
        .max()
        .unwrap_or(0)
}

/// The file name of a logo address in the cache: SHA-256 of the address, in hex.
pub fn cache_key(url: &str) -> String {
    Sha256::digest(url.trim().as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cache_key_is_a_hash_of_the_address() {
        let k = cache_key("https://img.example.com/a.png");
        assert_eq!(k.len(), 64);
        assert!(k.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(k, cache_key("https://img.example.com/b.png"));
        assert_eq!(k, cache_key(" https://img.example.com/a.png "));
    }

    #[tokio::test]
    async fn a_local_address_is_refused_before_any_connection() {
        let logos = Logos::new(None, None);
        assert!(logos.get("http://localhost/a.png", "").await.is_none());
        assert!(logos.get("http://127.0.0.1:1/a.png", "").await.is_none());
        assert!(
            logos
                .get("https://tonearm.example.lan/a.png", "http://localhost/")
                .await
                .is_none()
        );
    }

    #[test]
    fn the_icons_of_a_page_come_best_first() {
        let html = r##"<html><head>
            <link rel="icon" type="image/png" href="/favicon-32x32.png?v=1" sizes="32x32">
            <link rel="mask-icon" href="/pinned.svg" color="#000000">
            <LINK REL='apple-touch-icon' sizes=180x180 href='/apple-touch-icon.png?v=1&amp;x=2'>
            <link rel="icon" type="image/svg+xml" href="/icon">
            <link rel="shortcut icon" href="favicon.ico">
            <meta property="og:image" content="https://cdn.example.com/social.png">
            <link rel="icon" href="javascript:alert(1)">
            </head><body><link rel="icon" href="/late.png"></body></html>"##;
        assert_eq!(
            icon_links(html, "https://www.example.com/radio/"),
            [
                "https://www.example.com/apple-touch-icon.png?v=1&x=2",
                "https://www.example.com/favicon-32x32.png?v=1",
                "https://www.example.com/radio/favicon.ico",
                "https://cdn.example.com/social.png",
            ]
        );
        assert!(icon_links("<p>no icons</p>", "https://www.example.com/").is_empty());
    }

    #[test]
    fn an_ico_becomes_a_png_of_its_largest_picture() {
        let png = ico_to_png(&test_ico()).unwrap();
        assert_eq!(Kind::sniff(&png), Some(Kind::Png));
        let picture = image::load_from_memory(&png).unwrap();
        assert_eq!((picture.width(), picture.height()), (32, 32));
        assert!(ico_to_png(b"\0\0\x01\0\x01\0garbage").is_err());
    }

    /// A two-picture ICO (16 and 32 pixels), built with the `image` crate.
    fn test_ico() -> Vec<u8> {
        use image::codecs::ico::{IcoEncoder, IcoFrame};
        let frame = |side: u32| {
            let rgba = image::RgbaImage::from_pixel(side, side, image::Rgba([200, 30, 30, 255]));
            IcoFrame::as_png(rgba.as_raw(), side, side, image::ExtendedColorType::Rgba8).unwrap()
        };
        let mut out = Vec::new();
        IcoEncoder::new(&mut out)
            .encode_images(&[frame(16), frame(32)])
            .unwrap();
        out
    }
}
