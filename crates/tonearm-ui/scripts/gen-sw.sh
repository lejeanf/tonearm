#!/bin/sh
set -eu

dir="${TRUNK_STAGING_DIR:?TRUNK_STAGING_DIR is not set; run this through trunk}"
here=$(cd "$(dirname "$0")" && pwd)

cd "$dir"

v() { sha256sum "$1" | cut -c1-10; }
edit() { f=$1; shift; sed "$@" "$f" > "$f.tmp" && mv "$f.tmp" "$f"; }
set -- icon-*.svg; svg=$1
edit manifest.webmanifest -e "s|\"/icon.svg\"|\"/$svg\"|"
for f in icon-192.png icon-512.png icon-maskable-512.png; do
  edit manifest.webmanifest -e "s|\"/$f\"|\"/$f?v=$(v $f)\"|"
done
edit index.html -e "s|<link rel=\"icon\" href=|<link rel=\"icon\" type=\"image/svg+xml\" href=|" -e "s|href=\"/apple-touch-icon.png\"|href=\"/apple-touch-icon.png?v=$(v apple-touch-icon.png)\"|" -e "s|content=\"/icon-512.png\"|content=\"/icon-512.png?v=$(v icon-512.png)\"|"
list=$(find . -type f ! -name sw.js ! -name '*.map' | sed 's|^\./||' | LC_ALL=C sort)
hash=$(printf '%s\n' "$list" | while IFS= read -r f; do sha256sum "$f"; done | sha256sum | cut -c1-16)
assets=$(printf '%s\n' "$list" | sed 's|.*|"/&"|' | paste -sd, -)

sed -e "s|__BUILD__|$hash|" -e "s|\"__ASSETS__\"|[$assets]|" "$here/../sw/sw.template.js" > sw.js
edit index.html -e "s|</head>|<meta name=\"ta-build\" content=\"$hash\"></head>|"
echo "gen-sw: build $hash, $(printf '%s\n' "$list" | wc -l) assets"
