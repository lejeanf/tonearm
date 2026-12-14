#!/bin/sh
set -eu

version=0.2.5
sha256=0d301082e27eb836f18aae1d1c643f5aded266d2ba746ab51e4b396cadade9ff
name="wasm_split_cli_support-$version"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
curl -fsSL --proto '=https' --tlsv1.2 -o "$work/$name.crate" \
  "https://static.crates.io/crates/wasm_split_cli_support/$name.crate"
echo "$sha256  $work/$name.crate" | sha256sum -c - >/dev/null ||
  { echo "install-wasm-split: $name does not match its pinned checksum" >&2; exit 1; }
tar -xzf "$work/$name.crate" -C "$work"
cargo install --locked --features build-binary --path "$work/$name" "$@"
