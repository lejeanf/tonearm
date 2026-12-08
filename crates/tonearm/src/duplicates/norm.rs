//! Names for comparing: an artist and a title with the noise taken out, and the version
//! marks (live, remix, demo, ...) kept apart so they never merge by name alone.
//!
//! Removed as noise: "feat. X", remaster marks ("Remastered 2011", "2011 Remaster"), edition
//! and content marks ("Deluxe", "Explicit", "Bonus Track"), mono/stereo, "Album Version",
//! a lone year, case, accents and punctuation. Kept as a version mark: live, remix (with the
//! remixer's name), acoustic, demo, instrumental, edit, extended, unplugged, session,
//! karaoke, cover. Anything else in brackets stays part of the title ("(Part 2)").

use std::collections::BTreeSet;

use tonearm_proto::library::fold;

/// A title split into what identifies the song and what marks a version of it.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct NormTitle {
    pub core: String,
    pub versions: BTreeSet<String>,
}

/// Letters and digits of the folded text, single-spaced; "&" reads as "and".
fn squash(folded: &str) -> String {
    let mut out = String::with_capacity(folded.len());
    let mut gap = false;
    for c in folded.chars() {
        if c == '&' {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str("and");
            gap = true;
        } else if c.is_alphanumeric() {
            if gap && !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            out.push(c);
            gap = false;
        } else if c == '\'' || c == '\u{2019}' {
            // "don't" and "dont" are one word.
        } else {
            gap = true;
        }
    }
    out.trim().to_owned()
}

fn is_year(s: &str) -> bool {
    s.len() == 4 && s.bytes().all(|b| b.is_ascii_digit())
}

fn starts_feat(s: &str) -> bool {
    ["feat", "ft", "featuring", "w/"].iter().any(|p| {
        s.strip_prefix(p)
            .is_some_and(|rest| rest.is_empty() || rest.starts_with(['.', ' ', '/']))
    })
}

enum Mark {
    Noise,
    Version(String),
    Keep,
}

/// What a bracketed or dash-separated part means (`seg` is folded).
fn classify(seg: &str) -> Mark {
    let s = seg.trim();
    let words: Vec<&str> = s
        .split(|c: char| !c.is_alphanumeric() && c != '/')
        .filter(|w| !w.is_empty())
        .collect();
    let has = |w: &str| words.contains(&w);
    if s.is_empty() || starts_feat(s) || words.iter().all(|w| is_year(w)) {
        return Mark::Noise;
    }
    if s.contains("remaster")
        || has("deluxe")
        || has("explicit")
        || has("clean")
        || has("mono")
        || has("stereo")
        || has("bonus")
        || (has("album") && has("version"))
        || (has("original") && has("version") && words.len() == 2)
    {
        return Mark::Noise;
    }
    if has("live") || s.starts_with("live ") || s.contains("en vivo") {
        return Mark::Version("live".into());
    }
    if s.contains("remix") || has("rmx") || has("mix") || has("rework") || has("dub") {
        let name: String = squash(s);
        return Mark::Version(format!("remix:{name}"));
    }
    for (word, tag) in [
        ("acoustic", "acoustic"),
        ("demo", "demo"),
        ("instrumental", "instrumental"),
        ("karaoke", "karaoke"),
        ("unplugged", "unplugged"),
        ("session", "session"),
        ("extended", "extended"),
        ("edit", "edit"),
        ("cover", "cover"),
    ] {
        if has(word) {
            return Mark::Version(tag.into());
        }
    }
    Mark::Keep
}

/// Splits `title` into its main part and the bracketed / dash-separated parts.
fn parts(title: &str) -> (String, Vec<String>) {
    let mut main = String::new();
    let mut extra: Vec<String> = Vec::new();
    let mut depth = 0usize;
    let mut cur = String::new();
    for c in title.chars() {
        match c {
            '(' | '[' => {
                if depth == 0 {
                    cur.clear();
                } else {
                    cur.push(c);
                }
                depth += 1;
            }
            ')' | ']' if depth > 0 => {
                depth -= 1;
                if depth == 0 {
                    extra.push(std::mem::take(&mut cur));
                    main.push(' ');
                } else {
                    cur.push(c);
                }
            }
            _ if depth > 0 => cur.push(c),
            _ => main.push(c),
        }
    }
    if depth > 0 {
        // An unclosed bracket: read it as text.
        main.push(' ');
        main.push_str(&cur);
    }
    // " - Live at X", " - 2011 Remaster": a spaced dash starts a qualifier.
    let first = match main.split_once(" - ") {
        Some((head, rest)) => {
            extra.push(rest.to_owned());
            head.to_owned()
        }
        None => main,
    };
    (first, extra)
}

/// The identity of a title and its version marks.
pub fn title(raw: &str) -> NormTitle {
    let folded = fold(raw.trim());
    let (main, extra) = parts(&folded);
    let mut versions = BTreeSet::new();
    let mut kept = squash(&main);
    for seg in extra {
        match classify(&seg) {
            Mark::Noise => {}
            Mark::Version(v) => {
                versions.insert(v);
            }
            Mark::Keep => {
                let s = squash(&seg);
                if !s.is_empty() {
                    kept.push(' ');
                    kept.push_str(&s);
                }
            }
        }
    }
    let kept = kept.trim().to_owned();
    NormTitle {
        core: if kept.is_empty() {
            squash(&folded)
        } else {
            kept
        },
        versions,
    }
}

/// An artist without "feat." parts, a leading "the", case, accents and punctuation.
pub fn artist(raw: &str) -> String {
    let folded = fold(raw.trim());
    let mut cut = folded.len();
    for marker in [
        " feat.",
        " feat ",
        " ft.",
        " ft ",
        " featuring ",
        " (feat",
        " [feat",
    ] {
        if let Some(i) = folded.find(marker) {
            cut = cut.min(i);
        }
    }
    let squashed = squash(&folded[..cut]);
    squashed
        .strip_prefix("the ")
        .map_or(squashed.clone(), str::to_owned)
}

/// A title no one would match on: "Track 01", "Untitled", "Unknown".
pub fn is_generic(core: &str) -> bool {
    let words: Vec<&str> = core.split(' ').collect();
    matches!(
        core,
        "" | "untitled" | "unknown" | "intro" | "outro" | "silence"
    ) || (words.len() == 2
        && matches!(words[0], "track" | "piste" | "pista" | "titel" | "spur")
        && words[1].bytes().all(|b| b.is_ascii_digit()))
        || core.bytes().all(|b| b.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn core(t: &str) -> String {
        title(t).core
    }

    fn versions(t: &str) -> Vec<String> {
        title(t).versions.into_iter().collect()
    }

    #[test]
    fn case_accents_and_punctuation_do_not_matter() {
        assert_eq!(core("Été Indien!"), core("ete indien"));
        assert_eq!(core("Don't Stop Believin'"), core("dont stop believin"));
        assert_eq!(core("Rock & Roll"), core("Rock and Roll"));
        assert_eq!(core("  Hello,   World  "), "hello world");
    }

    #[test]
    fn remaster_and_edition_marks_are_noise() {
        for t in [
            "Heroes (Remastered 2017)",
            "Heroes - 2017 Remaster",
            "Heroes [Remastered]",
            "Heroes (2017)",
            "Heroes (Deluxe Edition)",
            "Heroes (Explicit)",
            "Heroes - Remastered 2011",
            "Heroes (Album Version)",
            "Heroes (Mono)",
            "Heroes (Bonus Track)",
        ] {
            assert_eq!(core(t), "heroes", "{t}");
            assert!(versions(t).is_empty(), "{t}");
        }
    }

    #[test]
    fn feat_is_dropped_from_titles_and_artists() {
        assert_eq!(core("Song (feat. Someone)"), "song");
        assert_eq!(core("Song (ft. Someone)"), "song");
        assert_eq!(core("Song [featuring Someone]"), "song");
        assert_eq!(core("Song - feat. Someone"), "song");
        assert_eq!(artist("Main Act feat. Guest"), "main act");
        assert_eq!(artist("Main Act ft. Guest"), "main act");
        assert_eq!(artist("The Beatles"), artist("Beatles"));
        assert_eq!(artist("Björk"), "bjork");
    }

    #[test]
    fn live_remix_and_demo_are_versions_not_noise() {
        assert_eq!(versions("Song (Live)"), ["live"]);
        assert_eq!(versions("Song - Live at Wembley 1986"), ["live"]);
        assert_eq!(versions("Song (Demo)"), ["demo"]);
        assert_eq!(versions("Song (Acoustic)"), ["acoustic"]);
        assert_eq!(versions("Song (Radio Edit)"), ["edit"]);
        assert_eq!(versions("Song (Live) (Remastered 2011)"), ["live"]);
        assert_eq!(core("Song (Live)"), "song");
        // Two remixes are not the same version.
        assert_ne!(versions("Song (Foo Remix)"), versions("Song (Bar Remix)"));
        assert_eq!(versions("Song (Foo Remix)"), ["remix:foo remix"]);
    }

    #[test]
    fn other_brackets_stay_in_the_title() {
        assert_eq!(core("Song (Part 2)"), "song part 2");
        assert_ne!(core("Song (Part 1)"), core("Song (Part 2)"));
        assert_eq!(core("Song (Reprise)"), "song reprise");
    }

    #[test]
    fn odd_titles_do_not_panic() {
        for t in [
            "",
            "(",
            ")",
            "((x)",
            "[Live",
            "- - -",
            "!!!",
            "()",
            "a - b - c",
        ] {
            let _ = title(t);
        }
        assert_eq!(core("!!!"), "");
        assert!(is_generic(&core("Track 01")));
        assert!(is_generic(&core("Untitled")));
        assert!(is_generic(&core("1999")));
        assert!(!is_generic(&core("99 Luftballons")));
    }
}
