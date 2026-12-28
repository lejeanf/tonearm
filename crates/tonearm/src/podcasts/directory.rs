use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;
use sha1::{Digest, Sha1};
use tonearm_proto::podcasts::{DiscoverKind, MAX_SEARCH_LEN, Show, is_discover_language};

use crate::net::fetch::encode;
use crate::net::{Fetcher, Request};

pub const BASE: &str = "https://api.podcastindex.org/api/1.0";
const TIMEOUT: Duration = Duration::from_secs(10);
const MAX_BYTES: usize = 2 * 1024 * 1024;
const PACE: Duration = Duration::from_secs(1);
pub const RESULTS: usize = 30;
const NARROWED_FROM: usize = 200;
const MAX_TEXT: usize = 300;
const MAX_CATEGORIES: usize = 8;

pub fn sign(key: &str, secret: &str, date: &str) -> String {
    let mut hash = Sha1::new();
    hash.update(key.as_bytes());
    hash.update(secret.as_bytes());
    hash.update(date.as_bytes());
    hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

fn clean(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max)
        .collect()
}

fn text(v: &Value, name: &str) -> String {
    clean(
        v.get(name).and_then(Value::as_str).unwrap_or_default(),
        MAX_TEXT,
    )
}

pub fn https_address(s: &str) -> String {
    let s = s.trim();
    if s.len() <= 2048
        && s.get(..8)
            .is_some_and(|p| p.eq_ignore_ascii_case("https://"))
    {
        s.chars().filter(|c| !c.is_control() && *c != ' ').collect()
    } else {
        String::new()
    }
}

pub fn parse_show(v: &Value) -> Option<Show> {
    let feed_id = v.get("id").and_then(Value::as_u64).filter(|id| *id > 0)?;
    let feed_url = https_address(v.get("url").and_then(Value::as_str).unwrap_or_default());
    let title = text(v, "title");
    if feed_url.is_empty() || title.is_empty() {
        return None;
    }
    if v.get("dead").and_then(Value::as_u64).unwrap_or(0) != 0 {
        return None;
    }
    if v.get("medium")
        .and_then(Value::as_str)
        .is_some_and(|m| !m.is_empty() && m != "podcast")
    {
        return None;
    }
    let image = https_address(
        v.get("artwork")
            .and_then(Value::as_str)
            .filter(|a| !a.is_empty())
            .or_else(|| v.get("image").and_then(Value::as_str))
            .unwrap_or_default(),
    );
    let author = {
        let a = text(v, "author");
        if a.is_empty() {
            text(v, "ownerName")
        } else {
            a
        }
    };
    let mut categories: Vec<String> = match v.get("categories") {
        Some(Value::Object(map)) => map
            .values()
            .filter_map(Value::as_str)
            .map(|c| clean(c, 60))
            .filter(|c| !c.is_empty())
            .collect(),
        _ => Vec::new(),
    };
    categories.sort();
    categories.truncate(MAX_CATEGORIES);
    Some(Show {
        feed_id,
        title,
        author,
        feed_url,
        image,
        language: text(v, "language").to_lowercase(),
        categories,
        episode_count: v
            .get("episodeCount")
            .and_then(Value::as_u64)
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
        newest_ms: v
            .get("newestItemPubdate")
            .or_else(|| v.get("newestItemPublishTime"))
            .and_then(Value::as_u64)
            .map_or(0, |s| s.saturating_mul(1000)),
        explicit: v.get("explicit").and_then(Value::as_bool).unwrap_or(false),
        subscribed: false,
    })
}

pub fn parse_search(v: &Value) -> Vec<Show> {
    parse_narrowed(v, "", "")
}

pub fn search_path(q: &str, category: &str, language: &str) -> String {
    let max = if category.is_empty() && language.is_empty() {
        RESULTS
    } else {
        NARROWED_FROM
    };
    format!("/search/byterm?q={}&max={max}&clean=false", encode(q))
}

fn speaks(show: &Show, language: &str) -> bool {
    show.language.split(['-', '_']).next() == Some(language)
}

pub fn parse_narrowed(v: &Value, category: &str, language: &str) -> Vec<Show> {
    v.get("feeds")
        .and_then(Value::as_array)
        .map(|feeds| {
            feeds
                .iter()
                .filter_map(parse_show)
                .filter(|s| category.is_empty() || s.categories.iter().any(|c| c == category))
                .filter(|s| language.is_empty() || speaks(s, language))
                .take(RESULTS)
                .collect()
        })
        .unwrap_or_default()
}

pub fn discover_path(kind: DiscoverKind, category: &str, language: &str) -> String {
    let base = match kind {
        DiscoverKind::Trending => "/podcasts/trending",
        DiscoverKind::Recent => "/recent/feeds",
    };
    let mut path = format!("{base}?max={RESULTS}");
    if is_discover_language(language) {
        path.push_str(&format!("&lang={language}"));
    }
    let category: String = clean(category, 60).chars().filter(|c| *c != ',').collect();
    if !category.is_empty() {
        path.push_str(&format!("&cat={}", encode(&category)));
    }
    path
}

pub fn parse_categories(v: &Value) -> Vec<String> {
    let mut names: Vec<String> = v
        .get("feeds")
        .and_then(Value::as_array)
        .map(|all| {
            all.iter()
                .map(|c| text(c, "name"))
                .filter(|n| !n.is_empty())
                .collect()
        })
        .unwrap_or_default();
    names.sort();
    names.dedup();
    names
}

pub fn parse_feed(v: &Value) -> Option<Show> {
    v.get("feed").and_then(parse_show)
}

pub struct Directory {
    fetcher: Arc<Fetcher>,
    base: String,
    trusted: bool,
    pace: Option<Duration>,
}

impl Directory {
    pub fn new(fetcher: Arc<Fetcher>) -> Self {
        Self {
            fetcher,
            base: BASE.to_owned(),
            trusted: false,
            pace: Some(PACE),
        }
    }

    pub fn with_base(fetcher: Arc<Fetcher>, base: &str) -> Self {
        Self {
            fetcher,
            base: base.trim_end_matches('/').to_owned(),
            trusted: true,
            pace: None,
        }
    }

    async fn get(&self, path: &str, key: &str, secret: &str) -> Result<Value, String> {
        let date = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
            .to_string();
        let auth = sign(key, secret, &date);
        let url = format!("{}{path}", self.base);
        let headers = [
            ("X-Auth-Key", key),
            ("X-Auth-Date", date.as_str()),
            ("Authorization", auth.as_str()),
        ];
        let req = Request {
            headers: &headers,
            pace: self.pace,
            trusted: self.trusted,
            ..Request::json(&url, MAX_BYTES, TIMEOUT)
        };
        let got = self.fetcher.get(&req).await?;
        serde_json::from_slice(&got.body)
            .map_err(|_| "the directory sent something unreadable".to_owned())
    }

    pub async fn search(
        &self,
        q: &str,
        category: &str,
        language: &str,
        key: &str,
        secret: &str,
    ) -> Result<Vec<Show>, String> {
        let q = clean(q, MAX_SEARCH_LEN);
        if q.is_empty() {
            return Ok(Vec::new());
        }
        let path = search_path(&q, category, language);
        let answer = self.get(&path, key, secret).await?;
        Ok(parse_narrowed(&answer, category, language))
    }

    pub async fn discover(
        &self,
        kind: DiscoverKind,
        category: &str,
        language: &str,
        key: &str,
        secret: &str,
    ) -> Result<Vec<Show>, String> {
        let path = discover_path(kind, category, language);
        Ok(parse_search(&self.get(&path, key, secret).await?))
    }

    pub async fn categories(&self, key: &str, secret: &str) -> Result<Vec<String>, String> {
        Ok(parse_categories(
            &self.get("/categories/list", key, secret).await?,
        ))
    }

    pub async fn feed(
        &self,
        feed_id: u64,
        key: &str,
        secret: &str,
    ) -> Result<Option<Show>, String> {
        let path = format!("/podcasts/byfeedid?id={feed_id}");
        Ok(parse_feed(&self.get(&path, key, secret).await?))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn the_signature_is_the_sha1_of_key_secret_and_date() {
        assert_eq!(
            sign("abc", "def", "123"),
            "2dc5053699a351121bf839c446bd4a878dda5735"
        );
        assert_eq!(sign("", "", "").len(), 40);
    }

    fn feed() -> Value {
        json!({
            "id": 920666, "title": "  Studio Notes ", "url": "https://feeds.example.com/notes.xml",
            "author": "", "ownerName": "Ada", "artwork": "https://img.example.com/a.jpg",
            "language": "EN", "categories": {"104": "Music", "9": "Arts"},
            "episodeCount": 212, "newestItemPubdate": 1_700_000_000u64, "explicit": true,
            "dead": 0, "medium": "podcast"
        })
    }

    #[test]
    fn a_feed_becomes_a_show() {
        let show = parse_show(&feed()).unwrap();
        assert_eq!(show.feed_id, 920_666);
        assert_eq!(show.title, "Studio Notes");
        assert_eq!(show.author, "Ada");
        assert_eq!(show.language, "en");
        assert_eq!(show.categories, vec!["Arts", "Music"]);
        assert_eq!(show.newest_ms, 1_700_000_000_000);
        assert!(show.explicit);
        assert!(!show.subscribed);
    }

    #[test]
    fn feeds_that_cannot_be_used_are_dropped() {
        let mut http = feed();
        http["url"] = json!("http://feeds.example.com/notes.xml");
        let mut dead = feed();
        dead["dead"] = json!(1);
        let mut music = feed();
        music["medium"] = json!("music");
        let mut untitled = feed();
        untitled["title"] = json!("  ");
        let mut no_id = feed();
        no_id["id"] = json!(0);
        for bad in [http, dead, music, untitled, no_id] {
            assert!(parse_show(&bad).is_none(), "{bad}");
        }
        let all = json!({"feeds": [feed(), {"id": "x"}, 5]});
        assert_eq!(parse_search(&all).len(), 1);
        assert!(parse_search(&json!({"status": "true"})).is_empty());
    }

    #[test]
    fn an_image_that_is_not_https_is_left_out() {
        let mut v = feed();
        v["artwork"] = json!("http://img.example.com/a.jpg");
        v["image"] = json!("javascript:alert(1)");
        assert_eq!(parse_show(&v).unwrap().image, "");
    }

    #[test]
    fn a_discovery_is_asked_for_with_its_filters_encoded() {
        assert_eq!(
            discover_path(DiscoverKind::Trending, "", ""),
            "/podcasts/trending?max=30"
        );
        assert_eq!(
            discover_path(DiscoverKind::Recent, "News & Politics", "fr"),
            "/recent/feeds?max=30&lang=fr&cat=News%20%26%20Politics"
        );
        assert_eq!(
            discover_path(DiscoverKind::Trending, "Arts,Music\n", "xx"),
            "/podcasts/trending?max=30&cat=ArtsMusic"
        );
    }

    #[test]
    fn a_narrowed_search_keeps_the_shows_of_that_category_and_language() {
        let feed = |id: u64, language: &str, category: &str| {
            json!({"id": id, "title": "T", "url": "https://f.example.com/x",
                   "language": language, "categories": {"1": category, "2": "Arts"}})
        };
        let v = json!({"feeds": [
            feed(1, "en-US", "Music"), feed(2, "fr", "Music"), feed(3, "en", "News"), feed(4, "", "Music")
        ]});
        let ids = |category, language| {
            let found = parse_narrowed(&v, category, language).into_iter();
            found.map(|s| s.feed_id).collect::<Vec<_>>()
        };
        assert_eq!(ids("", ""), [1, 2, 3, 4]);
        assert_eq!(ids("Music", ""), [1, 2, 4]);
        assert_eq!(ids("", "en"), [1, 3]);
        assert_eq!(ids("Music", "en"), [1]);
        assert_eq!(
            search_path("a b", "", ""),
            "/search/byterm?q=a%20b&max=30&clean=false"
        );
        assert_eq!(
            search_path("a b", "Music", ""),
            "/search/byterm?q=a%20b&max=200&clean=false"
        );
    }

    #[test]
    fn categories_are_the_sorted_unique_names() {
        let v = json!({"status": "true", "feeds": [
            {"id": 2, "name": " Music "}, {"id": 1, "name": "Arts"}, {"id": 3, "name": "Music"},
            {"id": 4, "name": ""}, {"id": 5}, 7
        ]});
        assert_eq!(parse_categories(&v), vec!["Arts", "Music"]);
        assert!(parse_categories(&json!({"status": "true"})).is_empty());
    }

    #[test]
    fn a_trending_feed_without_a_pubdate_still_becomes_a_show() {
        let v = json!({"feeds": [{"id": 3, "title": "Hot", "url": "https://f.example.com/h.xml",
            "newestItemPublishTime": 1_700_000_000u64, "language": "en"}]});
        let shows = parse_search(&v);
        assert_eq!(shows.len(), 1);
        assert_eq!(shows[0].newest_ms, 1_700_000_000_000);
    }

    #[test]
    fn a_long_result_list_is_cut() {
        let feeds: Vec<Value> = (1..=100)
            .map(|i| {
                let mut f = feed();
                f["id"] = json!(i);
                f
            })
            .collect();
        assert_eq!(parse_search(&json!({ "feeds": feeds })).len(), RESULTS);
    }
}
