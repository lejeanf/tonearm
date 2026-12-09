#!/usr/bin/env bash
# Lays out the release files for one binary and checksums them:
#
#   scripts/package-release.sh BINARY OUT_DIR vX.Y.Z
#
# OUT_DIR gets tonearm-vX.Y.Z-x86_64-unknown-linux-musl, SHA256SUMS, the licence notices,
# the installer (install.sh) and the files it installs (tonearm-vX.Y.Z-installer.tar.gz); only
# the binary is listed in SHA256SUMS, the others carry their own signatures. Refuses a binary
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
repo="$(cd "$(dirname "$0")/.." && pwd)"
install -m 0644 "${repo}/THIRD-PARTY-LICENSES.txt" "${out}/THIRD-PARTY-LICENSES.txt"
# A downloaded installer verifies with the key it carries: it must be the release key.
key="$(sed -n '2p' "${repo}/deploy/minisign.pub" | tr -d '[:space:]')"
grep -qxF "RELEASE_KEY=\"${key}\"" "${repo}/deploy/linux-setup.sh" \
	|| { echo "package-release: RELEASE_KEY in deploy/linux-setup.sh is not the key in deploy/minisign.pub" >&2; exit 1; }
install -m 0755 "${repo}/deploy/linux-setup.sh" "${out}/install.sh"
tar -C "${repo}" --owner=0 --group=0 --numeric-owner --mode='u+rw,go+r,go-w' \
	-czf "${out}/tonearm-${tag}-installer.tar.gz" \
	config.example.toml deploy/linux-setup.sh deploy/lib/common.sh deploy/minisign.pub \
	deploy/tonearm.service deploy/tonearm-update.service deploy/tonearm-update.path \
	deploy/tonearm-host.service deploy/tonearm-host.path
echo "packaged ${out}/${name}"
