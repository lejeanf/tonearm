//! Embeds the web interface.
//!
//! Reads the trunk output (`crates/tonearm-ui/dist`, or `$TONEARM_UI_DIST`), stores every file
//! as identity + brotli + gzip (a compressed variant is kept only when it is smaller) and
//! generates `$OUT_DIR/embedded_assets.rs`: a static table for `src/assets.rs`, plus the CSP
//! hashes of the inline scripts and styles of `index.html`. Without a build of the interface
//! a tiny placeholder page is embedded, so `cargo build` and `cargo test` work anywhere.
//! `THIRD-PARTY-LICENSES.txt` of the repository is embedded next to it as `licenses.txt`.

use std::fmt::Write as _;
use std::io::Write as _;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

#[path = "src/inline_hashes.rs"]
#[allow(dead_code)]
mod inline_hashes;

const PLACEHOLDER: &str = include_str!("placeholder.html");

/// The `ta-build` meta tag that `scripts/gen-sw.sh` writes into index.html.
fn ui_build(html: &str) -> Option<String> {
    let tag = r#"<meta name="ta-build" content=""#;
    let rest = &html[html.find(tag)? + tag.len()..];
    let build = &rest[..rest.find('"')?];
    build
        .chars()
        .all(|c| c.is_ascii_alphanumeric())
        .then(|| build.to_owned())
}

fn main() {
    println!("cargo:rerun-if-env-changed=TONEARM_UI_DIST");
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=placeholder.html");
    println!("cargo:rerun-if-changed=src/inline_hashes.rs");

    let manifest = PathBuf::from(env("CARGO_MANIFEST_DIR"));
    let dist = std::env::var_os("TONEARM_UI_DIST")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest.join("../tonearm-ui/dist"));
    // Cargo watches a directory recursively, and notices when it appears.
    println!("cargo:rerun-if-changed={}", dist.display());

    let mut files = Vec::new();
    if dist.is_dir() {
        collect(&dist, &dist, &mut files);
    }
    if !files.iter().any(|(p, _)| p == "index.html") {
        println!(
            "cargo:warning=no index.html in {}: embedding the placeholder page (run trunk build)",
            dist.display()
        );
        files.push(("index.html".to_owned(), PLACEHOLDER.as_bytes().to_vec()));
    }
    let licences = manifest.join("../../THIRD-PARTY-LICENSES.txt");
    println!("cargo:rerun-if-changed={}", licences.display());
    let text = std::fs::read(&licences)
        .unwrap_or_else(|e| panic!("cannot read {}: {e}", licences.display()));
    files.push(("licenses.txt".to_owned(), text));
    files.sort();

    let out = PathBuf::from(env("OUT_DIR"));
    // trunk's output is optimised once, in release builds; a debug build of the server must
    // not spend minutes in brotli.
    let quality = if env("PROFILE") == "release" { 11 } else { 5 };

    let mut code = String::from("pub static EMBEDDED: AssetSet = AssetSet {\n    files: &[\n");
    let mut hashes = inline_hashes::InlineHashes::default();
    for (i, (path, bytes)) in files.iter().enumerate() {
        if path == "index.html" {
            let html = String::from_utf8_lossy(bytes);
            hashes = inline_hashes::inline_hashes(&html);
            if let Some(build) = ui_build(&html) {
                println!("cargo:rustc-env=TONEARM_UI_BUILD={build}");
            }
        }
        let identity = store(&out, &format!("{i}.identity"), bytes);
        let brotli = compress_br(bytes, quality).filter(|c| c.len() < bytes.len());
        let gzip = gzip(bytes).filter(|c| c.len() < bytes.len());
        let variant = |name: &str, data: Option<Vec<u8>>| match data {
            Some(d) => format!(
                "Some(include_bytes!({:?}))",
                store(&out, &format!("{i}.{name}"), &d)
            ),
            None => "None".to_owned(),
        };
        let digest: String =
            Sha256::digest(bytes)
                .iter()
                .take(16)
                .fold(String::new(), |mut s, b| {
                    let _ = write!(s, "{b:02x}");
                    s
                });
        let _ = writeln!(
            code,
            "        Asset {{ path: {path:?}, identity: include_bytes!({identity:?}), \
             brotli: {}, gzip: {}, digest: {digest:?} }},",
            variant("br", brotli),
            variant("gz", gzip),
        );
    }
    let list = |v: &[String]| {
        v.iter()
            .map(|h| format!("{h:?}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let _ = write!(
        code,
        "    ],\n    script_hashes: &[{}],\n    style_hashes: &[{}],\n}};\n",
        list(&hashes.scripts),
        list(&hashes.styles)
    );
    write(&out.join("embedded_assets.rs"), code.as_bytes());
}

fn env(key: &str) -> String {
    std::env::var(key).unwrap_or_else(|_| panic!("cargo did not set {key}"))
}

fn write(path: &Path, data: &[u8]) {
    std::fs::write(path, data).unwrap_or_else(|e| panic!("cannot write {}: {e}", path.display()));
}

/// Writes `data` into `OUT_DIR` and returns the path for `include_bytes!`.
fn store(out: &Path, name: &str, data: &[u8]) -> String {
    let path = out.join(name);
    write(&path, data);
    path.to_string_lossy().into_owned()
}

/// Every file below `dir`, as (path relative to `root` with `/`, bytes).
fn collect(root: &Path, dir: &Path, files: &mut Vec<(String, Vec<u8>)>) {
    let entries =
        std::fs::read_dir(dir).unwrap_or_else(|e| panic!("cannot read {}: {e}", dir.display()));
    for entry in entries.flatten() {
        let path = entry.path();
        // Skip dotfiles such as trunk's `.trunk-lock`: build bookkeeping, never served.
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        if path.is_dir() {
            collect(root, &path, files);
        } else if let (Ok(rel), Ok(bytes)) = (path.strip_prefix(root), std::fs::read(&path)) {
            let rel = rel
                .components()
                .map(|c| c.as_os_str().to_string_lossy().into_owned())
                .collect::<Vec<_>>()
                .join("/");
            files.push((rel, bytes));
        }
    }
}

fn compress_br(data: &[u8], quality: u32) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    {
        let mut w = brotli::CompressorWriter::new(&mut out, 4096, quality, 22);
        w.write_all(data).ok()?;
    }
    Some(out)
}

fn gzip(data: &[u8]) -> Option<Vec<u8>> {
    let mut w = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::best());
    w.write_all(data).ok()?;
    w.finish().ok()
}
