use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StationDraft {
    pub name: String,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub id: u32,
    #[serde(flatten)]
    pub station: StationDraft,
}

impl Station {
    pub fn logo_src(&self) -> Option<String> {
        (!self.station.logo.is_empty()).then(|| {
            format!(
                "/api/radio/logo/{}?v={}",
                self.id,
                short_hash(&self.station.logo)
            )
        })
    }

    pub fn has_stream(&self, uri: &str) -> bool {
        let key = stream_key(uri);
        self.station.streams.iter().any(|s| stream_key(s) == key)
    }
}

pub fn short_hash(text: &str) -> String {
    let mut h: u32 = 0x811c_9dc5;
    for b in text.bytes() {
        h ^= u32::from(b);
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08x}")
}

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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioList {
    pub stations: Vec<Station>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportItem {
    pub station: StationDraft,
    pub duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProblem {
    pub label: String,
    pub reason: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    pub format: String,
    pub items: Vec<ImportItem>,
    pub problems: Vec<ImportProblem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCommit {
    pub stations: Vec<StationDraft>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportResult {
    pub added: u32,
    pub skipped: u32,
    pub problems: Vec<ImportProblem>,
}

pub const MAX_SEARCH_LIMIT: usize = 50;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioHit {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub stationuuid: String,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub resolved_from: String,
}

impl RadioHit {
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioSearch {
    pub hits: Vec<RadioHit>,
    #[serde(default)]
    pub from_url: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FilterValue {
    pub value: String,
    pub label: String,
    pub count: u32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioFilters {
    pub tags: Vec<FilterValue>,
    pub countries: Vec<FilterValue>,
    pub languages: Vec<FilterValue>,
}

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
