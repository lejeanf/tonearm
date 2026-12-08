//! Reading MPD's database: the song list in windows, `stats` and the scan state.
//!
//! The whole database is read with `find "(modified-since '0')" window A:B`, a thousand songs
//! at a time, on a connection of its own: one huge `listallinfo` would overflow MPD's output
//! buffer (8 MiB by default) on a large library and would hold a connection for seconds,
//! while windows keep each reply around a megabyte and leave the player's connections free.
//! Needs MPD 0.21 or later (filter expressions and windows).

use super::model::DbSong;
use crate::mpd::Conn;
use crate::mpd::MpdError;
use crate::mpd::protocol::{ProtoError, Response, quote};

/// Songs per request.
pub const WINDOW: usize = 1000;
/// A library larger than this is refused (memory guard).
pub const MAX_SONGS: usize = 500_000;

/// What `stats` says about the database.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct DbStats {
    /// Unix time of the last database update.
    pub db_update: u64,
    pub songs: u64,
}

pub fn parse_stats(r: &Response) -> DbStats {
    let num = |k: &str| r.get(k).and_then(|v| v.trim().parse().ok()).unwrap_or(0);
    DbStats {
        db_update: num("db_update"),
        songs: num("songs"),
    }
}

/// Whether `status` says a database update is running.
pub fn is_updating(r: &Response) -> bool {
    r.get("updating_db").is_some()
}

/// The leading number of a tag such as `3/12`, `03` or `2001-05-01`.
fn leading_number(v: &str) -> Option<u32> {
    let digits: String = v
        .trim()
        .chars()
        .take_while(char::is_ascii_digit)
        .take(9)
        .collect();
    digits.parse().ok()
}

fn small(v: &str) -> u16 {
    leading_number(v)
        .and_then(|n| u16::try_from(n).ok())
        .unwrap_or(0)
}

fn year(v: &str) -> Option<u16> {
    let t = v.trim();
    if t.len() < 4 || !t.as_bytes()[..4].iter().all(u8::is_ascii_digit) {
        return None;
    }
    let y: u16 = t[..4].parse().ok()?;
    (1000..=2999).contains(&y).then_some(y)
}

fn duration_ms(v: &str) -> Option<u32> {
    let s: f64 = v.trim().parse().ok()?;
    if !s.is_finite() || s < 0.0 {
        return None;
    }
    Some((s * 1000.0).round().min(f64::from(u32::MAX)) as u32)
}

fn first(slot: &mut String, v: &str) {
    if slot.is_empty() {
        v.clone_into(slot);
    }
}

/// The songs of a database reply (`find`, `listallinfo`, `lsinfo`). A song starts at its
/// `file` line; `directory` and `playlist` entries and their attributes are skipped. Tag
/// values are read leniently (a track number of `A1` is 0): one odd file must not stop the
/// whole library from loading.
pub fn parse_db_songs(r: &Response) -> Vec<DbSong> {
    let mut out: Vec<DbSong> = Vec::new();
    let mut in_song = false;
    let mut original_year: Option<u16> = None;
    let finish = |out: &mut Vec<DbSong>, oy: &mut Option<u16>| {
        if let (Some(s), Some(y)) = (out.last_mut(), oy.take()) {
            // The original release year is what people file albums by.
            s.year = Some(y);
        }
    };
    for (k, v) in &r.pairs {
        let key = k.to_ascii_lowercase();
        match key.as_str() {
            "file" => {
                finish(&mut out, &mut original_year);
                out.push(DbSong {
                    uri: v.clone(),
                    ..DbSong::default()
                });
                in_song = true;
                continue;
            }
            "directory" | "playlist" => {
                finish(&mut out, &mut original_year);
                in_song = false;
                continue;
            }
            _ => {}
        }
        if !in_song {
            continue;
        }
        let Some(s) = out.last_mut() else { continue };
        match key.as_str() {
            "title" => first(&mut s.title, v),
            "artist" => first(&mut s.artist, v),
            "artistsort" => first(&mut s.artist_sort, v),
            "albumartist" => first(&mut s.album_artist, v),
            "albumartistsort" => first(&mut s.album_artist_sort, v),
            "album" => first(&mut s.album, v),
            "track" => s.track = small(v),
            "disc" => s.disc = small(v),
            "date" => {
                if s.year.is_none() {
                    s.year = year(v);
                }
            }
            "originaldate" => original_year = year(v).or(original_year),
            "duration" => {
                if let Some(ms) = duration_ms(v) {
                    s.duration_ms = ms;
                }
            }
            "time" if s.duration_ms == 0 => {
                s.duration_ms = leading_number(v).map_or(0, |n| n.saturating_mul(1000));
            }
            "format" => first(&mut s.format, v),
            "musicbrainz_albumid" => first(&mut s.mb_album, v),
            "genre" => first(&mut s.genre, v),
            "musicbrainz_trackid" => first(&mut s.mb_track, v),
            "musicbrainz_albumartistid" => first(&mut s.mb_album_artist, v),
            "musicbrainz_artistid" => first(&mut s.mb_artist, v),
            "last-modified" => first(&mut s.modified, v),
            _ => {}
        }
    }
    finish(&mut out, &mut original_year);
    out
}

/// The `find` line for one window.
pub fn window_command(start: usize) -> String {
    // The filter is a constant: quoting cannot fail.
    let filter = quote("(modified-since '0')").unwrap_or_default();
    format!("find {filter} window {start}:{}", start + WINDOW)
}

/// Every song, a window at a time, on `conn`. `stats` is read before and after: when the
/// database changed in between the read is incoherent and is retried by the caller.
pub async fn read_all(conn: &mut Conn) -> Result<(Vec<DbSong>, DbStats), MpdError> {
    let before = parse_stats(&conn.command("stats").await?);
    let mut out = Vec::with_capacity(usize::try_from(before.songs).unwrap_or(0).min(MAX_SONGS));
    let mut start = 0;
    loop {
        let r = conn.command(&window_command(start)).await?;
        let songs = parse_db_songs(&r);
        let n = songs.len();
        out.extend(songs);
        if out.len() > MAX_SONGS {
            return Err(MpdError::Proto(ProtoError::Unexpected(format!(
                "the library has more than {MAX_SONGS} songs"
            ))));
        }
        if n < WINDOW {
            break;
        }
        start += WINDOW;
        // Let the player's tasks run between windows.
        tokio::task::yield_now().await;
    }
    let after = parse_stats(&conn.command("stats").await?);
    if after.db_update != before.db_update {
        return Err(MpdError::Proto(ProtoError::Unexpected(
            "the database changed while it was being read".into(),
        )));
    }
    Ok((out, after))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply(lines: &[(&str, &str)]) -> Response {
        Response {
            pairs: lines
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                .collect(),
        }
    }

    #[test]
    fn songs_are_read_with_lenient_tags() {
        let r = reply(&[
            ("directory", "A"),
            ("Last-Modified", "2020-01-01T00:00:00Z"),
            ("file", "A/B/01.flac"),
            ("Last-Modified", "2021-02-03T04:05:06Z"),
            ("Format", "44100:16:2"),
            ("Artist", "First"),
            ("Artist", "Second"),
            ("AlbumArtist", "Band"),
            ("Title", "Song"),
            ("Album", "Record"),
            ("Track", "3/12"),
            ("Disc", "2/2"),
            ("Date", "2001-05-01"),
            ("OriginalDate", "1999"),
            ("Time", "200"),
            ("duration", "199.876"),
            ("MUSICBRAINZ_ALBUMID", "abc"),
            ("MUSICBRAINZ_ALBUMARTISTID", "aa1"),
            ("MUSICBRAINZ_ARTISTID", "ar1"),
            ("playlist", "A/list.m3u"),
            ("Last-Modified", "2020-01-01T00:00:00Z"),
            ("file", "A/B/02.flac"),
            ("Track", "A1"),
            ("Date", "unknown"),
            ("duration", "nan"),
        ]);
        let songs = parse_db_songs(&r);
        assert_eq!(songs.len(), 2);
        let s = &songs[0];
        assert_eq!(s.uri, "A/B/01.flac");
        assert_eq!(s.artist, "First");
        assert_eq!(s.album_artist, "Band");
        assert_eq!((s.track, s.disc), (3, 2));
        assert_eq!(s.year, Some(1999), "the original year wins");
        assert_eq!(s.duration_ms, 199_876);
        assert_eq!(s.format, "44100:16:2");
        assert_eq!(s.mb_album, "abc");
        assert_eq!(
            (s.mb_album_artist.as_str(), s.mb_artist.as_str()),
            ("aa1", "ar1")
        );
        assert_eq!(s.modified, "2021-02-03T04:05:06Z");
        let t = &songs[1];
        assert_eq!((t.track, t.year, t.duration_ms), (0, None, 0));
    }

    #[test]
    fn stats_and_window_lines() {
        let s = parse_stats(&reply(&[("songs", "17449"), ("db_update", "1700000000")]));
        assert_eq!(
            s,
            DbStats {
                db_update: 1_700_000_000,
                songs: 17_449
            }
        );
        assert_eq!(
            window_command(2000),
            r#"find "(modified-since '0')" window 2000:3000"#
        );
        assert!(is_updating(&reply(&[("updating_db", "3")])));
        assert!(!is_updating(&reply(&[("state", "stop")])));
    }
}
