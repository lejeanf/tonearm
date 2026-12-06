#!/usr/bin/env bash
# Checks that the release version is the same everywhere it is written, and prints it.
#
#   scripts/check-version.sh            # CI on every PR, and the tag job on main
#   scripts/check-version.sh vX.Y.Z     # release.yml: the tag must match too
#
# Checked: [workspace.package] version in Cargo.toml = the three workspace crates in
# Cargo.lock, and the first dated entry of CHANGELOG.md is "## [X.Y.Z] - YYYY-MM-DD" for
# that version (nothing newer above it).
#
# Version 0.0.0 means "nothing released yet": only "## [Unreleased]" is required, and no
# tag can match it. Needs bash and awk.
set -euo pipefail

cd "$(dirname "$0")/.."

fail() {
	echo "::error file=$1::$2" >&2
	exit 1
}

# First `version = "..."` inside [workspace.package].
cargo_version="$(awk -F'"' '
	/^\[/ { in_pkg = ($0 == "[workspace.package]") }
	in_pkg && /^version = "/ { print $2; exit }' Cargo.toml)"

if [[ ! "${cargo_version}" =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; then
	fail Cargo.toml "[workspace.package] version '${cargo_version}' is not X.Y.Z or X.Y.Z-pre"
fi

[[ -f Cargo.lock ]] || fail Cargo.lock "Cargo.lock is missing: commit it (this is a binary crate)"
for crate in tonearm tonearm-proto tonearm-ui; do
	lock_version="$(awk -F'"' -v n="name = \"${crate}\"" '
		$0 == n { found = 1; next }
		found && /^version = "/ { print $2; exit }
		found && /^\[\[/ { exit }' Cargo.lock)"
	# A crate that is not in the lock file yet is not an error; a wrong version is.
	if [[ -n "${lock_version}" && "${lock_version}" != "${cargo_version}" ]]; then
		fail Cargo.lock "${crate} is ${lock_version} in Cargo.lock but ${cargo_version} in Cargo.toml (run scripts/bump-version.sh)"
	fi
done

if [[ $# -ge 1 && "$1" != "v${cargo_version}" ]]; then
	fail Cargo.toml "tag $1 does not match Cargo.toml version ${cargo_version}"
fi

if [[ "${cargo_version}" == "0.0.0" ]]; then
	grep -q '^## \[Unreleased\]' CHANGELOG.md || fail CHANGELOG.md "no '## [Unreleased]' section"
	[[ $# -eq 0 ]] || fail Cargo.toml "version 0.0.0 is not releasable"
else
	# The first versioned entry (below [Unreleased]) must be this version, with a date.
	top="$(awk '/^## \[/ && $0 !~ /^## \[Unreleased\]/ { print; exit }' CHANGELOG.md)"
	[[ "${top}" =~ ^##\ \[([^]]+)\]\ -\ [0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] ||
		fail CHANGELOG.md "top entry '${top}' is not '## [X.Y.Z] - YYYY-MM-DD' (run scripts/bump-version.sh)"
	[[ "${BASH_REMATCH[1]}" == "${cargo_version}" ]] ||
		fail CHANGELOG.md "top entry is ${BASH_REMATCH[1]} but Cargo.toml is ${cargo_version} (run scripts/bump-version.sh)"
	# A releasable version needs the real Ed25519 release key: the updater and the signing job
	# verify only Ed25519 ("RW..."), so a placeholder or a minisign 2 SLH-DSA key ("U0...",
	# the default of `minisign -G` since 2.0; use -E) fails here, before the merge tags it.
	key="$(sed -n '2p' deploy/minisign.pub | tr -d '[:space:]')"
	[[ "${key}" =~ ^RW[A-Za-z0-9+/]{54}$ ]] ||
		fail deploy/minisign.pub "not an Ed25519 minisign public key: generate the release key with 'minisign -G -E' (docs/RELEASING.md)"
fi

echo "${cargo_version}"
