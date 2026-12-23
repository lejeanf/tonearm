#!/usr/bin/env bash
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
key="$(sed -n '2p' "${repo}/deploy/minisign.pub" | tr -d '[:space:]')"
grep -qxF "RELEASE_KEY=\"${key}\"" "${repo}/deploy/linux-setup.sh" \
	|| { echo "package-release: RELEASE_KEY in deploy/linux-setup.sh is not the key in deploy/minisign.pub" >&2; exit 1; }
next=""
[[ ! -e "${repo}/deploy/minisign-next.pub" ]] || next="$(sed -n '2p' "${repo}/deploy/minisign-next.pub" | tr -d '[:space:]')"
grep -qxF "RELEASE_KEY_NEXT=\"${next}\"" "${repo}/deploy/linux-setup.sh" \
	|| { echo "package-release: RELEASE_KEY_NEXT in deploy/linux-setup.sh is not the key in deploy/minisign-next.pub" >&2; exit 1; }
install -m 0755 "${repo}/deploy/linux-setup.sh" "${out}/install.sh"
bundle="tonearm-${tag}-installer.tar.gz"
tar -C "${repo}" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
	--mode='u=rwX,go=rX' -cf - \
	config.example.toml deploy/linux-setup.sh deploy/lib/common.sh deploy/minisign.pub \
	deploy/tonearm.service deploy/tonearm-update.service deploy/tonearm-update.path \
	deploy/tonearm-host.service deploy/tonearm-host.path \
	deploy/tonearm-mixer.socket "deploy/tonearm-mixer@.service" | gzip -n >"${out}/${bundle}"
(cd "${out}" && sha256sum "${name}" install.sh "${bundle}" >SHA256SUMS)
echo "packaged ${out}/${name}"
