#!/usr/bin/env bash
set -euo pipefail

page="$(cd "$(dirname "$0")" && pwd)/../crates/tonearm-ui/index.html"
want='<meta name="apple-mobile-web-app-status-bar-style" content="black">'

found="$(grep 'apple-mobile-web-app-status-bar-style' "${page}" || true)"
echo "status bar style: ${found}"
if [[ "${found}" != "${want}" ]]; then
	echo "FAIL: want ${want}"
	exit 1
fi
echo "ok"
