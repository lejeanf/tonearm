//! Image sources the admin adds to one server: a JSON definition per source in
//! `cover-sources/` next to `config.toml` (docs/ARCHITECTURE.md › Custom cover sources). None
//! ships with Tonearm and none is on until a file is there.
//!
//! A definition is data, never code: a search address with `{artist}` and `{album}`, and JSON
//! pointers to the parts of the answer. The search and every image go through the same guarded
//! client as the built-in sources (public addresses only, size caps, one request per second
//! per host), and every image is decoded and re-encoded before it is shown.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde_json::Value;

use super::sources::{Found, Query, encode, label, matches, s as ptr, searchable, web_url};

/// The folder of definitions, next to `config.toml`.
pub const DIR: &str = "cover-sources";
/// Definitions read at most.
const MAX_FILES: usize = 8;
/// Largest definition file.
const MAX_FILE: u64 = 16 * 1024;
/// Longest source name.
const MAX_NAME: usize = 40;

/// One source, as its file defines it.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CustomSource {
    /// Shown on its candidates ("1200 px · Name").
    pub name: String,
    /// The search address, `http(s)://`; `{artist}` and `{album}` are replaced, encoded.
    pub search: String,
    /// JSON pointer to the list of results; empty: the answer is the list.
    #[serde(default)]
    pub results: String,
    /// Pointer, in one result, to the image address.
    pub image: String,
    /// Pointers to the result's artist and album names: when set, only results whose names
    /// match the album are kept.
    #[serde(default)]
    pub artist: Option<String>,
    #[serde(default)]
    pub album: Option<String>,
    /// Pointer to the image's smaller side in pixels, when the answer says it: smaller
    /// images are not downloaded.
    #[serde(default)]
    pub size: Option<String>,
    /// Text replaced in each image address, such as a thumbnail size by a larger one.
    #[serde(default)]
    pub rewrite: Option<Rewrite>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rewrite {
    pub from: String,
    pub to: String,
}

impl CustomSource {
    /// Refuses a definition that could not work, with what is wrong.
    fn check(&self) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME || name.chars().any(char::is_control)
        {
            return Err(format!("name: 1 to {MAX_NAME} characters"));
        }
        if !web_url(&self.search) {
            return Err("search: an http:// or https:// address".into());
        }
        if !self.search.contains("{album}") && !self.search.contains("{artist}") {
            return Err("search: use {album} or {artist}".into());
        }
        // The guard checks every request again; refusing here makes the mistake visible at start.
        let sample = self.url(&Query {
            artist: "a".into(),
            album: "b".into(),
            ..Query::default()
        });
        crate::radio::ssrf::check_url(&sample).map_err(|e| format!("search: {e}"))?;
        let pointer = |p: &str| p.is_empty() || p.starts_with('/');
        let all = [Some(&self.results), Some(&self.image)]
            .into_iter()
            .chain([&self.artist, &self.album, &self.size].map(Option::as_ref));
        if !all.flatten().all(|p| pointer(p)) || self.image.is_empty() {
            return Err("pointers start with / (results may be empty)".into());
        }
        Ok(())
    }

    /// The search address for `q`.
    pub fn url(&self, q: &Query) -> String {
        self.search
            .replace("{artist}", &encode(&searchable(&q.artist)))
            .replace("{album}", &encode(&searchable(&q.album)))
    }

    /// The image addresses in an answer, best first as the source ordered them.
    pub fn parse(&self, v: &Value, q: &Query, min_px: u32, take: usize) -> Vec<Found> {
        let list = if self.results.is_empty() {
            v.as_array()
        } else {
            v.pointer(&self.results).and_then(Value::as_array)
        };
        list.into_iter()
            .flatten()
            .filter(|r| {
                let name = |p: &Option<String>| p.as_deref().map(|p| ptr(r, p));
                match (name(&self.artist), name(&self.album)) {
                    (None, None) => true,
                    (artist, album) => {
                        matches(q, artist.unwrap_or(&q.artist), album.unwrap_or(&q.album))
                    }
                }
            })
            .filter(|r| {
                self.size
                    .as_deref()
                    .and_then(|p| r.pointer(p))
                    .and_then(Value::as_u64)
                    .is_none_or(|px| px >= u64::from(min_px))
            })
            .filter_map(|r| {
                let mut url = ptr(r, &self.image).to_owned();
                if let Some(w) = &self.rewrite {
                    url = url.replace(&w.from, &w.to);
                }
                let name = |p: &Option<String>| p.as_deref().map_or("", |p| ptr(r, p));
                web_url(&url).then(|| Found {
                    url,
                    source: self.name.trim().to_owned().into(),
                    by_id: false,
                    label: label(name(&self.artist), name(&self.album), ""),
                })
            })
            .take(take)
            .collect()
    }
}

/// The definitions in `dir`, in file-name order, and what was wrong with the others (for the
/// log). A missing folder is no source and no warning.
pub fn load(dir: &Path) -> (Vec<CustomSource>, Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return (Vec::new(), Vec::new());
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.extension().is_some_and(|x| x == "json") && p.is_file())
        .collect();
    files.sort();
    let (mut out, mut warnings) = (Vec::<CustomSource>::new(), Vec::new());
    if files.len() > MAX_FILES {
        warnings.push(format!(
            "{}: only the first {MAX_FILES} files are read",
            dir.display()
        ));
        files.truncate(MAX_FILES);
    }
    for f in files {
        let read = std::fs::metadata(&f)
            .map_err(|e| e.to_string())
            .and_then(|m| {
                if m.len() > MAX_FILE {
                    Err(format!("larger than {} KiB", MAX_FILE / 1024))
                } else {
                    std::fs::read(&f).map_err(|e| e.to_string())
                }
            })
            .and_then(|b| serde_json::from_slice::<CustomSource>(&b).map_err(|e| e.to_string()))
            .and_then(|s| s.check().map(|()| s));
        match read {
            Ok(s) if out.iter().any(|o| o.name.trim() == s.name.trim()) => {
                warnings.push(format!(
                    "{}: the name {} is taken",
                    f.display(),
                    s.name.trim()
                ));
            }
            Ok(s) => out.push(s),
            Err(e) => warnings.push(format!("{}: {e}", f.display())),
        }
    }
    (out, warnings)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn def() -> CustomSource {
        serde_json::from_value(json!({
            "name": "Example Images",
            "search": "https://images.example.com/search?artist={artist}&album={album}",
            "results": "/data",
            "image": "/art/url",
            "artist": "/artist",
            "album": "/title",
            "size": "/art/px",
            "rewrite": { "from": "/200/", "to": "/1200/" }
        }))
        .unwrap()
    }

    fn q(artist: &str, album: &str) -> Query {
        Query {
            artist: artist.into(),
            album: album.into(),
            ..Query::default()
        }
    }

    #[test]
    fn the_search_address_carries_the_names_encoded() {
        assert_eq!(
            def().url(&q("Sigur Rós", "( )")),
            "https://images.example.com/search?artist=Sigur%20R%C3%B3s&album=%28%20%29"
        );
    }

    #[test]
    fn only_matching_big_enough_results_are_kept_and_rewritten() {
        let answer = json!({ "data": [
            { "artist": "Other", "title": "Night Trains", "art": { "url": "https://cdn.example.com/200/a.jpg" } },
            { "artist": "Sample Quartet", "title": "Night Trains", "art": { "url": "https://cdn.example.com/200/b.jpg", "px": 1200 } },
            { "artist": "Sample Quartet", "title": "Night Trains", "art": { "url": "https://cdn.example.com/200/c.jpg", "px": 100 } },
            { "artist": "Sample Quartet", "title": "Night Trains", "art": { "url": "file:///etc/passwd" } }
        ]});
        let found = def().parse(&answer, &q("Sample Quartet", "Night Trains"), 500, 3);
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://cdn.example.com/1200/b.jpg");
        assert_eq!(found[0].source, "Example Images");
        assert_eq!(found[0].label, "Sample Quartet – Night Trains");
        assert!(!found[0].by_id);
    }

    #[test]
    fn an_answer_that_is_the_list_works_without_names() {
        let mut d = def();
        (d.results, d.artist, d.album, d.size) = (String::new(), None, None, None);
        let answer = json!([{ "art": { "url": "https://cdn.example.com/x.jpg" } }]);
        assert_eq!(d.parse(&answer, &q("A", "B"), 500, 3).len(), 1);
        assert!(
            d.parse(&json!({ "nope": 1 }), &q("A", "B"), 500, 3)
                .is_empty()
        );
    }

    #[test]
    fn definitions_are_read_checked_and_capped() {
        let dir = std::env::temp_dir().join(format!(
            "tonearm-custom-sources-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        assert_eq!(load(&dir.join("missing")), (Vec::new(), Vec::new()));
        let good = serde_json::to_string(&json!({
            "name": "Example Images",
            "search": "https://images.example.com/s?q={album}",
            "image": "/url"
        }))
        .unwrap();
        std::fs::write(dir.as_path().join("a.json"), &good).unwrap();
        std::fs::write(dir.as_path().join("b.json"), &good).unwrap();
        std::fs::write(
            dir.as_path().join("c.json"),
            r#"{"name":"X","search":"ftp://x/{album}","image":"/u"}"#,
        )
        .unwrap();
        std::fs::write(
            dir.as_path().join("d.json"),
            r#"{"name":"Y","search":"https://x/{album}","image":"/u","run":"rm -rf /"}"#,
        )
        .unwrap();
        std::fs::write(dir.as_path().join("e.txt"), &good).unwrap();
        let (sources, warnings) = load(dir.as_path());
        assert_eq!(sources.len(), 1);
        assert_eq!(sources[0].name, "Example Images");
        assert_eq!(warnings.len(), 3, "{warnings:?}");
        assert!(warnings[0].contains("is taken"));
        assert!(warnings[1].contains("search"));
        assert!(warnings[2].contains("unknown field"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn private_search_addresses_and_broken_files_are_refused_with_a_reason() {
        let dir = std::env::temp_dir().join(format!(
            "tonearm-custom-ssrf-{}-{:?}",
            std::process::id(),
            std::time::SystemTime::now()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let hosts = [
            "127.0.0.1",
            "localhost",
            "192.0.2.10",
            "[::1]",
            "198.51.100.7",
        ];
        for (i, host) in hosts.iter().enumerate() {
            std::fs::write(
                dir.join(format!("a{i}.json")),
                format!(r#"{{"name":"Z{i}","search":"http://{host}/s?q={{album}}","image":"/u"}}"#),
            )
            .unwrap();
        }
        std::fs::write(dir.join("b.json"), "{ not json").unwrap();
        std::fs::write(
            dir.join("c.json"),
            r#"{"name":"N","search":"https://images.example.com/{album}","image":"u"}"#,
        )
        .unwrap();
        let (sources, warnings) = load(&dir);
        assert!(sources.is_empty(), "{sources:?}");
        assert_eq!(warnings.len(), 7, "{warnings:?}");
        assert!(
            warnings[..5].iter().all(|w| w.contains("search: ")),
            "{warnings:?}"
        );
        assert!(warnings[5].contains("b.json"), "{warnings:?}");
        assert!(warnings[6].contains("pointers"), "{warnings:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
