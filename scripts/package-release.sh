#!/usr/bin/env bash
# Lays out the release files for one binary and checksums them:
#
#   scripts/package-release.sh BINARY OUT_DIR vX.Y.Z
#
# OUT_DIR gets tonearm-vX.Y.Z-x86_64-unknown-linux-musl, SHA256SUMS, the licence notices,
# the installer (install.sh) and the files it installs (tonearm-vX.Y.Z-installer.tar.gz).
# SHA256SUMS lists the binary and both installer files; the archive is reproducible, so two
# runs on the same checkout give the same sums. Refuses a binary that is not statically linked:
# the target devices have no matching libc to rely on. Needs bash, GNU tar, file and sha256sum.
set -euo pipefail

[[ $# -eq 3 ]] || { echo "usage: $0 BINARY OUT_DIR vX.Y.Z" >&2; exit 2; }
bin="$1" out="$2" tag="$3"
[[ -f "${bin}" ]] || { echo "package-release: ${bin} not found" >&2; exit 1; }
# shellcheck source=scripts/semver.sh
source "$(dirname "$0")/semver.sh"
if [[ "${tag}" != v* ]] || ! semver_release "${tag#v}"; then
	echo "package-release: '${tag}' is not vX.Y.Z" >&2
	exit 1
fi

if ! file -L -- "${bin}" | grep -Eq 'statically linked|static-pie linked'; then
	echo "package-release: ${bin} is not a static executable: $(file -L -- "${bin}")" >&2
	exit 1
fi

name="tonearm-${tag}-x86_64-unknown-linux-musl"
mkdir -p "${out}"
install -m 0755 "${bin}" "${out}/${name}"
repo="$(cd "$(dirname "$0")/.." && pwd)"
install -m 0644 "${repo}/THIRD-PARTY-LICENSES.txt" "${out}/THIRD-PARTY-LICENSES.txt"
# A downloaded installer verifies with the key it carries: it must be the release key.
key="$(sed -n '2p' "${repo}/deploy/minisign.pub" | tr -d '[:space:]')"
grep -qxF "RELEASE_KEY=\"${key}\"" "${repo}/deploy/linux-setup.sh" \
	|| { echo "package-release: RELEASE_KEY in deploy/linux-setup.sh is not the key in deploy/minisign.pub" >&2; exit 1; }
install -m 0755 "${repo}/deploy/linux-setup.sh" "${out}/install.sh"
bundle="tonearm-${tag}-installer.tar.gz"
# Fixed order, owner, mode and times, and no name or time in the gzip header.
tar -C "${repo}" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
	--mode='u=rwX,go=rX' -cf - \
	config.example.toml deploy/linux-setup.sh deploy/lib/common.sh deploy/minisign.pub \
	deploy/tonearm.service deploy/tonearm-update.service deploy/tonearm-update.path \
	deploy/tonearm-host.service deploy/tonearm-host.path \
	deploy/tonearm-mixer.socket "deploy/tonearm-mixer@.service" | gzip -n >"${out}/${bundle}"
(cd "${out}" && sha256sum "${name}" install.sh "${bundle}" >SHA256SUMS)
echo "packaged ${out}/${name}"
