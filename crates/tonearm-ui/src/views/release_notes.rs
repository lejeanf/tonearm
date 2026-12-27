use leptos::prelude::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Span {
    Text(String),
    Strong(Vec<Span>),
    Em(String),
    Code(String),
    Link(String, String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Block {
    Heading(Vec<Span>),
    List(Vec<Item>),
    Text(Vec<Span>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Item {
    inner: bool,
    words: Vec<Span>,
}

fn heading(line: &str) -> Option<&str> {
    let rest = line.trim_start_matches('#');
    (rest.len() < line.len()).then(|| rest.strip_prefix(' '))?
}

fn item(line: &str) -> Option<(bool, &str)> {
    let text = line.trim_start();
    let words = text
        .strip_prefix("- ")
        .or_else(|| text.strip_prefix("* "))?;
    Some((text.len() < line.len(), words))
}

fn between<'a>(text: &'a str, mark: &str) -> Option<(&'a str, &'a str)> {
    let (inside, after) = text.strip_prefix(mark)?.split_once(mark)?;
    let words = !inside.is_empty() && !inside.starts_with(' ') && !inside.ends_with(' ');
    words.then_some((inside, after))
}

fn link(text: &str) -> Option<(&str, &str, &str)> {
    let (words, rest) = text.strip_prefix('[')?.split_once("](")?;
    let (address, after) = rest.split_once(')')?;
    (!words.contains('[')).then_some((words, address, after))
}

fn next_span(rest: &str) -> Option<(Span, &str)> {
    if let Some((code, after)) = between(rest, "`") {
        return Some((Span::Code(code.to_owned()), after));
    }
    if let Some((words, after)) = between(rest, "**") {
        return Some((Span::Strong(spans(words)), after));
    }
    if !rest.starts_with("**")
        && let Some((words, after)) = between(rest, "*")
    {
        return Some((Span::Em(words.to_owned()), after));
    }
    let (words, address, after) = link(rest)?;
    let span = if address.starts_with("https://") {
        Span::Link(words.to_owned(), address.to_owned())
    } else {
        Span::Text(words.to_owned())
    };
    Some((span, after))
}

fn spans(text: &str) -> Vec<Span> {
    let mut out = Vec::new();
    let mut plain = String::new();
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        if let Some((span, after)) = next_span(rest) {
            if !plain.is_empty() {
                out.push(Span::Text(std::mem::take(&mut plain)));
            }
            out.push(span);
            rest = after;
        } else {
            plain.push(c);
            rest = &rest[c.len_utf8()..];
        }
    }
    if !plain.is_empty() {
        out.push(Span::Text(plain));
    }
    out
}

fn blocks(notes: &str) -> Vec<Block> {
    let mut out = Vec::new();
    for line in notes.lines().map(str::trim_end).filter(|l| !l.is_empty()) {
        if let Some(words) = heading(line) {
            out.push(Block::Heading(spans(words)));
        } else if let Some((inner, words)) = item(line) {
            let next = Item {
                inner,
                words: spans(words),
            };
            match out.last_mut() {
                Some(Block::List(items)) => items.push(next),
                _ => out.push(Block::List(vec![next])),
            }
        } else {
            out.push(Block::Text(spans(line.trim_start())));
        }
    }
    out
}

fn words(spans: Vec<Span>) -> Vec<AnyView> {
    spans
        .into_iter()
        .map(|s| match s {
            Span::Text(t) => t.into_any(),
            Span::Strong(inner) => view! { <strong>{words(inner)}</strong> }.into_any(),
            Span::Em(t) => view! { <em>{t}</em> }.into_any(),
            Span::Code(t) => view! { <code>{t}</code> }.into_any(),
            Span::Link(t, to) => {
                view! { <a href=to target="_blank" rel="noopener noreferrer">{t}</a> }.into_any()
            }
        })
        .collect()
}

pub(super) fn release_notes(notes: &str) -> AnyView {
    let blocks = blocks(notes);
    if blocks.is_empty() {
        return view! { <p>"No release notes."</p> }.into_any();
    }
    blocks
        .into_iter()
        .map(|b| match b {
            Block::Heading(h) => view! { <h3>{words(h)}</h3> }.into_any(),
            Block::Text(t) => view! { <p>{words(t)}</p> }.into_any(),
            Block::List(items) => view! {
                <ul>
                    {items
                        .into_iter()
                        .map(|i| view! { <li class:in=i.inner>{words(i.words)}</li> })
                        .collect::<Vec<_>>()}
                </ul>
            }
            .into_any(),
        })
        .collect::<Vec<_>>()
        .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(t: &str) -> Span {
        Span::Text(t.to_owned())
    }

    #[test]
    fn headings_lists_and_paragraphs_are_told_apart() {
        let got = blocks("### Added\n\n- One\n  - Part\n* Two\n\nWords.\n\n### Fixed\n- Three\n");
        let item = |inner, t: &str| Item {
            inner,
            words: vec![text(t)],
        };
        assert_eq!(
            got,
            [
                Block::Heading(vec![text("Added")]),
                Block::List(vec![
                    item(false, "One"),
                    item(true, "Part"),
                    item(false, "Two")
                ]),
                Block::Text(vec![text("Words.")]),
                Block::Heading(vec![text("Fixed")]),
                Block::List(vec![item(false, "Three")]),
            ]
        );
        assert_eq!(blocks("\n \n"), []);
    }

    #[test]
    fn marks_become_styles() {
        assert_eq!(
            spans("**The `a*b*` key** is *new*: see [the guide](https://example.com/g)."),
            [
                Span::Strong(vec![
                    text("The "),
                    Span::Code("a*b*".to_owned()),
                    text(" key")
                ]),
                text(" is "),
                Span::Em("new".to_owned()),
                text(": see "),
                Span::Link("the guide".to_owned(), "https://example.com/g".to_owned()),
                text("."),
            ]
        );
    }

    #[test]
    fn only_https_addresses_become_links() {
        for address in [
            "javascript:alert(1",
            "http://example.com",
            "docs/INSTALL.md",
        ] {
            assert_eq!(
                spans(&format!("[here]({address})"))[0],
                text("here"),
                "{address} is no link"
            );
        }
    }

    #[test]
    fn stray_marks_stay_as_written() {
        for plain in [
            "2 * 3 * 4",
            "a ** b",
            "an open `tick",
            "**half",
            "[x] done",
            "#1",
        ] {
            assert_eq!(spans(plain), [text(plain)]);
        }
        assert_eq!(
            blocks("#1 is first"),
            [Block::Text(vec![text("#1 is first")])]
        );
    }
}
