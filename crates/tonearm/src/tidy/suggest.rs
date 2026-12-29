use std::collections::BTreeSet;
use std::time::Duration;
use tonearm_proto::lidarr::valid_mbid;

use serde_json::Value;
use tonearm_proto::library::fold;
use tonearm_proto::tidy::{BY_ARTIST, BY_TRACK_ARTIST, Change, FixCandidate, Issue, ReleaseInfo};

use super::analyze::{Group, is_placeholder, known_artist, same_words, spelling_key};
use super::parse::{Named, embedded, names_of, parse_folder_name, unscrambled};
use crate::covers::sources::{PACE, lucene_escape, search_names, search_title};
use crate::library::model::DbSong;
use crate::library::names::without_contact;
use crate::net::Fetcher;
use crate::net::fetch::{Request, encode};

pub const BY_ID: &str = "MusicBrainz id";
pub const BY_SEARCH: &str = "MusicBrainz search";
pub const BY_SWAP: &str = "MusicBrainz, title and album swapped";
pub const BY_NAMES: &str = "File and folder names";
pub const BY_BYTES: &str = "The same text, read in the right byte order";
const BY_CONTACT: &str = "The folder and file names, without the contact info";

const MAX_JSON: usize = 4 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const DETAILS: usize = 3;
pub(super) const ALL: u8 = 100;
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
    pub artists: usize,
    pub year: Option<u16>,
    pub genre: String,
    pub discs: u16,
    pub label: String,
    pub info: ReleaseInfo,
    pub tracks: Vec<MbTrack>,
}

pub(super) fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v.get(key).and_then(Value::as_str).unwrap_or_default()
}

pub(super) fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

pub(super) fn number(v: &Value, key: &str) -> u32 {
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
        artists: list(v, "artist-credit").len(),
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

fn match_track<'a>(s: &DbSong, name: &Named, r: &'a MbRelease) -> Option<&'a MbTrack> {
    let (disc, track) = match s.track {
        0 => (s.disc.max(name.disc.unwrap_or(0)), name.track.unwrap_or(0)),
        n => (s.disc, n),
    };
    if !s.mb_track.is_empty()
        && let Some(t) = r.tracks.iter().find(|t| t.recording == s.mb_track)
    {
        return Some(t);
    }
    if track > 0
        && let Some(t) = r
            .tracks
            .iter()
            .find(|t| t.disc == disc.max(1) && t.no == track)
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

fn stem(uri: &str) -> &str {
    let file = file_name(uri);
    file.rsplit_once('.').map_or(file, |(s, _)| s)
}

pub fn named(g: &Group) -> Vec<Named> {
    let stems: Vec<&str> = g.songs.iter().map(|s| stem(&s.uri)).collect();
    let (artist, album, _) = folder_names(g);
    let both = [
        format!("{artist} {album}"),
        format!("{} {}", g.filing_artist(), g.album),
    ];
    names_of(
        &stems,
        &[&album, &g.album, &both[0], &both[1]],
        &[&artist, g.filing_artist()],
    )
}

pub(super) fn bad(v: &str) -> bool {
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
    if g.swapped && source == BY_SWAP {
        return unswapped(g, r);
    }
    let mut out = Changes::default();
    let mut exact = !g.songs.is_empty();
    let mixed_artist = g.issues.contains(&Issue::MixedAlbumArtist);
    let mixed_year = g.issues.contains(&Issue::MixedYear);
    let respell = |old: &str, new: &str| {
        old != new && g.issues.contains(&Issue::Spelling) && spelling_key(old) == spelling_key(new)
    };
    for (s, name) in g.songs.iter().zip(named(g)) {
        let Some(t) = match_track(s, &name, r) else {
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

fn unswapped(g: &Group, r: &MbRelease) -> FixCandidate {
    let mut out = Changes::default();
    let mut exact = !g.songs.is_empty();
    for s in &g.songs {
        let track = r
            .tracks
            .iter()
            .find(|t| t.disc == s.disc.max(1) && t.no == s.track && same_words(&t.title, &s.album));
        let Some(t) = track.filter(|_| same_words(&r.title, &s.title)) else {
            exact = false;
            continue;
        };
        exact &= close(t.ms, s.duration_ms, SAME_MS);
        if same_words(&s.title, &s.album) {
            exact &= [&s.artist, &s.album_artist]
                .iter()
                .all(|a| bad(a) || same_words(a, &r.artist))
                && !(bad(&s.artist) && bad(&s.album_artist));
        }
        out.set(s, "Title", &s.title, &t.title);
        let artist = [&t.artist, &r.artist]
            .into_iter()
            .find(|a| !a.is_empty())
            .map_or("", String::as_str);
        out.set(s, "Artist", &s.artist, artist);
        out.set(s, "Album artist", &s.album_artist, &r.artist);
        out.set(s, "Album", &s.album, &r.title);
        if s.disc == 0 && r.discs > 1 {
            out.set(s, "Disc", "", &num(t.disc));
        }
        if s.year.is_none() {
            out.set(s, "Year", "", &r.year.map(num).unwrap_or_default());
        }
        if s.genre.trim().is_empty() {
            out.set(s, "Genre", "", &r.genre);
        }
        out.set(s, "MusicBrainz track id", &s.mb_track, &t.recording);
        out.set(s, "MusicBrainz album id", &s.mb_album, &r.id);
        out.set(s, "MusicBrainz artist id", &s.mb_album_artist, &r.artist_id);
    }
    FixCandidate {
        source: BY_SWAP.to_owned(),
        label: r.label.clone(),
        release: Some(r.info.clone()),
        confident: exact && !out.refused,
        changes: out.list,
    }
}

fn artist_of(g: &Group) -> Option<&str> {
    let artist = g.filing_artist();
    let one = g
        .songs
        .iter()
        .all(|s| s.album_artist.trim().is_empty() || s.album_artist == artist);
    (one && !bad(artist)).then_some(artist)
}

#[derive(Debug, Default)]
struct Hits {
    all: Vec<MbRelease>,
    whole: bool,
}

fn hits(found: &Value) -> Hits {
    let releases = list(found, "releases");
    Hits {
        all: releases
            .iter()
            .filter(|r| number(r, "score") >= 80)
            .filter_map(parse_release)
            .collect(),
        whole: found
            .get("count")
            .and_then(Value::as_u64)
            .is_some_and(|n| n <= releases.len() as u64),
    }
}

fn same_id(have: &str, id: &str) -> bool {
    have.is_empty() || have.eq_ignore_ascii_case(id)
}

pub fn from_same_album(g: &Group, releases: &[MbRelease]) -> Option<FixCandidate> {
    let artist = artist_of(g).filter(|a| !same_words(a, &g.album))?;
    let album = search_title(artist, &g.album);
    let mut named = releases
        .iter()
        .filter(|r| same_words(&r.artist, artist))
        .filter(|r| same_words(&r.title, &album) || same_words(&r.title, &g.album));
    let first = named
        .next()
        .filter(|r| valid_mbid(&r.artist_id) && r.artists <= 1)?;
    let told_apart = |s: &DbSong| {
        same_id(&s.mb_album_artist, &first.artist_id)
            && (!same_words(&s.artist, artist) || same_id(&s.mb_artist, &first.artist_id))
    };
    if !g.songs.iter().all(told_apart) {
        return None;
    }
    if bad(&album) || named.any(|r| r.artist_id != first.artist_id) {
        return None;
    }
    let mut out = Changes::default();
    for s in &g.songs {
        if bad(&s.album_artist) {
            out.set(s, "Album artist", &s.album_artist, artist);
        }
        if s.mb_album_artist.is_empty() {
            out.set(s, "MusicBrainz artist id", "", &first.artist_id);
        }
    }
    (!out.list.is_empty() && !out.refused).then(|| FixCandidate {
        source: BY_ARTIST.to_owned(),
        label: format!("{} · {}", first.artist, first.title),
        release: None,
        confident: true,
        changes: out.list,
    })
}

pub fn from_track_artist(g: &Group) -> Option<FixCandidate> {
    let artist = g.artist.as_str();
    if g.swapped
        || bad(artist)
        || bad(&g.album)
        || !g.album_artist.trim().is_empty()
        || g.songs.iter().any(|s| s.artist != artist)
    {
        return None;
    }
    let ids: BTreeSet<String> = g
        .songs
        .iter()
        .flat_map(|s| [&s.mb_artist, &s.mb_album_artist])
        .filter(|id| !id.is_empty())
        .map(|id| id.to_ascii_lowercase())
        .collect();
    if ids.len() > 1 {
        return None;
    }
    let mut folders = g.dir.rsplit('/');
    let folder = folders.next().unwrap_or_default();
    let above = folders.next().unwrap_or_default();
    let in_folder = folder.split_once(" - ").map_or("", |(a, _)| a);
    if ![above, in_folder].iter().any(|f| same_words(f, artist)) {
        return None;
    }
    let mut out = Changes::default();
    for s in &g.songs {
        out.set(s, "Album artist", &s.album_artist, artist);
        if s.mb_album_artist.is_empty() && valid_mbid(&s.mb_artist) {
            out.set(s, "MusicBrainz artist id", "", &s.mb_artist);
        }
    }
    (!out.list.is_empty() && !out.refused).then(|| FixCandidate {
        source: BY_TRACK_ARTIST.to_owned(),
        label: g.dir.clone(),
        release: None,
        confident: true,
        changes: out.list,
    })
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

pub(super) async fn json(http: &Fetcher, url: &str) -> Result<Value, String> {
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

fn query(g: &Group) -> Option<String> {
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
        return None;
    }
    let mut query = format!("release:\"{}\"", lucene_escape(&album));
    if !bad(&artist) && fold(&artist) != "various artists" {
        query.push_str(&format!(" AND artist:\"{}\"", lucene_escape(&artist)));
    }
    Some(query)
}

pub(super) async fn releases(
    http: &Fetcher,
    base: &str,
    q: &str,
    limit: u8,
) -> Result<Value, String> {
    let url = format!(
        "{base}/ws/2/release/?query={}&fmt=json&limit={limit}",
        encode(q)
    );
    json(http, &url).await
}

fn lacking(g: &Group) -> bool {
    let last = g.songs.iter().zip(named(g)).map(|(s, name)| match s.track {
        0 => name.track.unwrap_or(0),
        n => n,
    });
    !g.multi_disc() && last.max().is_some_and(|n| usize::from(n) > g.songs.len())
}

async fn search(http: &Fetcher, base: &str, g: &Group) -> Result<Vec<MbRelease>, String> {
    let Some(query) = query(g) else {
        return Ok(Vec::new());
    };
    let whole = format!("{query} AND tracks:{}", g.songs.len());
    let mut read: Vec<MbRelease> = Vec::new();
    for q in [(!lacking(g)).then_some(whole), Some(query)]
        .into_iter()
        .flatten()
    {
        let found = releases(http, base, &q, 10).await?;
        let mut told: Vec<&Value> = list(&found, "releases")
            .iter()
            .filter(|r| number(r, "score") >= 80 && valid_mbid(text(r, "id")))
            .filter(|r| read.iter().all(|have| have.id != text(r, "id")))
            .collect();
        told.sort_by_key(|r| (number(r, "track-count") as usize) < g.songs.len());
        for r in told.into_iter().take(DETAILS) {
            read.extend(release(http, base, text(r, "id")).await?);
        }
        if read.iter().any(|r| fits(g, r) == g.songs.len()) {
            break;
        }
    }
    Ok(read)
}

fn fits(g: &Group, r: &MbRelease) -> usize {
    let matched = |(s, name): &(&DbSong, Named)| match_track(s, name, r).is_some();
    g.songs.iter().zip(named(g)).filter(matched).count()
}

async fn search_swapped(http: &Fetcher, base: &str, s: &DbSong) -> Result<Vec<String>, String> {
    let q = format!(
        "recording:\"{}\" AND release:\"{}\"",
        lucene_escape(&s.album),
        lucene_escape(&s.title)
    );
    let url = format!(
        "{base}/ws/2/recording/?query={}&fmt=json&limit=10",
        encode(&q)
    );
    let found = json(http, &url).await?;
    let mut ids: Vec<String> = Vec::new();
    for r in list(&found, "recordings")
        .iter()
        .flat_map(|r| list(r, "releases"))
    {
        let id = text(r, "id");
        if same_words(text(r, "title"), &s.title) && valid_mbid(id) && !ids.iter().any(|i| i == id)
        {
            ids.push(id.to_owned());
        }
    }
    ids.truncate(DETAILS);
    Ok(ids)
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
        let mut out = vec![candidate(g, &r, BY_ID)];
        out.retain(|c| !c.changes.is_empty());
        with_artist(g, &[r], &mut out);
        return Ok(out);
    }
    let mut swapped = Vec::new();
    if g.swapped
        && let [s] = g.songs.as_slice()
    {
        for id in search_swapped(http, base, s).await? {
            if let Some(r) = release(http, base, &id).await? {
                swapped.push(candidate(g, &r, BY_SWAP));
            }
        }
        settle(&mut swapped);
        swapped.retain(|c| !c.changes.is_empty());
        if swapped.first().is_some_and(|c| c.confident) {
            return Ok(swapped);
        }
    }
    let mut read = search(http, base, g).await?;
    read.sort_by_key(|r| std::cmp::Reverse(fits(g, r)));
    let mut out: Vec<FixCandidate> = read.iter().map(|r| candidate(g, r, BY_SEARCH)).collect();
    settle(&mut out);
    out.retain(|c| !c.changes.is_empty());
    if !out.first().is_some_and(|c| c.confident)
        && from_same_album(g, &read).is_some()
        && let Some(q) = query(g)
    {
        let mut everyone = hits(&releases(http, base, &q, ALL).await?);
        if everyone.whole {
            read.append(&mut everyone.all);
            with_artist(g, &read, &mut out);
        }
    }
    out.append(&mut swapped);
    Ok(out)
}

fn with_artist(g: &Group, releases: &[MbRelease], out: &mut Vec<FixCandidate>) {
    if !out.first().is_some_and(|c| c.confident)
        && let Some(c) = from_same_album(g, releases)
    {
        out.insert(0, c);
    }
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
    for (s, Named { title, .. }) in g.songs.iter().zip(named(g)) {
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
    for (s, name) in g.songs.iter().zip(named(g)) {
        let Named {
            disc,
            mut track,
            mut title,
        } = name;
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

    const OTHER: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ff";

    type Asked = std::sync::Arc<std::sync::Mutex<Vec<String>>>;

    async fn musicbrainz(
        answer: impl Fn(&str) -> Value + Send + 'static,
    ) -> (std::sync::Arc<Fetcher>, Asked) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let http = Fetcher::new(Some(l.local_addr().unwrap()));
        let asked = Asked::default();
        let log = asked.clone();
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let mut buf = vec![0u8; 8192];
                let n = c.read(&mut buf).await.unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = req.split_whitespace().nth(1).unwrap_or("/").to_owned();
                let body = answer(&path).to_string();
                log.lock().unwrap().push(path);
                let head = format!(
                    "HTTP/1.0 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n",
                    body.len()
                );
                let _ = c.write_all(head.as_bytes()).await;
                let _ = c.write_all(body.as_bytes()).await;
            }
        });
        (http, asked)
    }

    fn untagged_by(artist: &str, album: &str) -> DbSong {
        let mut s = song(
            &format!("{artist}/2008 - {album}/01.mp3"),
            artist,
            album,
            1,
            "First",
        );
        s.album_artist.clear();
        s.mb_track.clear();
        s.mb_album.clear();
        s.mb_album_artist.clear();
        s.duration_ms = 200_000;
        s
    }

    fn only(songs: Vec<DbSong>) -> Group {
        analyze(songs).0.remove(0)
    }

    fn values(c: &FixCandidate) -> Vec<(&str, &str)> {
        c.changes
            .iter()
            .map(|c| (c.field.as_str(), c.new.as_str()))
            .collect()
    }

    #[tokio::test]
    async fn an_artist_named_with_marks_only_is_part_of_the_search() {
        let (http, asked) = musicbrainz(|path| match path.contains("artist") {
            true => json!({"releases": []}),
            false => json!({"releases": [{"id": ID, "score": 100}]}),
        })
        .await;
        let g = only(vec![untagged_by("!!!", "Louden")]);
        let found = online(&http, "http://musicbrainz.org", &g).await.unwrap();
        assert_eq!(found, [], "no release of somebody else is offered");
        let asked = asked.lock().unwrap();
        assert!(!asked.is_empty());
        assert!(
            asked
                .iter()
                .all(|p| p.contains(&encode(r#"artist:"\!\!\!""#))),
            "{asked:?}"
        );
    }

    #[tokio::test]
    async fn a_release_that_changes_nothing_is_not_offered() {
        let (http, _) = musicbrainz(|path| match path.contains("query=") {
            true => json!({"releases": [{"id": ID, "score": 100}]}),
            false => release_json(),
        })
        .await;
        let mut s = untagged_by("Somebody", "Elsewhere");
        s.track = 9;
        s.duration_ms = 1_000;
        let found = online(&http, "http://musicbrainz.org", &only(vec![s])).await;
        assert_eq!(found.unwrap(), []);
    }

    fn swapped_folder() -> Vec<DbSong> {
        [(3, "Second Song"), (5, "Fifth Song"), (7, "Seventh Song")]
            .into_iter()
            .map(|(n, track_title)| {
                let mut s = untagged_by("!!!", track_title);
                s.title = "Real Album".into();
                s.track = n;
                s
            })
            .collect()
    }

    fn real_album() -> Value {
        json!({
            "id": ID, "title": "Real Album", "date": "2008",
            "artist-credit": [{"name": "Real Singer", "artist": {"id": OTHER}}],
            "media": [{"position": 1, "tracks": [
                {"position": 3, "title": "Second Song", "length": 201_000, "recording": {"id": "r3"}}
            ]}]
        })
    }

    #[tokio::test]
    async fn an_album_split_by_swapped_tags_is_put_right() {
        let (http, _) = musicbrainz(|path| match path {
            p if p.starts_with("/ws/2/recording/") => json!({"recordings": [{"releases": [
                {"id": OTHER, "title": "Hits"}, {"id": ID, "title": "Real album"}]}]}),
            p if p.contains(ID) => real_album(),
            _ => json!({"releases": []}),
        })
        .await;
        let g = analyze(swapped_folder())
            .0
            .into_iter()
            .find(|g| g.album == "Second Song")
            .unwrap();
        let found = online(&http, "http://musicbrainz.org", &g).await.unwrap();
        assert_eq!(found.len(), 1);
        assert!(found[0].confident, "title, number and length agree");
        assert_eq!(
            values(&found[0]),
            [
                ("Title", "Second Song"),
                ("Artist", "Real Singer"),
                ("Album artist", "Real Singer"),
                ("Album", "Real Album"),
                ("MusicBrainz track id", "r3"),
                ("MusicBrainz album id", ID),
                ("MusicBrainz artist id", OTHER),
            ]
        );
    }

    #[test]
    fn swapped_tags_that_disagree_with_the_release_are_not_certain() {
        let r = parse_release(&real_album()).unwrap();
        let mut songs = swapped_folder();
        songs[0].duration_ms = 260_000;
        let groups = analyze(songs).0;
        let of = |album: &str| {
            let g = groups.iter().find(|g| g.album == album).unwrap();
            candidate(g, &r, BY_SWAP)
        };
        assert!(!of("Second Song").confident, "another length");
        assert_eq!(of("Fifth Song").changes, [], "a track it does not have");
        assert!(!of("Fifth Song").confident);
    }

    #[test]
    fn tags_are_taken_for_swapped_only_when_a_folder_repeats_the_title() {
        assert!(analyze(swapped_folder()).0.iter().all(|g| g.swapped));
        let two = analyze(swapped_folder().split_off(1)).0;
        assert!(two.iter().all(|g| g.swapped), "two are not taken for right");
        let one = analyze(swapped_folder().split_off(2)).0;
        assert!(one.iter().all(|g| !g.swapped), "nothing repeats");
        let mut same = swapped_folder();
        same.iter_mut().for_each(|s| s.track = 1);
        assert!(analyze(same).0.iter().all(|g| !g.swapped));
    }

    #[test]
    fn the_album_artist_is_the_one_artist_the_tracks_and_the_folder_name() {
        let c = from_track_artist(&only(vec![untagged_by("!!!", "Louden")])).unwrap();
        assert!(c.confident);
        assert_eq!(values(&c), [("Album artist", "!!!")]);

        let mut s = untagged_by("Band", "Record");
        s.mb_artist = ID.into();
        let c = from_track_artist(&only(vec![s])).unwrap();
        assert_eq!(
            values(&c),
            [("Album artist", "Band"), ("MusicBrainz artist id", ID)],
            "the id the library showed for the artist is kept"
        );

        let mut elsewhere = untagged_by("Band", "Record");
        elsewhere.uri = "Various/Record/01.mp3".into();
        let mut guest = untagged_by("Band", "Record");
        guest.uri = "Band/2008 - Record/02.mp3".into();
        guest.artist = "Guest".into();
        let mut nobody = guest.clone();
        nobody.artist.clear();
        let mut named = guest.clone();
        named.artist = "Band".into();
        named.album_artist = "Other".into();
        for songs in [
            vec![elsewhere],
            vec![untagged_by("Band", "Record"), guest],
            vec![untagged_by("Band", "Record"), nobody],
            vec![untagged_by("Band", "Record"), named],
            vec![untagged_by("Band", "Unknown Album")],
            vec![untagged_by("Unknown Artist", "Record")],
        ] {
            assert_eq!(from_track_artist(&only(songs.clone())), None, "{songs:?}");
        }
        for g in analyze(swapped_folder()).0 {
            assert_eq!(from_track_artist(&g), None, "the artist is wrong too");
        }
    }

    #[test]
    fn the_artist_is_certain_when_another_edition_has_the_same_names() {
        let release = |artist: &str, title: &str, id: &str| MbRelease {
            title: title.into(),
            artist: artist.into(),
            artist_id: id.into(),
            ..MbRelease::default()
        };
        let g = only(vec![untagged_by("Band", "Record")]);
        let c = from_same_album(&g, &[release("The Band", "Record", ID)]).unwrap();
        assert!(c.confident);
        assert_eq!(
            values(&c),
            [("Album artist", "Band"), ("MusicBrainz artist id", ID)]
        );
        let two = [
            release("Band", "Record", ID),
            release("Band", "Record", OTHER),
        ];
        assert_eq!(from_same_album(&g, &two), None, "two artists of one name");
        for wrong in [
            release("Bandits", "Record", ID),
            release("Band", "Records", ID),
            release("Band", "Record", ""),
        ] {
            assert_eq!(from_same_album(&g, &[wrong]), None);
        }
        let g = only(vec![untagged_by("Band", "Band")]);
        let own = release("Band", "Band", ID);
        assert_eq!(
            from_same_album(&g, &[own]),
            None,
            "an album named after its artist tells no two artists apart"
        );
    }

    #[test]
    fn an_album_without_its_artist_id_can_still_be_linked() {
        let mut s = song("Band/Record/01.flac", "Band", "Record", 1, "One");
        assert_eq!(only(vec![s.clone()]).issues.len(), 0);
        s.mb_album_artist.clear();
        s.mb_artist = ID.into();
        let g = only(vec![s]);
        assert!(g.issues.contains(&Issue::MbId), "the library ignores it");
    }

    #[test]
    fn what_is_left_of_a_swapped_album_keeps_its_guard() {
        for (moved, dir) in [(1, "!!!"), (2, "!!!"), (2, "Real Singer")] {
            let mut songs = swapped_folder();
            for s in &mut songs[..moved] {
                std::mem::swap(&mut s.title, &mut s.album);
                s.artist = "Real Singer".into();
                s.album_artist = "Real Singer".into();
                s.uri = s.uri.replacen("!!!", dir, 1);
            }
            for g in analyze(songs).0.iter().filter(|g| g.artist == "!!!") {
                assert!(g.swapped, "{moved} put right in {dir}: {}", g.album);
                assert_eq!(from_track_artist(g), None);
            }
        }
        let single = untagged_by("Band", "First");
        assert!(
            !only(vec![single]).swapped,
            "a single is named after its song"
        );
    }

    fn named_alike(artists: &'static [&'static str], count: usize) -> impl Fn(&str) -> Value {
        let id = |i: usize| format!("0f5a2f3c-1b2a-4c3d-9e8f-01234567890{i}");
        move |path| {
            let one = |i: usize| {
                json!({"id": id(i), "score": 100, "title": "Record",
                    "artist-credit": [{"name": "Band", "artist": {"id": artists[i]}}],
                    "media": [{"position": 1, "tracks": [{"position": 1, "title": "Other",
                        "length": 999_000, "recording": {"id": "x"}}]}]})
            };
            if path.contains("query=") {
                let few = path.contains("tracks%3A");
                let shown = if few { 3 } else { artists.len() };
                return json!({"count": count, "releases": (0..shown).map(one).collect::<Vec<_>>()});
            }
            one((0..artists.len()).find(|i| path.contains(&id(*i))).unwrap())
        }
    }

    #[tokio::test]
    async fn an_artist_is_certain_only_when_every_result_agrees() {
        let g = only(vec![untagged_by("Band", "Record")]);
        for (artists, count, certain, why) in [
            (&[ID; 8][..], 8, true, "one artist"),
            (
                &[ID, ID, ID, ID, ID, ID, ID, OTHER][..],
                8,
                false,
                "a namesake further down",
            ),
            (&[ID; 8][..], 200, false, "more results than were read"),
        ] {
            let (http, _) = musicbrainz(named_alike(artists, count)).await;
            let found = online(&http, "http://musicbrainz.org", &g).await.unwrap();
            assert_eq!(
                found.iter().any(|c| c.confident),
                certain,
                "{why}: {found:?}"
            );
        }
    }

    #[test]
    fn an_artist_id_the_files_disagree_with_is_not_certain() {
        let release = MbRelease {
            title: "Record".into(),
            artist: "Band".into(),
            artist_id: ID.into(),
            artists: 1,
            ..MbRelease::default()
        };
        let with = |album_artist_id: &str, artist_id: &str| {
            let mut a = untagged_by("Band", "Record");
            let mut b = a.clone();
            b.uri = "Band/2008 - Record/02.mp3".into();
            b.track = 2;
            a.mb_album_artist = album_artist_id.into();
            a.mb_artist = artist_id.into();
            b.mb_artist = if artist_id.is_empty() { "" } else { ID }.into();
            only(vec![a, b])
        };
        assert!(
            from_same_album(
                &with(&ID.to_uppercase(), ID),
                std::slice::from_ref(&release)
            )
            .is_some()
        );
        for (album_artist_id, artist_id) in [(OTHER, ""), ("", OTHER)] {
            let g = with(album_artist_id, artist_id);
            assert_eq!(from_same_album(&g, std::slice::from_ref(&release)), None);
        }
        assert_eq!(from_track_artist(&with("", OTHER)), None, "two ids");
        let two = MbRelease {
            artists: 2,
            ..release
        };
        assert_eq!(from_same_album(&with("", ""), &[two]), None, "two artists");
    }

    fn beside(uri: &str, artist: &str, album: &str, title: &str, track: u16) -> DbSong {
        let mut s = untagged_by(artist, album);
        s.uri = uri.into();
        s.title = title.into();
        s.track = track;
        s.year = Some(2008);
        s
    }

    #[tokio::test]
    async fn a_single_named_after_its_song_keeps_its_artist() {
        for neighbour in [
            beside(
                "Somebody/2008 - Home/01.mp3",
                "Somebody",
                "Home",
                "First",
                1,
            ),
            beside("Right/Best Of/05.mp3", "Right", "Best Of", "Home", 5),
            beside("Right/2009 - Home/02.mp3", "Right", "Home", "First", 2),
        ] {
            for (credit, certain) in [("Stranger", false), ("Right", true)] {
                let mut single = beside("Right/Home/01.mp3", "Right", "Home", "Home", 1);
                single.album_artist = "Right".into();
                let groups = analyze(vec![single, neighbour.clone()]).0;
                let g = groups.iter().find(|g| g.dir == "Right/Home").unwrap();
                assert!(g.swapped, "looked at twice: {}", neighbour.uri);
                let (http, _) = musicbrainz(move |path| {
                    if path.contains("/recording/") {
                        return json!({"recordings": [{"releases": [{"id": ID, "title": "Home"}]}]});
                    }
                    if path.contains("query=") {
                        return json!({"count": 0, "releases": []});
                    }
                    json!({"id": ID, "title": "Home",
                        "artist-credit": [{"name": credit, "artist": {"id": OTHER}}],
                        "media": [{"position": 1, "tracks": [{"position": 1, "title": "Home",
                            "length": 201_000, "recording": {"id": "x"}}]}]})
                })
                .await;
                let found = online(&http, "http://musicbrainz.org", g).await.unwrap();
                assert_eq!(found.len(), 1, "still offered to choose");
                assert_eq!(found[0].confident, certain, "by {credit}: {found:?}");
            }
        }
    }

    #[tokio::test]
    async fn an_album_taken_for_swapped_still_gets_the_usual_search() {
        let (http, _) = musicbrainz(|path| {
            let of = |id: &str, credit: &str, length: u32| {
                json!({"id": id, "score": 100, "title": "Home",
                    "artist-credit": [{"name": credit, "artist": {"id": id}}],
                    "media": [{"position": 1, "tracks": [{"position": 1, "title": "Home",
                        "length": length, "recording": {"id": "x"}}]}]})
            };
            match path {
                p if p.contains("/recording/") => {
                    json!({"recordings": [{"releases": [{"id": OTHER, "title": "Home"}]}]})
                }
                p if p.contains("query=") => {
                    json!({"count": 1, "releases": [of(ID, "Right", 200_000)]})
                }
                p if p.contains(ID) => of(ID, "Right", 200_000),
                _ => of(OTHER, "Stranger", 200_000),
            }
        })
        .await;
        let songs = vec![
            beside("Right/Home/01.mp3", "Right", "Home", "Home", 1),
            beside("Right/Best Of/05.mp3", "Right", "Best Of", "Home", 5),
        ];
        let groups = analyze(songs).0;
        let g = groups.iter().find(|g| g.dir == "Right/Home").unwrap();
        let found = online(&http, "http://musicbrainz.org", g).await.unwrap();
        assert_eq!((found.len(), found[0].source.as_str()), (2, BY_SEARCH));
        assert!(found[0].confident, "the artist in the tags comes first");
        assert!(!found[1].confident);
    }
}
