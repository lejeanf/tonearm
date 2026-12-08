//! Which copy to keep. In this order: lossless over lossy, then sample rate and bit depth,
//! then bit rate (in steps of 32 kbit/s, so near-equal files fall through), then the album
//! that is most complete, then the copy in the main library rather than in a downloads or
//! incoming folder, then the shorter and earlier path.

use std::cmp::Reverse;

/// What the ranking looks at in one copy.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Facts {
    pub path: String,
    pub lossless: bool,
    pub rate: u32,
    pub bits: u32,
    /// 0 when unknown.
    pub kbps: u32,
    pub album_complete: bool,
    pub album_tracks: u16,
    pub primary: bool,
}

/// Folder names that mark a place files wait in before they are filed.
const STAGING: [&str; 14] = [
    "downloads",
    "download",
    "incoming",
    "import",
    "imports",
    "complete",
    "completed",
    "unsorted",
    "inbox",
    "staging",
    "tmp",
    "temp",
    "torrents",
    "soulseek",
];

pub fn is_primary(path: &str) -> bool {
    let mut parts: Vec<&str> = path.split('/').collect();
    parts.pop();
    !parts
        .iter()
        .any(|p| STAGING.contains(&p.trim().to_ascii_lowercase().as_str()))
}

/// The file extension, lower case.
pub fn extension(path: &str) -> String {
    path.rsplit_once('.')
        .map(|(_, e)| e)
        .filter(|e| e.len() <= 5 && !e.contains('/'))
        .unwrap_or("")
        .to_ascii_lowercase()
}

/// Sample rate and bit depth from MPD's `Format` (`44100:16:2`); a float or unknown depth
/// is 0.
pub fn rate_bits(format: &str) -> (u32, u32) {
    let mut f = format.split(':');
    let rate = f.next().and_then(|r| r.parse().ok()).unwrap_or(0);
    let bits = f.next().and_then(|b| b.parse().ok()).unwrap_or(0);
    (rate, bits)
}

/// Whether a file is lossless: by container, and for `m4a` by a whole-number bit depth
/// (ALAC decodes to integers, AAC to floating point).
pub fn is_lossless(ext: &str, bits: u32) -> bool {
    match ext {
        "flac" | "wav" | "wave" | "aif" | "aiff" | "aifc" | "ape" | "wv" | "tta" | "dsf"
        | "dff" | "alac" => true,
        "m4a" | "mp4" => bits > 0,
        _ => false,
    }
}

/// Whether an album's track numbers run 1..n on each disc with no gap or zero.
pub fn is_complete(numbers: &[(u16, u16)]) -> bool {
    if numbers.is_empty() {
        return false;
    }
    let mut by_disc: std::collections::BTreeMap<u16, Vec<u16>> = std::collections::BTreeMap::new();
    for (disc, no) in numbers {
        by_disc.entry(*disc).or_default().push(*no);
    }
    by_disc.values_mut().all(|nos| {
        nos.sort_unstable();
        nos.iter()
            .enumerate()
            .all(|(i, n)| usize::from(*n) == i + 1)
    })
}

type Key = (bool, u32, u32, u32, bool, u16, bool);

fn key(f: &Facts) -> Key {
    (
        f.lossless,
        f.rate,
        f.bits,
        f.kbps / 32,
        f.album_complete,
        f.album_tracks,
        f.primary,
    )
}

const STAGES: [&str; 7] = [
    "lossless, the others are lossy",
    "highest sample rate",
    "highest bit depth",
    "highest bit rate",
    "its album is the complete one",
    "from the most complete album",
    "in the main library, not downloads or incoming",
];

fn differs(keys: &[Key], stage: usize) -> bool {
    let pick = |k: &Key| match stage {
        0 => u32::from(k.0),
        1 => k.1,
        2 => k.2,
        3 => k.3,
        4 => u32::from(k.4),
        5 => u32::from(k.5),
        _ => u32::from(k.6),
    };
    keys.iter().any(|k| pick(k) != pick(&keys[0]))
}

/// The index of the copy to keep and a short reason. `copies` must not be empty.
pub fn choose(copies: &[Facts]) -> (usize, String) {
    let keys: Vec<Key> = copies.iter().map(key).collect();
    let best = (0..copies.len())
        .min_by_key(|&i| (Reverse(keys[i]), copies[i].path.len(), &copies[i].path))
        .unwrap_or(0);
    let why = (0..STAGES.len())
        .find(|&s| differs(&keys, s))
        .map_or("the first by name", |s| STAGES[s]);
    (best, format!("Suggested: {why}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn f(path: &str) -> Facts {
        Facts {
            path: path.into(),
            lossless: true,
            rate: 44_100,
            bits: 16,
            kbps: 900,
            album_complete: true,
            album_tracks: 10,
            primary: true,
        }
    }

    #[test]
    fn lossless_beats_lossy_whatever_the_bit_rate() {
        let mut mp3 = f("A/B/01.mp3");
        mp3.lossless = false;
        mp3.kbps = 320;
        mp3.rate = 48_000;
        let flac = f("A/B/01.flac");
        let (i, why) = choose(&[mp3, flac]);
        assert_eq!(i, 1);
        assert!(why.contains("lossless"), "{why}");
    }

    #[test]
    fn rate_then_depth_then_bit_rate() {
        let mut hi = f("a/hi.flac");
        hi.rate = 96_000;
        hi.bits = 24;
        let lo = f("a/lo.flac");
        assert_eq!(choose(&[lo.clone(), hi.clone()]).0, 1);
        let mut deep = f("a/deep.flac");
        deep.bits = 24;
        let (i, why) = choose(&[lo.clone(), deep]);
        assert_eq!(i, 1);
        assert!(why.contains("bit depth"), "{why}");
        let mut a = f("a/a.mp3");
        a.lossless = false;
        a.kbps = 128;
        let mut b = f("a/b.mp3");
        b.lossless = false;
        b.kbps = 320;
        let (i, why) = choose(&[a, b]);
        assert_eq!(i, 1);
        assert!(why.contains("bit rate"), "{why}");
    }

    #[test]
    fn near_equal_bit_rates_fall_through_to_the_album() {
        let mut a = f("x/a.flac");
        a.kbps = 905;
        a.album_complete = false;
        a.album_tracks = 3;
        let mut b = f("y/b.flac");
        b.kbps = 910;
        let (i, why) = choose(&[a, b]);
        assert_eq!(i, 1);
        assert!(why.contains("album"), "{why}");
    }

    #[test]
    fn the_library_copy_beats_one_in_downloads_when_all_else_is_equal() {
        let mut dl = f("Downloads/Band/Album/01.flac");
        dl.primary = is_primary(&dl.path);
        let lib = f("Band/Album/01.flac");
        assert!(!dl.primary && lib.primary);
        let (i, why) = choose(&[dl, lib]);
        assert_eq!(i, 1);
        assert!(why.contains("main library"), "{why}");
    }

    #[test]
    fn identical_copies_pick_the_shorter_path_deterministically() {
        let a = f("b/longer/01.flac");
        let b = f("a/01.flac");
        assert_eq!(choose(&[a.clone(), b.clone()]).0, 1);
        assert_eq!(choose(&[b, a]).0, 0);
    }

    #[test]
    fn formats_and_containers() {
        assert_eq!(rate_bits("44100:16:2"), (44_100, 16));
        assert_eq!(rate_bits("48000:f:2"), (48_000, 0));
        assert_eq!(rate_bits(""), (0, 0));
        assert!(is_lossless("flac", 0));
        assert!(is_lossless("m4a", 16), "ALAC");
        assert!(!is_lossless("m4a", 0), "AAC");
        assert!(!is_lossless("mp3", 24));
        assert_eq!(extension("A/B/c.FLAC"), "flac");
        assert_eq!(extension("A.b/c"), "");
        assert!(is_primary("Band/Album/01.flac"));
        assert!(!is_primary("music/Incoming/Album/01.flac"));
        assert!(is_primary("Band/Downloads.flac"), "only folders count");
    }

    #[test]
    fn completeness_needs_every_number_on_every_disc() {
        assert!(is_complete(&[(1, 1), (1, 2), (1, 3)]));
        assert!(is_complete(&[(1, 1), (2, 1), (2, 2)]));
        assert!(!is_complete(&[(1, 1), (1, 3)]));
        assert!(!is_complete(&[(1, 0), (1, 1)]));
        assert!(!is_complete(&[]));
    }
}
