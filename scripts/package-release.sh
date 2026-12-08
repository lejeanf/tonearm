#!/usr/bin/env bash
# Lays out the release files for one binary and checksums them:
#
#   scripts/package-release.sh BINARY OUT_DIR vX.Y.Z
#
# OUT_DIR gets tonearm-vX.Y.Z-x86_64-unknown-linux-musl, SHA256SUMS and the licence notices
# (THIRD-PARTY-LICENSES.txt, outside SHA256SUMS, which lists the binary). Refuses a binary
# that is not statically linked: the target devices have no matching libc to rely on.
# Needs bash, file and sha256sum.
set -euo pipefail

[[ $# -eq 3 ]] || { echo "usage: $0 BINARY OUT_DIR vX.Y.Z" >&2; exit 2; }
bin="$1" out="$2" tag="$3"
[[ -f "${bin}" ]] || { echo "package-release: ${bin} not found" >&2; exit 1; }
[[ "${tag}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || { echo "package-release: '${tag}' is not vX.Y.Z" >&2; exit 1; }

if ! file -L -- "${bin}" | grep -Eq 'statically linked|static-pie linked'; then
	echo "package-release: ${bin} is not a static executable: $(file -L -- "${bin}")" >&2
	exit 1
fi

name="tonearm-${tag}-x86_64-unknown-linux-musl"
mkdir -p "${out}"
install -m 0755 "${bin}" "${out}/${name}"
(cd "${out}" && sha256sum "${name}" >SHA256SUMS)
install -m 0644 "$(dirname "$0")/../THIRD-PARTY-LICENSES.txt" "${out}/THIRD-PARTY-LICENSES.txt"
echo "packaged ${out}/${name}"
