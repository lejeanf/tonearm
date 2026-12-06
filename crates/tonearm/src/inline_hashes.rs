//! CSP hashes of the inline `<script>` and `<style>` elements of an HTML page.
//!
//! The policy has no `'unsafe-inline'`, so every inline element the page needs (trunk's module
//! loader, the skeleton's `<style>`) is allowed by the `sha256-…` of its exact text. `build.rs`
//! includes this file (`#[path]`) to compute them at build time; the server crate compiles it
//! too, so the same code is unit-tested and available to the tests.
//!
//! The scanner only has to understand the HTML that trunk and the skeleton produce, but it
//! must not be fooled by quoted `>` in attributes, upper-case tags or commented-out elements.

use base64::Engine as _;
use sha2::{Digest, Sha256};

/// CSP source expressions (`sha256-<base64>`, without the quotes) of the inline elements.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct InlineHashes {
    pub scripts: Vec<String>,
    pub styles: Vec<String>,
}

/// `sha256-<base64 of the SHA-256 of the exact text>`.
pub fn csp_hash(text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    format!(
        "sha256-{}",
        base64::engine::general_purpose::STANDARD.encode(digest)
    )
}

/// Hashes of every inline `<script>` / `<style>` with a non-empty body, in document order,
/// without duplicates. `<script src=…>` and anything inside an HTML comment is skipped.
pub fn inline_hashes(html: &str) -> InlineHashes {
    let mut out = InlineHashes::default();
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(rel) = lower[pos..].find('<') {
        let start = pos + rel;
        let rest = &lower[start..];
        if rest.starts_with("<!--") {
            pos = lower[start + 4..]
                .find("-->")
                .map_or(lower.len(), |e| start + 4 + e + 3);
            continue;
        }
        let Some((name, list)) = [("script", true), ("style", false)]
            .into_iter()
            .find(|(n, _)| is_open_tag(rest, n))
        else {
            pos = start + 1;
            continue;
        };
        let Some(tag_end) = tag_end(html, start) else {
            break;
        };
        let tag = &lower[start..tag_end];
        let body_start = tag_end + 1;
        let close = format!("</{name}");
        let Some(body_len) = lower[body_start..].find(&close) else {
            break;
        };
        let body = &html[body_start..body_start + body_len];
        let external = has_attribute(tag, "src");
        if !body.is_empty() && !(list && external) {
            let target = if list {
                &mut out.scripts
            } else {
                &mut out.styles
            };
            let hash = csp_hash(body);
            if !target.contains(&hash) {
                target.push(hash);
            }
        }
        pos = body_start + body_len + close.len();
    }
    out
}

/// Whether the (lower-case) tag has the attribute `name`: preceded by whitespace and followed
/// by `=` (so `data-src=…` does not count).
fn has_attribute(tag: &str, name: &str) -> bool {
    tag.match_indices(name).any(|(i, _)| {
        tag[..i].ends_with(|c: char| c.is_ascii_whitespace())
            && tag[i + name.len()..].trim_start().starts_with('=')
    })
}

/// `rest` starts with `<name` followed by whitespace, `>` or `/` (so `<scripty>` does not match).
fn is_open_tag(rest: &str, name: &str) -> bool {
    rest.strip_prefix('<')
        .and_then(|r| r.strip_prefix(name))
        .and_then(|r| r.chars().next())
        .is_some_and(|c| c.is_ascii_whitespace() || c == '>' || c == '/')
}

/// Index of the `>` that ends the tag starting at `start`, skipping quoted attribute values.
fn tag_end(html: &str, start: usize) -> Option<usize> {
    let mut quote = None;
    for (i, c) in html[start..].char_indices() {
        match (quote, c) {
            (None, '"' | '\'') => quote = Some(c),
            (Some(q), c) if c == q => quote = None,
            (None, '>') => return Some(start + i),
            _ => {}
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What `trunk build --release` produces for this project, plus the skeleton's style.
    const TRUNK_INDEX: &str = r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<style>
  html { background: #121214; color: #bfc3ca }
</style>
<link rel="manifest" href="/manifest.webmanifest">
<link rel="preload" href="/tonearm-ui-0123456789abcdef_bg.wasm" as="fetch" type="application/wasm" crossorigin="">
<link rel="modulepreload" href="/tonearm-ui-0123456789abcdef.js" crossorigin="anonymous">
<script src="/boot.js"></script>
</head>
<body>
<!-- <script>alert("commented out")</script> -->
<div id="app"></div>
<script type="module">
import init, * as bindings from '/tonearm-ui-0123456789abcdef.js';
const wasm = await init({ module_or_path: '/tonearm-ui-0123456789abcdef_bg.wasm' });
window.wasmBindings = bindings;
</script>
</body>
</html>
"#;

    #[test]
    fn known_vector() {
        // echo -n "" | sha256 is e3b0…; "abc" is a well-known vector.
        assert_eq!(
            csp_hash("abc"),
            "sha256-ungWv48Bz+pBQUDeXa4iI7ADYaOWF3qctBD/YfIAFa0="
        );
    }

    #[test]
    fn trunks_loader_and_the_skeleton_style_are_hashed_exactly() {
        let h = inline_hashes(TRUNK_INDEX);
        let loader = "\nimport init, * as bindings from '/tonearm-ui-0123456789abcdef.js';\nconst wasm = await init({ module_or_path: '/tonearm-ui-0123456789abcdef_bg.wasm' });\nwindow.wasmBindings = bindings;\n";
        let style = "\n  html { background: #121214; color: #bfc3ca }\n";
        assert_eq!(h.scripts, vec![csp_hash(loader)]);
        assert_eq!(h.styles, vec![csp_hash(style)]);
    }

    #[test]
    fn external_commented_and_empty_elements_are_skipped() {
        let h = inline_hashes(
            "<script src=\"a.js\"></script><script></script><style></style>\
             <!-- <style>x{}</style> --><scripty>no</scripty>",
        );
        assert_eq!(h, InlineHashes::default());
    }

    #[test]
    fn upper_case_quoted_gt_and_duplicates_are_handled() {
        let h = inline_hashes(
            "<SCRIPT type=\"module\" data-x=\"a>b\">let a = 1 < 2;</SCRIPT>\
             <script>let a = 1 < 2;</script>\
             <STYLE media='all'>b{}</STYLE>",
        );
        assert_eq!(h.scripts, vec![csp_hash("let a = 1 < 2;")]);
        assert_eq!(h.styles, vec![csp_hash("b{}")]);
    }

    #[test]
    fn only_a_real_src_attribute_makes_a_script_external() {
        let h = inline_hashes(
            "<script data-src=\"x\">y()</script><script async src = \"z.js\"></script>",
        );
        assert_eq!(h.scripts, vec![csp_hash("y()")]);
    }

    #[test]
    fn unterminated_input_does_not_panic() {
        for html in [
            "<script>never closed",
            "<script",
            "<style x=\"",
            "<!-- open",
        ] {
            let _ = inline_hashes(html);
        }
    }

    #[test]
    fn non_ascii_text_keeps_offsets_right() {
        // `to_ascii_lowercase` keeps byte offsets, so multi-byte text must not shift them.
        let h = inline_hashes("<p>é–ü</p><script>const s = 'ü';</script>");
        assert_eq!(h.scripts, vec![csp_hash("const s = 'ü';")]);
    }
}
