//! Reading station lists from files: myMPD's `webradio_favorites.mpack` (MessagePack), and
//! `.m3u` / `.m3u8` / `.pls` playlists (what MPD keeps in its playlist folder, e.g. SomaFM).
//!
//! The parsers only *read*: they build [`Raw`] entries and never fetch anything. [`preview`]
//! then runs every entry through the same strict check as a hand-added station, so a bad entry
//! becomes a listed problem and never a stored station.

use rmpv::Value;
use tonearm_proto::{ImportItem, ImportPreview, ImportProblem, StationDraft};

use super::store::RadioStore;
use super::validate;

/// Largest upload accepted (the real favourites file is a few KB).
pub const MAX_FILE_BYTES: usize = 2 * 1024 * 1024;
/// Most entries read from one file; the rest are reported as one problem.
pub const MAX_ENTRIES: usize = 1000;

/// What was found in a file, before checking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Raw {
    pub draft: StationDraft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Mympd,
    M3u,
    Pls,
}

impl Format {
    pub fn name(self) -> &'static str {
        match self {
            Format::Mympd => "mympd",
            Format::M3u => "m3u",
            Format::Pls => "pls",
        }
    }
}

/// The result of reading a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Parsed {
    pub format: Format,
    pub entries: Vec<Raw>,
    /// Entries that could not even be read (no address, wrong type).
    pub problems: Vec<ImportProblem>,
}

/// Reads `bytes`. `file_name` (as the user's file is called) picks the format when it ends
/// in a known extension, and names stations of a playlist that has no titles.
pub fn parse(bytes: &[u8], file_name: &str) -> Result<Parsed, String> {
    if bytes.len() > MAX_FILE_BYTES {
        return Err(format!(
            "the file is larger than {} MB",
            MAX_FILE_BYTES / (1024 * 1024)
        ));
    }
    if bytes.is_empty() {
        return Err("the file is empty".into());
    }
    let lower = file_name.to_ascii_lowercase();
    let by_name = [
        (".mpack", Format::Mympd),
        (".m3u8", Format::M3u),
        (".m3u", Format::M3u),
        (".pls", Format::Pls),
    ]
    .into_iter()
    .find(|(ext, _)| lower.ends_with(ext))
    .map(|(_, f)| f);
    let format = by_name
        .or_else(|| sniff(bytes))
        .ok_or("this is not a myMPD favourites file (.mpack) or a playlist (.m3u, .m3u8, .pls)")?;
    let fallback = station_name_from_file(file_name);
    match format {
        Format::Mympd => parse_mpack(bytes),
        Format::M3u => parse_text(bytes, Format::M3u, &fallback),
        Format::Pls => parse_text(bytes, Format::Pls, &fallback),
    }
}

/// The format of a file whose name did not say.
fn sniff(bytes: &[u8]) -> Option<Format> {
    let text = std::str::from_utf8(bytes)
        .ok()
        .map(|t| t.trim_start_matches('\u{feff}').trim_start());
    match text {
        Some(t)
            if t.get(..7)
                .is_some_and(|h| h.eq_ignore_ascii_case("#EXTM3U")) =>
        {
            Some(Format::M3u)
        }
        Some(t)
            if t.get(..10)
                .is_some_and(|h| h.eq_ignore_ascii_case("[playlist]")) =>
        {
            Some(Format::Pls)
        }
        // A MessagePack array or map (fixarray/fixmap, array16/32, map16/32).
        _ if matches!(bytes[0], 0x80..=0x9f | 0xdc..=0xdf) => Some(Format::Mympd),
        Some(t) if t.starts_with("http://") || t.starts_with("https://") => Some(Format::M3u),
        _ => None,
    }
}

/// Deepest nesting accepted (a favourites file is array → map → array → map, i.e. 4).
const MAX_DEPTH: usize = 8;

/// Walks the MessagePack structure without building it: fails on a truncated file, on a
/// reserved type byte, and when containers nest deeper than `max`. The decoder recurses per
/// level (and so does dropping its result), so a file of thousands of nested arrays must be
/// refused before it is decoded.
fn check_depth(bytes: &[u8], max: usize) -> Result<(), String> {
    let bad = || "the file is not valid MessagePack".to_owned();
    let mut pos = 0usize;
    // Items still to read in each open container.
    let mut open: Vec<u64> = Vec::new();
    let take = |pos: &mut usize, n: usize| -> Result<&[u8], String> {
        let end = pos
            .checked_add(n)
            .filter(|e| *e <= bytes.len())
            .ok_or_else(bad)?;
        let s = &bytes[*pos..end];
        *pos = end;
        Ok(s)
    };
    let be = |b: &[u8]| b.iter().fold(0u64, |a, x| (a << 8) | u64::from(*x));
    while pos < bytes.len() {
        let t = take(&mut pos, 1)?[0];
        // `skip`: payload bytes of a leaf; `children`: items of a container.
        let (skip, children): (u64, u64) = match t {
            0x00..=0x7f | 0xe0..=0xff | 0xc0 | 0xc2 | 0xc3 => (0, 0),
            0xcc | 0xd0 => (1, 0),
            0xcd | 0xd1 => (2, 0),
            0xce | 0xd2 | 0xca => (4, 0),
            0xcf | 0xd3 | 0xcb => (8, 0),
            0xa0..=0xbf => (u64::from(t & 0x1f), 0),
            0xd9 | 0xc4 => (be(take(&mut pos, 1)?), 0),
            0xda | 0xc5 => (be(take(&mut pos, 2)?), 0),
            0xdb | 0xc6 => (be(take(&mut pos, 4)?), 0),
            0xd4 => (2, 0),
            0xd5 => (3, 0),
            0xd6 => (5, 0),
            0xd7 => (9, 0),
            0xd8 => (17, 0),
            0xc7 => (be(take(&mut pos, 1)?) + 1, 0),
            0xc8 => (be(take(&mut pos, 2)?) + 1, 0),
            0xc9 => (be(take(&mut pos, 4)?) + 1, 0),
            0x90..=0x9f => (0, u64::from(t & 0x0f)),
            0x80..=0x8f => (0, u64::from(t & 0x0f) * 2),
            0xdc => (0, be(take(&mut pos, 2)?)),
            0xdd => (0, be(take(&mut pos, 4)?)),
            0xde => (0, be(take(&mut pos, 2)?) * 2),
            0xdf => (0, be(take(&mut pos, 4)?) * 2),
            0xc1 => return Err(bad()),
        };
        take(&mut pos, usize::try_from(skip).map_err(|_| bad())?)?;
        if children > 0 {
            if open.len() >= max {
                return Err("the file nests too deeply to be a favourites file".into());
            }
            open.push(children);
        } else {
            // A leaf, or an empty container, completes one item of its parent.
            while let Some(left) = open.last_mut() {
                *left -= 1;
                if *left > 0 {
                    break;
                }
                open.pop();
            }
        }
    }
    if open.is_empty() { Ok(()) } else { Err(bad()) }
}

/// "SomaFM - Groove Salad.m3u" → "SomaFM - Groove Salad"; directories and `_` are tidied.
fn station_name_from_file(file_name: &str) -> String {
    let base = file_name.rsplit(['/', '\\']).next().unwrap_or(file_name);
    let stem = base.rsplit_once('.').map_or(base, |(s, _)| s);
    stem.replace('_', " ").trim().to_owned()
}

// ---------------------------------------------------------------- myMPD ---

/// myMPD 26 keeps the favourites as one MessagePack array of maps: `Name`, `Image`,
/// `Homepage`, `Country`, `Region`, `Description`, `Genres[]`, `Languages[]` and `Streams[]`
/// of `{Uri, Codec, Bitrate}`. Older or hand-made files may use the singular `Genre` /
/// `Language`, a bare string for a stream, or a single map; all are accepted.
fn parse_mpack(bytes: &[u8]) -> Result<Parsed, String> {
    check_depth(bytes, MAX_DEPTH)?;
    let mut cursor = std::io::Cursor::new(bytes);
    let mut values = Vec::new();
    while (cursor.position() as usize) < bytes.len() {
        let v = rmpv::decode::read_value(&mut cursor)
            .map_err(|e| format!("the file is not valid MessagePack ({e})"))?;
        values.push(v);
        if values.len() > MAX_ENTRIES {
            break;
        }
    }
    let mut maps = Vec::new();
    for v in values {
        match v {
            Value::Array(items) => maps.extend(items),
            other => maps.push(other),
        }
    }
    let mut out = Parsed {
        format: Format::Mympd,
        entries: Vec::new(),
        problems: Vec::new(),
    };
    for (i, v) in maps.into_iter().enumerate() {
        if i >= MAX_ENTRIES {
            out.problems.push(ImportProblem {
                label: format!("entry {}", i + 1),
                reason: format!("only the first {MAX_ENTRIES} entries are read"),
            });
            break;
        }
        match mympd_entry(&v) {
            Ok(draft) => out.entries.push(Raw { draft }),
            Err(p) => out.problems.push(ImportProblem {
                label: p.0.unwrap_or_else(|| format!("entry {}", i + 1)),
                reason: p.1,
            }),
        }
    }
    if out.entries.is_empty() && out.problems.is_empty() {
        return Err("the file holds no stations".into());
    }
    Ok(out)
}

fn field<'a>(map: &'a [(Value, Value)], key: &str) -> Option<&'a Value> {
    map.iter()
        .find(|(k, _)| k.as_str().is_some_and(|k| k.eq_ignore_ascii_case(key)))
        .map(|(_, v)| v)
}

fn string(map: &[(Value, Value)], key: &str) -> String {
    field(map, key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned()
}

/// A list of strings, or one string (`Genres` / `Genre`).
fn strings(map: &[(Value, Value)], keys: &[&str]) -> Vec<String> {
    for key in keys {
        match field(map, key) {
            Some(Value::Array(a)) => {
                return a
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect();
            }
            Some(Value::String(s)) => {
                return s
                    .as_str()
                    .unwrap_or_default()
                    .split(',')
                    .map(|p| p.trim().to_owned())
                    .filter(|p| !p.is_empty())
                    .collect();
            }
            _ => {}
        }
    }
    Vec::new()
}

/// `Err((name, reason))`: the name is used as the problem's label when there is one.
fn mympd_entry(v: &Value) -> Result<StationDraft, (Option<String>, String)> {
    let Value::Map(map) = v else {
        return Err((None, "not a station entry".into()));
    };
    let name = string(map, "Name");
    let label = (!name.is_empty()).then(|| name.clone());
    let mut streams = Vec::new();
    let (mut codec, mut bitrate) = (String::new(), 0u32);
    match field(map, "Streams") {
        Some(Value::Array(list)) => {
            for s in list {
                match s {
                    Value::String(u) => {
                        streams.push(u.as_str().unwrap_or_default().trim().to_owned())
                    }
                    Value::Map(m) => {
                        let uri = string(m, "Uri");
                        if streams.is_empty() {
                            // The first stream describes the station.
                            codec = string(m, "Codec");
                            bitrate = field(m, "Bitrate")
                                .and_then(Value::as_u64)
                                .and_then(|b| u32::try_from(b).ok())
                                .unwrap_or(0);
                        }
                        streams.push(uri);
                    }
                    _ => {}
                }
            }
        }
        _ => {
            let uri = string(map, "Uri");
            if !uri.is_empty() {
                streams.push(uri);
            }
        }
    }
    streams.retain(|s| !s.is_empty());
    if streams.is_empty() {
        return Err((label, "no stream address".into()));
    }
    // `Region` refines the country ("UK" + "London"): kept in the country text.
    let country = {
        let (c, r) = (string(map, "Country"), string(map, "Region"));
        if c.is_empty() || r.is_empty() {
            format!("{c}{r}")
        } else {
            format!("{c}, {r}")
        }
    };
    Ok(StationDraft {
        name,
        streams,
        logo: string(map, "Image"),
        homepage: string(map, "Homepage"),
        country,
        language: strings(map, &["Languages", "Language"]).join(", "),
        codec,
        bitrate,
        tags: strings(map, &["Genres", "Genre"]),
        description: string(map, "Description"),
    })
}

// ------------------------------------------------------------ playlists ---

/// One address of a playlist with what the file said about it.
#[derive(Debug, Default, Clone)]
struct Item {
    url: String,
    title: String,
    logo: String,
    tags: Vec<String>,
}

fn parse_text(bytes: &[u8], format: Format, fallback: &str) -> Result<Parsed, String> {
    let text = String::from_utf8_lossy(bytes);
    let text = text.trim_start_matches('\u{feff}');
    let (items, playlist_title) = match format {
        Format::Pls => (pls_items(text), String::new()),
        _ => m3u_items(text),
    };
    if items.is_empty() {
        return Err("the playlist holds no addresses".into());
    }
    let default_name = if playlist_title.is_empty() {
        fallback
    } else {
        &playlist_title
    };
    // Entries with the same title are the mirrors of one station (SomaFM lists five); entries
    // with different titles are different stations; untitled ones are one station named after
    // the playlist.
    let mut out = Parsed {
        format,
        entries: Vec::new(),
        problems: Vec::new(),
    };
    let mut groups: Vec<(String, Vec<Item>)> = Vec::new();
    for item in items {
        let title = if item.title.is_empty() {
            default_name.to_owned()
        } else {
            item.title.clone()
        };
        match groups
            .iter_mut()
            .find(|(t, _)| t.eq_ignore_ascii_case(&title))
        {
            Some((_, g)) => g.push(item),
            None => groups.push((title, vec![item])),
        }
    }
    for (i, (name, group)) in groups.into_iter().enumerate() {
        if i >= MAX_ENTRIES {
            out.problems.push(ImportProblem {
                label: format!("entry {}", i + 1),
                reason: format!("only the first {MAX_ENTRIES} entries are read"),
            });
            break;
        }
        let first = &group[0];
        out.entries.push(Raw {
            draft: StationDraft {
                name,
                streams: group.iter().map(|g| g.url.clone()).collect(),
                logo: first.logo.clone(),
                tags: first.tags.clone(),
                ..StationDraft::default()
            },
        });
    }
    Ok(out)
}

/// The addresses of an `.m3u`/`.m3u8` with the `#EXTINF` title and logo that precede each, and
/// the playlist's own `#PLAYLIST:` title. Lines that are not http(s) addresses are kept as
/// they are: the check later names the reason (a file path, a relative name).
fn m3u_items(text: &str) -> (Vec<Item>, String) {
    let mut items = Vec::new();
    let mut pending = Item::default();
    let mut playlist = String::new();
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        if let Some(rest) = line.strip_prefix('#') {
            let (key, value) = rest.split_once(':').unwrap_or((rest, ""));
            let value = value.trim();
            match key.to_ascii_uppercase().as_str() {
                "EXTINF" => {
                    // `-1 tvg-logo="…" group-title="…",Title`: the title follows the first
                    // comma that is outside quotes (it may contain commas itself).
                    let title_at = first_unquoted_comma(value);
                    let (attrs, title) = match title_at {
                        Some(i) => (&value[..i], value[i + 1..].trim()),
                        None => (value, ""),
                    };
                    pending.title = title.to_owned();
                    if let Some(l) = attribute(attrs, "tvg-logo") {
                        pending.logo = l;
                    }
                    if let Some(g) = attribute(attrs, "group-title") {
                        pending.tags = vec![g];
                    }
                }
                "PLAYLIST" => playlist = value.to_owned(),
                "EXTIMG" => pending.logo = value.to_owned(),
                "EXTGENRE" => {
                    pending.tags = value.split(',').map(|t| t.trim().to_owned()).collect();
                }
                _ => {}
            }
        } else {
            pending.url = line.to_owned();
            items.push(std::mem::take(&mut pending));
        }
    }
    (items, playlist)
}

fn first_unquoted_comma(s: &str) -> Option<usize> {
    let mut quoted = false;
    for (i, c) in s.char_indices() {
        match c {
            '"' => quoted = !quoted,
            ',' if !quoted => return Some(i),
            _ => {}
        }
    }
    None
}

/// `key="value"` inside an `#EXTINF` attribute list.
fn attribute(attrs: &str, key: &str) -> Option<String> {
    let lower = attrs.to_ascii_lowercase();
    let start = lower.find(&format!("{key}=\""))? + key.len() + 2;
    let end = attrs[start..].find('"')? + start;
    Some(attrs[start..end].trim().to_owned())
}

/// `File1=` / `Title1=` pairs of a `.pls` (keys are case-insensitive, numbers may skip).
fn pls_items(text: &str) -> Vec<Item> {
    let mut files: Vec<(u32, String)> = Vec::new();
    let mut titles: Vec<(u32, String)> = Vec::new();
    for line in text.lines().map(str::trim) {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let k = k.trim().to_ascii_lowercase();
        let v = v.trim();
        let number = |p: &str| k.strip_prefix(p).and_then(|n| n.parse::<u32>().ok());
        if let Some(n) = number("file") {
            files.push((n, v.to_owned()));
        } else if let Some(n) = number("title") {
            titles.push((n, v.to_owned()));
        }
    }
    files.sort_by_key(|(n, _)| *n);
    files
        .into_iter()
        .map(|(n, url)| Item {
            url,
            title: titles
                .iter()
                .find(|(t, _)| *t == n)
                .map(|(_, t)| t.clone())
                .unwrap_or_default(),
            ..Item::default()
        })
        .collect()
}

// -------------------------------------------------------------- preview ---

/// Checks every entry and marks the ones the favourites (or an earlier entry) already have.
/// Nothing is saved.
pub fn preview(parsed: Parsed, store: &RadioStore) -> ImportPreview {
    let mut problems = parsed.problems;
    let mut drafts = Vec::new();
    for raw in parsed.entries {
        let label = if raw.draft.name.trim().is_empty() {
            raw.draft.streams.first().cloned().unwrap_or_default()
        } else {
            raw.draft.name.clone()
        };
        match validate::clean(raw.draft) {
            Ok(d) => drafts.push(d),
            Err(reason) => problems.push(ImportProblem { label, reason }),
        }
    }
    let marks = store.mark_duplicates(&drafts);
    ImportPreview {
        format: parsed.format.name().to_owned(),
        items: drafts
            .into_iter()
            .zip(marks)
            .map(|(station, duplicate)| ImportItem { station, duplicate })
            .collect(),
        problems,
    }
}

#[cfg(test)]
pub(crate) mod fixtures {
    use rmpv::Value;

    /// A synthetic favourites file with the structure of a real myMPD 26 export.
    pub fn mympd_file() -> Vec<u8> {
        let s = |v: &str| Value::String(v.into());
        let strs = |v: &[&str]| Value::Array(v.iter().map(|x| s(x)).collect());
        let station = |name: &str,
                       image: &str,
                       home: &str,
                       country: &str,
                       region: &str,
                       genres: &[&str],
                       streams: Vec<(&str, &str, u64)>| {
            Value::Map(vec![
                (s("Name"), s(name)),
                (s("Image"), s(image)),
                (s("Homepage"), s(home)),
                (s("Country"), s(country)),
                (s("Region"), s(region)),
                (s("Description"), s("")),
                (s("Added"), Value::from(1_700_000_000u64)),
                (s("Last-Modified"), Value::from(1_700_000_000u64)),
                (s("Genres"), strs(genres)),
                (s("Languages"), strs(&["English"])),
                (
                    s("Streams"),
                    Value::Array(
                        streams
                            .into_iter()
                            .map(|(u, c, b)| {
                                Value::Map(vec![
                                    (s("Uri"), s(u)),
                                    (s("Codec"), s(c)),
                                    (s("Bitrate"), Value::from(b)),
                                ])
                            })
                            .collect(),
                    ),
                ),
            ])
        };
        let list = Value::Array(vec![
            station(
                "Glass Wave",
                "https://pics.example.org/db/glass-wave.webp",
                "https://glasswave.example.com/",
                "France",
                "",
                &["Electronic", "Ambient"],
                vec![("http://stream.example.com/glass.aac", "AAC", 192)],
            ),
            station(
                "Harbour FM",
                "",
                "",
                "UK",
                "London",
                &["Indie"],
                vec![
                    ("https://stream.example.com/harbour", "MP3", 256),
                    ("https://mirror.example.com/harbour", "MP3", 128),
                ],
            ),
            station(
                "Broken Local",
                "",
                "",
                "",
                "",
                &[],
                vec![("http://nas/stream", "MP3", 128)],
            ),
        ]);
        let mut out = Vec::new();
        rmpv::encode::write_value(&mut out, &list).unwrap();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::fixtures::mympd_file;
    use super::*;

    fn run(bytes: &[u8], name: &str) -> ImportPreview {
        preview(parse(bytes, name).unwrap(), &RadioStore::memory())
    }

    #[test]
    fn a_mympd_favourites_file_is_read_field_by_field() {
        let p = run(&mympd_file(), "webradio_favorites.mpack");
        assert_eq!(p.format, "mympd");
        assert_eq!(p.items.len(), 2);
        let glass = &p.items[0].station;
        assert_eq!(glass.name, "Glass Wave");
        assert_eq!(glass.streams, ["http://stream.example.com/glass.aac"]);
        assert_eq!(glass.logo, "https://pics.example.org/db/glass-wave.webp");
        assert_eq!(glass.homepage, "https://glasswave.example.com/");
        assert_eq!(glass.country, "France");
        assert_eq!(glass.language, "English");
        assert_eq!((glass.codec.as_str(), glass.bitrate), ("AAC", 192));
        assert_eq!(glass.tags, ["Electronic", "Ambient"]);
        let harbour = &p.items[1].station;
        assert_eq!(harbour.streams.len(), 2, "mirrors are kept");
        assert_eq!(
            harbour.bitrate, 256,
            "the first stream describes the station"
        );
        assert_eq!(harbour.country, "UK, London");
        assert!(p.items.iter().all(|i| !i.duplicate));
        // The entry on the local network is a listed problem, not a station.
        assert_eq!(p.problems.len(), 1);
        assert_eq!(p.problems[0].label, "Broken Local");
        assert!(p.problems[0].reason.contains("local"), "{:?}", p.problems);
    }

    #[test]
    fn the_format_is_found_by_name_or_by_content() {
        let bytes = mympd_file();
        assert_eq!(parse(&bytes, "renamed.bin").unwrap().format, Format::Mympd);
        assert_eq!(parse(&bytes, "").unwrap().format, Format::Mympd);
        let m3u = b"#EXTM3U\nhttps://stream.example.com/a\n";
        assert_eq!(parse(m3u, "x.dat").unwrap().format, Format::M3u);
        let pls = b"[playlist]\nFile1=https://stream.example.com/a\n";
        assert_eq!(parse(pls, "x.dat").unwrap().format, Format::Pls);
        assert_eq!(
            parse(b"https://stream.example.com/a\n", "x.txt")
                .unwrap()
                .format,
            Format::M3u
        );
        assert!(parse(b"hello world", "x.txt").is_err());
        assert!(parse(b"", "x.m3u").is_err());
    }

    #[test]
    fn broken_and_hostile_mpack_files_fail_cleanly() {
        let good = mympd_file();
        // Truncated anywhere: an error, never a panic.
        for cut in [1, 5, 40, good.len() / 2, good.len() - 1] {
            assert!(parse(&good[..cut], "a.mpack").is_err(), "cut at {cut}");
        }
        // A claimed length far beyond the data.
        assert!(parse(&[0xdd, 0xff, 0xff, 0xff, 0xff, 0x01], "a.mpack").is_err());
        assert!(parse(&[0xdb, 0xff, 0xff, 0xff, 0xff, b'a'], "a.mpack").is_err());
        // Deep nesting.
        let deep = vec![0x91u8; 100_000];
        assert!(parse(&deep, "a.mpack").is_err());
        // Wrong shapes: numbers, entries that are not maps, empty arrays.
        assert!(parse(&[0x01], "a.mpack").unwrap().entries.is_empty());
        assert!(parse(&[0x90], "a.mpack").is_err());
        let p = parse(&[0x92, 0x01, 0xa1, b'x'], "a.mpack").unwrap();
        assert_eq!(p.problems.len(), 2);
        // Too big.
        let big = vec![0u8; MAX_FILE_BYTES + 1];
        assert!(parse(&big, "a.mpack").unwrap_err().contains("larger"));
    }

    #[test]
    fn mympd_variants_are_accepted() {
        let s = |v: &str| Value::String(v.into());
        let one = Value::Map(vec![
            (s("name"), s("Solo")),
            (s("Genre"), s("jazz, blues")),
            (s("Language"), s("French")),
            (
                s("Streams"),
                Value::Array(vec![s("https://stream.example.com/solo")]),
            ),
        ]);
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &one).unwrap();
        let p = run(&bytes, "x.mpack");
        let st = &p.items[0].station;
        assert_eq!(st.name, "Solo");
        assert_eq!(st.tags, ["jazz", "blues"]);
        assert_eq!(st.language, "French");
    }

    #[test]
    fn entries_without_name_or_stream_are_problems() {
        let s = |v: &str| Value::String(v.into());
        let list = Value::Array(vec![
            Value::Map(vec![
                (s("Name"), s("No stream")),
                (s("Streams"), Value::Array(vec![])),
            ]),
            Value::Map(vec![(
                s("Streams"),
                Value::Array(vec![Value::Map(vec![(
                    s("Uri"),
                    s("https://stream.example.com/x"),
                )])]),
            )]),
            Value::Map(vec![
                (s("Name"), s("Wrong scheme")),
                (s("Streams"), Value::Array(vec![s("file:///music/a.mp3")])),
            ]),
        ]);
        let mut bytes = Vec::new();
        rmpv::encode::write_value(&mut bytes, &list).unwrap();
        let p = run(&bytes, "x.mpack");
        assert!(p.items.is_empty());
        assert_eq!(p.problems.len(), 3);
        assert!(p.problems[0].reason.contains("no stream"));
        assert!(p.problems[1].reason.contains("no name"));
        assert!(p.problems[2].reason.contains("http"));
    }

    #[test]
    fn a_pls_with_mirrors_is_one_station() {
        let pls = "[playlist]\nnumberofentries=3\nFile1=https://ice1.example.com/groove\nTitle1=Groove Salad\nLength1=-1\n\
                   File2=https://ice2.example.com/groove\nTitle2=Groove Salad\nLength2=-1\n\
                   File3=https://ice1.example.com/drone\nTitle3=Drone Zone\nVersion=2\n";
        let p = run(pls.as_bytes(), "somafm.pls");
        assert_eq!(p.format, "pls");
        assert_eq!(p.items.len(), 2);
        assert_eq!(p.items[0].station.name, "Groove Salad");
        assert_eq!(p.items[0].station.streams.len(), 2);
        assert_eq!(p.items[1].station.name, "Drone Zone");
    }

    #[test]
    fn an_untitled_playlist_is_named_after_the_file() {
        let m3u = "#EXTM3U\nhttps://ice1.example.com/a\nhttps://ice2.example.com/a\n";
        let p = run(
            m3u.as_bytes(),
            "/var/lib/mpd/playlists/SomaFM_-_Secret Agent.m3u",
        );
        assert_eq!(p.items.len(), 1);
        assert_eq!(p.items[0].station.name, "SomaFM - Secret Agent");
        assert_eq!(p.items[0].station.streams.len(), 2);
    }

    #[test]
    fn m3u_titles_logos_and_genres_are_used() {
        let m3u = "\u{feff}#EXTM3U\n#PLAYLIST:Ignored\n\
            #EXTINF:-1 tvg-logo=\"https://img.example.com/a.png\" group-title=\"Jazz\",Alpha, the first\n\
            https://stream.example.com/alpha\n\
            #EXTIMG:https://img.example.com/b.png\n#EXTGENRE:Rock, Live\n#EXTINF:-1,Bravo\n\
            https://stream.example.com/bravo\n\
            \n#EXTINF:-1,Local file\n/music/a.mp3\n\
            #EXTINF:-1,Relative\nstreams/a.mp3\n";
        let p = run(m3u.as_bytes(), "x.m3u8");
        assert_eq!(p.items.len(), 2);
        let a = &p.items[0].station;
        assert_eq!(a.name, "Alpha, the first");
        assert_eq!(a.logo, "https://img.example.com/a.png");
        assert_eq!(a.tags, ["Jazz"]);
        let b = &p.items[1].station;
        assert_eq!(b.logo, "https://img.example.com/b.png");
        assert_eq!(b.tags, ["Rock", "Live"]);
        assert_eq!(p.problems.len(), 2);
        assert!(p.problems.iter().all(|x| x.reason.contains("http")));
    }

    #[test]
    fn already_present_and_repeated_stations_are_marked() {
        let store = RadioStore::memory();
        store
            .add(StationDraft {
                name: "Alpha".into(),
                streams: vec!["https://stream.example.com/alpha".into()],
                ..StationDraft::default()
            })
            .unwrap();
        let m3u = "#EXTINF:-1,Alpha again\nhttps://STREAM.example.com/alpha\n\
                   #EXTINF:-1,Bravo\nhttps://stream.example.com/bravo\n\
                   #EXTINF:-1,Bravo two\nhttps://stream.example.com/bravo\n";
        let p = preview(parse(m3u.as_bytes(), "x.m3u").unwrap(), &store);
        let marks: Vec<bool> = p.items.iter().map(|i| i.duplicate).collect();
        assert_eq!(marks, [true, false, true]);
    }

    #[test]
    fn crlf_and_whitespace_do_not_matter() {
        let pls = "[playlist]\r\n  File1 = https://stream.example.com/a \r\n title1 = A\r\n";
        let p = run(pls.as_bytes(), "x.pls");
        assert_eq!(p.items[0].station.streams, ["https://stream.example.com/a"]);
        assert_eq!(p.items[0].station.name, "A");
    }
}
