//! The typed views (`status`, songs, `idle`) on arbitrary `key: value` pairs, without the line
//! framing in front: each input line is split at its first `:`. This reaches the views faster
//! than `mpd_reply` and with keys the framing would refuse. Properties: no panic, and no view
//! grows beyond its input (a song's joined artists are bounded).
#![no_main]

use libfuzzer_sys::fuzz_target;
use tonearm::mpd::protocol::{MAX_ARTISTS_LEN, Response, Status, parse_idle, parse_songs};

fuzz_target!(|data: &[u8]| {
    let text = String::from_utf8_lossy(data);
    let pairs: Vec<(String, String)> = text
        .split('\n')
        .map(|l| match l.split_once(':') {
            Some((k, v)) => (k.to_owned(), v.trim_start_matches(' ').to_owned()),
            None => (l.to_owned(), String::new()),
        })
        .collect();
    let longest = pairs.iter().map(|(_, v)| v.len()).max().unwrap_or(0);
    let r = Response { pairs };
    let _ = r.get("file");
    let _ = Status::parse(&r);
    let _ = parse_idle(&r);
    if let Ok(songs) = parse_songs(&r) {
        for s in &songs {
            // Joined artists stop growing at the cap: at most one more ", " and value past it.
            let artist = s.artist.as_deref().unwrap_or_default();
            assert!(artist.len() <= MAX_ARTISTS_LEN + 2 + longest);
            let track = s.to_track();
            assert_eq!(track.is_some(), s.id.is_some());
        }
    }
});
