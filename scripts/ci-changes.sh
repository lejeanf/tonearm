#!/usr/bin/env bash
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
	.github/* | scripts/ci-changes.sh | scripts/test-ci-changes.sh | scripts/install-*) all ;;
	docs/* | licenses/* | README.md | */README.md | CHANGELOG.md | CONTRIBUTING.md | SECURITY.md | LICENSE) ;;
	crates/tonearm-ui/* | e2e/* | THIRD-PARTY-LICENSES.txt) web=true ;;
	crates/tonearm/* | crates/tonearm-proto/* | Cargo.lock) server=true web=true ;;
	Cargo.toml | deploy/minisign.pub | deploy/minisign-next.pub) server=true web=true release=true ;;
	config.example.toml) server=true ;;
	scripts/*release* | scripts/check-version.sh) release=true ;;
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
