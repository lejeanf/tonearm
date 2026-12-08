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
        let fetched = match self.http.get(&req).await {
            // "Slow down" (MusicBrainz answers 503 when its rate limit is hit): once more,
            // after a pause. The pacing already booked the next slot.
            Err(e) if matches!(crate::net::status_in(&e), Some(503 | 429)) => {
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
                            source: CAA,
                            by_id: false,
                            label,
                        }),
                );
            }
            Err(e) => out.notes.push(format!("MusicBrainz: {e}")),
        }
        let (album, artist) = (searchable(&q.album), searchable(&q.artist));
        let dz_query = if artist.is_empty() {
            format!("album:\"{album}\"")
        } else {
            format!("artist:\"{artist}\" album:\"{album}\"")
        };
        let dz = format!(
            "{}/search/album?q={}&limit=10",
            self.urls.deezer,
            encode(&dz_query)
        );
        let mut deezer = match self.json(&dz, PACE, &[]).await {
            Ok(v) => parse_deezer(&v, q),
            Err(e) => {
                out.notes.push(format!("Deezer: {e}"));
                Vec::new()
            }
        };
        // Deezer's fielded search misses some albums its plain search finds (seen on a real
        // library: a self-titled album, "Recondite – Hinterland"); the names are still checked.
        if deezer.is_empty() && !artist.is_empty() {
            let plain = format!(
                "{}/search/album?q={}&limit=10",
                self.urls.deezer,
                encode(&format!("{artist} {album}"))
            );
            if let Ok(v) = self.json(&plain, PACE, &[]).await {
                deezer = parse_deezer(&v, q);
            }
        }
        out.found.extend(deezer);
        let term = format!("{artist} {album}");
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
                encode(&searchable(&q.artist)),
                encode(&searchable(&q.album))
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

/// `s` with MusicBrainz's query syntax escaped, for use inside a quoted phrase.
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

/// A Lucene query for MusicBrainz: quoted phrases, with the query syntax escaped.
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

/// Album titles that say there is no title.
const NO_TITLE: [&str; 4] = ["unknownalbum", "unknown", "untitled", "notitle"];

/// Whether a title is a placeholder a tagger wrote ("Unknown Album"): nothing to search for.
pub fn is_placeholder_title(title: &str) -> bool {
    let f = fold(title);
    f.is_empty() || NO_TITLE.contains(&f.as_str())
}

/// The words of a folder-style title that no source has in its album names: the disc of a
/// set, the format, the year, an edition. "Live (Special Edition) CD1" → "Live",
/// "Who's Next (Deluxe Edition)  Disc 1" → "Who's Next", "Bang Gang - (2003) Something Wrong"
/// → "Something Wrong" (with artist "Bang Gang"). The title is kept whole when cleaning would
/// leave nothing.
pub fn search_title(artist: &str, title: &str) -> String {
    let mut t = title
        .replace('_', " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    // "Artist - Album": the artist is not part of the album's name.
    for sep in [" - ", " – "] {
        if let Some((head, rest)) = t.split_once(sep)
            && !fold(artist).is_empty()
            && fold(head) == fold(artist)
            && !rest.trim().is_empty()
        {
            t = rest.trim().to_owned();
        }
    }
    // "CD7 - Name": a disc number in front.
    if let Some((head, rest)) = t.split_once(" - ")
        && is_disc_marker(head)
        && !rest.trim().is_empty()
    {
        t = rest.trim().to_owned();
    }
    loop {
        let before = t.clone();
        // A trailing "(…)" or "[…]" that is noise.
        if let Some(close) = t.chars().last().filter(|c| matches!(c, ')' | ']')) {
            let open = if close == ')' { '(' } else { '[' };
            if let Some(i) = t.rfind(open) {
                let inner = &t[i + 1..t.len() - 1];
                if i > 0 && is_noise(inner) {
                    t = t[..i].trim_end().to_owned();
                }
            }
        }
        // A trailing bare marker: "CD1", "Disc 2", "WEB".
        let words: Vec<&str> = t.split(' ').collect();
        for n in [2usize, 1] {
            if words.len() > n && is_noise_word(&words[words.len() - n..].join(" ")) {
                t = words[..words.len() - n].join(" ");
                break;
            }
        }
        // A leading "(2003) ".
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

/// The artist and album to search for, from the library's names. An album without an artist
/// tag ("Unknown artist") is usually named after its folder, "Artist - Album": both halves are
/// used. A soundtrack tagged with the artist "Soundtrack" is searched by its name alone. The
/// album is cleaned with [`search_title`].
pub fn search_names(artist: &str, title: &str) -> (String, String) {
    let (artist, title) = (&unswapped(artist), &unswapped(title));
    if matches!(
        fold(artist).as_str(),
        "soundtrack" | "ost" | "bandeoriginale"
    ) {
        return (String::new(), search_title("", title));
    }
    let unknown = matches!(fold(artist).as_str(), "" | "unknownartist" | "unknown");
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

/// A name read as UTF-16 with its bytes swapped: every character is a Latin-1 byte shifted up
/// by eight bits ("䐀甀昀昀礀" is "Duffy"). Other names are kept as they are.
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

/// "CD1", "CD 2", "Disc 1", "disk3", "CD".
fn is_disc_marker(s: &str) -> bool {
    let f = fold(s);
    ["cd", "disc", "disk"].iter().any(|p| {
        f.strip_prefix(p)
            .is_some_and(|n| n.len() <= 2 && n.bytes().all(|b| b.is_ascii_digit()))
    })
}

/// Words that name a format or a kind of release, never part of an album's name.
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

/// A trailing bare word that is not part of an album's name: "CD1", "Disc 2", "WEB", "EP",
/// "OST".
/// Other words are kept ("Hullabaloo Soundtrack"), and so are numbers and years ("Vol. 3",
/// "Blade Runner 2049").
fn is_noise_word(s: &str) -> bool {
    const FORMATS: [&str; 10] = [
        "web", "flac", "mp3", "320", "v0", "cdq", "hires", "lossless", "ep", "ost",
    ];
    is_disc_marker(s) || FORMATS.contains(&fold(s).as_str())
}

/// A bracket's content that is not part of an album's name: a disc, a year, a format, an
/// edition, a catalog number ("(CD1)", "(1997)", "[FLAC 16-44]", "(Deluxe Edition)",
/// "[GPM258]").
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
    // "1997, 320", "FLAC 16-44", "2012, mp3, 320": only formats and numbers.
    let format_words = s
        .split(|c: char| c.is_whitespace() || c == ',' || c == '-' || c == '/')
        .map(fold)
        .filter(|w| !w.is_empty())
        .all(|w| NOISE_WORDS.contains(&w.as_str()) || w.bytes().all(|b| b.is_ascii_digit()));
    // A catalog number: "GPM258", "PCCY-00885".
    let t = s.trim().replace('-', "");
    let letters = t.bytes().take_while(u8::is_ascii_uppercase).count();
    let catalog =
        letters >= 2 && t.len() > letters && t[letters..].bytes().all(|b| b.is_ascii_digit());
    format_words || catalog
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
///
/// A character a tagger could not decode (U+FFFD, "Apr\u{FFFD}s") matches any one character.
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

/// The replacement character a decoder writes for bytes it could not read.
const UNKNOWN: char = '\u{FFFD}';

/// [`fold`], keeping the replacement character.
fn fold_keeping_unknown(s: &str) -> Vec<char> {
    s.split(UNKNOWN)
        .map(|part| fold(part).chars().collect::<Vec<_>>())
        .collect::<Vec<_>>()
        .join(&UNKNOWN)
}

/// The words to send to a search engine: a word with an undecodable character would match
/// nothing, so it is left out (unless nothing else is left).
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

    /// Titles from a real library (tags written by rippers and taggers over the years).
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
        // What belongs to the name stays.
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
        // No artist tag: the folder name holds both.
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
        // Tags read as byte-swapped UTF-16.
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
