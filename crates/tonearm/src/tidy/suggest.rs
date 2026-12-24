use std::collections::BTreeSet;
use std::time::Duration;
use tonearm_proto::lidarr::valid_mbid;

use serde_json::Value;
use tonearm_proto::library::fold;
use tonearm_proto::tidy::{Change, FixCandidate, Issue, ReleaseInfo};

use super::analyze::{Group, is_placeholder, known_artist, spelling_key};
use super::parse::{embedded, parse_file_name, parse_folder_name, unscrambled};
use crate::covers::sources::{PACE, lucene_escape, search_names};
use crate::library::model::DbSong;
use crate::library::names::without_contact;
use crate::net::Fetcher;
use crate::net::fetch::{Request, encode};

pub const BY_ID: &str = "MusicBrainz id";
pub const BY_SEARCH: &str = "MusicBrainz search";
pub const BY_NAMES: &str = "File and folder names";
pub const BY_BYTES: &str = "The same text, read in the right byte order";
const BY_CONTACT: &str = "The folder and file names, without the contact info";

const MAX_JSON: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const DETAILS: usize = 3;
const SAME_MS: u32 = 3_000;

#[derive(Debug, Clone, Default)]
pub struct MbTrack {
    pub disc: u16,
    pub no: u16,
    pub title: String,
    pub artist: String,
    pub recording: String,
    pub ms: u32,
}

#[derive(Debug, Clone, Default)]
pub struct MbRelease {
    pub id: String,
    pub title: String,
    pub artist: String,
    pub artist_id: String,
    pub year: Option<u16>,
    pub genre: String,
    pub discs: u16,
    pub label: String,
    pub info: ReleaseInfo,
    pub tracks: Vec<MbTrack>,
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn number(v: &Value, key: &str) -> u32 {
    v.get(key)
        .and_then(Value::as_u64)
        .and_then(|n| u32::try_from(n).ok())
        .unwrap_or(0)
}

fn credit(v: &Value) -> String {
    list(v, "artist-credit")
        .iter()
        .map(|c| format!("{}{}", text(c, "name"), text(c, "joinphrase")))
        .collect()
}

fn year_of(date: &str) -> Option<u16> {
    date.get(..4)?.parse().ok()
}

fn top_genre(v: &Value) -> Option<String> {
    list(v, "genres")
        .iter()
        .max_by_key(|g| number(g, "count"))
        .map(|g| {
            let mut c = text(g, "name").chars();
            c.next()
                .map(|f| f.to_uppercase().chain(c).collect())
                .unwrap_or_default()
        })
        .filter(|s: &String| !s.is_empty())
}

fn formats(media: &[Value]) -> String {
    let mut seen: Vec<(&str, usize)> = Vec::new();
    for f in media
        .iter()
        .map(|m| text(m, "format"))
        .filter(|f| !f.is_empty())
    {
        match seen.iter_mut().find(|s| s.0 == f) {
            Some(s) => s.1 += 1,
            None => seen.push((f, 1)),
        }
    }
    seen.into_iter()
        .map(|(f, n)| match n {
            1 => f.to_owned(),
            n => format!("{n}×{f}"),
        })
        .collect::<Vec<_>>()
        .join(" + ")
}

pub fn parse_release(v: &Value) -> Option<MbRelease> {
    let id = text(v, "id");
    if !valid_mbid(id) {
        return None;
    }
    let group = v.get("release-group").cloned().unwrap_or_default();
    let media = list(v, "media");
    let mut tracks = Vec::new();
    for m in media {
        let disc = u16::try_from(number(m, "position")).unwrap_or(1);
        for t in list(m, "tracks") {
            let rec = t.get("recording").cloned().unwrap_or_default();
            let ms = Some(number(t, "length"))
                .filter(|n| *n > 0)
                .unwrap_or_else(|| number(&rec, "length"));
            let artist = Some(credit(t))
                .filter(|a| !a.is_empty())
                .unwrap_or_else(|| credit(&rec));
            tracks.push(MbTrack {
                disc,
                no: u16::try_from(number(t, "position")).unwrap_or(0),
                title: text(t, "title").to_owned(),
                artist,
                recording: text(&rec, "id").to_owned(),
                ms,
            });
        }
    }
    let first = text(&group, "first-release-date");
    let year = year_of(first).or_else(|| year_of(text(v, "date")));
    let country = text(v, "country");
    Some(MbRelease {
        id: id.to_owned(),
        title: text(v, "title").to_owned(),
        artist: credit(v),
        artist_id: list(v, "artist-credit")
            .first()
            .and_then(|c| c.get("artist"))
            .map(|a| text(a, "id").to_owned())
            .unwrap_or_default(),
        year,
        genre: top_genre(v)
            .or_else(|| top_genre(&group))
            .unwrap_or_default(),
        discs: u16::try_from(media.len()).unwrap_or(1),
        info: ReleaseInfo {
            artist: credit(v),
            title: text(v, "title").to_owned(),
            year: year_of(text(v, "date")),
            format: formats(media),
            country: country.to_owned(),
            tracks: u32::try_from(tracks.len()).unwrap_or(u32::MAX),
        },
        label: [
            format!("{} · {}", credit(v), text(v, "title")),
            text(v, "date").to_owned(),
            country.to_owned(),
            format!("{} tracks", tracks.len()),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" · "),
        tracks,
    })
}

fn close(a: u32, b: u32, within: u32) -> bool {
    a > 0 && b > 0 && a.abs_diff(b) <= within
}

fn match_track<'a>(s: &DbSong, r: &'a MbRelease) -> Option<&'a MbTrack> {
    if !s.mb_track.is_empty()
        && let Some(t) = r.tracks.iter().find(|t| t.recording == s.mb_track)
    {
        return Some(t);
    }
    if s.track > 0
        && let Some(t) = r
            .tracks
            .iter()
            .find(|t| t.disc == s.disc.max(1) && t.no == s.track)
        && (t.ms == 0 || s.duration_ms == 0 || close(t.ms, s.duration_ms, 4 * SAME_MS))
    {
        return Some(t);
    }
    let title = fold(s.title.trim());
    let only = |found: Vec<&'a MbTrack>| (found.len() == 1).then(|| found[0]);
    if !title.is_empty()
        && let Some(t) = only(
            r.tracks
                .iter()
                .filter(|t| fold(&t.title) == title)
                .collect(),
        )
    {
        return Some(t);
    }
    only(
        r.tracks
            .iter()
            .filter(|t| close(t.ms, s.duration_ms, SAME_MS))
            .collect(),
    )
}

fn file_name(uri: &str) -> &str {
    uri.rsplit('/').next().unwrap_or(uri)
}

fn bad(v: &str) -> bool {
    v.trim().is_empty() || is_placeholder(v)
}

#[derive(Default)]
struct Changes {
    list: Vec<Change>,
    refused: bool,
}

impl Changes {
    fn set(&mut self, s: &DbSong, field: &str, old: &str, new: &str) {
        let Ok(new) = super::edit::value(field, new) else {
            self.refused = true;
            return;
        };
        if !new.is_empty() && old != new {
            self.list.push(Change {
                file: s.uri.clone(),
                field: field.to_owned(),
                old: old.to_owned(),
                new,
            });
        }
    }
}

fn num(n: u16) -> String {
    if n == 0 { String::new() } else { n.to_string() }
}

pub fn candidate(g: &Group, r: &MbRelease, source: &str) -> FixCandidate {
    let mut out = Changes::default();
    let mut exact = !g.songs.is_empty();
    let mixed_artist = g.issues.contains(&Issue::MixedAlbumArtist);
    let mixed_year = g.issues.contains(&Issue::MixedYear);
    let respell = |old: &str, new: &str| {
        old != new && g.issues.contains(&Issue::Spelling) && spelling_key(old) == spelling_key(new)
    };
    for s in &g.songs {
        let Some(t) = match_track(s, r) else {
            exact = false;
            continue;
        };
        exact &= close(t.ms, s.duration_ms, SAME_MS);
        if bad(&s.title) {
            out.set(s, "Title", &s.title, &t.title);
        }
        if bad(&s.artist) || respell(&s.artist, &t.artist) {
            out.set(s, "Artist", &s.artist, &t.artist);
        }
        if bad(&s.album_artist) || mixed_artist || respell(&s.album_artist, &r.artist) {
            out.set(s, "Album artist", &s.album_artist, &r.artist);
        }
        if bad(&s.album) {
            out.set(s, "Album", &s.album, &r.title);
        }
        if s.track == 0 {
            out.set(s, "Track", "", &num(t.no));
        }
        if s.disc == 0 && r.discs > 1 {
            out.set(s, "Disc", "", &num(t.disc));
        }
        let year = r.year.map(num).unwrap_or_default();
        if s.year.is_none() || mixed_year {
            out.set(s, "Year", &s.year.map(num).unwrap_or_default(), &year);
        }
        if s.genre.trim().is_empty() {
            out.set(s, "Genre", "", &r.genre);
        }
        if s.mb_track.is_empty() {
            out.set(s, "MusicBrainz track id", "", &t.recording);
        }
        if s.mb_album.is_empty() {
            out.set(s, "MusicBrainz album id", "", &r.id);
        }
        if s.mb_album_artist.is_empty() {
            out.set(s, "MusicBrainz artist id", "", &r.artist_id);
        }
    }
    if source == BY_SEARCH {
        exact &= r.tracks.len() == g.songs.len();
    }
    FixCandidate {
        source: source.to_owned(),
        label: r.label.clone(),
        release: Some(r.info.clone()),
        confident: exact && !out.refused,
        changes: out.list,
    }
}

pub fn settle(candidates: &mut [FixCandidate]) {
    candidates.sort_by_key(|c| !c.confident);
    let visible = |c: &FixCandidate| {
        c.changes
            .iter()
            .filter(|ch| !ch.field.starts_with("MusicBrainz"))
            .map(|ch| (ch.file.clone(), ch.field.clone(), ch.new.clone()))
            .collect::<Vec<_>>()
    };
    let sure: Vec<_> = candidates
        .iter()
        .filter(|c| c.confident)
        .map(visible)
        .collect();
    if sure.windows(2).any(|w| w[0] != w[1]) {
        for c in candidates {
            c.confident = false;
        }
    }
}

async fn json(http: &Fetcher, url: &str) -> Result<Value, String> {
    let req = Request {
        redirects: 3,
        pace: Some(PACE),
        ..Request::json(url, MAX_JSON, TIMEOUT)
    };
    http.get_json_patiently(&req).await
}

async fn release(http: &Fetcher, base: &str, id: &str) -> Result<Option<MbRelease>, String> {
    let url = format!(
        "{base}/ws/2/release/{id}?inc=recordings+artist-credits+release-groups+genres&fmt=json"
    );
    Ok(parse_release(&json(http, &url).await?))
}

async fn search(http: &Fetcher, base: &str, g: &Group) -> Result<Vec<String>, String> {
    let (folder_artist, folder_album, _) = folder_names(g);
    let named = |tag: &str, folder: String| match without_contact(tag) {
        Some(left) if left.is_empty() => folder,
        Some(left) => left,
        None => tag.to_owned(),
    };
    let (artist, album) = search_names(
        &named(g.filing_artist(), folder_artist),
        &named(&g.album, folder_album),
    );
    if bad(&album) {
        return Ok(Vec::new());
    }
    let mut query = format!("release:\"{}\"", lucene_escape(&album));
    if !bad(&artist) && fold(&artist) != "various artists" {
        query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(&artist)));
    }
    for q in [format!("{query} AND tracks:{}", g.songs.len()), query] {
        let url = format!(
            "{base}/ws/2/release/?query={}&fmt=json&limit=10",
            encode(&q)
        );
        let found = json(http, &url).await?;
        let ids: Vec<String> = list(&found, "releases")
            .iter()
            .filter(|r| number(r, "score") >= 80 && valid_mbid(text(r, "id")))
            .take(DETAILS)
            .map(|r| text(r, "id").to_owned())
            .collect();
        if !ids.is_empty() {
            return Ok(ids);
        }
    }
    Ok(Vec::new())
}

pub async fn online(http: &Fetcher, base: &str, g: &Group) -> Result<Vec<FixCandidate>, String> {
    let tagged = g
        .songs
        .iter()
        .map(|s| s.mb_album.as_str())
        .find(|id| valid_mbid(id));
    if let Some(id) = tagged
        && let Some(r) = release(http, base, id).await?
    {
        return Ok(vec![candidate(g, &r, BY_ID)]);
    }
    let mut out = Vec::new();
    for id in search(http, base, g).await? {
        if let Some(r) = release(http, base, &id).await? {
            out.push(candidate(g, &r, BY_SEARCH));
        }
    }
    settle(&mut out);
    Ok(out)
}

const SORTING_FOLDERS: [&str; 9] = [
    "downloads",
    "incoming",
    "misc",
    "music",
    "new",
    "rips",
    "temp",
    "unknown",
    "unsorted",
];

pub fn from_titles(g: &Group) -> Option<FixCandidate> {
    let mut numbers = BTreeSet::new();
    let mut parts = Vec::new();
    for s in &g.songs {
        let (n, name, title) = embedded(&s.title)?;
        let artist = known_artist(s, &g.dir, &name)?;
        if !numbers.insert((s.disc, n)) || (s.track != 0 && s.track != n) {
            return None;
        }
        parts.push((s, n, artist, title));
    }
    let one_artist = parts
        .windows(2)
        .all(|w| spelling_key(w[0].2) == spelling_key(w[1].2));
    let mut out = Changes::default();
    for (s, n, artist, title) in &parts {
        out.set(s, "Title", &s.title, title);
        if s.track == 0 {
            out.set(s, "Track", "", &num(*n));
        }
        if bad(&s.artist) {
            out.set(s, "Artist", &s.artist, artist);
        }
        if bad(&s.album_artist) && one_artist {
            out.set(s, "Album artist", &s.album_artist, artist);
        }
    }
    (!out.list.is_empty() && !out.refused).then(|| FixCandidate {
        source: BY_NAMES.to_owned(),
        label: g.dir.clone(),
        release: None,
        confident: true,
        changes: out.list,
    })
}

pub fn from_garbled(g: &Group) -> Option<FixCandidate> {
    let mut out = Changes::default();
    let mut whole = true;
    for s in &g.songs {
        for (field, old) in [
            ("Title", &s.title),
            ("Artist", &s.artist),
            ("Album artist", &s.album_artist),
            ("Album", &s.album),
            ("Genre", &s.genre),
        ] {
            match unscrambled(old) {
                None => {}
                Some(None) => whole = false,
                Some(Some(new)) => out.set(s, field, old, &new),
            }
        }
    }
    (!out.list.is_empty()).then(|| FixCandidate {
        source: BY_BYTES.to_owned(),
        label: g.dir.clone(),
        release: None,
        confident: whole && !out.refused,
        changes: out.list,
    })
}

fn folder_names(g: &Group) -> (String, String, Option<u16>) {
    let mut parts = g.dir.rsplit('/');
    let folder = parts.next().unwrap_or_default();
    let above = parts.next().unwrap_or_default();
    let (year, mut album) = parse_folder_name(folder);
    let mut artist = match SORTING_FOLDERS.contains(&above.to_lowercase().as_str()) {
        true => String::new(),
        false => above.to_owned(),
    };
    if artist.is_empty()
        && let Some((a, b)) = album.clone().split_once(" - ")
    {
        artist = a.trim().to_owned();
        album = b.trim().to_owned();
    }
    (artist, album, year)
}

pub fn from_contact(g: &Group) -> Option<FixCandidate> {
    let (artist, album, _) = folder_names(g);
    let mut out = Changes::default();
    for s in &g.songs {
        let file = file_name(&s.uri);
        let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
        let (_, _, title) = parse_file_name(stem);
        for (field, old, other) in [
            ("Title", &s.title, &title),
            ("Artist", &s.artist, &artist),
            ("Album artist", &s.album_artist, &artist),
            ("Album", &s.album, &album),
        ] {
            let Some(left) = without_contact(old) else {
                continue;
            };
            let new = if left.is_empty() {
                without_contact(other).unwrap_or_else(|| other.clone())
            } else {
                left
            };
            if !bad(&new) {
                out.set(s, field, old, &new);
            }
        }
    }
    (!out.list.is_empty()).then(|| FixCandidate {
        source: BY_CONTACT.to_owned(),
        label: g.dir.clone(),
        release: None,
        confident: false,
        changes: out.list,
    })
}

pub fn from_names(g: &Group) -> Option<FixCandidate> {
    let (artist, album, year) = folder_names(g);
    let mut out = Changes::default();
    for s in &g.songs {
        let file = file_name(&s.uri);
        let stem = file.rsplit_once('.').map_or(file, |(s, _)| s);
        let (disc, mut track, mut title) = parse_file_name(stem);
        let mut artist = artist.clone();
        let mut title_is_bad = bad(&s.title);
        if let Some((n, name, rest)) = embedded(&s.title)
            && let Some(known) = known_artist(s, &g.dir, &name)
        {
            (track, title, artist, title_is_bad) = (Some(n), rest, known.to_owned(), true);
        }
        if title_is_bad && !bad(&title) {
            out.set(s, "Title", &s.title, &title);
        }
        if bad(&s.artist) && !bad(&artist) {
            out.set(s, "Artist", &s.artist, &artist);
        }
        let album_artist = [g.artist.as_str(), artist.as_str()]
            .into_iter()
            .find(|a| !bad(a))
            .unwrap_or_default();
        if bad(&s.album_artist) {
            out.set(s, "Album artist", &s.album_artist, album_artist);
        }
        if bad(&s.album) && !bad(&album) {
            out.set(s, "Album", &s.album, &album);
        }
        if s.track == 0 {
            out.set(s, "Track", "", &track.map(num).unwrap_or_default());
        }
        if s.disc == 0 && g.multi_disc() {
            out.set(s, "Disc", "", &disc.map(num).unwrap_or_default());
        }
        if s.year.is_none() {
            out.set(s, "Year", "", &year.map(num).unwrap_or_default());
        }
    }
    (!out.list.is_empty()).then(|| FixCandidate {
        source: BY_NAMES.to_owned(),
        label: g.dir.clone(),
        release: None,
        confident: false,
        changes: out.list,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_formats_of_a_release_are_counted() {
        let media =
            serde_json::json!([{ "format": "CD" }, { "format": "CD" }, { "format": "DVD" }, {}]);
        assert_eq!(formats(media.as_array().unwrap()), "2×CD + DVD");
    }
    use crate::tidy::analyze::{analyze, tests::song};
    use serde_json::json;

    const ID: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

    fn release_json() -> Value {
        json!({
            "id": ID, "title": "Record", "date": "2004-01-01", "country": "XE",
            "release-group": {"first-release-date": "1999-02-03",
                "genres": [{"name": "pop", "count": 1}, {"name": "rock", "count": 5}]},
            "artist-credit": [{"name": "Band", "artist": {"id": ID}}],
            "media": [{"position": 1, "tracks": [
                {"position": 1, "title": "One", "length": 200_000, "recording": {"id": "r1"}},
                {"position": 2, "title": "Two", "length": 100_000, "recording": {"id": "r2"}}
            ]}]
        })
    }

    fn untagged() -> Group {
        let mut songs = Vec::new();
        for (n, ms) in [(1u16, 201_000u32), (2, 99_000)] {
            let mut s = song(&format!("Band/Record/{n:02}.flac"), "", "Record", 0, "");
            s.duration_ms = ms;
            s.year = None;
            s.genre.clear();
            s.mb_track.clear();
            s.mb_album.clear();
            songs.push(s);
        }
        analyze(songs).0.remove(0)
    }

    #[test]
    fn a_release_fills_what_is_missing() {
        let r = parse_release(&release_json()).expect("release");
        assert_eq!((r.year, r.genre.as_str()), (Some(1999), "Rock"));
        let c = candidate(&untagged(), &r, BY_SEARCH);
        assert!(c.confident);
        let titles: Vec<&str> = c
            .changes
            .iter()
            .filter(|c| c.field == "Title")
            .map(|c| c.new.as_str())
            .collect();
        assert_eq!(titles, ["One", "Two"], "matched by length");
        assert!(!c.changes.iter().any(|c| c.field == "Album"), "kept");
    }

    fn offered(c: &FixCandidate, field: &str) -> Vec<(String, String)> {
        c.changes
            .iter()
            .filter(|c| c.field == field)
            .map(|c| (c.file.clone(), c.new.clone()))
            .collect()
    }

    #[test]
    fn a_release_value_that_could_not_be_typed_is_not_offered() {
        let two = ("Band/Record/02.flac".to_owned(), "Two".to_owned());
        for (bad, field) in [
            (json!("O\nne"), "Title"),
            (json!("O\u{0}ne"), "Title"),
            (json!("O\u{2028}ne"), "Title"),
            (json!("x".repeat(301)), "Title"),
        ] {
            let mut j = release_json();
            j["media"][0]["tracks"][0]["title"] = bad.clone();
            let c = candidate(&untagged(), &parse_release(&j).expect("release"), BY_SEARCH);
            assert_eq!(offered(&c, field), std::slice::from_ref(&two), "{bad}");
            assert!(!c.confident, "{bad}");
        }
        let mut j = release_json();
        j["media"][0]["tracks"][0]["recording"]["id"] = json!("r\u{7}1");
        let mut r = parse_release(&j).expect("release");
        r.id = "i".repeat(301);
        let c = candidate(&untagged(), &r, BY_SEARCH);
        assert_eq!(
            offered(&c, "MusicBrainz track id"),
            [("Band/Record/02.flac".to_owned(), "r2".to_owned())]
        );
        assert_eq!(offered(&c, "MusicBrainz album id"), []);
        assert!(!c.confident);
    }

    #[test]
    fn a_release_value_is_written_as_it_would_be_typed() {
        let mut j = release_json();
        j["media"][0]["tracks"][0]["title"] = json!(" \u{202e}On\u{200b}e\u{feff} ");
        j["media"][0]["tracks"][1]["title"] = json!("می\u{200c}خواهم");
        let c = candidate(&untagged(), &parse_release(&j).expect("release"), BY_SEARCH);
        let titles: Vec<String> = offered(&c, "Title").into_iter().map(|t| t.1).collect();
        assert_eq!(titles, ["One", "می\u{200c}خواهم"]);
        assert!(c.confident);
    }

    #[test]
    fn names_that_could_not_be_typed_are_not_a_certain_fix() {
        let album = |first: &str| {
            let songs = [("a", first), ("b", "02 - ADEM - Statued")]
                .map(|(f, t)| song(&format!("Adem/Record/{f}.mp3"), "Adem", "Record", 0, t));
            analyze(songs.to_vec()).0.remove(0)
        };
        assert!(from_titles(&album("01 - ADEM - Warning Call")).is_some());
        assert!(from_titles(&album("01 - ADEM - Warning\u{7} Call")).is_none());
    }

    #[test]
    fn lengths_that_differ_are_not_confident() {
        let r = parse_release(&release_json()).expect("release");
        let mut g = untagged();
        g.songs[0].duration_ms = 260_000;
        assert!(!candidate(&g, &r, BY_SEARCH).confident);
    }

    #[test]
    fn releases_that_disagree_are_left_to_the_user() {
        let r = parse_release(&release_json()).expect("release");
        let mut other = r.clone();
        other.year = Some(2004);
        let g = untagged();
        let mut c = vec![
            candidate(&g, &r, BY_SEARCH),
            candidate(&g, &other, BY_SEARCH),
        ];
        settle(&mut c);
        assert!(c.iter().all(|c| !c.confident));
    }

    #[test]
    fn the_path_is_a_last_resort() {
        let c = from_names(&untagged()).expect("something");
        assert!(!c.confident);
        assert!(
            c.changes
                .iter()
                .any(|c| c.field == "Artist" && c.new == "Band")
        );
    }

    #[test]
    fn titles_that_repeat_number_and_artist_are_taken_apart() {
        let album = |titles: [&str; 2]| {
            analyze(vec![
                song(
                    "Adem/Unknown Album/a.mp3",
                    "Adem",
                    "Unknown Album",
                    0,
                    titles[0],
                ),
                song(
                    "Adem/Unknown Album/b.mp3",
                    "Adem",
                    "Unknown Album",
                    0,
                    titles[1],
                ),
            ])
            .0
            .remove(0)
        };
        let g = album(["01 - ADEM - Warning Call", "02 - ADEM - Statued"]);
        assert!(g.issues.contains(&Issue::TitlePattern));
        let changes = from_titles(&g).expect("certain").changes;
        let of = |file: &str| {
            changes
                .iter()
                .filter(|c| c.file.ends_with(file))
                .map(|c| (c.field.as_str(), c.new.as_str()))
                .collect::<Vec<_>>()
        };
        assert_eq!(of("a.mp3"), [("Title", "Warning Call"), ("Track", "1")]);
        assert_eq!(of("b.mp3"), [("Title", "Statued"), ("Track", "2")]);

        for unsure in [
            ["01 - ADEM - Warning Call", "Statued"],
            ["01 - ADEM - Warning Call", "01 - ADEM - Statued"],
            ["01 - ADEM - Warning Call", "02 - Someone - Statued"],
        ] {
            assert!(from_titles(&album(unsure)).is_none(), "{unsure:?}");
        }
        assert!(
            !album(["99 Luftballons - Live", "Statued"])
                .issues
                .contains(&Issue::TitlePattern)
        );
    }

    #[test]
    fn text_read_in_the_wrong_byte_order_is_read_back() {
        use crate::mpd::fake::wrong_byte_order as scrambled;
        let album = |artist: &str| {
            analyze(vec![
                song("A/a.mp3", artist, "Warm Rooms", 1, "First"),
                song("A/b.mp3", artist, "Warm Rooms", 2, "Second"),
            ])
            .0
            .remove(0)
        };
        let g = album(&scrambled("Piet Stevens"));
        assert!(g.issues.contains(&Issue::Garbled));
        let c = from_garbled(&g).expect("read back");
        assert!(c.confident);
        assert!(c.changes.iter().all(|c| c.new == "Piet Stevens"));
        assert_eq!(c.changes.len(), 4, "artist and album artist of two tracks");

        let g = album("\u{7dcb}\u{6978}\u{7400}\u{2000}\u{5300}\u{7400}\u{6500}\u{7600}");
        assert!(g.issues.contains(&Issue::Garbled));
        assert!(from_garbled(&g).is_none(), "nothing to read back");
        assert!(!album("Piet Stevens").issues.contains(&Issue::Garbled));
    }

    #[test]
    fn garbled_text_read_back_to_a_value_that_is_refused_is_not_certain() {
        use crate::mpd::fake::wrong_byte_order as scrambled;
        let album = |title: &str| {
            let artist = scrambled("Piet Stevens");
            analyze(vec![
                song("A/a.mp3", &artist, "Warm Rooms", 1, title),
                song("A/b.mp3", &artist, "Warm Rooms", 2, "Second"),
            ])
            .0
            .remove(0)
        };
        let long = "Long title ".repeat(30);
        assert!(super::super::edit::value("Title", &long).is_err());
        let c = from_garbled(&album(&scrambled(&long))).expect("read back");
        assert!(!c.confident, "a value that may not be written");
        assert!(c.changes.iter().all(|c| c.new == "Piet Stevens"));
        assert_eq!(c.changes.len(), 4, "the refused title is left out");

        let c = from_garbled(&album(&scrambled("First"))).expect("read back");
        assert!(c.confident, "every value may be written");
        assert_eq!(c.changes.len(), 5, "the title too");
    }

    #[test]
    fn a_contact_album_name_takes_the_folders_name_and_is_never_certain() {
        let g = analyze(vec![
            song(
                "Band/Night Train/01.mp3",
                "Band",
                "booking@example.com",
                1,
                "First",
            ),
            song(
                "Band/Night Train/02.mp3",
                "Band",
                "booking@example.com",
                2,
                "Second",
            ),
        ])
        .0
        .remove(0);
        assert!(g.issues.contains(&Issue::Contact));
        let c = from_contact(&g).expect("a suggestion");
        assert!(!c.confident);
        assert_eq!(c.changes.len(), 2);
        assert!(
            c.changes
                .iter()
                .all(|c| c.field == "Album" && c.new == "Night Train")
        );
    }

    #[tokio::test]
    async fn the_answer_of_musicbrainz_is_handed_on_as_it_came() {
        let fake =
            crate::testing::FakeHttp::serve(|_, _| (200, r#"{"id":"kept"}"#.to_owned())).await;
        let http = Fetcher::new(Some(fake.addr));
        let got = super::json(&http, "http://musicbrainz.org/ws/2/release/x").await;
        assert_eq!(got, Ok(serde_json::json!({"id": "kept"})));
    }
}
