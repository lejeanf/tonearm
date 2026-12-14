#!/usr/bin/env bash
set -euo pipefail

[[ $# -eq 3 ]] || { echo "usage: $0 SECRET_KEY PUBLIC_KEY DIR" >&2; exit 2; }
key="$1" pub="$2" dir="$3"
[[ -f "${key}" && -f "${pub}" && -d "${dir}" ]] || { echo "sign-release: missing key or directory" >&2; exit 1; }

shopt -s nullglob
files=("${dir}"/tonearm-v* "${dir}/SHA256SUMS" "${dir}/THIRD-PARTY-LICENSES.txt" "${dir}/install.sh")
signed=()
for f in "${files[@]}"; do
	[[ "${f}" == *.minisig ]] && continue
	[[ -f "${f}" ]] || { echo "sign-release: ${f} missing" >&2; exit 1; }
	name="$(basename "${f}")"
	if [[ -n "${MINISIGN_PASSWORD:-}" ]]; then
		printf '%s\n' "${MINISIGN_PASSWORD}" | minisign -S -s "${key}" -m "${f}" -t "tonearm ${name}" >/dev/null
	else
		minisign -S -W -s "${key}" -m "${f}" -t "tonearm ${name}" >/dev/null
	fi
	signed+=("${f}")
done
[[ "${#signed[@]}" -ge 2 ]] || { echo "sign-release: expected a binary and SHA256SUMS in ${dir}" >&2; exit 1; }

for f in "${signed[@]}"; do
	comment="$(minisign -V -p "${pub}" -m "${f}" -Q)"
	[[ "${comment}" == "tonearm $(basename "${f}")" ]] || { echo "sign-release: bad signature for ${f}" >&2; exit 1; }
done
(cd "${dir}" && sha256sum -c SHA256SUMS)
ls -l "${dir}"/*.minisig
