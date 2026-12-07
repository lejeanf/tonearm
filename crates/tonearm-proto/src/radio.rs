//! Radio favourites: the station record, the commands that change the list, and the import
//! preview/commit bodies. Shared by the server (`tonearm::radio`) and the interface.

use serde::{Deserialize, Serialize};

/// What the confirmation sheet sends and what an import yields: everything a station stores,
/// without its id. Text fields are empty when unknown; `bitrate` is 0 when unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StationDraft {
    pub name: String,
    /// Stream addresses (`http`/`https`), the preferred one first.
    pub streams: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub logo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub country: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub codec: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bitrate: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A saved favourite. The id is stable for the life of the entry (never reused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub id: u32,
    #[serde(flatten)]
    pub station: StationDraft,
}

impl Station {
    /// The address of the station's logo on this server (`GET /api/radio/logo/{id}`), or `None`
    /// without a logo. `v` changes with the logo address, so a new logo is not served from the
    /// browser's cache.
    pub fn logo_src(&self) -> Option<String> {
        (!self.station.logo.is_empty()).then(|| {
            format!(
                "/api/radio/logo/{}?v={}",
                self.id,
                short_hash(&self.station.logo)
            )
        })
    }

    /// Whether `uri` (the current song of the player) is one of this station's streams.
    pub fn has_stream(&self, uri: &str) -> bool {
        let key = stream_key(uri);
        self.station.streams.iter().any(|s| stream_key(s) == key)
    }
}

/// FNV-1a of `text` as 8 hex digits: a cache key, not a security measure.
pub fn short_hash(text: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08x}")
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

/// The whole favourites list, in order (`ServerMsg::Radios`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioList {
    pub stations: Vec<Station>,
}

/// One station found in an uploaded file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportItem {
    pub station: StationDraft,
    /// Already in the favourites (same stream address), or repeated earlier in the file.
    pub duplicate: bool,
}

/// An entry that could not be imported, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProblem {
    pub label: String,
    pub reason: String,
}

/// `POST /api/radio/import/mympd`: what the file contains. Nothing is saved yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    /// `mympd`, `m3u` or `pls`.
    pub format: String,
    pub items: Vec<ImportItem>,
    pub problems: Vec<ImportProblem>,
}

/// `POST /api/radio/import/commit`: the stations the user ticked. Validated again on arrival.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCommit {
    pub stations: Vec<StationDraft>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportResult {
    pub added: u32,
    /// Left out because the favourites already had them.
    pub skipped: u32,
    pub problems: Vec<ImportProblem>,
}

/// Most stations one directory search returns.
pub const MAX_SEARCH_LIMIT: usize = 50;

/// One station found in the radio-browser directory, or read from a pasted address.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioHit {
    /// radio-browser's id; empty when the station was read from a pasted stream address.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stationuuid: String,
    pub name: String,
    /// The stream address (radio-browser's `url_resolved`).
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    /// The station's logo address; kept only when the station is added (the server's logo
    /// proxy then fetches it).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub favicon: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub codec: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bitrate: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub country: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub countrycode: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    /// The playlist address a pasted address turned out to be, when it was one.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resolved_from: String,
}

impl RadioHit {
    /// The confirmation sheet's starting point, as the draft the server stores.
    pub fn draft(&self) -> StationDraft {
        StationDraft {
            name: self.name.clone(),
            streams: vec![self.url.clone()],
            logo: self.favicon.clone(),
            homepage: self.homepage.clone(),
            country: self.country.clone(),
            language: self.language.clone(),
            codec: self.codec.clone(),
            bitrate: self.bitrate,
            tags: self.tags.clone(),
            description: String::new(),
        }
    }
}

/// `GET /api/radio/search`: the stations found.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioSearch {
    pub hits: Vec<RadioHit>,
    /// The search text was an address: `hits` holds what it resolved to (at most one).
    #[serde(default)]
    pub from_url: bool,
}

/// One entry of a filter list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterValue {
    /// What the search takes (a country's ISO code, else the name itself).
    pub value: String,
    /// What the chip and the list show.
    pub label: String,
    pub count: u32,
}

/// `GET /api/radio/filters`: the most used genres, countries and languages.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioFilters {
    pub tags: Vec<FilterValue>,
    pub countries: Vec<FilterValue>,
    pub languages: Vec<FilterValue>,
}

/// Whether text typed in the search box is an address rather than a name: no spaces, and
/// either `scheme://host...` or a bare `host/path` ending in a stream or playlist extension.
/// Returns the trimmed text.
pub fn looks_like_url(q: &str) -> Option<String> {
    const EXTS: [&str; 9] = [
        ".mp3", ".aac", ".pls", ".m3u", ".m3u8", ".ogg", ".opus", ".flac", ".xspf",
    ];
    let t = q.trim();
    if t.is_empty() || t.contains(char::is_whitespace) {
        return None;
    }
    let l = t.to_ascii_lowercase();
    let scheme = l
        .find("://")
        .is_some_and(|i| i > 0 && l[..i].chars().all(|c| c.is_ascii_alphabetic()));
    let bare = l.contains('.')
        && l.split(['?', '#'])
            .next()
            .is_some_and(|p| EXTS.iter().any(|e| p.ends_with(e)));
    (scheme || bare).then(|| t.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_are_told_from_names() {
        assert_eq!(
            looks_like_url("  https://stream.example.com/live  ").as_deref(),
            Some("https://stream.example.com/live")
        );
        assert!(looks_like_url("ftp://x.example.com/a").is_some());
        assert!(looks_like_url("radio.example.com/live.mp3?x=1").is_some());
        assert!(looks_like_url("radio.example.com").is_none());
        assert!(looks_like_url("bbc radio 1").is_none());
        assert!(looks_like_url("bbc").is_none());
        assert!(looks_like_url("").is_none());
    }

    #[test]
    fn a_hit_becomes_a_draft() {
        let hit = RadioHit {
            name: "Glass Wave".into(),
            url: "https://a.example.com/live".into(),
            favicon: "https://a.example.com/i.png".into(),
            codec: "AAC".into(),
            bitrate: 128,
            tags: vec!["jazz".into()],
            ..RadioHit::default()
        };
        let d = hit.draft();
        assert_eq!(d.streams, ["https://a.example.com/live"]);
        assert_eq!(d.logo, "https://a.example.com/i.png");
        assert_eq!((d.bitrate, d.codec.as_str()), (128, "AAC"));
        let json = serde_json::to_string(&hit).unwrap();
        assert!(
            !json.contains("homepage") && !json.contains("stationuuid"),
            "{json}"
        );
    }

    fn station(logo: &str) -> Station {
        Station {
            id: 7,
            station: StationDraft {
                name: "Glass Wave".into(),
                streams: vec![
                    "https://a.example.com/live".into(),
                    "http://b.example.com/x?id=1".into(),
                ],
                logo: logo.into(),
                ..StationDraft::default()
            },
        }
    }

    #[test]
    fn the_logo_address_changes_with_the_logo() {
        assert_eq!(station("").logo_src(), None);
        let a = station("https://img.example.com/a.webp")
            .logo_src()
            .unwrap();
        let b = station("https://img.example.com/b.webp")
            .logo_src()
            .unwrap();
        assert!(a.starts_with("/api/radio/logo/7?v="), "{a}");
        assert_ne!(a, b);
        assert_eq!(
            a,
            station("https://img.example.com/a.webp")
                .logo_src()
                .unwrap()
        );
    }

    #[test]
    fn a_station_knows_its_streams() {
        let s = station("");
        assert!(s.has_stream("HTTPS://A.example.com/live"));
        assert!(!s.has_stream("https://a.example.com/liv"));
        assert!(s.has_stream("http://b.example.com/x?id=1"));
        assert!(!s.has_stream("http://b.example.com/x?id=2"));
        assert!(!s.has_stream(""));
    }
}
