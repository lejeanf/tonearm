#!/usr/bin/env bash
# Regenerates the signed release fixtures of the updater tests (tests/update.rs and the unit
# tests in src/update/): two fake releases signed by a throw-away key the way
# scripts/sign-release.sh signs real ones, and one release signed by a second, untrusted key.
# The secret keys are deleted at the end; only test.pub and the signatures are committed.
#
#   crates/tonearm/tests/fixtures/update/gen.sh      (needs bash, minisign, sha256sum)
set -euo pipefail
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "${tmp}"' EXIT

minisign -G -W -f -p "${here}/test.pub" -s "${tmp}/test.key" >/dev/null
minisign -G -W -f -p "${tmp}/other.pub" -s "${tmp}/other.key" >/dev/null

release() { # release DIR VERSION KEY
  local dir="${here}/$1" version="$2" key="$3" name
  name="tonearm-v${version}-x86_64-unknown-linux-musl"
  rm -rf -- "${dir}"
  mkdir -p -- "${dir}"
  printf '#!/bin/sh\necho "tonearm %s (test fixture)"\n' "${version}" >"${dir}/${name}"
  (cd "${dir}" && sha256sum "${name}" >SHA256SUMS)
  for f in "${name}" SHA256SUMS; do
    minisign -S -W -s "${key}" -m "${dir}/${f}" -t "tonearm ${f}" >/dev/null
  done
}

release v0.2.0 0.2.0 "${tmp}/test.key"
release v0.3.0-rc.1 0.3.0-rc.1 "${tmp}/test.key"
release other-key 0.2.0 "${tmp}/other.key"
echo "fixtures written to ${here}"
