#!/usr/bin/env bash
# Which heavy CI jobs a pull request needs (docs/DEVELOPMENT.md, "Continuous integration").
#
#   git diff --name-only --no-renames BASE HEAD | scripts/ci-changes.sh
#   scripts/ci-changes.sh --all     # main, the weekly run and manual runs
#
# Prints server=, web=, javascript= and release= lines for $GITHUB_OUTPUT. A path that no
# rule names runs everything, and so does an empty list: rules only ever remove work.
set -euo pipefail

server=false web=false javascript=false release=false

all() {
	server=true web=true javascript=true release=true
}

classify() {
	case "$1" in
	*.js | *.mjs | *.cjs | *.ts | *.jsx | *.tsx | *.html | e2e/*) javascript=true ;;
	esac
	case "$1" in
	# CI itself, and the scripts that install its tools.
	.github/* | scripts/ci-changes.sh | scripts/test-ci-changes.sh | scripts/install-*) all ;;
	docs/* | licenses/* | spikes/* | README.md | */README.md | CHANGELOG.md | CONTRIBUTING.md | SECURITY.md | LICENSE) ;;
	crates/tonearm-ui/* | e2e/* | THIRD-PARTY-LICENSES.txt) web=true ;;
	# tonearm-proto is shared: both the server and the interface build on it.
	crates/tonearm/* | crates/tonearm-proto/* | Cargo.lock) server=true web=true ;;
	# The root manifest holds the release version; the public key is built into the binary.
	Cargo.toml | deploy/minisign.pub) server=true web=true release=true ;;
	config.example.toml) server=true ;;
	scripts/*release* | scripts/check-version.sh) release=true ;;
	# Checked by jobs that always run, or by fuzz.yml.
	scripts/* | deploy/* | fuzz/* | Makefile | deny.toml | .gitleaks.toml | .private-ip-allowlist | .gitignore) ;;
	*) all ;;
	esac
}

if [[ "${1:-}" == "--all" ]]; then
	all
else
	count=0
	while IFS= read -r path; do
		[[ -n "${path}" ]] || continue
		count=$((count + 1))
		classify "${path}"
	done
	((count > 0)) || all
fi

printf 'server=%s\nweb=%s\njavascript=%s\nrelease=%s\n' "${server}" "${web}" "${javascript}" "${release}"
