//! The station directory: radio-browser.info searched by name, genre, country and language.
//!
//! Only what the user typed goes out (the search text and the chosen filters). Nothing about
//! what is played is ever sent. The requests go through the guarded client in
//! [`crate::net::fetch`], with a size cap and a time limit each.
//!
//! radio-browser runs on several servers. Their list comes from
//! `all.api.radio-browser.info/json/servers` (the same list its DNS records give), is kept for
//! a day, and every request is tried on up to [`ATTEMPTS`] of them, starting at a random one.
//! Answers are cached in memory: searches for [`SEARCH_TTL`], the filter lists for a day.

use std::collections::HashMap;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Semaphore;
use tonearm_proto::radio::MAX_SEARCH_LIMIT;
use tonearm_proto::{FilterValue, RadioFilters, RadioHit, RadioSearch};

use super::ssrf;
use crate::net::fetch::encode;
use crate::net::{Fetcher, Request};

/// Where the list of radio-browser servers is published.
const SERVERS_URL: &str = "https://all.api.radio-browser.info/json/servers";
/// Used when that list cannot be fetched.
const FALLBACK_SERVERS: [&str; 3] = [
    "https://de1.api.radio-browser.info",
    "https://de2.api.radio-browser.info",
    "https://fi1.api.radio-browser.info",
];
/// A discovered server must be one of radio-browser's.
const SERVER_SUFFIX: &str = "radio-browser.info";

/// How long a search answer is reused.
pub const SEARCH_TTL: Duration = Duration::from_secs(10 * 60);
/// How long the server list and the filter lists are reused.
const DAY: Duration = Duration::from_secs(24 * 60 * 60);
/// How long the fallback servers stand in for a list that could not be fetched.
const FALLBACK_TTL: Duration = Duration::from_secs(10 * 60);
/// Searches kept in memory.
const MAX_CACHED: usize = 256;
/// Servers tried for one request.
pub const ATTEMPTS: usize = 3;
/// Each attempt: connecting, the request and the whole body.
const TIMEOUT: Duration = Duration::from_secs(8);
/// Largest answer read (50 stations are about 50 KB; the lists are cut by `limit`).
const MAX_BYTES: usize = 2 * 1024 * 1024;
/// Requests running at once.
const PARALLEL: usize = 4;
/// Pasted addresses opened at once.
const PROBES: usize = 2;

pub const DEFAULT_LIMIT: usize = 30;
const TOP_TAGS: usize = 150;
const TOP_COUNTRIES: usize = 250;
const TOP_LANGUAGES: usize = 150;

const MAX_QUERY: usize = 200;
const MAX_FILTER: usize = 60;
const MAX_NAME: usize = 100;
const MAX_TAGS: usize = 10;
const MAX_BITRATE: u64 = 10_000;

// ------------------------------------------------------------------- the query ---

/// What a search asks for. Every field is optional; with none, the most listened stations.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    pub q: String,
    pub tag: String,
    /// A country's ISO code, or its name.
    pub country: String,
    pub language: String,
    pub limit: usize,
}

/// `s` without control characters, trimmed and cut to `max` characters.
pub(super) fn clean(s: &str, max: usize) -> String {
    s.chars()
        .filter(|c| !c.is_control())
        .collect::<String>()
        .trim()
        .chars()
        .take(max)
        .collect()
}

impl SearchQuery {
    /// Trimmed, free of control characters, cut to length, with the limit in range.
    pub fn cleaned(&self) -> Self {
        let limit = match self.limit {
            0 => DEFAULT_LIMIT,
            n => n.min(MAX_SEARCH_LIMIT),
        };
        Self {
            q: clean(&self.q, MAX_QUERY),
            tag: clean(&self.tag, MAX_FILTER),
            country: clean(&self.country, MAX_FILTER),
            language: clean(&self.language, MAX_FILTER),
            limit,
        }
    }

    fn key(&self) -> String {
        format!(
            "s\u{1}{}\u{1}{}\u{1}{}\u{1}{}\u{1}{}",
            self.q.to_lowercase(),
            self.tag.to_lowercase(),
            self.country.to_lowercase(),
            self.language.to_lowercase(),
            self.limit
        )
    }

    /// The request path and query on a radio-browser server.
    fn path(&self) -> String {
        let mut p = format!(
            "/json/stations/search?hidebroken=true&order=clickcount&reverse=true&limit={}",
            self.limit
        );
        if !self.q.is_empty() {
            p.push_str(&format!("&name={}", encode(&self.q)));
        }
        if !self.tag.is_empty() {
            p.push_str(&format!("&tag={}&tagExact=true", encode(&self.tag)));
        }
        if !self.country.is_empty() {
            if self.country.len() == 2 && self.country.bytes().all(|b| b.is_ascii_alphabetic()) {
                p.push_str(&format!(
                    "&countrycode={}",
                    self.country.to_ascii_uppercase()
                ));
            } else {
                p.push_str(&format!(
                    "&country={}&countryExact=true",
                    encode(&self.country)
                ));
            }
        }
        if !self.language.is_empty() {
            p.push_str(&format!(
                "&language={}&languageExact=true",
                encode(&self.language.to_lowercase())
            ));
        }
        p
    }
}

// ------------------------------------------------------------------- the cache ---

/// A small in-memory cache whose entries expire.
pub struct TtlCache<V> {
    ttl: Duration,
    max: usize,
    map: HashMap<String, (Instant, V)>,
}

impl<V: Clone> TtlCache<V> {
    pub fn new(ttl: Duration, max: usize) -> Self {
        Self {
            ttl,
            max,
            map: HashMap::new(),
        }
    }

    pub fn get(&self, key: &str, now: Instant) -> Option<V> {
        let (at, v) = self.map.get(key)?;
        (now.saturating_duration_since(*at) < self.ttl).then(|| v.clone())
    }

    pub fn put(&mut self, key: String, value: V, now: Instant) {
        if self.map.len() >= self.max && !self.map.contains_key(&key) {
            let ttl = self.ttl;
            self.map
                .retain(|_, (at, _)| now.saturating_duration_since(*at) < ttl);
            if self.map.len() >= self.max {
                let oldest = self.map.iter().min_by_key(|(_, (at, _))| *at);
                if let Some(k) = oldest.map(|(k, _)| k.clone()) {
                    self.map.remove(&k);
                }
            }
        }
        self.map.insert(key, (now, value));
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }
}

// ------------------------------------------------------------------- the answers ---

fn text_of(v: &Value, key: &str, max: usize) -> String {
    let raw = v.get(key).and_then(Value::as_str).unwrap_or_default();
    let one_line: Vec<&str> = raw.split_whitespace().collect();
    clean(&one_line.join(" "), max)
}

/// An address that passes the outbound guard, else empty.
fn address_of(v: &Value, key: &str) -> String {
    let s = v
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();
    if s.is_empty() || ssrf::check_url(s).is_err() {
        String::new()
    } else {
        s.to_owned()
    }
}

/// One radio-browser station as a [`RadioHit`]; `None` when it has no name or no stream
/// address that passes the outbound guard.
pub fn map_station(v: &Value) -> Option<RadioHit> {
    let name = text_of(v, "name", MAX_NAME);
    let url = match address_of(v, "url_resolved") {
        u if u.is_empty() => address_of(v, "url"),
        u => u,
    };
    if name.is_empty() || url.is_empty() {
        return None;
    }
    let uuid = text_of(v, "stationuuid", 64);
    let codec = match text_of(v, "codec", 20) {
        c if c.eq_ignore_ascii_case("unknown") => String::new(),
        c => c,
    };
    let bitrate = v
        .get("bitrate")
        .and_then(|b| b.as_u64().or_else(|| b.as_str()?.trim().parse().ok()))
        .filter(|b| *b <= MAX_BITRATE)
        .and_then(|b| u32::try_from(b).ok())
        .unwrap_or(0);
    let countrycode = {
        let c = text_of(v, "countrycode", 8);
        if c.len() == 2 && c.bytes().all(|b| b.is_ascii_alphabetic()) {
            c.to_ascii_uppercase()
        } else {
            String::new()
        }
    };
    let mut tags: Vec<String> = Vec::new();
    for t in v
        .get("tags")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .split(',')
    {
        let t = clean(t, 40);
        if !t.is_empty() && !tags.iter().any(|x| x.eq_ignore_ascii_case(&t)) {
            tags.push(t);
        }
        if tags.len() == MAX_TAGS {
            break;
        }
    }
    Some(RadioHit {
        stationuuid: uuid,
        name,
        url,
        homepage: address_of(v, "homepage"),
        favicon: address_of(v, "favicon"),
        codec,
        bitrate,
        country: text_of(v, "country", MAX_FILTER),
        countrycode,
        language: text_of(v, "language", MAX_FILTER),
        tags,
        resolved_from: String::new(),
    })
}

/// The stations of a `/json/stations/...` answer: unusable entries are left out, so are
/// repeats of one stream address, and at most `limit` are kept.
pub fn parse_stations(body: &[u8], limit: usize) -> Result<Vec<RadioHit>, String> {
    let Value::Array(items) = serde_json::from_slice::<Value>(body)
        .map_err(|_| "the directory's answer is not valid JSON".to_owned())?
    else {
        return Err("the directory's answer is not a list".into());
    };
    let mut out: Vec<RadioHit> = Vec::new();
    for hit in items.iter().filter_map(map_station) {
        let key = tonearm_proto::radio::stream_key(&hit.url);
        if !out
            .iter()
            .any(|h| tonearm_proto::radio::stream_key(&h.url) == key)
        {
            out.push(hit);
        }
        if out.len() >= limit {
            break;
        }
    }
    Ok(out)
}

/// A `/json/tags`, `/json/countries` or `/json/languages` answer. A country is searched by
/// its ISO code (`iso_3166_1`) and shown by name.
pub fn parse_filter_list(
    body: &[u8],
    countries: bool,
    top: usize,
) -> Result<Vec<FilterValue>, String> {
    let Value::Array(items) = serde_json::from_slice::<Value>(body)
        .map_err(|_| "the directory's answer is not valid JSON".to_owned())?
    else {
        return Err("the directory's answer is not a list".into());
    };
    let mut out: Vec<FilterValue> = Vec::new();
    for item in &items {
        let name = text_of(item, "name", MAX_FILTER);
        let count = item
            .get("stationcount")
            .and_then(Value::as_u64)
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX));
        if name.is_empty() || count == 0 {
            continue;
        }
        let value = if countries {
            let code = text_of(item, "iso_3166_1", 2);
            if code.len() != 2 {
                continue;
            }
            code.to_ascii_uppercase()
        } else {
            name.clone()
        };
        out.push(FilterValue {
            value,
            label: name,
            count,
        });
    }
    out.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.label.cmp(&b.label)));
    out.truncate(top);
    Ok(out)
}

/// The server addresses (`https://host`) of a `/json/servers` answer; anything that is not a
/// radio-browser host name is dropped.
pub fn parse_servers(body: &[u8]) -> Vec<String> {
    let Ok(Value::Array(items)) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    let mut out: Vec<String> = Vec::new();
    for item in &items {
        let name = text_of(item, "name", 100).to_ascii_lowercase();
        let ours = name == SERVER_SUFFIX || name.ends_with(&format!(".{SERVER_SUFFIX}"));
        let url = format!("https://{name}");
        if ours && ssrf::check_url(&url).is_ok() && !out.contains(&url) {
            out.push(url);
        }
    }
    out
}

// ------------------------------------------------------------------- failover ---

/// Calls `call` on each address in turn (at most `attempts`) until one answers.
pub async fn first_ok<T, F, Fut>(
    bases: &[String],
    attempts: usize,
    mut call: F,
) -> Result<T, String>
where
    F: FnMut(String) -> Fut,
    Fut: Future<Output = Result<T, String>>,
{
    let mut last = "no directory server is known".to_owned();
    for base in bases.iter().take(attempts) {
        match call(base.clone()).await {
            Ok(v) => return Ok(v),
            Err(why) => {
                tracing::debug!(%base, %why, "directory server failed, trying the next");
                last = why;
            }
        }
    }
    Err(last)
}

/// `list` starting at element `start % len`, wrapping around.
fn rotated(list: &[String], start: usize) -> Vec<String> {
    if list.is_empty() {
        return Vec::new();
    }
    let at = start % list.len();
    list[at..].iter().chain(&list[..at]).cloned().collect()
}

fn random_index() -> usize {
    let mut b = [0u8; 4];
    let _ = getrandom::fill(&mut b);
    u32::from_le_bytes(b) as usize
}

// ------------------------------------------------------------------- the directory ---

/// How to reach the directory.
#[derive(Debug, Clone, Default)]
pub struct DirectoryConfig {
    /// Fixed server addresses (`https://host`): a private mirror from `[radio] directory_url`
    /// or a test's. Empty: radio-browser's own servers, found as described above.
    pub servers: Vec<String>,
    /// The servers were chosen by the administrator, so the local-network rule is skipped for
    /// them (and for them alone).
    pub trusted: bool,
    /// Tests only: connect here whatever a name resolves to (see [`Fetcher::new`]).
    pub connect_to: Option<SocketAddr>,
}

pub struct Directory {
    http: Arc<Fetcher>,
    fixed: Vec<String>,
    trusted: bool,
    discovered: tokio::sync::Mutex<Option<(Instant, Vec<String>)>>,
    searches: Mutex<TtlCache<RadioSearch>>,
    filters: tokio::sync::Mutex<Option<(Instant, Arc<RadioFilters>)>>,
    slots: Semaphore,
    probes: Semaphore,
}

impl Directory {
    pub fn new(cfg: DirectoryConfig) -> Arc<Self> {
        Arc::new(Self {
            http: Fetcher::new(cfg.connect_to),
            fixed: cfg
                .servers
                .iter()
                .map(|s| s.trim().trim_end_matches('/').to_owned())
                .filter(|s| !s.is_empty())
                .collect(),
            trusted: cfg.trusted,
            discovered: tokio::sync::Mutex::new(None),
            searches: Mutex::new(TtlCache::new(SEARCH_TTL, MAX_CACHED)),
            filters: tokio::sync::Mutex::new(None),
            slots: Semaphore::new(PARALLEL),
            probes: Semaphore::new(PROBES),
        })
    }

    /// The guarded client, shared with the address resolver ([`super::resolve`]).
    pub fn fetcher(&self) -> &Arc<Fetcher> {
        &self.http
    }

    /// A place in the queue of pasted addresses being opened ([`super::resolve`]).
    pub(super) async fn probe_slot(&self) -> Option<tokio::sync::SemaphorePermit<'_>> {
        self.probes.acquire().await.ok()
    }

    /// The servers to try, the first one at random.
    async fn servers(&self) -> Vec<String> {
        if !self.fixed.is_empty() {
            return rotated(&self.fixed, random_index());
        }
        let mut found = self.discovered.lock().await;
        let fresh = found.as_ref().is_some_and(|(at, list)| {
            at.elapsed() < if list.is_empty() { FALLBACK_TTL } else { DAY }
        });
        if !fresh {
            let list = self.discover().await;
            *found = Some((Instant::now(), list));
        }
        let list = found.as_ref().map(|(_, l)| l.clone()).unwrap_or_default();
        let list = if list.is_empty() {
            FALLBACK_SERVERS.iter().map(|s| (*s).to_owned()).collect()
        } else {
            list
        };
        rotated(&list, random_index())
    }

    /// The published server list; empty when it cannot be fetched.
    async fn discover(&self) -> Vec<String> {
        let req = Request {
            redirects: 2,
            ..Request::json(SERVERS_URL, MAX_BYTES, TIMEOUT)
        };
        match self.http.get(&req).await {
            Ok(f) => parse_servers(&f.body),
            Err(why) => {
                tracing::debug!(%why, "radio-browser server list not fetched");
                Vec::new()
            }
        }
    }

    /// `path` on the first server that answers with something `parse` accepts.
    async fn call<T>(
        &self,
        path: &str,
        parse: impl Fn(&[u8]) -> Result<T, String>,
    ) -> Result<T, String> {
        let _slot = self.slots.acquire().await.map_err(|e| e.to_string())?;
        let servers = self.servers().await;
        first_ok(&servers, ATTEMPTS, |base| {
            let url = format!("{base}{path}");
            let parse = &parse;
            async move {
                let req = Request {
                    redirects: 2,
                    trusted: self.trusted,
                    ..Request::json(&url, MAX_BYTES, TIMEOUT)
                };
                let fetched = self.http.get(&req).await?;
                parse(&fetched.body)
            }
        })
        .await
    }

    fn cached(&self, key: &str) -> Option<RadioSearch> {
        let cache = self.searches.lock().unwrap_or_else(|e| e.into_inner());
        cache.get(key, Instant::now())
    }

    fn remember(&self, key: String, answer: &RadioSearch) {
        let mut cache = self.searches.lock().unwrap_or_else(|e| e.into_inner());
        cache.put(key, answer.clone(), Instant::now());
    }

    /// The stations matching `query`.
    pub async fn search(&self, query: &SearchQuery) -> Result<RadioSearch, String> {
        let query = query.cleaned();
        let key = query.key();
        if let Some(hit) = self.cached(&key) {
            return Ok(hit);
        }
        let limit = query.limit;
        let hits = self
            .call(&query.path(), |body| parse_stations(body, limit))
            .await?;
        let answer = RadioSearch {
            hits,
            from_url: false,
        };
        self.remember(key, &answer);
        Ok(answer)
    }

    /// The stations the directory lists under exactly this stream address.
    pub async fn by_url(&self, url: &str) -> Result<Vec<RadioHit>, String> {
        let key = format!("u\u{1}{}", tonearm_proto::radio::stream_key(url));
        if let Some(hit) = self.cached(&key) {
            return Ok(hit.hits);
        }
        let path = format!("/json/stations/byurl?url={}", encode(url));
        let hits = self.call(&path, |body| parse_stations(body, 5)).await?;
        self.remember(
            key,
            &RadioSearch {
                hits: hits.clone(),
                from_url: true,
            },
        );
        Ok(hits)
    }

    /// The most used genres, countries and languages.
    pub async fn filters(&self) -> Result<Arc<RadioFilters>, String> {
        let mut held = self.filters.lock().await;
        if let Some((at, lists)) = held.as_ref()
            && at.elapsed() < DAY
        {
            return Ok(lists.clone());
        }
        let list = |name: &str, top: usize| {
            format!("/json/{name}?order=stationcount&reverse=true&hidebroken=true&limit={top}")
        };
        let tags = self
            .call(&list("tags", TOP_TAGS), |b| {
                parse_filter_list(b, false, TOP_TAGS)
            })
            .await?;
        let countries = self
            .call(&list("countries", TOP_COUNTRIES), |b| {
                parse_filter_list(b, true, TOP_COUNTRIES)
            })
            .await?;
        let languages = self
            .call(&list("languages", TOP_LANGUAGES), |b| {
                parse_filter_list(b, false, TOP_LANGUAGES)
            })
            .await?;
        let lists = Arc::new(RadioFilters {
            tags,
            countries,
            languages,
        });
        *held = Some((Instant::now(), lists.clone()));
        Ok(lists)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// radio-browser's JSON shape, hand-written. `PRIVATE_HOST` stands for a home-network
    /// address, filled in by [`stations`].
    const STATIONS: &str = r#"[
      {"stationuuid":"9617a958-0601-11e8-ae97-52543be04c81","name":"  BBC Radio 1  ",
       "url":"http://stream.example.com/r1.pls","url_resolved":"https://stream.example.com/r1/live.aac",
       "homepage":"https://www.example.com/radio1","favicon":"https://img.example.com/r1.png",
       "tags":"pop,Dance, pop ,,uk","countrycode":"gb","country":"The United Kingdom Of Great Britain",
       "language":"english","codec":"AAC","bitrate":128,"lastcheckok":1,"clickcount":1234},
      {"stationuuid":"b","name":"No stream","url":"","url_resolved":""},
      {"stationuuid":"c","name":"Private","url_resolved":"http://localhost:8000/live"},
      {"stationuuid":"d","name":"Fallback to url","url_resolved":"","url":"http://other.example.com/live.mp3",
       "homepage":"javascript:alert(1)","favicon":"http://PRIVATE_HOST/logo.png","codec":"UNKNOWN","bitrate":"96","countrycode":"zz9"},
      {"stationuuid":"e","name":"Same stream again","url_resolved":"HTTPS://STREAM.example.com/r1/live.aac"},
      {"stationuuid":"f","name":"","url_resolved":"https://x.example.com/a"},
      {"stationuuid":"g","name":"Absurd bitrate","url_resolved":"https://x.example.com/b","bitrate":99999999999},
      "not an object", 42, null
    ]"#;

    fn stations() -> Vec<u8> {
        let private = std::net::Ipv4Addr::new(192, 168, 0, 9).to_string();
        STATIONS.replace("PRIVATE_HOST", &private).into_bytes()
    }

    #[test]
    fn a_station_is_mapped_and_cleaned() {
        let hits = parse_stations(&stations(), 50).unwrap();
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["BBC Radio 1", "Fallback to url", "Absurd bitrate"]);
        let bbc = &hits[0];
        assert_eq!(bbc.stationuuid, "9617a958-0601-11e8-ae97-52543be04c81");
        assert_eq!(bbc.url, "https://stream.example.com/r1/live.aac");
        assert_eq!(bbc.homepage, "https://www.example.com/radio1");
        assert_eq!(bbc.favicon, "https://img.example.com/r1.png");
        assert_eq!(bbc.tags, ["pop", "Dance", "uk"]);
        assert_eq!(bbc.countrycode, "GB");
        assert_eq!((bbc.codec.as_str(), bbc.bitrate), ("AAC", 128));
        assert_eq!(bbc.language, "english");
    }

    #[test]
    fn unsafe_or_unknown_values_are_dropped_not_passed_on() {
        let hits = parse_stations(&stations(), 50).unwrap();
        let fallback = &hits[1];
        assert_eq!(fallback.url, "http://other.example.com/live.mp3");
        assert_eq!(fallback.homepage, "", "javascript: is not an address");
        assert_eq!(fallback.favicon, "", "a local address is not kept");
        assert_eq!(fallback.codec, "", "UNKNOWN is no codec");
        assert_eq!(fallback.bitrate, 96, "a number given as text");
        assert_eq!(fallback.countrycode, "");
        assert_eq!(hits[2].bitrate, 0);
    }

    #[test]
    fn the_limit_is_respected() {
        assert_eq!(parse_stations(&stations(), 1).unwrap().len(), 1);
    }

    #[test]
    fn a_bad_answer_is_an_error() {
        assert!(parse_stations(b"<html>", 5).is_err());
        assert!(parse_stations(br#"{"error":"x"}"#, 5).is_err());
        assert_eq!(parse_stations(b"[]", 5).unwrap(), Vec::new());
    }

    #[test]
    fn filter_lists_are_ranked_and_countries_keep_their_code() {
        let tags = br#"[{"name":"rock","stationcount":10},{"name":"jazz","stationcount":50},
            {"name":"empty","stationcount":0},{"name":"","stationcount":9},{"name":"pop","stationcount":50}]"#;
        let t = parse_filter_list(tags, false, 2).unwrap();
        let labels: Vec<&str> = t.iter().map(|f| f.label.as_str()).collect();
        assert_eq!(labels, ["jazz", "pop"]);
        assert_eq!(t[0].value, "jazz");
        let countries = br#"[{"name":"Norway","iso_3166_1":"NO","stationcount":7},
            {"name":"Nowhere","iso_3166_1":"","stationcount":9}]"#;
        let c = parse_filter_list(countries, true, 10).unwrap();
        assert_eq!(c.len(), 1);
        assert_eq!((c[0].value.as_str(), c[0].label.as_str()), ("NO", "Norway"));
        assert!(parse_filter_list(b"{}", false, 5).is_err());
    }

    #[test]
    fn only_radio_browser_servers_are_taken_from_the_list() {
        let body = br#"[{"ip":"192.0.2.1","name":"de1.api.radio-browser.info"},
            {"ip":"192.0.2.2","name":"evil.example.com"},
            {"ip":"192.0.2.3","name":"fi1.api.radio-browser.info"},
            {"ip":"192.0.2.4","name":"de1.api.radio-browser.info"},
            {"ip":"192.0.2.5","name":"notradio-browser.info"}]"#;
        assert_eq!(
            parse_servers(body),
            [
                "https://de1.api.radio-browser.info",
                "https://fi1.api.radio-browser.info"
            ]
        );
        assert!(parse_servers(b"nope").is_empty());
    }

    #[test]
    fn the_search_path_carries_only_what_was_asked() {
        let q = SearchQuery {
            q: "  bbc  radio\u{7} ".into(),
            limit: 500,
            ..SearchQuery::default()
        }
        .cleaned();
        assert_eq!(q.limit, MAX_SEARCH_LIMIT);
        assert_eq!(
            q.path(),
            "/json/stations/search?hidebroken=true&order=clickcount&reverse=true&limit=50&name=bbc%20%20radio"
        );
        let all = SearchQuery {
            tag: "jazz".into(),
            country: "no".into(),
            language: "Norwegian".into(),
            ..SearchQuery::default()
        }
        .cleaned();
        assert_eq!(all.limit, DEFAULT_LIMIT);
        let p = all.path();
        assert!(p.contains("&tag=jazz&tagExact=true"), "{p}");
        assert!(p.contains("&countrycode=NO"), "{p}");
        assert!(p.contains("&language=norwegian&languageExact=true"), "{p}");
        let named = SearchQuery {
            country: "United Kingdom".into(),
            ..SearchQuery::default()
        }
        .cleaned();
        assert!(
            named
                .path()
                .contains("&country=United%20Kingdom&countryExact=true")
        );
    }

    #[test]
    fn the_cache_key_ignores_case() {
        let a = SearchQuery {
            q: "BBC".into(),
            ..SearchQuery::default()
        }
        .cleaned();
        let b = SearchQuery {
            q: "bbc".into(),
            ..SearchQuery::default()
        }
        .cleaned();
        assert_eq!(a.key(), b.key());
        let c = SearchQuery {
            q: "bbc".into(),
            tag: "pop".into(),
            ..SearchQuery::default()
        }
        .cleaned();
        assert_ne!(a.key(), c.key());
    }

    #[test]
    fn cache_entries_expire_and_the_cache_stays_small() {
        let t0 = Instant::now();
        let mut c: TtlCache<u32> = TtlCache::new(Duration::from_secs(600), 2);
        c.put("a".into(), 1, t0);
        assert_eq!(c.get("a", t0 + Duration::from_secs(599)), Some(1));
        assert_eq!(c.get("a", t0 + Duration::from_secs(600)), None);
        assert_eq!(c.get("b", t0), None);
        c.put("b".into(), 2, t0 + Duration::from_secs(1));
        c.put("c".into(), 3, t0 + Duration::from_secs(2));
        assert_eq!(c.len(), 2, "the oldest entry made room");
        assert_eq!(c.get("a", t0 + Duration::from_secs(2)), None);
        assert_eq!(c.get("c", t0 + Duration::from_secs(2)), Some(3));
        c.put("d".into(), 4, t0 + Duration::from_secs(700));
        assert_eq!(c.len(), 1, "expired entries are dropped first");
        assert!(!c.is_empty());
    }

    #[tokio::test]
    async fn a_request_moves_on_to_the_next_server() {
        let servers: Vec<String> = [
            "https://one.example.com",
            "https://two.example.com",
            "https://three.example.com",
        ]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
        let tried = std::sync::Mutex::new(Vec::new());
        let got = first_ok(&servers, 3, |base| {
            tried.lock().unwrap().push(base.clone());
            async move {
                if base.contains("two") {
                    Ok(7)
                } else {
                    Err("down".to_owned())
                }
            }
        })
        .await;
        assert_eq!(got, Ok(7));
        assert_eq!(tried.lock().unwrap().len(), 2, "the third was not needed");
    }

    #[tokio::test]
    async fn every_server_failing_gives_the_last_reason_and_attempts_are_capped() {
        let servers: Vec<String> = (0..5)
            .map(|i| format!("https://s{i}.example.com"))
            .collect();
        let count = std::sync::atomic::AtomicUsize::new(0);
        let got: Result<u8, String> = first_ok(&servers, ATTEMPTS, |base| {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            async move { Err(format!("{base} is down")) }
        })
        .await;
        assert_eq!(got, Err("https://s2.example.com is down".to_owned()));
        assert_eq!(count.load(std::sync::atomic::Ordering::SeqCst), ATTEMPTS);
        let none: Result<u8, String> = first_ok(&[], 3, |_| async { Ok(1) }).await;
        assert!(none.is_err());
    }

    #[test]
    fn the_server_order_rotates() {
        let l: Vec<String> = ["a", "b", "c"].iter().map(|s| (*s).to_owned()).collect();
        assert_eq!(rotated(&l, 0), ["a", "b", "c"]);
        assert_eq!(rotated(&l, 4), ["b", "c", "a"]);
        assert!(rotated(&[], 3).is_empty());
    }
}
