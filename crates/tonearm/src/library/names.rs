//! What a name in a tag is, read from its text alone.

/// An address in one word: an email or a web address.
fn is_address(word: &str) -> bool {
    let word = word
        .trim_matches(|c: char| !c.is_alphanumeric())
        .to_lowercase();
    let dotted = |s: &str| s.split('.').count() > 1 && s.split('.').all(|p| !p.is_empty());
    if let Some((who, host)) = word.split_once('@') {
        return !who.is_empty() && dotted(host);
    }
    if word.contains("://") || (word.starts_with("www.") && dotted(&word)) {
        return true;
    }
    let host = word.split('/').next().unwrap_or_default();
    host.rsplit_once('.').is_some_and(|(name, end)| {
        matches!(end, "com" | "net" | "org" | "info" | "biz")
            && name.len() >= 3
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || ".-".contains(c))
    })
}

/// Whether `text` holds a telephone number: international, North American or French in shape,
/// or any long number next to a word that asks to call.
fn has_phone(text: &str) -> bool {
    let words = text.to_lowercase();
    let asks = ["booking", "tel:", "tel.", "phone", "contact", "call "]
        .iter()
        .any(|w| words.contains(w));
    let part = |c: char| c.is_ascii_digit() || " .-+()/".contains(c);
    words.split(|c| !part(c)).any(|run| {
        let run = run.trim_matches([' ', '.', '-', '/']);
        let groups: Vec<usize> = run
            .split(|c: char| !c.is_ascii_digit())
            .filter(|g| !g.is_empty())
            .map(str::len)
            .collect();
        let digits: usize = groups.iter().sum();
        (digits >= 7 && (asks || run.starts_with('+')))
            || groups == [3, 3, 4]
            || (groups == [2; 5] && run.starts_with('0'))
    })
}

fn is_promo(text: &str) -> bool {
    let low = text.to_lowercase();
    [
        "booking:",
        "contact:",
        "download from",
        "downloaded from",
        "promo only",
    ]
    .iter()
    .any(|w| low.contains(w))
        || text.split_whitespace().any(is_address)
        || has_phone(text)
}

/// Contact or promo text in a tag: an email or web address, a telephone number, "booking:",
/// "download from"... `None` when there is none, else the tag without it, empty when nothing
/// else is left.
pub fn without_contact(text: &str) -> Option<String> {
    if !is_promo(text) {
        return None;
    }
    let mut rest = text.to_owned();
    for (open, shut) in [('(', ')'), ('[', ']'), ('{', '}')] {
        let mut from = 0;
        while let Some(a) = rest[from..].find(open).map(|i| from + i) {
            let Some(b) = rest[a..].find(shut).map(|i| a + i) else {
                break;
            };
            if is_promo(&rest[a + 1..b]) {
                rest.replace_range(a..=b, "");
                from = a;
            } else {
                from = b + 1;
            }
        }
    }
    let kept: Vec<String> = rest
        .split(" | ")
        .flat_map(|p| p.split(" - "))
        .filter_map(|part| {
            let words: Vec<&str> = part.split_whitespace().filter(|w| !is_address(w)).collect();
            let words = words.join(" ");
            let only_words = words.chars().any(char::is_alphanumeric);
            (only_words && !is_promo(&words)).then_some(words)
        })
        .collect();
    Some(kept.join(" - "))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contact_and_promo_text_is_found_and_taken_out() {
        for (tag, left) in [
            ("booking@example.com", ""),
            ("Booking: +1 555 0100", ""),
            ("555-010-0199", ""),
            ("06 00 00 00 00", ""),
            ("Download from www.example.com", ""),
            ("http://example.org/mix", ""),
            ("Night Train [www.example.com]", "Night Train"),
            ("Night Train - example.net", "Night Train"),
            ("Night Train www.example.com", "Night Train"),
        ] {
            assert_eq!(without_contact(tag).as_deref(), Some(left), "{tag}");
        }
        for tag in [
            "Night Train",
            "1999 - 2009",
            "The Booking Agent",
            "Promo",
            "will.i.am",
            "Mr. Big",
            "Live @ The Hall",
            "20 000 000 Lights",
            "2112",
        ] {
            assert_eq!(without_contact(tag), None, "{tag}");
        }
    }
}
