#!/usr/bin/env bash
set -euo pipefail
here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "${tmp}"' EXIT

minisign -G -W -f -p "${here}/test.pub" -s "${tmp}/test.key" >/dev/null
minisign -G -W -f -p "${here}/next.pub" -s "${tmp}/next.key" >/dev/null
minisign -G -W -f -p "${tmp}/other.pub" -s "${tmp}/other.key" >/dev/null

asset() { printf 'tonearm-v%s-x86_64-unknown-linux-musl' "$1"; }

release() {
  local dir="${here}/$1" version="$2" key="$3" sums_key="${4:-$3}" signed_as="${5:-$2}" name
  name="$(asset "${version}")"
  rm -rf -- "${dir}"
  mkdir -p -- "${dir}"
  printf '#!/bin/sh\necho "tonearm %s (test fixture)"\n' "${version}" >"${dir}/${name}"
  (cd "${dir}" && sha256sum "${name}" >SHA256SUMS)
  minisign -S -W -s "${key}" -m "${dir}/${name}" -t "tonearm $(asset "${signed_as}")" >/dev/null
  minisign -S -W -s "${sums_key}" -m "${dir}/SHA256SUMS" -t "tonearm SHA256SUMS" >/dev/null
}

release v0.2.0 0.2.0 "${tmp}/test.key"
release v0.3.0-rc.1 0.3.0-rc.1 "${tmp}/test.key"
release other-key 0.2.0 "${tmp}/other.key"
for v in 1.0.0-rc.1 1.0.0 1.0.1 2.0.0; do
  release "old-v${v}" "${v}" "${tmp}/test.key"
done
for v in 0.1.14 1.0.0-rc.1 1.0.0 2.0.0; do
  release "next-v${v}" "${v}" "${tmp}/next.key"
done
release next-v1.0.0-old-sums 1.0.0 "${tmp}/next.key" "${tmp}/test.key"
release next-v1.0.0-signed-as-0.1.14 1.0.0 "${tmp}/next.key" "${tmp}/next.key" 0.1.14
echo "fixtures written to ${here}"
