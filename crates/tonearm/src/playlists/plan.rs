//! Playlist commands as MPD command lines (pure, so they are unit-tested without a daemon).
//!
//! A client never sends MPD text or paths: it names a playlist and a library item (checked
//! against the index) or queue entries (read from MPD), so a playlist cannot be made to point
//! at an arbitrary file.

use tonearm_proto::library::LibItem;
use tonearm_proto::playlist::{MAX_TRACKS, PlaylistTrack, clean_name, existing_name_ok};

use crate::library::model::Index;
use crate::library::play as lib_play;
use crate::mpd::protocol::quote;

/// A new playlist's name, trimmed and checked.
pub fn new_name(raw: &str) -> Result<String, String> {
    clean_name(raw).map_err(str::to_owned)
}

/// An existing playlist's name, as MPD wants it.
pub fn existing_name(raw: &str) -> Result<&str, String> {
    if existing_name_ok(raw) {
        Ok(raw)
    } else {
        Err("That is not a playlist name".to_owned())
    }
}

fn q(s: &str) -> Result<String, String> {
    quote(s).map_err(|_| "Invalid text".to_owned())
}

/// The tracks of a library item, every one in the index.
pub fn library_uris(index: &Index, item: &LibItem) -> Result<Vec<String>, String> {
    let out = lib_play::uris(index, item)?;
    if out.is_empty() {
        return Err("There is nothing to add".to_owned());
    }
    Ok(out)
}

/// What is not in the playlist yet (nor twice in `wanted`), and how many were left out.
pub fn fresh(existing: &[String], wanted: Vec<String>) -> Result<(Vec<String>, usize), String> {
    let mut seen: std::collections::HashSet<&str> = existing.iter().map(String::as_str).collect();
    let total = wanted.len();
    let mut keep = Vec::with_capacity(total);
    for u in &wanted {
        if seen.insert(u.as_str()) {
            keep.push(u.clone());
        }
    }
    if existing.len() + keep.len() > MAX_TRACKS {
        return Err(format!("A playlist holds at most {MAX_TRACKS} tracks"));
    }
    let skipped = total - keep.len();
    Ok((keep, skipped))
}

/// "Added 9 tracks, 3 were already there", "Already in the playlist".
pub fn add_note(added: usize, skipped: usize) -> String {
    let tracks = |n: usize| {
        if n == 1 {
            "1 track".to_owned()
        } else {
            format!("{n} tracks")
        }
    };
    match (added, skipped) {
        (0, 1) => "Already in the playlist".to_owned(),
        (0, n) => format!("All {n} are already in the playlist"),
        (a, 0) => format!("Added {}", tracks(a)),
        (a, 1) => format!("Added {}, 1 was already there", tracks(a)),
        (a, n) => format!("Added {}, {n} were already there", tracks(a)),
    }
}

/// Put `uri` back at `pos` (at the end when `pos` is past it).
pub fn restore_line(name: &str, uri: &str, pos: Option<u32>) -> Result<String, String> {
    let line = format!("playlistadd {} {}", q(name)?, q(uri)?);
    Ok(match pos {
        Some(p) => format!("{line} {p}"),
        None => line,
    })
}

pub fn add_lines(name: &str, uris: &[String]) -> Result<Vec<String>, String> {
    let n = q(name)?;
    uris.iter()
        .map(|u| Ok(format!("playlistadd {n} {}", q(u)?)))
        .collect()
}

/// MPD has no "make an empty playlist": add one track and take it out again.
pub fn create_lines(name: &str, seed_uri: &str) -> Result<Vec<String>, String> {
    let n = q(name)?;
    Ok(vec![
        format!("playlistadd {n} {}", q(seed_uri)?),
        format!("playlistdelete {n} 0"),
    ])
}

pub fn rename_line(name: &str, to: &str) -> Result<String, String> {
    Ok(format!("rename {} {}", q(name)?, q(to)?))
}

pub fn delete_line(name: &str) -> Result<String, String> {
    Ok(format!("rm {}", q(name)?))
}

pub fn remove_line(name: &str, pos: u32) -> Result<String, String> {
    Ok(format!("playlistdelete {} {pos}", q(name)?))
}

pub fn move_line(name: &str, from: u32, to: u32) -> Result<String, String> {
    Ok(format!("playlistmove {} {from} {to}", q(name)?))
}

/// Replace the queue with the playlist and play. Missing files are left out (MPD would stop
/// at the first one). `from`: the position of the entry to start at (ignored when shuffling).
pub fn play_lines(
    tracks: &[PlaylistTrack],
    shuffle: bool,
    from: Option<u32>,
    seed: u64,
) -> Result<Vec<String>, String> {
    let mut playable: Vec<(usize, &str)> = tracks
        .iter()
        .enumerate()
        .filter(|(_, t)| !t.missing)
        .map(|(i, t)| (i, t.uri.as_str()))
        .collect();
    check_size(tracks, playable.len())?;
    let mut start = 0;
    if shuffle {
        lib_play::shuffle(&mut playable, seed);
    } else if let Some(f) = from {
        let f = f as usize;
        if tracks.get(f).is_some_and(|t| t.missing) {
            return Err("That track is missing from the library".to_owned());
        }
        start = playable.iter().position(|(i, _)| *i == f).unwrap_or(0);
    }
    let mut lines = Vec::with_capacity(playable.len() + 2);
    lines.push("clear".to_owned());
    for (_, u) in &playable {
        lines.push(format!("add {}", q(u)?));
    }
    lines.push(format!("play {start}"));
    Ok(lines)
}

/// Append to the queue, or (`next`) put right after the current track, in order.
pub fn queue_lines(tracks: &[PlaylistTrack], next: bool) -> Result<Vec<String>, String> {
    let uris: Vec<&str> = tracks
        .iter()
        .filter(|t| !t.missing)
        .map(|t| t.uri.as_str())
        .collect();
    check_size(tracks, uris.len())?;
    let line = |u: &str| -> Result<String, String> {
        Ok(if next {
            format!("add {} +0", q(u)?)
        } else {
            format!("add {}", q(u)?)
        })
    };
    if next {
        uris.iter().rev().map(|u| line(u)).collect()
    } else {
        uris.iter().map(|u| line(u)).collect()
    }
}

fn check_size(all: &[PlaylistTrack], playable: usize) -> Result<(), String> {
    if playable == 0 {
        return Err(if all.is_empty() {
            "The playlist is empty".to_owned()
        } else {
            "Every track of this playlist is missing from the library".to_owned()
        });
    }
    if playable > MAX_TRACKS {
        return Err(format!("At most {MAX_TRACKS} tracks can be played at once"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::DbSong;

    fn index() -> Index {
        let s = |uri: &str, album: &str, track: u16| DbSong {
            uri: uri.into(),
            artist: "A".into(),
            album: album.into(),
            track,
            ..DbSong::default()
        };
        Index::build(
            vec![s("a/1.flac", "X", 1), s("a/2 \"q\".flac", "X", 2)],
            1,
            0,
        )
    }

    fn t(uri: &str, missing: bool) -> PlaylistTrack {
        PlaylistTrack {
            uri: uri.into(),
            title: uri.into(),
            artist: String::new(),
            album: String::new(),
            ms: 0,
            album_id: None,
            missing,
        }
    }

    #[test]
    fn only_library_items_are_added_and_duplicates_are_skipped() {
        let idx = index();
        let album = idx.albums[0].id;
        let all = library_uris(&idx, &LibItem::Album { id: album }).unwrap();
        assert_eq!(all, ["a/1.flac", "a/2 \"q\".flac"]);
        for bad in [
            "/etc/passwd",
            "a/other.flac",
            "a/1.flac
clear",
        ] {
            let item = LibItem::Track { uri: bad.into() };
            assert!(library_uris(&idx, &item).is_err(), "{bad:?}");
        }
        let (keep, skipped) = fresh(
            &["a/1.flac".into()],
            vec!["a/2.flac".into(), "a/1.flac".into(), "a/2.flac".into()],
        )
        .unwrap();
        assert_eq!((keep, skipped), (vec!["a/2.flac".to_owned()], 2));
        assert!(fresh(&vec!["x".into(); MAX_TRACKS], vec!["y".into()]).is_err());
        assert_eq!(add_note(9, 3), "Added 9 tracks, 3 were already there");
        assert_eq!(add_note(1, 0), "Added 1 track");
        assert_eq!(add_note(2, 1), "Added 2 tracks, 1 was already there");
        assert_eq!(add_note(0, 1), "Already in the playlist");
        assert_eq!(add_note(0, 4), "All 4 are already in the playlist");
    }

    #[test]
    fn editing_commands_quote_every_name_and_path() {
        assert_eq!(
            add_lines("My \"mix\"", &["a/1.flac".into()]).unwrap(),
            [r#"playlistadd "My \"mix\"" "a/1.flac""#]
        );
        assert_eq!(
            create_lines("New", "a/1.flac").unwrap(),
            [
                r#"playlistadd "New" "a/1.flac""#,
                r#"playlistdelete "New" 0"#
            ]
        );
        assert_eq!(rename_line("A", "B").unwrap(), r#"rename "A" "B""#);
        assert_eq!(delete_line("A").unwrap(), r#"rm "A""#);
        assert_eq!(remove_line("A", 3).unwrap(), r#"playlistdelete "A" 3"#);
        assert_eq!(move_line("A", 3, 1).unwrap(), r#"playlistmove "A" 3 1"#);
        assert_eq!(
            restore_line("A", "a/1.flac", Some(2)).unwrap(),
            r#"playlistadd "A" "a/1.flac" 2"#
        );
        assert_eq!(
            restore_line("A", "a/1.flac", None).unwrap(),
            r#"playlistadd "A" "a/1.flac""#
        );
        assert!(delete_line("a\nclear").is_err());
        assert!(new_name("a/b").is_err());
        assert_eq!(new_name(" ok ").unwrap(), "ok");
        assert!(existing_name("a/b").is_err());
    }

    #[test]
    fn playing_skips_missing_files_and_keeps_the_start() {
        let tracks = [
            t("a/1.flac", false),
            t("gone.flac", true),
            t("a/2.flac", false),
        ];
        let lines = play_lines(&tracks, false, None, 1).unwrap();
        assert_eq!(
            lines,
            ["clear", r#"add "a/1.flac""#, r#"add "a/2.flac""#, "play 0"]
        );
        // Entry 2 is the second playable one.
        assert_eq!(
            play_lines(&tracks, false, Some(2), 1)
                .unwrap()
                .last()
                .unwrap(),
            "play 1"
        );
        assert!(play_lines(&tracks, false, Some(1), 1).is_err());
        // Out of range starts at the top; shuffling keeps every playable track.
        assert_eq!(
            play_lines(&tracks, false, Some(99), 1)
                .unwrap()
                .last()
                .unwrap(),
            "play 0"
        );
        let mut shuffled = play_lines(&tracks, true, Some(2), 7).unwrap();
        assert_eq!(
            (shuffled.len(), shuffled.last().unwrap().as_str()),
            (4, "play 0")
        );
        shuffled.sort();
        assert!(shuffled.contains(&r#"add "a/2.flac""#.to_owned()));
    }

    #[test]
    fn empty_and_all_missing_playlists_say_so() {
        assert_eq!(
            play_lines(&[], false, None, 1),
            Err("The playlist is empty".into())
        );
        let err = queue_lines(&[t("gone", true)], false).unwrap_err();
        assert!(err.contains("missing"), "{err}");
    }

    #[test]
    fn queueing_next_adds_in_reverse_after_the_current_track() {
        let tracks = [t("a/1.flac", false), t("a/2.flac", false)];
        assert_eq!(
            queue_lines(&tracks, true).unwrap(),
            [r#"add "a/2.flac" +0"#, r#"add "a/1.flac" +0"#]
        );
        assert_eq!(
            queue_lines(&tracks, false).unwrap(),
            [r#"add "a/1.flac""#, r#"add "a/2.flac""#]
        );
    }
}
