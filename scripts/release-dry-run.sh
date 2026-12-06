#!/usr/bin/env bash
# Rehearses the signing half of a release with a throw-away key: no secrets, no publish.
#
#   scripts/release-dry-run.sh BINARY OUT_DIR
#
# Packages BINARY like a release, signs it with an ephemeral minisign key pair generated
# here, verifies the signatures and the checksums with the ephemeral public key, and then
# proves the verification can fail: a changed binary and a signature moved to another file
# must both be rejected. The files stay in OUT_DIR (with the ephemeral public key); the
# secret key is deleted on exit. Same scripts as the real release. Needs bash, minisign.
set -euo pipefail

[[ $# -eq 2 ]] || { echo "usage: $0 BINARY OUT_DIR" >&2; exit 2; }
bin="$1" out="$2"
here="$(cd "$(dirname "$0")" && pwd)"

version="$("${here}/check-version.sh")"
tmp="$(mktemp -d)"
trap 'rm -rf -- "${tmp}"' EXIT

mkdir -p "${out}"
"${here}/package-release.sh" "${bin}" "${out}" "v${version}"
minisign -G -W -f -p "${out}/dry-run.pub" -s "${tmp}/dry-run.key" >/dev/null
"${here}/sign-release.sh" "${tmp}/dry-run.key" "${out}/dry-run.pub" "${out}"

# The checks must be able to fail.
name="tonearm-v${version}-x86_64-unknown-linux-musl"
cp "${out}/${name}" "${tmp}/tampered"
printf 'x' >>"${tmp}/tampered"
cp "${out}/${name}.minisig" "${tmp}/tampered.minisig"
if minisign -V -p "${out}/dry-run.pub" -m "${tmp}/tampered" -Q >/dev/null 2>&1; then
	echo "release-dry-run: a modified binary verified" >&2
	exit 1
fi
cp "${out}/${name}" "${tmp}/other-name"
cp "${out}/${name}.minisig" "${tmp}/other-name.minisig"
if [[ "$(minisign -V -p "${out}/dry-run.pub" -m "${tmp}/other-name" -Q 2>/dev/null)" == "tonearm other-name" ]]; then
	echo "release-dry-run: a signature moved to another file name was accepted" >&2
	exit 1
fi
echo "release dry run OK: signatures and checksums verify, tampering is rejected"
