//! Library commands as MPD command lines: play an artist, an album or a track (optionally
//! shuffled or from a given track), add them to the queue, or play them next. Only paths that
//! are in the index are ever sent to MPD, so a client cannot queue an arbitrary file or URL.

use tonearm_proto::library::LibItem;

use super::model::Index;
use crate::mpd::protocol::quote;
use crate::ratings::Taste;

/// Most tracks one command adds (MPD's queue holds 16,384 by default).
pub const MAX_TRACKS: usize = 5000;

/// The paths an item stands for, in play order.
pub fn uris(index: &Index, item: &LibItem) -> Result<Vec<String>, String> {
    let out: Vec<String> = match item {
        LibItem::Track { uri } => match index.track(uri) {
            Some((_, t)) => vec![t.uri.clone()],
            None => return Err("That track is not in the library any more".into()),
        },
        LibItem::Album { id } => match index.album(*id) {
            Some(al) => al.tracks.iter().map(|t| t.uri.clone()).collect(),
            None => return Err("That album is not in the library any more".into()),
        },
        LibItem::Artist { id } => match index.artist(*id) {
            Some(ar) => ar
                .albums
                .iter()
                .filter_map(|id| index.album(*id))
                .flat_map(|al| al.tracks.iter().map(|t| t.uri.clone()))
                .collect(),
            None => return Err("That artist is not in the library any more".into()),
        },
    };
    if out.is_empty() {
        return Err("There is nothing to play".into());
    }
    if out.len() > MAX_TRACKS {
        return Err(format!("At most {MAX_TRACKS} tracks can be added at once"));
    }
    Ok(out)
}

fn add_line(uri: &str, pos: Option<&str>) -> Result<String, String> {
    let q = quote(uri).map_err(|_| "Invalid path".to_owned())?;
    Ok(match pos {
        Some(p) => format!("add {q} {p}"),
        None => format!("add {q}"),
    })
}

/// One step of a xorshift generator.
pub fn xorshift(mut x: u64) -> u64 {
    x ^= x << 13;
    x ^= x >> 7;
    x ^= x << 17;
    x
}

/// A small, seeded shuffle (Fisher-Yates with xorshift): no extra dependency, and testable.
pub fn shuffle<T>(v: &mut [T], mut seed: u64) {
    if seed == 0 {
        seed = 0x9E37_79B9_7F4A_7C15;
    }
    for i in (1..v.len()).rev() {
        seed = xorshift(seed);
        let j = (seed % (i as u64 + 1)) as usize;
        v.swap(i, j);
    }
}

/// Replace the queue and play. `from`: a track of the item to start at (ignored when
/// shuffling, and when it is not part of the item). Shuffling follows the ratings.
pub fn plan_play(
    index: &Index,
    item: &LibItem,
    shuffled: bool,
    from: Option<&str>,
    taste: &Taste,
    seed: u64,
) -> Result<Vec<String>, String> {
    let mut list = uris(index, item)?;
    let mut start = 0;
    if shuffled {
        taste.shuffle(&mut list, |u| u, seed);
    } else if let Some(f) = from {
        start = list.iter().position(|u| u == f).unwrap_or(0);
    }
    let mut lines = Vec::with_capacity(list.len() + 2);
    lines.push("clear".to_owned());
    for u in &list {
        lines.push(add_line(u, None)?);
    }
    lines.push(format!("play {start}"));
    Ok(lines)
}

pub fn plan_append(index: &Index, item: &LibItem) -> Result<Vec<String>, String> {
    uris(index, item)?
        .iter()
        .map(|u| add_line(u, None))
        .collect()
}

/// Add right after the current track (`+0`, MPD 0.23.3 or later): added last to first, each
/// right after the current one, so they end up in order.
pub fn plan_next(index: &Index, item: &LibItem) -> Result<Vec<String>, String> {
    uris(index, item)?
        .iter()
        .rev()
        .map(|u| add_line(u, Some("+0")))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::super::model::DbSong;
    use super::*;

    fn index() -> Index {
        let s = |uri: &str, album: &str, track: u16| DbSong {
            uri: uri.into(),
            artist: "A".into(),
            album: album.into(),
            track,
            year: Some(if album == "Old" { 1990 } else { 2000 }),
            ..DbSong::default()
        };
        Index::build(
            vec![
                s("a/new/1.flac", "New", 1),
                s("a/new/2 \"q\".flac", "New", 2),
                s("a/old/1.flac", "Old", 1),
            ],
            1,
            0,
        )
    }

    #[test]
    fn an_album_plays_in_order_and_from_a_track() {
        let idx = index();
        let new = idx.albums.iter().find(|a| a.title == "New").unwrap().id;
        let lines = plan_play(
            &idx,
            &LibItem::Album { id: new },
            false,
            None,
            &Taste::default(),
            1,
        )
        .unwrap();
        assert_eq!(
            lines,
            [
                "clear",
                r#"add "a/new/1.flac""#,
                r#"add "a/new/2 \"q\".flac""#,
                "play 0"
            ]
        );
        let lines = plan_play(
            &idx,
            &LibItem::Album { id: new },
            false,
            Some("a/new/2 \"q\".flac"),
            &Taste::default(),
            1,
        )
        .unwrap();
        assert_eq!(lines.last().unwrap(), "play 1");
    }

    #[test]
    fn an_artist_plays_oldest_album_first_and_shuffle_keeps_every_track() {
        let idx = index();
        let ar = idx.artists[0].id;
        let lines = plan_play(
            &idx,
            &LibItem::Artist { id: ar },
            false,
            None,
            &Taste::default(),
            1,
        )
        .unwrap();
        assert_eq!(lines[1], r#"add "a/old/1.flac""#);
        let mut shuffled = plan_play(
            &idx,
            &LibItem::Artist { id: ar },
            true,
            None,
            &Taste::default(),
            99,
        )
        .unwrap();
        assert_eq!(shuffled.len(), 5);
        assert_eq!(shuffled.last().unwrap(), "play 0");
        shuffled.sort();
        let mut plain = lines;
        plain.sort();
        assert_eq!(shuffled, plain);
    }

    #[test]
    fn next_adds_in_reverse_after_the_current_track() {
        let idx = index();
        let new = idx.albums.iter().find(|a| a.title == "New").unwrap().id;
        assert_eq!(
            plan_next(&idx, &LibItem::Album { id: new }).unwrap(),
            [r#"add "a/new/2 \"q\".flac" +0"#, r#"add "a/new/1.flac" +0"#]
        );
        assert_eq!(
            plan_append(
                &idx,
                &LibItem::Track {
                    uri: "a/old/1.flac".into()
                }
            )
            .unwrap(),
            [r#"add "a/old/1.flac""#]
        );
    }

    #[test]
    fn unknown_items_and_paths_are_refused() {
        let idx = index();
        for item in [
            LibItem::Album { id: 12345 },
            LibItem::Artist { id: 12345 },
            LibItem::Track {
                uri: "/etc/passwd".into(),
            },
            LibItem::Track {
                uri: "http://example.com/s".into(),
            },
        ] {
            assert!(
                plan_play(&idx, &item, false, None, &Taste::default(), 1).is_err(),
                "{item:?}"
            );
            assert!(plan_append(&idx, &item).is_err(), "{item:?}");
        }
    }

    #[test]
    fn shuffle_is_a_permutation() {
        let mut v: Vec<u32> = (0..50).collect();
        shuffle(&mut v, 7);
        assert_ne!(v, (0..50).collect::<Vec<_>>());
        v.sort_unstable();
        assert_eq!(v, (0..50).collect::<Vec<_>>());
        let mut one = [1];
        shuffle(&mut one, 0);
        assert_eq!(one, [1]);
    }
}
