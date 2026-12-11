//! Numbers, years and names read out of file names, folder names and titles.

/// `1-01 - Title`, `01. Title`, `01 Title`: the numbers and the rest.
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

/// `1999 - Album`, `Album (1999)`, `Album [1999]`: the year and the album.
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

/// The number, artist and title that a title such as `01 - ADEM - Warning Call` repeats.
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

/// Text that is UTF-16 read in the wrong byte order: every letter became a character whose
/// low byte is zero (`匀琀攀瘀攀渀猀` for `Stevens`). `None` when the text is not like that,
/// `Some(None)` when it is but cannot be read back, `Some(Some(text))` when it can.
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
