use std::collections::BTreeSet;

use super::analyze::same_words;

pub fn parse_file_name(stem: &str) -> (Option<u16>, Option<u16>, String) {
    let digits = |s: &str| s.chars().take_while(char::is_ascii_digit).count();
    let stem = stem.trim();
    let n = digits(stem);
    if n == 0 || n > 3 {
        return (None, None, stem.replace('_', " "));
    }
    let (mut disc, mut track, mut rest) = (None, stem[..n].parse().ok(), &stem[n..]);
    if n == 1
        && let Some(after) = rest.strip_prefix(['-', '.'])
        && digits(after) == 2
    {
        disc = track;
        track = after[..2].parse().ok();
        rest = &after[2..];
    }
    let title = rest.trim_start_matches([' ', '.', '-', '_', ')']);
    if title.len() == rest.len() && !rest.is_empty() {
        return (None, None, stem.replace('_', " "));
    }
    (disc, track, title.replace('_', " ").trim().to_owned())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Named {
    pub disc: Option<u16>,
    pub track: Option<u16>,
    pub title: String,
}

const MARKS: [&str; 6] = ["track", "tr", "trk", "piste", "no", "#"];

fn without_mark(stem: &str) -> (String, bool) {
    let stem = stem.trim().replace('_', " ");
    let trimmed = stem.trim_end_matches([' ', '.', '-', '(', '#']);
    let word = trimmed
        .rsplit(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or_default();
    let marked = MARKS.contains(&word.to_lowercase().as_str());
    let title = match marked {
        true => &trimmed[..trimmed.len() - word.len()],
        false => trimmed,
    };
    let title = title.trim_end_matches([' ', '.', '-', '(']).trim();
    (title.to_owned(), marked)
}

fn numbered_end(stem: &str) -> Option<(String, u16, bool)> {
    let stem = stem.trim().replace('_', " ");
    let head = stem.trim_end_matches(|c: char| c.is_ascii_digit());
    let digits = &stem[head.len()..];
    let track = digits
        .parse()
        .ok()
        .filter(|n| *n > 0 && digits.len() <= 3)?;
    let trimmed = head.trim_end_matches([' ', '.', '-', '(', '#']);
    let word = trimmed
        .rsplit(|c: char| !c.is_alphanumeric())
        .next()
        .unwrap_or_default();
    let marked = head.ends_with('#') || MARKS.contains(&word.to_lowercase().as_str());
    if head.len() == trimmed.len() && !marked {
        return None;
    }
    let title = match marked && !head.ends_with('#') {
        true => &trimmed[..trimmed.len() - word.len()],
        false => trimmed,
    };
    let title = title.trim_end_matches([' ', '.', '-', '(']).trim();
    Some((title.to_owned(), track, marked))
}

fn led_by(stem: &str, artist: &str) -> bool {
    let (stem, artist) = (
        stem.trim().replace('_', " ").to_lowercase(),
        artist.trim().to_lowercase(),
    );
    artist.starts_with(|c: char| c.is_ascii_digit())
        && artist.chars().any(char::is_alphabetic)
        && stem
            .strip_prefix(&artist)
            .is_some_and(|rest| !rest.starts_with(char::is_alphanumeric))
}

pub fn names_of(stems: &[&str], known: &[&str], artists: &[&str]) -> Vec<Named> {
    let read = |stem: &&str| {
        if artists.iter().any(|a| led_by(stem, a)) {
            return Named {
                title: stem.trim().replace('_', " "),
                ..Named::default()
            };
        }
        let (disc, track, title) = parse_file_name(stem);
        Named { disc, track, title }
    };
    let mut out: Vec<Named> = stems.iter().map(read).collect();
    let says_album = |title: &str| known.iter().any(|k| same_words(k, title));
    let one_title =
        |titles: Vec<&str>| titles.len() > 1 && titles.iter().all(|t| same_words(t, titles[0]));
    let ends: Vec<_> = stems.iter().map(|s| numbered_end(s)).collect();
    let told: Vec<_> = ends.iter().flatten().collect();
    let numbers: BTreeSet<u16> = told.iter().map(|e| e.1).collect();
    let same = one_title(told.iter().map(|e| e.0.as_str()).collect());
    let bare = ends.iter().position(Option::is_none);
    let one_bare = bare.is_none_or(|i| {
        told.len() > 1 && told.len() + 1 == stems.len() && same && {
            let (title, marked) = without_mark(stems[i]);
            marked && same_words(&title, &told[0].0)
        }
    });
    if out.iter().all(|n| n.track.is_none())
        && one_bare
        && numbers.len() == told.len()
        && (same || told.iter().all(|e| e.2))
    {
        let mut left =
            (1..=u16::try_from(stems.len()).unwrap_or(u16::MAX)).filter(|n| !numbers.contains(n));
        let gap = left.next().filter(|_| left.next().is_none());
        for (name, end) in out.iter_mut().zip(ends) {
            (name.title, name.track) = match end {
                Some((title, track, _)) => (title, Some(track)),
                None => (String::new(), gap),
            };
        }
        if same {
            out.iter_mut().for_each(|n| n.title.clear());
        }
    }
    let numbered = out.iter().all(|n| n.track.is_some());
    let same = one_title(out.iter().map(|n| n.title.as_str()).collect());
    for name in out.iter_mut().filter(|_| numbered) {
        if same || says_album(&name.title) && stems.len() == 1 {
            name.title.clear();
        }
    }
    out
}

pub fn parse_folder_name(name: &str) -> (Option<u16>, String) {
    let year = |s: &str| {
        (s.len() == 4 && (s.starts_with("19") || s.starts_with("20")))
            .then(|| s.parse::<u16>().ok())
            .flatten()
    };
    let name = name.trim();
    if let Some((head, rest)) = name.split_once(" - ")
        && let Some(y) = year(head.trim())
    {
        return (Some(y), rest.trim().to_owned());
    }
    for (open, shut) in [('(', ')'), ('[', ']')] {
        if let Some(inner) = name.strip_suffix(shut)
            && let Some((head, y)) = inner.rsplit_once(open)
            && let Some(y) = year(y)
        {
            return (Some(y), head.trim().to_owned());
        }
    }
    (None, name.to_owned())
}

pub fn embedded(title: &str) -> Option<(u16, String, String)> {
    let separated = title
        .trim()
        .trim_start_matches(|c: char| c.is_ascii_digit())
        .trim_start()
        .starts_with(['-', '.', '_', ')']);
    let (_, number, rest) = parse_file_name(title);
    if !separated {
        return None;
    }
    let (artist, title) = rest.split_once(" - ")?;
    let (artist, title) = (artist.trim(), title.trim());
    let number = number?;
    (!artist.is_empty() && !title.is_empty()).then(|| (number, artist.to_owned(), title.to_owned()))
}

pub fn unscrambled(text: &str) -> Option<Option<String>> {
    let marks = text
        .encode_utf16()
        .filter(|u| u & 0xff == 0 && matches!(u.swap_bytes(), 0x20..=0x7e))
        .count();
    if marks < 3 || marks * 2 <= text.encode_utf16().count() {
        return None;
    }
    let back: Option<String> = text
        .encode_utf16()
        .map(|u| {
            let c = char::from_u32(u32::from(u.swap_bytes()))?;
            (u.swap_bytes() < 0x250 && !c.is_control()).then_some(c)
        })
        .collect();
    let clean = back
        .map(|b| b.trim().to_owned())
        .filter(|b| b.chars().count() >= 3 && b.chars().any(|c| !b.starts_with(c)));
    Some(clean)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_read() {
        for (stem, disc, track, title) in [
            ("01 - Title", None, Some(1), "Title"),
            ("1-02 - Two", Some(1), Some(2), "Two"),
            ("03. Three_words", None, Some(3), "Three words"),
            ("99 Luftballons", None, Some(99), "Luftballons"),
            ("1999", None, None, "1999"),
            ("7th Sign", None, None, "7th Sign"),
            ("Just a title", None, None, "Just a title"),
        ] {
            assert_eq!(
                parse_file_name(stem),
                (disc, track, title.to_owned()),
                "{stem}"
            );
        }
        assert_eq!(parse_folder_name("1989 - Disintegration").0, Some(1989));
        assert_eq!(
            parse_folder_name("Disintegration (1989)"),
            (Some(1989), "Disintegration".into())
        );
        assert_eq!(parse_folder_name("Vol. 4"), (None, "Vol. 4".into()));
    }

    fn named(stems: &[&str], known: &[&str]) -> Vec<(Option<u16>, String)> {
        named_by(stems, known, "")
    }

    fn named_by(stems: &[&str], known: &[&str], artist: &str) -> Vec<(Option<u16>, String)> {
        let read = names_of(stems, known, &[artist]);
        read.into_iter().map(|n| (n.track, n.title)).collect()
    }

    #[test]
    fn a_number_at_the_end_is_the_track_number_and_the_album_name_is_no_title() {
        let stems: Vec<String> = [1, 2, 4, 11, 12, 13]
            .iter()
            .map(|n| format!("Ada Vale - Night Ferry Or Drown Trying Tr {n:02}"))
            .collect();
        let stems: Vec<&str> = stems.iter().map(String::as_str).collect();
        let read = named(&stems, &["Night Ferry"]);
        let numbers: Vec<_> = read.iter().map(|r| r.0).collect();
        assert_eq!(
            numbers,
            [1, 2, 4, 11, 12, 13].map(Some),
            "the number at the end is the track"
        );
        assert!(read.iter().all(|r| r.1.is_empty()), "{read:?}");
        for stems in [
            ["Side_1", "Side_2"],
            ["Side #1", "Side #2"],
            ["01 - Side", "02 - Side"],
        ] {
            let read = named(&stems, &[]);
            assert_eq!(
                read,
                [(Some(1), String::new()), (Some(2), String::new())],
                "{stems:?}"
            );
        }
        assert_eq!(
            named(&["Night Ferry Track 7"], &["Night Ferry"]),
            [(Some(7), String::new())]
        );
    }

    #[test]
    fn the_number_an_artist_is_named_with_is_no_track_number() {
        let whole = |t: &str| (None, t.to_owned());
        for stem in ["40 Lanterns - Copper", "40_lanterns_-_Copper"] {
            let read = named_by(&[stem], &[], "40 Lanterns");
            assert_eq!(read, [whole(&stem.replace('_', " "))]);
        }
        assert_eq!(
            named_by(
                &[
                    "40 Lanterns - Slow River Tr 1",
                    "40 Lanterns - Slow River Tr 2"
                ],
                &["Slow River"],
                "40 Lanterns"
            ),
            [(Some(1), String::new()), (Some(2), String::new())],
            "the number at the end is the track"
        );
        for (stem, artist, track) in [
            ("40 Lanternship", "40 Lanterns", 40),
            ("07 - 40 Lanterns - Copper", "40 Lanterns", 7),
            ("12 - Copper", "12", 12),
            ("12 - Copper", "", 12),
        ] {
            let read = named_by(&[stem], &[], artist);
            assert_eq!(read[0].0, Some(track), "{stem} by {artist}");
        }
    }

    #[test]
    fn the_one_file_without_a_number_gets_the_number_that_is_missing() {
        let stems = |of: &[&str]| -> Vec<String> {
            of.iter()
                .map(|n| format!("Various - Slow River Tr{n}"))
                .collect()
        };
        let read = |of: &[&str]| -> Vec<(Option<u16>, String)> {
            let all = stems(of);
            let all: Vec<&str> = all.iter().map(String::as_str).collect();
            let named = names_of(&all, &["Slow River"], &[]);
            named.into_iter().map(|n| (n.track, n.title)).collect()
        };
        let none = String::new;
        assert_eq!(
            read(&[
                " 1", " 11", " 2", " 3", " 4", " 5", " 6", " 7", " 8", " 9", ""
            ]),
            [1, 11, 2, 3, 4, 5, 6, 7, 8, 9, 10].map(|n| (Some(n), none())),
        );
        assert_eq!(
            read(&[" 1", " 4", ""]),
            [(Some(1), none()), (Some(4), none()), (None, none())],
            "two numbers are missing, so neither is guessed"
        );
        let two = read(&[" 1", " 2", "", ""]);
        assert!(two.iter().all(|n| n.0.is_none()), "two files without one");
    }

    #[test]
    fn a_number_that_belongs_to_a_title_stays_in_it() {
        let whole = |t: &str| (None, t.to_owned());
        assert_eq!(
            named(&["Movement 5", "Prelude"], &[]),
            [whole("Movement 5"), whole("Prelude")]
        );
        assert_eq!(
            named(&["Movement 5", "Suite 6"], &[]),
            [whole("Movement 5"), whole("Suite 6")],
            "different words and no mark"
        );
        assert_eq!(named(&["Area 51"], &[]), [whole("Area 51")]);
        assert_eq!(
            named(&["Harbour Tr 3", "Lantern Tr 4"], &[]),
            [
                (Some(3), "Harbour".to_owned()),
                (Some(4), "Lantern".to_owned())
            ]
        );
        assert_eq!(
            named(&["01 - Copper", "02 - Tin 2"], &[]),
            [
                (Some(1), "Copper".to_owned()),
                (Some(2), "Tin 2".to_owned())
            ]
        );
    }

    #[test]
    fn a_title_that_repeats_number_and_artist_is_taken_apart() {
        assert_eq!(
            embedded("01 - ADEM - Warning Call"),
            Some((1, "ADEM".into(), "Warning Call".into()))
        );
        assert_eq!(
            embedded("1-02 - Band - Two"),
            Some((2, "Band".into(), "Two".into()))
        );
        for plain in [
            "Warning Call",
            "01 - Warning Call",
            "99 Luftballons - Live",
            "Band - Title",
        ] {
            assert_eq!(embedded(plain), None, "{plain}");
        }
    }

    #[test]
    fn utf16_read_in_the_wrong_order_is_read_back() {
        use crate::mpd::fake::wrong_byte_order as scrambled;
        for name in ["Piet Stevens", "Ada", "Caf\u{e9} Tacvba"] {
            assert_eq!(
                unscrambled(&scrambled(name)),
                Some(Some(name.to_owned())),
                "{name}"
            );
        }
        assert_eq!(
            unscrambled("\u{7dcb}\u{6978}\u{7400}\u{2000}\u{5300}\u{7400}\u{6500}"),
            Some(None)
        );
        for plain in [
            "Stevens",
            "\u{41d}\u{430}\u{442}\u{430}\u{448}\u{430}",
            "\u{5f20}\u{5b66}\u{53cb}",
            "\u{4e00}\u{4e00}",
            "",
        ] {
            assert_eq!(unscrambled(plain), None, "{plain}");
        }
        assert_eq!(unscrambled("\u{4e00}\u{4e00}\u{4e00}"), Some(None));
        assert_eq!(
            unscrambled("\u{4e00}\u{6b65}\u{4e00}\u{6b65}\u{4e00}\u{6b65}"),
            None
        );
        assert_eq!(
            unscrambled(&scrambled("\u{d8}resund Trio")),
            Some(None),
            "a lone surrogate is not a letter"
        );
    }
}
