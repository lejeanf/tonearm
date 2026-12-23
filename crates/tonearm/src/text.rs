const ZWNJ: char = '\u{200c}';
const ZWJ: char = '\u{200d}';
const FLAG: char = '\u{1f3f4}';
const FLAG_END: char = '\u{e007f}';

fn hidden(c: char) -> bool {
    matches!(
        c,
        '\u{ad}'
            | '\u{61c}'
            | '\u{180e}'
            | '\u{200b}'
            | '\u{200e}'
            | '\u{200f}'
            | '\u{202a}'..='\u{202e}'
            | '\u{2060}'..='\u{2064}'
            | '\u{2066}'..='\u{206f}'
            | '\u{feff}'
            | '\u{fff9}'..='\u{fffb}'
            | '\u{e0001}'
    )
}

fn flag_letter(c: char) -> bool {
    ('\u{e0020}'..=FLAG_END).contains(&c)
}

fn joining(c: char) -> bool {
    matches!(
        c,
        '\u{600}'..='\u{dff}'
            | '\u{1000}'..='\u{109f}'
            | '\u{1780}'..='\u{18af}'
            | '\u{fb50}'..='\u{fdff}'
            | '\u{fe70}'..='\u{fefc}'
    )
}

fn pictograph(c: char) -> bool {
    matches!(
        c,
        '\u{a9}'
            | '\u{ae}'
            | '\u{203c}'
            | '\u{2049}'
            | '\u{2122}'
            | '\u{2139}'
            | '\u{2190}'..='\u{2bff}'
            | '\u{3030}'
            | '\u{303d}'
            | '\u{3297}'
            | '\u{3299}'
            | '\u{1f000}'..='\u{1faff}'
    )
}

fn ends_emoji(c: char) -> bool {
    pictograph(c) || matches!(c, '\u{fe0f}' | '\u{20e3}' | FLAG_END)
}

pub(crate) fn is_line_break(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

pub(crate) fn visible(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut before = None;
    let mut in_flag = false;
    let mut rest = s.chars().peekable();
    while let Some(c) = rest.next() {
        let after = rest.peek().copied();
        let keep = match c {
            ZWJ => before
                .is_some_and(|b| joining(b) || (ends_emoji(b) && after.is_some_and(pictograph))),
            ZWNJ => before.is_some_and(joining) && after.is_some_and(joining),
            c if flag_letter(c) => in_flag,
            c => !hidden(c),
        };
        in_flag = c == FLAG || (in_flag && flag_letter(c) && c != FLAG_END);
        if keep {
            out.push(c);
            before = Some(c);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_that_cannot_be_seen_are_taken_out() {
        for (from, to) in [
            ("plain text", "plain text"),
            ("zero\u{200b}width", "zerowidth"),
            ("\u{feff}start", "start"),
            ("soft\u{ad}hyphen", "softhyphen"),
            ("word\u{2060}joiner", "wordjoiner"),
            ("song\u{202e}3pm.exe", "song3pm.exe"),
            ("\u{202a}a\u{202b}b\u{202c}c\u{202d}d", "abcd"),
            ("\u{2066}a\u{2067}b\u{2068}c\u{2069}", "abc"),
            ("a\u{200e}b\u{200f}c\u{61c}d", "abcd"),
            ("a\u{180e}b\u{2061}c\u{206f}d\u{fffb}e", "abcde"),
            ("a\u{e0001}b", "ab"),
            ("hid\u{e0064}\u{e0065}den", "hidden"),
        ] {
            assert_eq!(visible(from), to, "{from:?}");
        }
    }

    #[test]
    fn joiners_stay_where_a_script_or_an_emoji_needs_them() {
        for kept in [
            "می\u{200c}خواهم",
            "ه\u{200d}",
            "ශ\u{dca}\u{200d}රී",
            "क\u{94d}\u{200d}ष",
            "क\u{94d}\u{200c}ष",
            "👨\u{200d}👩\u{200d}👧",
            "👩🏽\u{200d}🚀",
            "🏳\u{fe0f}\u{200d}🌈",
            "❤\u{fe0f}\u{200d}🔥",
            "🏴\u{e0067}\u{e0062}\u{e0065}\u{e006e}\u{e0067}\u{e007f}",
            "é\u{301}",
            "1\u{fe0f}\u{20e3}",
        ] {
            assert_eq!(visible(kept), kept, "{kept:?}");
        }
    }

    #[test]
    fn joiners_that_join_nothing_are_taken_out() {
        for (from, to) in [
            ("a\u{200d}b", "ab"),
            ("a\u{200c}b", "ab"),
            ("\u{200d}a", "a"),
            ("a\u{200c}", "a"),
            ("می\u{200c}", "می"),
            ("می\u{200c}a", "میa"),
            ("👨\u{200d}", "👨"),
            ("👨\u{200d}a", "👨a"),
            ("a\u{200d}👨", "a👨"),
            ("🏴\u{e0067}\u{e007f}\u{e0067}", "🏴\u{e0067}\u{e007f}"),
            ("🏴a\u{e0067}", "🏴a"),
        ] {
            assert_eq!(visible(from), to, "{from:?}");
        }
    }

    #[test]
    fn a_separator_of_lines_is_a_line_break() {
        for c in ['\n', '\r', '\t', '\0', '\u{85}', '\u{2028}', '\u{2029}'] {
            assert!(is_line_break(c), "{c:?}");
        }
        for c in [' ', 'a', '\u{a0}', '\u{200d}', '東'] {
            assert!(!is_line_break(c), "{c:?}");
        }
    }
}
