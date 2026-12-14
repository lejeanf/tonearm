#!/usr/bin/env bash
# Tests scripts/semver.sh: the precedence examples of SemVer 2.0.0 section 11, and the cases
# that `sort -V` and a "compare without the -pre part" check get wrong.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
# shellcheck source=scripts/semver.sh
source "${here}/semver.sh"

failures=0

# expect A B RESULT
expect() {
	local got
	got="$(semver_cmp "$1" "$2")"
	if [[ "${got}" == "$3" ]]; then
		echo "ok   $1 vs $2 = $3"
	else
		echo "FAIL $1 vs $2: expected $3, got ${got}"
		failures=$((failures + 1))
	fi
}

# The chain of SemVer 2.0.0 section 11: each is older than the next.
chain=(1.0.0-alpha 1.0.0-alpha.1 1.0.0-alpha.beta 1.0.0-beta 1.0.0-beta.2 1.0.0-beta.11 1.0.0-rc.1 1.0.0
	1.0.1 1.1.0 2.0.0 10.0.0)
for ((i = 0; i + 1 < ${#chain[@]}; i++)); do
	expect "${chain[i]}" "${chain[i + 1]}" -1
	expect "${chain[i + 1]}" "${chain[i]}" 1
	expect "${chain[i]}" "${chain[i]}" 0
done
# Not just neighbours.
expect 1.0.0-alpha 1.0.0 -1
expect 2.0.0 1.0.0-rc.1 1

# The reported bugs: a pre-release of the current version is older, not allowed as a "bump".
expect 1.0.0-rc.2 1.0.0 -1
expect 1.0.0 1.0.0-rc.2 1
# Numeric parts compare as numbers, numeric identifiers as numbers, others as ASCII.
expect 0.9.0 0.10.0 -1
expect 1.0.0-rc.9 1.0.0-rc.10 -1
expect 1.0.0-rc.1 1.0.0-rc.1.1 -1
expect 1.0.0-1 1.0.0-a -1
expect 1.0.0-B 1.0.0-a -1
# A leading "v" and build metadata are ignored.
expect v1.2.3 1.2.3 0
expect 1.2.3+build.5 1.2.3+other 0
expect 1.2.3-rc.1+x 1.2.3 -1

# Not versions.
for bad in "" 1 1.2 1.2.3.4 a.b.c 1.2.3- 1.2.3-rc_1; do
	if semver_valid "${bad}"; then
		echo "FAIL '${bad}' accepted"
		failures=$((failures + 1))
	fi
done
if semver_cmp 1.2 1.2.3 >/dev/null 2>&1; then
	echo "FAIL semver_cmp accepted 1.2"
	failures=$((failures + 1))
else
	echo "ok   semver_cmp refuses 1.2"
fi

for good in 0.1.0 1.2.3 1.0.0-rc.1; do
	if ! semver_release "${good}"; then
		echo "FAIL semver_release refused '${good}'"
		failures=$((failures + 1))
	fi
done
for bad in "" v1.2.3 1.2 1.2.3+build 1.2.3- 1.2.3-rc_1; do
	if semver_release "${bad}"; then
		echo "FAIL semver_release accepted '${bad}'"
		failures=$((failures + 1))
	fi
done

manifest="$(mktemp)"
trap 'rm -f -- "${manifest}"' EXIT
printf '[package]\nversion = "9.9.9"\n[workspace.package]\nedition = "2024"\nversion = "1.4.0-rc.2"\n[workspace.dependencies]\nversion = "8.8.8"\n' >"${manifest}"
got="$(workspace_version "${manifest}")"
if [[ "${got}" != 1.4.0-rc.2 ]]; then
	echo "FAIL workspace_version: got '${got}'"
	failures=$((failures + 1))
fi

if [[ "${failures}" -ne 0 ]]; then
	echo "${failures} case(s) failed" >&2
	exit 1
fi
echo "all cases passed"
