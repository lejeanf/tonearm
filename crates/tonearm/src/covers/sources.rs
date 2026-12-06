//! The online sources (PLAN › Missing covers), each an isolated adapter: it builds its
//! request, and a pure function turns the answer into image addresses. A source that fails is
//! skipped with a note; the next one is tried.
//!
//! 1. **By ID:** the Cover Art Archive for the album's MusicBrainz release, then its release
//!    group.
//! 2. **By name:** MusicBrainz release groups (then the Cover Art Archive), Deezer, the iTunes
//!    Search API. No key needed.
//! 3. **With a key** (only when one is set): fanart.tv, Discogs, Last.fm.
//!
//! All of them go through the guarded client ([`crate::net::fetch`]) with pacing per host:
//! one request per second at most ([`PACE`]), more for iTunes, whose documented limit is
//! about 20 calls a minute. The client name is generic; keys never appear in errors or logs.

use std::sync::Arc;
use std::time::Duration;

use serde_json::Value;

use crate::net::fetch::encode;
use crate::net::{Fetcher, Request};

/// At most one request per second to each host.
pub const PACE: Duration = Duration::from_secs(1);
/// iTunes asks for about 20 calls a minute.
const ITUNES_PACE: Duration = Duration::from_secs(3);
/// Largest API answer read.
const MAX_JSON: usize = 2 * 1024 * 1024;
/// One API call, all included.
const TIMEOUT: Duration = Duration::from_secs(15);
/// Candidates taken from one source.
const PER_SOURCE: usize = 3;
/// Wait before the one retry of an API call that was told to slow down.
const RETRY_AFTER: Duration = Duration::from_secs(2);
/// MusicBrainz search score below which a match is ignored.
const MIN_SCORE: u64 = 90;

/// Where each source answers (the real addresses; tests point them at a fake server).
#[derive(Debug, Clone)]
pub struct SourceUrls {
    pub musicbrainz: String,
    pub caa: String,
    pub deezer: String,
    pub itunes: String,
    pub fanart: String,
    pub discogs: String,
    pub lastfm: String,
}

impl Default for SourceUrls {
    fn default() -> Self {
        Self {
            musicbrainz: "https://musicbrainz.org".into(),
            caa: "https://coverartarchive.org".into(),
            deezer: "https://api.deezer.com".into(),
            itunes: "https://itunes.apple.com".into(),
            fanart: "https://webservice.fanart.tv".into(),
            discogs: "https://api.discogs.com".into(),
            lastfm: "https://ws.audioscrobbler.com".into(),
        }
    }
}

/// The optional keys (from the secrets).
#[derive(Clone, Default)]
pub struct Keys {
    pub fanart_tv: Option<String>,
    pub discogs: Option<String>,
    pub lastfm: Option<String>,
}

/// What to look for.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Query {
    pub artist: String,
    pub album: String,
    pub mb_release_id: Option<String>,
    pub mb_release_group_id: Option<String>,
}

/// An image address a source offered.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub url: String,
    pub source: &'static str,
    pub by_id: bool,
    pub label: String,
}

pub const CAA: &str = "Cover Art Archive";
pub const DEEZER: &str = "Deezer";
pub const ITUNES: &str = "iTunes";
pub const FANART: &str = "fanart.tv";
pub const DISCOGS: &str = "Discogs";
pub const LASTFM: &str = "Last.fm";

/// The sources, sharing one client.
pub struct Sources {
    http: Arc<Fetcher>,
    pub urls: SourceUrls,
}

/// What a step found, and what went wrong on the way (for the user).
#[derive(Debug, Default)]
pub struct StepResult {
    pub found: Vec<Found>,
    pub notes: Vec<String>,
    /// A release group learnt on the way (for fanart.tv in step 3).
    pub release_group: Option<String>,
}

impl Sources {
    pub fn new(http: Arc<Fetcher>, urls: SourceUrls) -> Self {
        Self { http, urls }
    }

    /// The image fetch used for every candidate: paced, redirects followed (the Cover Art
    /// Archive redirects to the Internet Archive), JPEG, PNG and WebP only.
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

    async fn json(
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
        let fetched = match self.http.get(&req).await {
            // "Slow down" (MusicBrainz answers 503 when its rate limit is hit): once more,
            // after a pause. The pacing already booked the next slot.
            Err(e) if e.contains(" 503 ") || e.contains(" 429 ") => {
                tokio::time::sleep(RETRY_AFTER).await;
                self.http.get(&req).await?
            }
            other => other?,
        };
        serde_json::from_slice(&fetched.body).map_err(|_| "the answer is not valid JSON".to_owned())
    }

    /// Step 1: the Cover Art Archive by MusicBrainz id. The front of the release comes first,
    /// its release group second; both are only addresses until the images are fetched.
    pub async fn by_id(&self, q: &Query) -> StepResult {
        let mut out = StepResult::default();
        let Some(release) = q.mb_release_id.as_deref().filter(|m| is_mbid(m)) else {
            return out;
        };
        out.found.push(Found {
            url: format!("{}/release/{release}/front-1200", self.urls.caa),
            source: CAA,
            by_id: true,
            label: "MusicBrainz release".into(),
        });
        let group = match q.mb_release_group_id.as_deref().filter(|m| is_mbid(m)) {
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
                        .filter(|g| is_mbid(g))
                        .map(str::to_owned),
                    Err(e) => {
                        out.notes.push(format!("MusicBrainz: {e}"));
                        None
                    }
                }
            }
        };
        if let Some(g) = group {
            out.found.push(Found {
                url: format!("{}/release-group/{g}/front-1200", self.urls.caa),
                source: CAA,
                by_id: true,
                label: "MusicBrainz release group".into(),
            });
            out.release_group = Some(g);
        }
        out
    }

    /// Step 2: MusicBrainz, Deezer and iTunes by artist and album name.
    pub async fn by_name(&self, q: &Query) -> StepResult {
        let mut out = StepResult::default();
        if q.album.trim().is_empty() {
            out.notes.push("No album name to search for".into());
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
                            source: CAA,
                            by_id: false,
                            label,
                        }),
                );
            }
            Err(e) => out.notes.push(format!("MusicBrainz: {e}")),
        }
        let dz_query = if q.artist.trim().is_empty() {
            format!("album:\"{}\"", q.album.trim())
        } else {
            format!(
                "artist:\"{}\" album:\"{}\"",
                q.artist.trim(),
                q.album.trim()
            )
        };
        let dz = format!(
            "{}/search/album?q={}&limit=10",
            self.urls.deezer,
            encode(&dz_query)
        );
        match self.json(&dz, PACE, &[]).await {
            Ok(v) => out.found.extend(parse_deezer(&v, q)),
            Err(e) => out.notes.push(format!("Deezer: {e}")),
        }
        let term = format!("{} {}", q.artist.trim(), q.album.trim());
        let it = format!(
            "{}/search?term={}&media=music&entity=album&limit=10",
            self.urls.itunes,
            encode(term.trim())
        );
        match self.json(&it, ITUNES_PACE, &[]).await {
            Ok(v) => out.found.extend(parse_itunes(&v, q)),
            Err(e) => out.notes.push(format!("iTunes: {e}")),
        }
        out
    }

    /// Step 3: the sources that need a key, each only when its key is set.
    pub async fn keyed(&self, q: &Query, keys: &Keys, release_group: Option<&str>) -> StepResult {
        let mut out = StepResult::default();
        if let Some(key) = keys.fanart_tv.as_deref() {
            match release_group.filter(|g| is_mbid(g)) {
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
                encode(q.artist.trim()),
                encode(q.album.trim())
            );
            // The token goes in a header, not in the address.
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
                encode(q.artist.trim()),
                encode(q.album.trim())
            );
            match self.json(&url, PACE, &[]).await {
                Ok(v) => out.found.extend(parse_lastfm(&v)),
                Err(e) => out.notes.push(format!("Last.fm: {}", redact(&e, key))),
            }
        }
        out
    }
}

/// An error text never carries a key, even if a server echoed it.
fn redact(text: &str, key: &str) -> String {
    if key.is_empty() {
        text.to_owned()
    } else {
        text.replace(key, "…")
    }
}

/// A MusicBrainz id: 36 characters, lowercase hex and dashes in the 8-4-4-4-12 pattern.
pub fn is_mbid(s: &str) -> bool {
    let parts: Vec<&str> = s.split('-').collect();
    parts.len() == 5
        && parts
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(p, n)| p.len() == n && p.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// A Lucene query for MusicBrainz: quoted phrases, with the query syntax escaped.
fn lucene(q: &Query) -> String {
    let esc = |s: &str| {
        s.trim()
            .chars()
            .flat_map(|c| {
                let special = "+-&|!(){}[]^\"~*?:\\/".contains(c);
                special
                    .then_some('\\')
                    .into_iter()
                    .chain(std::iter::once(c))
            })
            .collect::<String>()
    };
    if q.artist.trim().is_empty() {
        format!("releasegroup:\"{}\"", esc(&q.album))
    } else {
        format!(
            "releasegroup:\"{}\" AND artist:\"{}\"",
            esc(&q.album),
            esc(&q.artist)
        )
    }
}

/// Lowercase letters and digits only, common accents folded: for loose matching.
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

/// Whether two names are the same album or artist, loosely ("OK Computer" and "OK Computer
/// (Remastered)" are; "OK" and "OK Computer" are not, unless the short one is long enough).
pub fn same_name(a: &str, b: &str) -> bool {
    let (a, b) = (fold(a), fold(b));
    if a.is_empty() || b.is_empty() {
        return a == b;
    }
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    short == long || (short.len() >= 4 && long.starts_with(short.as_str()))
}

fn matches(q: &Query, artist: &str, album: &str) -> bool {
    same_name(&q.album, album) && (q.artist.trim().is_empty() || same_name(&q.artist, artist))
}

/// An image address a source answered with: `https` in practice; `http` is accepted too
/// (the fetch goes through the same guard either way).
fn web_url(u: &str) -> bool {
    u.starts_with("https://") || u.starts_with("http://")
}

fn s<'a>(v: &'a Value, p: &str) -> &'a str {
    v.pointer(p).and_then(Value::as_str).unwrap_or_default()
}

fn label(artist: &str, album: &str, year: &str) -> String {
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

/// The result's album title is the one asked for, not a deluxe or live variant.
pub fn exact(q: &Query, album: &str) -> bool {
    fold(&q.album) == fold(album)
}

/// `(release group id, label)` of the good matches, best first. MusicBrainz scores are
/// generous ("Re-Discovery" scores 100 for "Discovery"), so the names are checked too.
pub fn parse_mb_groups(v: &Value, q: &Query) -> Vec<(String, String)> {
    let Some(groups) = v.get("release-groups").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut good: Vec<&Value> = groups
        .iter()
        .filter(|g| g.get("score").and_then(Value::as_u64).unwrap_or(0) >= MIN_SCORE)
        .filter(|g| matches(q, s(g, "/artist-credit/0/name"), s(g, "/title")))
        .collect();
    // Exact titles first; the order MusicBrainz gave otherwise.
    good.sort_by_key(|g| !exact(q, s(g, "/title")));
    good.into_iter()
        .filter_map(|g| {
            let id = s(g, "/id");
            is_mbid(id).then(|| {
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

pub fn parse_deezer(v: &Value, q: &Query) -> Vec<Found> {
    let Some(data) = v.get("data").and_then(Value::as_array) else {
        return Vec::new();
    };
    data.iter()
        .filter(|a| matches(q, s(a, "/artist/name"), s(a, "/title")))
        .filter_map(|a| {
            let url = [s(a, "/cover_xl"), s(a, "/cover_big")]
                .into_iter()
                .find(|u| web_url(u))?;
            Some(Found {
                url: url.to_owned(),
                source: DEEZER,
                by_id: false,
                label: label(s(a, "/artist/name"), s(a, "/title"), ""),
            })
        })
        .take(PER_SOURCE)
        .collect()
}

pub fn parse_itunes(v: &Value, q: &Query) -> Vec<Found> {
    let Some(results) = v.get("results").and_then(Value::as_array) else {
        return Vec::new();
    };
    results
        .iter()
        .filter(|r| matches(q, s(r, "/artistName"), s(r, "/collectionName")))
        .filter_map(|r| {
            let small = s(r, "/artworkUrl100");
            // The artwork address carries its size; a bigger one is served on request.
            let big = small.replace("/100x100bb.", "/1200x1200bb.");
            web_url(&big).then(|| Found {
                url: big,
                source: ITUNES,
                by_id: false,
                label: label(
                    s(r, "/artistName"),
                    s(r, "/collectionName"),
                    s(r, "/releaseDate"),
                ),
            })
        })
        .take(PER_SOURCE)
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
                source: FANART,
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
            // Discogs titles read "Artist - Album".
            let title = s(r, "/title");
            let (artist, album) = title.split_once(" - ").unwrap_or(("", title));
            matches(q, artist, album)
        })
        .filter_map(|r| {
            let url = s(r, "/cover_image");
            // A placeholder ("spacer.gif") is not a cover.
            (web_url(url) && !url.ends_with(".gif")).then(|| Found {
                url: url.to_owned(),
                source: DISCOGS,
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
        source: LASTFM,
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
    fn mbids_are_checked_before_use() {
        assert!(is_mbid(MBID));
        assert!(!is_mbid("0f5a2f3c-1b2a-4c3d-9e8f-0123456789a"));
        assert!(!is_mbid("../../etc/passwd"));
        assert!(!is_mbid("0f5a2f3c-1b2a-4c3d-9e8f-0123456789ag"));
    }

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
        // A good score with another title (MusicBrainz is generous) is dropped.
        let loose = json!({"release-groups": [
            {"id": MBID, "score": 100, "title": "Re-Album", "artist-credit": [{"name": "Artist"}]}
        ]});
        assert!(parse_mb_groups(&loose, &q("Artist", "Album")).is_empty());
    }

    #[test]
    fn deezer_and_itunes_answers_become_matching_https_images() {
        let dz = json!({"data": [
            {"title": "Album", "artist": {"name": "Artist"},
             "cover_xl": "https://cdn.example.com/xl.jpg", "cover_big": "https://cdn.example.com/b.jpg"},
            {"title": "Unrelated", "artist": {"name": "Artist"}, "cover_xl": "https://cdn.example.com/u.jpg"},
            {"title": "Album", "artist": {"name": "Artist"}, "cover_xl": "javascript:alert(1)"}
        ]});
        let found = parse_deezer(&dz, &q("Artist", "Album"));
        assert_eq!(found.len(), 1);
        assert_eq!(found[0].url, "https://cdn.example.com/xl.jpg");
        let it = json!({"results": [
            {"collectionName": "Album (Deluxe Edition)", "artistName": "Artist",
             "artworkUrl100": "https://is1.example.com/image/100x100bb.jpg", "releaseDate": "2001-01-01T08:00:00Z"},
            {"collectionName": "Album", "artistName": "Someone Else",
             "artworkUrl100": "https://is1.example.com/other/100x100bb.jpg"}
        ]});
        let found = parse_itunes(&it, &q("Artist", "Album"));
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].url,
            "https://is1.example.com/image/1200x1200bb.jpg"
        );
        assert_eq!(found[0].label, "Artist – Album (Deluxe Edition) (2001)");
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
}
