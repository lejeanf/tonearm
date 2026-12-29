use crate::util::redact;
use std::borrow::Cow;
use std::sync::Arc;
use std::time::Duration;
use tonearm_proto::lidarr::valid_mbid;

use serde_json::Value;

pub(crate) use crate::net::fetch::encode;
use crate::net::{Fetcher, Request};

pub const PACE: Duration = Duration::from_secs(1);
const MAX_JSON: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(15);
const PER_SOURCE: usize = 3;
const MIN_SCORE: u64 = 90;

#[derive(Debug, Clone)]
pub struct SourceUrls {
    pub musicbrainz: String,
    pub caa: String,
    pub fanart: String,
    pub discogs: String,
    pub lastfm: String,
}

impl Default for SourceUrls {
    fn default() -> Self {
        Self {
            musicbrainz: "https://musicbrainz.org".into(),
            caa: "https://coverartarchive.org".into(),
            fanart: "https://webservice.fanart.tv".into(),
            discogs: "https://api.discogs.com".into(),
            lastfm: "https://ws.audioscrobbler.com".into(),
        }
    }
}

#[derive(Clone, Default)]
pub struct Keys {
    pub fanart_tv: Option<String>,
    pub discogs: Option<String>,
    pub lastfm: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub artist: String,
    pub album: String,
    pub mb_release_id: Option<String>,
    pub mb_release_group_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub url: String,
    pub source: Cow<'static, str>,
    pub by_id: bool,
    pub label: String,
}

pub const CAA: &str = "Cover Art Archive";
pub const FANART: &str = "fanart.tv";
pub const DISCOGS: &str = "Discogs";
pub const LASTFM: &str = "Last.fm";

pub struct Sources {
    http: Arc<Fetcher>,
    pub urls: SourceUrls,
    pub custom: Vec<super::custom::CustomSource>,
}

#[derive(Debug, Default)]
pub struct StepResult {
    pub found: Vec<Found>,
    pub notes: Vec<String>,
    pub release_group: Option<String>,
}

impl Sources {
    pub fn new(http: Arc<Fetcher>, urls: SourceUrls) -> Self {
        Self {
            http,
            urls,
            custom: Vec::new(),
        }
    }

    pub fn with_custom(self, custom: Vec<super::custom::CustomSource>) -> Self {
        Self { custom, ..self }
    }

    pub fn image_request(url: &str) -> Request<'_> {
        Request {
            redirects: 5,
            pace: Some(PACE),
            ..Request::image(
                url,
                super::image::KINDS,
                super::image::MAX_INPUT_BYTES,
                Duration::from_secs(30),
            )
        }
    }

    pub async fn fetch_image(&self, url: &str) -> Result<crate::net::Fetched, String> {
        self.http.get(&Self::image_request(url)).await
    }

    pub(crate) async fn json(
        &self,
        url: &str,
        pace: Duration,
        headers: &[(&str, &str)],
    ) -> Result<Value, String> {
        let req = Request {
            redirects: 3,
            pace: Some(pace),
            headers,
            ..Request::json(url, MAX_JSON, TIMEOUT)
        };
        self.http.get_json_patiently(&req).await
    }

    pub async fn by_id(&self, q: &Query) -> StepResult {
        let mut out = StepResult::default();
        let Some(release) = q.mb_release_id.as_deref().filter(|m| valid_mbid(m)) else {
            return out;
        };
        out.found.push(Found {
            url: format!("{}/release/{release}/front-1200", self.urls.caa),
            source: CAA.into(),
            by_id: true,
            label: "MusicBrainz release".into(),
        });
        let group = match q.mb_release_group_id.as_deref().filter(|m| valid_mbid(m)) {
            Some(g) => Some(g.to_owned()),
            None => {
                let url = format!(
                    "{}/ws/2/release/{release}?inc=release-groups&fmt=json",
                    self.urls.musicbrainz
                );
                match self.json(&url, PACE, &[]).await {
                    Ok(v) => v
                        .pointer("/release-group/id")
                        .and_then(Value::as_str)
                        .filter(|g| valid_mbid(g))
                        .map(str::to_owned),
                    Err(e) => {
                        out.notes.push(crate::net::fetch::plain("MusicBrainz", &e));
                        None
                    }
                }
            }
        };
        if let Some(g) = group {
            out.found.push(Found {
                url: format!("{}/release-group/{g}/front-1200", self.urls.caa),
                source: CAA.into(),
                by_id: true,
                label: "MusicBrainz release group".into(),
            });
            out.release_group = Some(g);
        }
        out
    }

    pub async fn by_name(&self, q: &Query) -> StepResult {
        let mut out = StepResult::default();
        if is_placeholder_title(&q.album) {
            out.notes
                .push("No album name to search for: type one, or upload a photo".into());
            return out;
        }
        let mb = format!(
            "{}/ws/2/release-group/?query={}&fmt=json&limit=5",
            self.urls.musicbrainz,
            encode(&lucene(q))
        );
        match self.json(&mb, PACE, &[]).await {
            Ok(v) => {
                let groups = parse_mb_groups(&v, q);
                out.release_group = groups.first().map(|g| g.0.clone());
                out.found.extend(
                    groups
                        .into_iter()
                        .take(PER_SOURCE)
                        .map(|(id, label)| Found {
                            url: format!("{}/release-group/{id}/front-1200", self.urls.caa),
                            source: CAA.into(),
                            by_id: false,
                            label,
                        }),
                );
            }
            Err(e) => out.notes.push(format!("MusicBrainz: {e}")),
        }
        out
    }

    pub async fn keyed(&self, q: &Query, keys: &Keys, release_group: Option<&str>) -> StepResult {
        let mut out = StepResult::default();
        if let Some(key) = keys.fanart_tv.as_deref() {
            match release_group.filter(|g| valid_mbid(g)) {
                Some(g) => {
                    let url = format!(
                        "{}/v3/music/albums/{g}?api_key={}",
                        self.urls.fanart,
                        encode(key)
                    );
                    match self.json(&url, PACE, &[]).await {
                        Ok(v) => out.found.extend(parse_fanart(&v, g)),
                        Err(e) => out.notes.push(format!("fanart.tv: {}", redact(&e, key))),
                    }
                }
                None => out
                    .notes
                    .push("fanart.tv: needs a MusicBrainz match first".into()),
            }
        }
        if let Some(key) = keys.discogs.as_deref() {
            let url = format!(
                "{}/database/search?type=release&artist={}&release_title={}&per_page=5",
                self.urls.discogs,
                encode(&searchable(&q.artist)),
                encode(&searchable(&q.album))
            );
            let auth = format!("Discogs token={key}");
            match self.json(&url, PACE, &[("Authorization", &auth)]).await {
                Ok(v) => out.found.extend(parse_discogs(&v, q)),
                Err(e) => out.notes.push(format!("Discogs: {}", redact(&e, key))),
            }
        }
        if let Some(key) = keys.lastfm.as_deref() {
            let url = format!(
                "{}/2.0/?method=album.getinfo&api_key={}&artist={}&album={}&autocorrect=1&format=json",
                self.urls.lastfm,
                encode(key),
                encode(&searchable(&q.artist)),
                encode(&searchable(&q.album))
            );
            match self.json(&url, PACE, &[]).await {
                Ok(v) => out.found.extend(parse_lastfm(&v)),
                Err(e) => out.notes.push(format!("Last.fm: {}", redact(&e, key))),
            }
        }
        out
    }

    pub async fn custom(&self, q: &Query, min_px: u32) -> StepResult {
        let mut out = StepResult::default();
        for c in &self.custom {
            match self.json(&c.url(q), PACE, &[]).await {
                Ok(v) => out.found.extend(c.parse(&v, q, min_px, PER_SOURCE)),
                Err(e) => out.notes.push(format!("{}: {e}", c.name.trim())),
            }
        }
        out
    }
}

pub(crate) fn lucene_escape(s: &str) -> String {
    s.trim()
        .chars()
        .flat_map(|c| {
            let special = "+-&|!(){}[]^\"~*?:\\/".contains(c);
            special
                .then_some('\\')
                .into_iter()
                .chain(std::iter::once(c))
        })
        .collect()
}

fn lucene(q: &Query) -> String {
    let esc = lucene_escape;
    let (album, artist) = (searchable(&q.album), searchable(&q.artist));
    if artist.is_empty() {
        format!("releasegroup:\"{}\"", esc(&album))
    } else {
        format!(
            "releasegroup:\"{}\" AND artist:\"{}\"",
            esc(&album),
            esc(&artist)
        )
    }
}

const NO_TITLE: [&str; 4] = ["unknownalbum", "unknown", "untitled", "notitle"];

pub fn is_placeholder_title(title: &str) -> bool {
    match fold(title).as_str() {
        "" => says_nothing(title),
        name => NO_TITLE.contains(&name),
    }
}

fn says_nothing(name: &str) -> bool {
    name.chars()
        .all(|c| c.is_whitespace() || "?-_.–—\u{FFFD}".contains(c))
}

pub fn search_title(artist: &str, title: &str) -> String {
    let mut t = title
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    for sep in [" - ", " – "] {
        if let Some((head, rest)) = t.split_once(sep)
            && !fold(artist).is_empty()
            && fold(head) == fold(artist)
            && !rest.trim().is_empty()
        {
            t = rest.trim().to_owned();
        }
    }
    if let Some((head, rest)) = t.split_once(" - ")
        && is_disc_marker(head)
        && !rest.trim().is_empty()
    {
        t = rest.trim().to_owned();
    }
    loop {
        let before = t.clone();
        if let Some(close) = t.chars().last().filter(|c| matches!(c, ')' | ']')) {
            let open = if close == ')' { '(' } else { '[' };
            if let Some(i) = t.rfind(open) {
                let inner = &t[i + 1..t.len() - 1];
                if i > 0 && is_noise(inner) {
                    t = t[..i].trim_end().to_owned();
                }
            }
        }
        let words: Vec<&str> = t.split(' ').collect();
        for n in [2usize, 1] {
            if words.len() > n && is_noise_word(&words[words.len() - n..].join(" ")) {
                t = words[..words.len() - n].join(" ");
                break;
            }
        }
        if let Some(rest) = t.strip_prefix('(')
            && let Some((year, rest)) = rest.split_once(')')
            && is_year(year)
            && !rest.trim().is_empty()
        {
            t = rest.trim().to_owned();
        }
        t = t
            .trim_end_matches(|c: char| c == '-' || c == '–' || c == ',' || c.is_whitespace())
            .to_owned();
        if t == before {
            break;
        }
    }
    if fold(&t).is_empty() {
        title.trim().to_owned()
    } else {
        t
    }
}

pub fn search_names(artist: &str, title: &str) -> (String, String) {
    let (artist, title) = (&unswapped(artist), &unswapped(title));
    if matches!(
        fold(artist).as_str(),
        "soundtrack" | "ost" | "bandeoriginale"
    ) {
        return (String::new(), search_title("", title));
    }
    let unknown = match fold(artist).as_str() {
        "" => says_nothing(artist),
        name => matches!(name, "unknownartist" | "unknown"),
    };
    if unknown {
        for sep in [" - ", " – "] {
            if let Some((head, rest)) = title.split_once(sep)
                && !fold(head).is_empty()
                && !fold(rest).is_empty()
            {
                let head = head.replace('_', " ");
                let head = head.split_whitespace().collect::<Vec<_>>().join(" ");
                let album = search_title(&head, rest.trim());
                return (head, album);
            }
        }
        return (String::new(), search_title("", title));
    }
    (artist.trim().to_owned(), search_title(artist, title))
}

fn unswapped(s: &str) -> String {
    let swapped = |c: char| {
        let c = c as u32;
        c & 0xFF == 0 && (0x20..=0xFF).contains(&(c >> 8)) && c >> 8 != 0x7F
    };
    if !s.is_empty() && s.chars().all(swapped) {
        s.chars()
            .map(|c| char::from(((c as u32) >> 8) as u8))
            .collect()
    } else {
        s.to_owned()
    }
}

fn is_year(s: &str) -> bool {
    let s = s.trim();
    s.len() == 4
        && s.bytes().all(|b| b.is_ascii_digit())
        && (s.starts_with("19") || s.starts_with("20"))
}

fn is_disc_marker(s: &str) -> bool {
    let f = fold(s);
    ["cd", "disc", "disk"].iter().any(|p| {
        f.strip_prefix(p)
            .is_some_and(|n| n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

const NOISE_WORDS: [&str; 18] = [
    "web",
    "cds",
    "flac",
    "mp3",
    "320",
    "v0",
    "ep",
    "ost",
    "soundtrack",
    "promo",
    "single",
    "vinyl",
    "lp",
    "cdq",
    "hd",
    "hires",
    "explicit",
    "lossless",
];

fn is_noise_word(s: &str) -> bool {
    const FORMATS: [&str; 10] = [
        "web", "flac", "mp3", "320", "v0", "cdq", "hires", "lossless", "ep", "ost",
    ];
    is_disc_marker(s) || FORMATS.contains(&fold(s).as_str())
}

fn is_noise(s: &str) -> bool {
    const PARTS: [&str; 9] = [
        "edition", "remaster", "bonus", "kbps", "promo", "deluxe", "version", "release", "limited",
    ];
    let f = fold(s);
    if f.is_empty() {
        return s.trim().is_empty();
    }
    if is_year(s)
        || is_disc_marker(s)
        || NOISE_WORDS.contains(&f.as_str())
        || PARTS.iter().any(|p| f.contains(p))
    {
        return true;
    }
    let format_words = s
        .split(|c: char| c.is_whitespace() || c == ',' || c == '-' || c == '/')
        .map(fold)
        .filter(|w| !w.is_empty())
        .all(|w| NOISE_WORDS.contains(&w.as_str()) || w.bytes().all(|b| b.is_ascii_digit()));
    let t = s.trim().replace('-', "");
    let letters = t.bytes().take_while(u8::is_ascii_uppercase).count();
    let catalog =
        letters >= 2 && t.len() > letters && t[letters..].bytes().all(|b| b.is_ascii_digit());
    format_words || catalog
}

pub fn fold(s: &str) -> String {
    s.chars()
        .flat_map(char::to_lowercase)
        .map(|c| match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'ç' => 'c',
            'è' | 'é' | 'ê' | 'ë' => 'e',
            'ì' | 'í' | 'î' | 'ï' => 'i',
            'ñ' => 'n',
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
            'ù' | 'ú' | 'û' | 'ü' => 'u',
            'ý' | 'ÿ' => 'y',
            c => c,
        })
        .filter(|c| c.is_alphanumeric())
        .collect()
}

pub fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (fold_keeping_unknown(a), fold_keeping_unknown(b));
    if a.is_empty() || b.is_empty() {
        return a == b;
    }
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let same = |x: &char, y: &char| x == y || *x == UNKNOWN || *y == UNKNOWN;
    let prefix = short.iter().zip(long.iter()).all(|(x, y)| same(x, y));
    prefix && (short.len() == long.len() || short.len() >= 4)
}

const UNKNOWN: char = '\u{FFFD}';

fn fold_keeping_unknown(s: &str) -> Vec<char> {
    s.split(UNKNOWN)
        .map(|part| fold(part).chars().collect::<Vec<_>>())
        .collect::<Vec<_>>()
        .join(&UNKNOWN)
}

pub fn searchable(s: &str) -> String {
    let words: Vec<&str> = s
        .split_whitespace()
        .filter(|w| !w.contains(UNKNOWN))
        .collect();
    if words.is_empty() {
        s.replace(UNKNOWN, " ")
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        words.join(" ")
    }
}

pub(crate) fn matches(q: &Query, artist: &str, album: &str) -> bool {
    same_name(&q.album, album) && (q.artist.trim().is_empty() || same_name(&q.artist, artist))
}

pub(crate) fn web_url(u: &str) -> bool {
    u.starts_with("https://") || u.starts_with("http://")
}

pub(crate) fn s<'a>(v: &'a Value, p: &str) -> &'a str {
    v.pointer(p).and_then(Value::as_str).unwrap_or_default()
}

pub(crate) fn label(artist: &str, album: &str, year: &str) -> String {
    let mut l = match (artist.is_empty(), album.is_empty()) {
        (false, false) => format!("{artist} – {album}"),
        (true, _) => album.to_owned(),
        (false, true) => artist.to_owned(),
    };
    let year: String = year.chars().take(4).collect();
    if year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()) {
        l.push_str(&format!(" ({year})"));
    }
    l.chars().take(120).collect()
}

pub fn exact(q: &Query, album: &str) -> bool {
    fold(&q.album) == fold(album)
}

pub fn parse_mb_groups(v: &Value, q: &Query) -> Vec<(String, String)> {
    let Some(groups) = v.get("release-groups").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut good: Vec<&Value> = groups
        .iter()
        .filter(|g| g.get("score").and_then(Value::as_u64).unwrap_or(0) >= MIN_SCORE)
        .filter(|g| matches(q, s(g, "/artist-credit/0/name"), s(g, "/title")))
        .collect();
    good.sort_by_key(|g| !exact(q, s(g, "/title")));
    good.into_iter()
        .filter_map(|g| {
            let id = s(g, "/id");
            valid_mbid(id).then(|| {
                (
                    id.to_owned(),
                    label(
                        s(g, "/artist-credit/0/name"),
                        s(g, "/title"),
                        s(g, "/first-release-date"),
                    ),
                )
            })
        })
        .collect()
}

pub fn parse_fanart(v: &Value, group: &str) -> Vec<Found> {
    let covers = v
        .get("albums")
        .and_then(|a| a.get(group))
        .and_then(|a| a.get("albumcover"))
        .and_then(Value::as_array);
    covers
        .into_iter()
        .flatten()
        .filter_map(|c| {
            let url = s(c, "/url");
            web_url(url).then(|| Found {
                url: url.to_owned(),
                source: FANART.into(),
                by_id: false,
                label: String::new(),
            })
        })
        .take(PER_SOURCE)
        .collect()
}

pub fn parse_discogs(v: &Value, q: &Query) -> Vec<Found> {
    let Some(results) = v.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    results
        .iter()
        .filter(|r| {
            let title = s(r, "/title");
            let (artist, album) = title.split_once(" - ").unwrap_or(("", title));
            matches(q, artist, album)
        })
        .filter_map(|r| {
            let url = s(r, "/cover_image");
            (web_url(url) && !url.ends_with(".gif")).then(|| Found {
                url: url.to_owned(),
                source: DISCOGS.into(),
                by_id: false,
                label: label("", s(r, "/title"), s(r, "/year")),
            })
        })
        .take(PER_SOURCE)
        .collect()
}

pub fn parse_lastfm(v: &Value) -> Vec<Found> {
    let Some(images) = v.pointer("/album/image").and_then(Value::as_array) else {
        return Vec::new();
    };
    let pick = ["mega", "extralarge", "large"]
        .into_iter()
        .find_map(|size| {
            images
                .iter()
                .find(|i| s(i, "/size") == size && web_url(s(i, "/#text")))
        });
    pick.map(|i| Found {
        url: s(i, "/#text").to_owned(),
        source: LASTFM.into(),
        by_id: false,
        label: label(s(v, "/album/artist"), s(v, "/album/name"), ""),
    })
    .into_iter()
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn q(artist: &str, album: &str) -> Query {
        Query {
            artist: artist.into(),
            album: album.into(),
            ..Query::default()
        }
    }

    const MBID: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

    #[test]
    fn names_match_loosely_but_not_too_loosely() {
        assert!(same_name("OK Computer", "ok computer"));
        assert!(same_name("OK Computer", "OK Computer (Remastered)"));
        assert!(same_name("Björk", "Bjork"));
        assert!(same_name("AC/DC", "ACDC"));
        assert!(!same_name("OK", "OK Computer"));
        assert!(!same_name("Kid A", "Amnesiac"));
    }

    #[test]
    fn folder_style_titles_are_cleaned_for_searching() {
        let t = |title: &str| search_title("Artist", title);
        assert_eq!(t("Live (Special Collector's Edition) CD1"), "Live");
        assert_eq!(t("Hullabaloo Soundtrack (CD1)"), "Hullabaloo Soundtrack");
        assert_eq!(
            t("Murmurs of Earth: The Voyager Record (disc 2)"),
            "Murmurs of Earth: The Voyager Record"
        );
        assert_eq!(t("Who's Next (Deluxe Edition)  Disc 1"), "Who's Next");
        assert_eq!(t("Movement [Collector's Edition] Disc 1"), "Movement");
        assert_eq!(
            t("The Darjeeling Limited [SOUNDTRACK]"),
            "The Darjeeling Limited"
        );
        assert_eq!(t("Wood & Wine EP [GPM258] WEB"), "Wood & Wine");
        assert_eq!(t("Licensed To I'll (1986)"), "Licensed To I'll");
        assert_eq!(t("CD7 - Name"), "Name");
        assert_eq!(t("Artist - (2003) Something Wrong"), "Something Wrong");
        assert_eq!(t("Kid A [Flac 16-44]"), "Kid A");
        assert_eq!(t("The Bridge CD"), "The Bridge");
        assert_eq!(
            t("Ethiopiques, Vol. 13_Ethiopian Groove"),
            "Ethiopiques, Vol. 13 Ethiopian Groove"
        );
        assert_eq!(t("Street Bangerz Vol. 3"), "Street Bangerz Vol. 3");
        assert_eq!(t("Blade Runner 2049"), "Blade Runner 2049");
        assert_eq!(
            t("Galore (The Singles 1987-1997)"),
            "Galore (The Singles 1987-1997)"
        );
        assert_eq!(
            t("IV (Die Schwarze) (Neu gemischt)"),
            "IV (Die Schwarze) (Neu gemischt)"
        );
        assert_eq!(t("1999"), "1999");
        assert_eq!(t("(1997)"), "(1997)");
        assert_eq!(t("CD1"), "CD1");
        assert_eq!(
            search_names("Unknown artist", "Nicolas Jaar - Cenizas"),
            ("Nicolas Jaar".to_owned(), "Cenizas".to_owned())
        );
        assert_eq!(
            search_names("Unknown artist", "Nicolas__Jaar - Nymphs"),
            ("Nicolas Jaar".to_owned(), "Nymphs".to_owned())
        );
        assert_eq!(
            search_names("Unknown artist", "NicolasJaar"),
            (String::new(), "NicolasJaar".to_owned())
        );
        assert_eq!(
            search_names("Air", "Moon Safari - Remixes"),
            ("Air".to_owned(), "Moon Safari - Remixes".to_owned())
        );
        assert_eq!(t("In The Mood For Love OST"), "In The Mood For Love");
        assert_eq!(t("Stillmatic [Limited]"), "Stillmatic");
        assert_eq!(t("Just For College (CDS)"), "Just For College");
        assert_eq!(
            search_names("Soundtrack", "Eternal Sunshine Of The Spotless Mind"),
            (
                String::new(),
                "Eternal Sunshine Of The Spotless Mind".to_owned()
            )
        );
        assert_eq!(
            search_names(
                "䐀甀昀昀礀",
                "吀栀攀\u{2000}䈀漀愀琀\u{2000}吀栀愀琀\u{2000}刀漀挀欀攀搀"
            ),
            ("Duffy".to_owned(), "The Boat That Rocked".to_owned())
        );
        assert_eq!(unswapped("Björk"), "Björk");
        assert_eq!(unswapped("東京"), "東京");
        assert!(is_placeholder_title("Unknown Album"));
        assert!(is_placeholder_title("  "));
        for nothing in ["???", "-", "___", "..."] {
            assert!(is_placeholder_title(nothing), "{nothing}");
        }
        for signs in ["+", "( )", "!!!", "\u{f7}", "="] {
            assert!(!is_placeholder_title(signs), "{signs} is a title");
        }
        assert!(!is_placeholder_title("Unknown Pleasures"));
    }

    #[test]
    fn undecodable_characters_match_any_letter() {
        assert!(same_name("Robots Apr\u{FFFD}s Tout", "Robots Après Tout"));
        assert!(same_name("Bj\u{FFFD}rk", "Björk"));
        assert!(!same_name("Robots Apr\u{FFFD}s Tout", "Robots Avant Tout"));
        assert_eq!(searchable("Robots Apr\u{FFFD}s Tout"), "Robots Tout");
        assert_eq!(searchable("\u{FFFD}t\u{FFFD}"), "t");
        let query = lucene(&q("Bj\u{FFFD}rk", "Homogenic"));
        assert!(!query.contains('\u{FFFD}'), "{query}");
    }

    #[test]
    fn the_musicbrainz_query_escapes_its_syntax() {
        assert_eq!(
            lucene(&q("AC/DC", "High \"Voltage\"")),
            "releasegroup:\"High \\\"Voltage\\\"\" AND artist:\"AC\\/DC\""
        );
        assert_eq!(lucene(&q("", "Album")), "releasegroup:\"Album\"");
    }

    #[test]
    fn musicbrainz_groups_keep_good_scores_only() {
        let v = json!({"release-groups": [
            {"id": MBID, "score": 100, "title": "Album", "first-release-date": "1997-05-21",
             "artist-credit": [{"name": "Artist"}]},
            {"id": "11111111-2222-3333-4444-555555555555", "score": 60, "title": "Other"},
            {"id": "not-an-id", "score": 100, "title": "Bad"}
        ]});
        assert_eq!(
            parse_mb_groups(&v, &q("Artist", "Album")),
            vec![(MBID.to_owned(), "Artist – Album (1997)".to_owned())]
        );
        assert!(parse_mb_groups(&json!({"error": "x"}), &q("A", "B")).is_empty());
        let loose = json!({"release-groups": [
            {"id": MBID, "score": 100, "title": "Re-Album", "artist-credit": [{"name": "Artist"}]}
        ]});
        assert!(parse_mb_groups(&loose, &q("Artist", "Album")).is_empty());
    }

    #[test]
    fn keyed_sources_are_parsed() {
        let fan = json!({"albums": {MBID: {"albumcover": [{"url": "https://assets.example.com/a.jpg"}]}}});
        assert_eq!(parse_fanart(&fan, MBID).len(), 1);
        assert!(parse_fanart(&fan, "other").is_empty());
        let dg = json!({"results": [
            {"title": "Artist - Album", "cover_image": "https://i.example.com/c.jpeg", "year": "1999"},
            {"title": "Artist - Album", "cover_image": "https://s.example.com/spacer.gif"},
            {"title": "Artist - Nope", "cover_image": "https://i.example.com/n.jpeg"}
        ]});
        let found = parse_discogs(&dg, &q("Artist", "Album"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].label, "Artist - Album (1999)");
        let lf = json!({"album": {"name": "Album", "artist": "Artist", "image": [
            {"#text": "https://lastfm.example.com/s.png", "size": "small"},
            {"#text": "https://lastfm.example.com/xl.png", "size": "extralarge"},
            {"#text": "", "size": "mega"}
        ]}});
        assert_eq!(
            parse_lastfm(&lf)[0].url,
            "https://lastfm.example.com/xl.png"
        );
        assert!(parse_lastfm(&json!({"error": 6, "message": "Album not found"})).is_empty());
    }

    #[test]
    fn keys_never_show_in_notes() {
        assert_eq!(
            redact("bad key abc123 refused", "abc123"),
            "bad key … refused"
        );
    }

    #[tokio::test]
    async fn the_answer_of_a_source_is_handed_on_as_it_came() {
        let fake =
            crate::testing::FakeHttp::serve(|_, _| (200, r#"{"id":"kept"}"#.to_owned())).await;
        let sources = Sources::new(Fetcher::new(Some(fake.addr)), SourceUrls::default());
        let got = sources
            .json("http://musicbrainz.org/ws/2/release/x", Duration::ZERO, &[])
            .await;
        assert_eq!(got, Ok(json!({"id": "kept"})));
    }
}
