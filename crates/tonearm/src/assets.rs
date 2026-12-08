//! The embedded web interface: lookup, content negotiation, caching.
//!
//! `build.rs` precompresses every file of the trunk output (brotli and gzip, kept only when
//! smaller) and generates [`EMBEDDED`]. Serving never compresses: it picks a variant.
//!
//! - `Accept-Encoding` decides the variant (br > gzip > identity); every answer says
//!   `Vary: Accept-Encoding`.
//! - Each variant has a strong `ETag`; `If-None-Match` gets a 304.
//! - Files whose name carries a trunk content hash never change under that name, so they are
//!   `immutable`; everything else (`index.html`, `sw.js`, the manifest) is `no-cache`, which
//!   means "revalidate", and the ETag makes that cheap.

use axum::body::{Body, Bytes};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};

/// One embedded file with its precompressed variants.
#[derive(Debug, Clone, Copy)]
pub struct Asset {
    /// Path without the leading slash (`index.html`, `snippets/x.js`).
    pub path: &'static str,
    pub identity: &'static [u8],
    pub brotli: Option<&'static [u8]>,
    pub gzip: Option<&'static [u8]>,
    /// Hex digest of the identity bytes; the variants add `-br` / `-gzip` to it.
    pub digest: &'static str,
}

/// The files of the interface plus the CSP hashes of the inline elements of `index.html`.
#[derive(Debug, Clone, Copy)]
pub struct AssetSet {
    /// Sorted by `path`.
    pub files: &'static [Asset],
    /// `sha256-…` without quotes.
    pub script_hashes: &'static [&'static str],
    pub style_hashes: &'static [&'static str],
}

include!(concat!(env!("OUT_DIR"), "/embedded_assets.rs"));

/// The interface compiled into this binary.
pub fn embedded() -> &'static AssetSet {
    &EMBEDDED
}

impl AssetSet {
    pub fn get(&self, path: &str) -> Option<&Asset> {
        self.files
            .binary_search_by(|a| a.path.cmp(path))
            .ok()
            .map(|i| &self.files[i])
    }
}

/// How a response body is encoded.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    Brotli,
    Gzip,
    Identity,
}

impl Encoding {
    fn token(self) -> Option<&'static str> {
        match self {
            Self::Brotli => Some("br"),
            Self::Gzip => Some("gzip"),
            Self::Identity => None,
        }
    }

    fn etag_suffix(self) -> &'static str {
        match self {
            Self::Brotli => "-br",
            Self::Gzip => "-gzip",
            Self::Identity => "",
        }
    }
}

/// The best variant the client accepts and `asset` has: br, then gzip, then identity.
/// `q=0` refuses a coding; `*` stands for the codings not named.
pub fn negotiate(accept_encoding: Option<&str>, asset: &Asset) -> Encoding {
    let Some(header) = accept_encoding else {
        return Encoding::Identity;
    };
    let mut named: Vec<(String, f32)> = Vec::new();
    for item in header.split(',') {
        let mut parts = item.split(';');
        let token = parts.next().unwrap_or_default().trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        let q = parts
            .filter_map(|p| p.trim().strip_prefix("q="))
            .find_map(|v| v.trim().parse::<f32>().ok())
            .unwrap_or(1.0);
        named.push((token, q));
    }
    let accepts = |coding: &str| {
        named
            .iter()
            .find(|(t, _)| t == coding)
            .or_else(|| named.iter().find(|(t, _)| t == "*"))
            .is_some_and(|(_, q)| *q > 0.0)
    };
    if asset.brotli.is_some() && accepts("br") {
        Encoding::Brotli
    } else if asset.gzip.is_some() && accepts("gzip") {
        Encoding::Gzip
    } else {
        Encoding::Identity
    }
}

/// Whether `name` (a path) carries a trunk content hash: `-<16 or more lower-case hex
/// characters>` right before the first `.` of the file name, optionally followed by a suffix
/// such as trunk's `_bg` (`tonearm-ui-0123456789abcdef_bg.wasm`). Such a name is never reused
/// for other content.
pub fn is_content_hashed(name: &str) -> bool {
    let file = name.rsplit('/').next().unwrap_or(name);
    let stem = file.split('.').next().unwrap_or_default();
    // `file` must have an extension: a bare `x-<hash>` is not a build artefact.
    if stem.len() == file.len() {
        return false;
    }
    let Some((_, tail)) = stem.rsplit_once('-') else {
        return false;
    };
    let hash = tail.split('_').next().unwrap_or_default();
    (16..=64).contains(&hash.len()) && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// `Cache-Control` of an asset.
pub fn cache_control(path: &str) -> &'static str {
    if is_content_hashed(path) {
        "public, max-age=31536000, immutable"
    } else {
        "no-cache"
    }
}

/// `Content-Type` from the extension; text types say UTF-8.
pub fn content_type(path: &str) -> &'static str {
    let ext = path
        .rsplit('/')
        .next()
        .and_then(|f| f.rsplit_once('.'))
        .map_or("", |(_, e)| e);
    match ext.to_ascii_lowercase().as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "wasm" => "application/wasm",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "webp" => "image/webp",
        "wav" => "audio/wav",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "txt" => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

/// Whether an `If-None-Match` value matches `etag` (weak comparison, as RFC 9110 requires for
/// this header; `*` matches anything).
fn none_match(value: &str, etag: &str) -> bool {
    value.split(',').map(str::trim).any(|candidate| {
        candidate == "*" || candidate.strip_prefix("W/").unwrap_or(candidate) == etag
    })
}

/// The response for `asset`: 304 when the client already has it, else the best variant.
pub fn respond(asset: &Asset, request: &HeaderMap) -> Response {
    let encoding = negotiate(
        request
            .get(header::ACCEPT_ENCODING)
            .and_then(|v| v.to_str().ok()),
        asset,
    );
    let etag = format!("\"{}{}\"", asset.digest, encoding.etag_suffix());
    let mut resp = if request
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| none_match(v, &etag))
    {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        let bytes = match encoding {
            Encoding::Brotli => asset.brotli.unwrap_or(asset.identity),
            Encoding::Gzip => asset.gzip.unwrap_or(asset.identity),
            Encoding::Identity => asset.identity,
        };
        let mut resp = Response::new(Body::from(Bytes::from_static(bytes)));
        let h = resp.headers_mut();
        h.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static(content_type(asset.path)),
        );
        if let Some(token) = encoding.token() {
            h.insert(header::CONTENT_ENCODING, HeaderValue::from_static(token));
        }
        resp
    };
    let h = resp.headers_mut();
    if let Ok(v) = HeaderValue::from_str(&etag) {
        h.insert(header::ETAG, v);
    }
    h.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control(asset.path)),
    );
    h.insert(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    resp
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: Asset = Asset {
        path: "a.js",
        identity: b"identity",
        brotli: Some(b"br"),
        gzip: Some(b"gz"),
        digest: "abc",
    };

    #[test]
    fn the_best_accepted_encoding_wins() {
        let n = |h: Option<&str>| negotiate(h, &BOTH);
        assert_eq!(n(None), Encoding::Identity);
        assert_eq!(n(Some("")), Encoding::Identity);
        assert_eq!(n(Some("gzip, deflate, br, zstd")), Encoding::Brotli);
        assert_eq!(n(Some("gzip")), Encoding::Gzip);
        assert_eq!(n(Some("GZIP;q=0.5")), Encoding::Gzip);
        assert_eq!(n(Some("br;q=0, gzip")), Encoding::Gzip);
        assert_eq!(n(Some("br;q=0, gzip;q=0")), Encoding::Identity);
        assert_eq!(n(Some("*")), Encoding::Brotli);
        assert_eq!(n(Some("*, br;q=0")), Encoding::Gzip);
        assert_eq!(n(Some("deflate")), Encoding::Identity);
        assert_eq!(n(Some("identity")), Encoding::Identity);
    }

    #[test]
    fn missing_variants_are_never_chosen() {
        let only_gzip = Asset {
            brotli: None,
            ..BOTH
        };
        assert_eq!(negotiate(Some("br, gzip"), &only_gzip), Encoding::Gzip);
        let plain = Asset {
            gzip: None,
            ..only_gzip
        };
        assert_eq!(negotiate(Some("br, gzip"), &plain), Encoding::Identity);
    }

    #[test]
    fn trunks_content_hashed_names_are_recognised() {
        for hashed in [
            "tonearm-ui-0123456789abcdef.js",
            "tonearm-ui-0123456789abcdef_bg.wasm",
            "/assets/tonearm-ui-0123456789abcdef.css",
            "style-ffffffffffffffff.css",
            "a-b-c-0123456789abcdef0123456789abcdef.js",
            "snippets/x-0123456789abcdef.js",
        ] {
            assert!(is_content_hashed(hashed), "{hashed}");
        }
        for plain in [
            "index.html",
            "sw.js",
            "manifest.webmanifest",
            "tonearm-ui.js",
            "tonearm-ui-0123456789abcde.js",
            "tonearm-ui-0123456789ABCDEF.js",
            "tonearm-ui-0123456789abcdeg.js",
            "tonearm-ui-0123456789abcdef",
            "dir-0123456789abcdef/index.html",
            "0123456789abcdef.js",
            "",
        ] {
            assert!(!is_content_hashed(plain), "{plain}");
        }
        assert_eq!(
            cache_control("tonearm-ui-0123456789abcdef.js"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(cache_control("sw.js"), "no-cache");
    }

    #[test]
    fn content_types() {
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(content_type("a/b.JS"), "text/javascript; charset=utf-8");
        assert_eq!(content_type("x_bg.wasm"), "application/wasm");
        assert_eq!(
            content_type("manifest.webmanifest"),
            "application/manifest+json"
        );
        assert_eq!(content_type("silence.wav"), "audio/wav");
        assert_eq!(content_type("x"), "application/octet-stream");
        assert_eq!(content_type("dir.d/x"), "application/octet-stream");
    }

    #[test]
    fn if_none_match_is_a_weak_list_comparison() {
        assert!(none_match("\"a\"", "\"a\""));
        assert!(none_match("\"x\", W/\"a\"", "\"a\""));
        assert!(none_match("*", "\"a\""));
        assert!(!none_match("\"b\"", "\"a\""));
        assert!(!none_match("", "\"a\""));
    }

    #[test]
    fn variants_have_their_own_strong_etags() {
        let get = |accept: &str, inm: Option<&str>| {
            let mut h = HeaderMap::new();
            h.insert(
                header::ACCEPT_ENCODING,
                HeaderValue::from_str(accept).unwrap(),
            );
            if let Some(v) = inm {
                h.insert(header::IF_NONE_MATCH, HeaderValue::from_str(v).unwrap());
            }
            respond(&BOTH, &h)
        };
        let etag = |r: &Response| r.headers()[header::ETAG].to_str().unwrap().to_owned();
        assert_eq!(etag(&get("br", None)), "\"abc-br\"");
        assert_eq!(etag(&get("gzip", None)), "\"abc-gzip\"");
        assert_eq!(etag(&get("", None)), "\"abc\"");
        // A validator of another variant does not match.
        assert_eq!(get("br", Some("\"abc-gzip\"")).status(), StatusCode::OK);
        let r = get("br", Some("\"abc-br\""));
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        assert_eq!(r.headers()[header::VARY], "Accept-Encoding");
        assert_eq!(r.headers()[header::ETAG], "\"abc-br\"");
    }

    #[test]
    fn the_embedded_set_is_sorted_and_has_an_index() {
        let set = embedded();
        assert!(set.files.windows(2).all(|w| w[0].path < w[1].path));
        let index = set.get("index.html");
        assert!(index.is_some_and(|a| !a.identity.is_empty()));
        assert!(set.get("missing").is_none());
    }

    #[test]
    fn the_third_party_licences_ship_in_the_binary() {
        let text = embedded()
            .get("licenses.txt")
            .map_or(&[][..], |a| a.identity);
        assert!(text.starts_with(b"Third-party licences for Tonearm"));
        assert_eq!(content_type("licenses.txt"), "text/plain; charset=utf-8");
    }

    #[test]
    fn the_embedded_csp_hashes_match_the_embedded_index() {
        let set = embedded();
        let html = String::from_utf8_lossy(set.get("index.html").map_or(&[], |a| a.identity));
        let hashes = crate::inline_hashes::inline_hashes(&html);
        assert_eq!(set.script_hashes, hashes.scripts.as_slice());
        assert_eq!(set.style_hashes, hashes.styles.as_slice());
    }
}
