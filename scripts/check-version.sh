#!/usr/bin/env bash
set -euo pipefail

cd "$(dirname "$0")/.."

fail() {
	echo "::error file=$1::$2" >&2
	exit 1
}

# shellcheck source=scripts/semver.sh
source scripts/semver.sh
cargo_version="$(workspace_version Cargo.toml)"

if ! semver_release "${cargo_version}"; then
	fail Cargo.toml "[workspace.package] version '${cargo_version}' is not X.Y.Z or X.Y.Z-pre"
fi

[[ -f Cargo.lock ]] || fail Cargo.lock "Cargo.lock is missing: commit it (this is a binary crate)"
for crate in tonearm tonearm-proto tonearm-ui; do
	lock_version="$(awk -F'"' -v n="name = \"${crate}\"" '
		$0 == n { found = 1; next }
		found && /^version = "/ { print $2; exit }
		found && /^\[\[/ { exit }' Cargo.lock)"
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
	top="$(awk '/^## \[/ && $0 !~ /^## \[Unreleased\]/ { print; exit }' CHANGELOG.md)"
	[[ "${top}" =~ ^##\ \[([^]]+)\]\ -\ [0-9]{4}-[0-9]{2}-[0-9]{2}$ ]] ||
		fail CHANGELOG.md "top entry '${top}' is not '## [X.Y.Z] - YYYY-MM-DD' (run scripts/bump-version.sh)"
	[[ "${BASH_REMATCH[1]}" == "${cargo_version}" ]] ||
		fail CHANGELOG.md "top entry is ${BASH_REMATCH[1]} but Cargo.toml is ${cargo_version} (run scripts/bump-version.sh)"
	key="$(sed -n '2p' deploy/minisign.pub | tr -d '[:space:]')"
	[[ "${key}" =~ ^RW[A-Za-z0-9+/]{54}$ ]] ||
		fail deploy/minisign.pub "not an Ed25519 minisign public key: generate the release key with 'minisign -G -E' (docs/RELEASING.md)"
	if [[ -e deploy/minisign-next.pub ]]; then
		next="$(sed -n '2p' deploy/minisign-next.pub | tr -d '[:space:]')"
		[[ "${next}" =~ ^RW[A-Za-z0-9+/]{54}$ ]] ||
			fail deploy/minisign-next.pub "not an Ed25519 minisign public key (docs/RELEASING.md)"
		[[ "${next}" != "${key}" ]] ||
			fail deploy/minisign-next.pub "is the same key as deploy/minisign.pub"
	fi
fi

echo "${cargo_version}"
