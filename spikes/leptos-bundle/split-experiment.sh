#!/usr/bin/env bash
# Lazy-loading experiment: Leptos #[lazy] + wasm-split-cli, outside trunk.
#
#   ./split-experiment.sh lazy     -> dist-lazy/    (library behind a split point)
#   ./split-experiment.sh nolazy   -> dist-nolazy/  (same pipeline, no split: the fair baseline)
#
# trunk 0.22 has no wasm-split step (and its own build leaves an unresolved
# `__wasm_split_placeholder__` import), so the pipeline is driven by hand:
#   cargo (strip off, relocations kept) -> wasm-split-cli (on the *linked* wasm, before
#   wasm-bindgen) -> wasm-bindgen --keep-lld-exports (main module) -> wasm-opt -Oz (each module).
# Needs the wasm-bindgen CLI and wasm-opt that trunk caches in ~/.cache/trunk, and
#   cargo install --locked wasm_split_cli_support --features=build-binary
set -euxo pipefail
cd "$(dirname "$0")"
MODE=${1:-lazy}
OUT=dist-$MODE
BG=$(ls -d ~/.cache/trunk/wasm-bindgen-*/ | head -1)wasm-bindgen
OPT=$(ls -d ~/.cache/trunk/wasm-opt-*/ | head -1)bin/wasm-opt
FLAGS="--enable-bulk-memory --enable-bulk-memory-opt --enable-nontrapping-float-to-int --enable-sign-ext --enable-reference-types --enable-multivalue --enable-mutable-globals"
TARGET=${CARGO_TARGET_DIR:-target}
FEATURES=default
[ "$MODE" = lazy ] && FEATURES=default,lazy
rm -rf "$OUT" && mkdir -p "$OUT/work"
# Relocations are only for the splitter; they would bloat the unsplit baseline.
RELOCS=""
[ "$MODE" = lazy ] && RELOCS="-Clink-args=--emit-relocs"

# strip=false keeps the linking section; --emit-relocs keeps relocations for the splitter.
# SPLIT_LTO / SPLIT_OPT override the profile (default: no LTO, opt-level s).
CARGO_PROFILE_RELEASE_STRIP=false CARGO_PROFILE_RELEASE_DEBUG=0 \
CARGO_PROFILE_RELEASE_LTO=${SPLIT_LTO:-false} CARGO_PROFILE_RELEASE_OPT_LEVEL=${SPLIT_OPT:-s} \
RUSTFLAGS="$RELOCS" \
  cargo build --release --target wasm32-unknown-unknown --features "$FEATURES"
WASM=$TARGET/wasm32-unknown-unknown/release/leptos-bundle.wasm

if [ "$MODE" = lazy ]; then
  wasm-split-cli "$WASM" "$OUT/work" --target web --out-name app
  "$BG" --target web --keep-lld-exports --out-dir "$OUT/work/bg" --out-name app "$OUT/work/app.wasm"
  cp "$OUT/work/__wasm_split.js" "$OUT/"
  for f in "$OUT"/work/split_*.wasm; do "$OPT" -Oz --strip-debug --strip-producers $FLAGS "$f" -o "$OUT/$(basename "$f")"; done
else
  "$BG" --target web --out-dir "$OUT/work/bg" --out-name app "$WASM"
fi
cp "$OUT/work/bg/app.js" "$OUT/"
"$OPT" -Oz --strip-debug --strip-producers $FLAGS "$OUT/work/bg/app_bg.wasm" -o "$OUT/app_bg.wasm"
cat > "$OUT/index.html" <<'HTML'
<!doctype html><html><head><meta charset="utf-8"><title>split</title></head><body>
<script type="module">import init from "./app.js"; init();</script></body></html>
HTML
rm -rf "$OUT/work"
ls -la "$OUT"
