#!/usr/bin/env bash
set -euo pipefail

die() {
	echo "bump-version: $*" >&2
	exit 1
}

[[ $# -eq 1 ]] || die "usage: scripts/bump-version.sh X.Y.Z[-pre]"
version="${1#v}"

cd "$(dirname "$0")/.."
# shellcheck source=scripts/semver.sh
source scripts/semver.sh
semver_release "${version}" || die "'$1' is not X.Y.Z or X.Y.Z-pre"

current="$(workspace_version Cargo.toml)"
[[ "${current}" != "${version}" ]] || die "Cargo.toml is already at ${version}"
if git rev-parse -q --verify "refs/tags/v${version}" >/dev/null ||
	git ls-remote --exit-code --tags origin "refs/tags/v${version}" >/dev/null 2>&1; then
	die "tag v${version} already exists: pick another version"
fi
if [[ "$(semver_cmp "${version}" "${current}")" == "-1" ]]; then
	die "${version} is older than the current ${current}"
fi

grep -q '^## \[Unreleased\]' CHANGELOG.md || die "CHANGELOG.md has no '## [Unreleased]' section"
notes="$(awk '/^## \[Unreleased\]/ { on = 1; next } on && /^## \[/ { exit } on && NF { n++ } END { print n + 0 }' CHANGELOG.md)"
[[ "${notes}" -gt 0 ]] || die "the [Unreleased] section of CHANGELOG.md is empty: describe the changes first"

today="$(date -u +%Y-%m-%d)"
tmp="$(mktemp)"
trap 'rm -f -- "${tmp}"' EXIT

awk -v v="${version}" '
	/^\[/ { p = ($0 == "[workspace.package]") }
	p && !done && /^version = "/ { print "version = \"" v "\""; done = 1; next }
	{ print }' Cargo.toml >"${tmp}"
cat "${tmp}" >Cargo.toml
awk -v v="${version}" -v d="${today}" '
	!done && /^## \[Unreleased\]/ { print; print ""; print "## [" v "] - " d; done = 1; next }
	{ print }' CHANGELOG.md >"${tmp}"
cat "${tmp}" >CHANGELOG.md

cargo update --workspace --offline 2>/dev/null || cargo update --workspace

scripts/check-version.sh "v${version}" >/dev/null
echo "Version ${current} -> ${version}. Review 'git diff', then commit as 'chore(release): ${version}'."
