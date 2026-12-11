#!/bin/sh
# Trunk post_build hook, run before gen-sw.sh: splits the interface into the first-load module
# and the chunks of src/lazy.rs. trunk cannot do this itself, so the WASM and JS it
# produced are replaced: cargo's linked module -> wasm-split-cli -> wasm-bindgen -> wasm-opt.
# wasm-bindgen and wasm-opt are the ones trunk downloaded (or installed ones of that version).
#
# wasm-split-cli: sh scripts/install-wasm-split.sh (from the repository root).
set -eu

dir="${TRUNK_STAGING_DIR:?TRUNK_STAGING_DIR is not set; run this through trunk}"
ui=$(cd "$(dirname "$0")/.." && pwd)
root=$(cd "$ui/../.." && pwd)
die() { echo "split-wasm: $*" >&2; exit 1; }

command -v wasm-split-cli >/dev/null ||
  die "wasm-split-cli not found (run: sh scripts/install-wasm-split.sh)"

cache="${XDG_CACHE_HOME:-$HOME/.cache}/trunk"
[ -d "$cache" ] || cache="$HOME/Library/Caches/dev.trunkrs.trunk"

# wasm-bindgen must be exactly the version of the crate in Cargo.lock.
want=$(sed -n '/^name = "wasm-bindgen"$/{n;s/^version = "\(.*\)"$/\1/p;}' "$root/Cargo.lock")
bindgen="$cache/wasm-bindgen-$want/wasm-bindgen"
if [ ! -x "$bindgen" ]; then
  bindgen=$(command -v wasm-bindgen) || die "wasm-bindgen $want not found"
  "$bindgen" --version | grep -q " $want\$" || die "wasm-bindgen $want needed, found $("$bindgen" --version)"
fi
opt=$(find "$cache" -path '*/wasm-opt-*/bin/wasm-opt' 2>/dev/null | sort -V | tail -n 1)
[ -n "$opt" ] || opt=$(command -v wasm-opt) || die "wasm-opt not found"

profile=debug
[ "${TRUNK_PROFILE:-}" = release ] && profile="wasm-release"
target="${CARGO_TARGET_DIR:-$root/target}"
case $target in /*) ;; *) target="$ui/$target" ;; esac
linked="$target/wasm32-unknown-unknown/$profile/tonearm-ui.wasm"
[ -f "$linked" ] || die "no linked module at $linked"

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir "$work/split" "$work/bg" "$work/out"
# Shared chunks are merged while one more request is judged dearer than this many bytes. The
# default (16 KiB) let a small change elsewhere regroup 15 KB that Radios does not use into a
# chunk it loads; 6 KiB keeps every tab's first load lower (docs/ARCHITECTURE.md, "Chunks").
wasm-split-cli --target web --out-name main --cost-model binary --request-cost 6144 "$linked" "$work/split"
"$bindgen" --target web --no-typescript --keep-lld-exports --out-dir "$work/bg" --out-name main "$work/split/main.wasm"
[ ! -d "$work/bg/snippets" ] || die "wasm-bindgen wrote JS snippets, which this script does not copy"

shrink() {
  "$opt" -Oz --strip-debug --strip-producers --enable-bulk-memory --enable-bulk-memory-opt \
    --enable-nontrapping-float-to-int --enable-sign-ext --enable-reference-types \
    --enable-multivalue --enable-mutable-globals "$1" -o "$2"
}
shrink "$work/bg/main_bg.wasm" "$work/out/main_bg.wasm"
for f in "$work"/split/*.wasm; do
  name=$(basename "$f" .wasm)
  [ "$name" = main ] && continue
  shrink "$f" "$work/out/$name.wasm"
done
cp "$work/bg/main.js" "$work/split/__wasm_split.js" "$work/out/"

# One hash over the whole set goes into every name: the files only work together, and the two
# JS modules import each other, so neither name can come from its own content alone.
# This script is hashed too: it rewrites the files, so a change here must also change the names.
hash=$({ cat "$ui/scripts/split-wasm.sh" && cd "$work/out" && find . -type f | LC_ALL=C sort | xargs sha256sum; } | sha256sum | cut -c1-16)
js="tonearm-ui-$hash.js"
wasm="tonearm-ui-${hash}_bg.wasm"
glue="wasm-split-$hash.js"

# Trunk's own copies of the unsplit module.
old_js=$(cd "$dir" && ls tonearm-ui-*.js)
old_wasm=$(cd "$dir" && ls tonearm-ui-*_bg.wasm)
rm "$dir/$old_js" "$dir/$old_wasm"

# Only what is fetched is renamed: the two import statements and the file URLs. The same
# "./__wasm_split.js" also keys the import object, where the WASM expects it unchanged.
from="\(from[[:space:]]*[\"']\)\./"
rules="$work/rewrite.sed"
cat >"$rules" <<RULES
s|${from}__wasm_split\.js|\1./$glue|g
s|${from}main\.js|\1./$js|g
s|main_bg\.wasm|$wasm|g
RULES
for f in "$work"/out/*.wasm; do
  name=$(basename "$f" .wasm)
  [ "$name" = main_bg ] && continue
  # split_covers_<id> -> covers; shared chunks keep their number.
  short=$(printf '%s' "$name" | sed -e 's/^split_//' -e 's/_[0-9]\{6,\}$//' -e 's/_/-/g')
  new="$short-$hash.wasm"
  [ ! -e "$dir/$new" ] || die "two chunks named $new"
  cp "$f" "$dir/$new"
  echo "s|\./$name\.wasm|./$new|g" >>"$rules"
done
cp "$work/out/main_bg.wasm" "$dir/$wasm"
sed -f "$rules" "$work/out/main.js" >"$dir/$js"
sed -f "$rules" "$work/out/__wasm_split.js" >"$dir/$glue"
if grep -q "${from}\(__wasm_split\|main\)\.js\|\./split_\|\./chunk_[0-9]*\.wasm" "$dir/$js" "$dir/$glue"; then
  die "a reference to a file wasm-split named was not rewritten"
fi
if ! grep -q "$glue" "$dir/$js" || ! grep -q "$js" "$dir/$glue"; then
  die "the two JS modules no longer import each other by name"
fi

# index.html: the new names and integrity hashes, and a preload of the second module.
sri() { printf 'sha384-%s' "$(openssl dgst -sha384 -binary "$1" | openssl base64 -A)"; }
integrity() { sed -n "s|.*href=\"/$1\"[^>]*integrity=\"\([^\"]*\)\".*|\1|p" "$dir/index.html" | head -n 1; }
# Each link is cut out on its own line first, so a pattern cannot run into the next tag.
sed 's|<link |\n<link |g' "$dir/index.html" >"$work/index.html"
cp "$work/index.html" "$dir/index.html"
old_js_sri=$(integrity "$old_js")
old_wasm_sri=$(integrity "$old_wasm")
{ [ -n "$old_js_sri" ] && [ -n "$old_wasm_sri" ]; } || die "trunk's preload links not found in index.html"
preload="<link rel=\"modulepreload\" href=\"/$glue\" crossorigin=\"anonymous\" integrity=\"$(sri "$dir/$glue")\">"
sed -e "s|$old_js_sri|$(sri "$dir/$js")|" -e "s|$old_wasm_sri|$(sri "$dir/$wasm")|" \
  -e "s|$old_js|$js|g" -e "s|$old_wasm|$wasm|g" -e "s|</head>|$preload</head>|" \
  "$work/index.html" >"$dir/index.html"

echo "split-wasm: $(find "$dir" -name '*.wasm' | wc -l) modules, set $hash"
