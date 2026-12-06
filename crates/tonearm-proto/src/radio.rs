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

#[cfg(test)]
mod tests {
    use super::*;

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
