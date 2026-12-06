//! Strict checking of a station before it is stored. Everything that enters the favourites
//! (the confirmation sheet, an import, the command line) goes through [`clean`], so the file
//! on disk never holds an address or a text the interface could be tricked by.

use tonearm_proto::StationDraft;

use super::ssrf;

pub const MAX_NAME: usize = 100;
pub const MAX_STREAMS: usize = 8;
pub const MAX_TAGS: usize = 20;
const MAX_TAG: usize = 40;
const MAX_SHORT: usize = 60;
pub const MAX_DESCRIPTION: usize = 500;
const MAX_BITRATE: u32 = 10_000;

/// `text` trimmed, or an error naming `what` when it has a control character or is too long.
fn text(what: &str, raw: &str, max: usize) -> Result<String, String> {
    let t = raw.trim();
    if t.chars().any(char::is_control) {
        return Err(format!("{what} contains control characters"));
    }
    if t.chars().count() > max {
        return Err(format!("{what} is longer than {max} characters"));
    }
    Ok(t.to_owned())
}

/// An optional address (logo, homepage): empty is fine, anything else must pass the address
/// rules (a homepage becomes a link, a logo is fetched by the server one day).
fn optional_url(what: &str, raw: &str) -> Result<String, String> {
    let t = raw.trim();
    if t.is_empty() {
        return Ok(String::new());
    }
    ssrf::check_url(t).map_err(|e| format!("{what}: {e}"))?;
    Ok(t.to_owned())
}

/// The draft with every field trimmed and checked, or the reason it is refused.
pub fn clean(d: StationDraft) -> Result<StationDraft, String> {
    let name = text("the name", &d.name, MAX_NAME)?;
    if name.is_empty() {
        return Err("the station has no name".into());
    }
    if d.streams.is_empty() {
        return Err("the station has no stream address".into());
    }
    let mut streams: Vec<String> = Vec::new();
    for s in d.streams.iter().take(MAX_STREAMS + 1) {
        let s = s.trim();
        ssrf::check_url(s).map_err(|e| format!("stream address: {e}"))?;
        if !streams.iter().any(|x| same_stream(x, s)) {
            streams.push(s.to_owned());
        }
    }
    if streams.len() > MAX_STREAMS {
        return Err(format!("more than {MAX_STREAMS} stream addresses"));
    }
    if d.bitrate > MAX_BITRATE {
        return Err("the bitrate is not plausible".into());
    }
    if d.tags.len() > MAX_TAGS * 4 {
        return Err("too many tags".into());
    }
    let mut tags: Vec<String> = Vec::new();
    for t in &d.tags {
        let t = text("a tag", t, MAX_TAG)?;
        if !t.is_empty() && !tags.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
            tags.push(t);
        }
    }
    tags.truncate(MAX_TAGS);
    Ok(StationDraft {
        name,
        streams,
        logo: optional_url("the logo address", &d.logo)?,
        homepage: optional_url("the homepage", &d.homepage)?,
        country: text("the country", &d.country, MAX_SHORT)?,
        language: text("the language", &d.language, MAX_SHORT)?,
        codec: text("the codec", &d.codec, 20)?,
        bitrate: d.bitrate,
        tags,
        description: text("the description", &d.description, MAX_DESCRIPTION)?,
    })
}

/// A key under which two addresses are the same stream: scheme and host are case-insensitive,
/// a trailing slash and a fragment do not matter. The query does (it often picks the stream).
pub fn stream_key(url: &str) -> String {
    let u = url.trim();
    let u = u.split('#').next().unwrap_or(u);
    let (scheme_host, rest) = match u.find("://") {
        Some(i) => {
            let after = i + 3;
            let end = u[after..].find(['/', '?']).map_or(u.len(), |e| after + e);
            (u[..end].to_ascii_lowercase(), &u[end..])
        }
        None => (u.to_ascii_lowercase(), ""),
    };
    let rest = if rest == "/" { "" } else { rest };
    format!("{scheme_host}{rest}")
}

fn same_stream(a: &str, b: &str) -> bool {
    stream_key(a) == stream_key(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft() -> StationDraft {
        StationDraft {
            name: "  Glass Wave ".into(),
            streams: vec!["https://stream.example.com/glass".into()],
            ..StationDraft::default()
        }
    }

    #[test]
    fn a_minimal_station_is_trimmed_and_kept() {
        let c = clean(draft()).unwrap();
        assert_eq!(c.name, "Glass Wave");
        assert_eq!(c.streams, ["https://stream.example.com/glass"]);
    }

    #[test]
    fn every_field_is_checked() {
        let bad = |f: &dyn Fn(&mut StationDraft)| {
            let mut d = draft();
            f(&mut d);
            clean(d).unwrap_err()
        };
        assert!(bad(&|d| d.name = "  ".into()).contains("no name"));
        assert!(bad(&|d| d.name = "a\u{7}b".into()).contains("control"));
        assert!(bad(&|d| d.name = "x".repeat(MAX_NAME + 1)).contains("longer"));
        assert!(bad(&|d| d.streams.clear()).contains("no stream"));
        assert!(bad(&|d| d.streams = vec!["ftp://example.com/x".into()]).contains("http"));
        assert!(bad(&|d| d.streams = vec!["http://localhost:8000/x".into()]).contains("local"));
        assert!(bad(&|d| d.logo = "javascript:alert(1)".into()).contains("logo"));
        assert!(bad(&|d| d.homepage = "data:text/html,x".into()).contains("homepage"));
        assert!(bad(&|d| d.homepage = "http://nas/".into()).contains("local"));
        assert!(bad(&|d| d.bitrate = 99_999).contains("bitrate"));
        assert!(bad(&|d| d.country = "x".repeat(61)).contains("country"));
        assert!(bad(&|d| d.description = "x".repeat(MAX_DESCRIPTION + 1)).contains("description"));
        assert!(bad(&|d| d.tags = vec!["a\nb".into()]).contains("tag"));
        assert!(
            bad(&|d| {
                d.streams = (0..=MAX_STREAMS)
                    .map(|i| format!("https://s{i}.example.com/x"))
                    .collect()
            })
            .contains("more than")
        );
    }

    #[test]
    fn optional_fields_may_be_empty_and_lists_are_deduplicated() {
        let mut d = draft();
        d.logo = "https://img.example.com/l.webp".into();
        d.homepage = String::new();
        d.streams = vec![
            "https://stream.example.com/glass".into(),
            "HTTPS://Stream.Example.com/glass".into(),
            "https://stream.example.com/glass/".into(),
            "https://mirror.example.com/glass".into(),
        ];
        d.tags = vec!["Jazz".into(), "jazz".into(), " ".into(), "Live".into()];
        let c = clean(d).unwrap();
        assert_eq!(
            c.streams.len(),
            3,
            "case is ignored, a path's trailing slash is not: {:?}",
            c.streams
        );
        assert_eq!(c.tags, ["Jazz", "Live"]);
        assert_eq!(c.logo, "https://img.example.com/l.webp");
    }

    #[test]
    fn stream_keys_ignore_case_of_scheme_and_host_and_a_bare_slash_only() {
        let k = stream_key;
        assert_eq!(k("HTTP://A.example.com/x"), k("http://a.example.com/x"));
        assert_eq!(k("http://a.example.com/"), k("http://a.example.com"));
        assert_eq!(
            k("http://a.example.com/x#frag"),
            k("http://a.example.com/x")
        );
        assert_ne!(
            k("http://a.example.com/X"),
            k("http://a.example.com/x"),
            "paths are case-sensitive"
        );
        assert_ne!(
            k("http://a.example.com/x?id=1"),
            k("http://a.example.com/x?id=2")
        );
        assert_ne!(k("http://a.example.com/x"), k("https://a.example.com/x"));
    }
}
