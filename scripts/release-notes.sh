#!/usr/bin/env bash
set -euo pipefail

die() {
	echo "release-notes: $*" >&2
	exit 1
}

[[ $# -eq 1 || $# -eq 2 ]] || die "usage: scripts/release-notes.sh X.Y.Z [changelog]"
version="${1#v}"
changelog="${2:-$(dirname "$0")/../CHANGELOG.md}"
[[ -f "${changelog}" ]] || die "${changelog} is missing"

notes="$(awk -v head="## [${version}]" '
	function flush() { if (held != "") print held; held = "" }
	/^## / { if (on) exit; on = (index($0, head) == 1); next }
	!on { next }
	{ sub(/[ \t\r]+$/, "") }
	$0 == "" { flush(); print ""; next }
	/^#/ { flush(); print; next }
	/^[ \t]*[-*] / { flush(); held = $0; next }
	{ line = $0; sub(/^[ \t]+/, "", line); held = (held == "" ? line : held " " line) }
	END { flush() }' "${changelog}" | sed -e '/./,$!d')"

grep -qE '^[^#]*[[:alnum:]]' <<<"${notes}" || die "no notes for ${version} in ${changelog}"
printf '%s\n' "${notes}"
