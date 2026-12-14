#!/usr/bin/env bash
# Tests scripts/ci-changes.sh: which CI areas a set of changed paths selects.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
failures=0

# expect "AREAS" PATH...   (AREAS: the ones that must be true, in output order)
expect() {
	local want="$1" got
	shift
	got="$(printf '%s\n' "$@" | "${here}/ci-changes.sh" | sed -n 's/=true$//p' | paste -sd' ' -)"
	if [[ "${got}" == "${want}" ]]; then
		echo "ok   $* -> ${want:-nothing}"
	else
		echo "FAIL $*: expected '${want}', got '${got}'"
		failures=$((failures + 1))
	fi
}

everything="server web javascript release"

expect "" docs/USER-GUIDE.md docs/images/player.png README.md CHANGELOG.md
expect "" scripts/beta-deploy.sh deploy/linux-setup.sh deny.toml fuzz/fuzz_targets/mpd_line.rs
expect "web" crates/tonearm-ui/src/app.rs
expect "web" crates/tonearm-ui/scripts/split-wasm.sh crates/tonearm-ui/Trunk.toml
expect "web javascript" crates/tonearm-ui/sw/sw.js
expect "web javascript" e2e/budgets.json
expect "server web" crates/tonearm/src/main.rs
expect "server web" crates/tonearm-proto/src/lib.rs
expect "server web" Cargo.lock crates/tonearm/Cargo.toml
expect "server web release" Cargo.toml Cargo.lock
expect "server web release" deploy/minisign.pub
expect "server" config.example.toml
expect "release" scripts/package-release.sh
expect "release" scripts/check-version.sh
expect "web" docs/ARCHITECTURE.md crates/tonearm-ui/src/app.rs
expect "${everything}" .github/workflows/ci.yml
expect "${everything}" .github/dependabot.yml
expect "${everything}" scripts/ci-changes.sh
expect "${everything}" scripts/install-wasm-split.sh
expect "${everything}" .cargo/config.toml
expect "${everything}" something-new.toml
expect "${everything}" spikes/x
expect "${everything}" ""

if [[ "$("${here}/ci-changes.sh" --all | grep -c '=true$')" != 4 ]]; then
	echo "FAIL --all"
	failures=$((failures + 1))
fi

((failures == 0)) || {
	echo "${failures} failure(s)"
	exit 1
}
