#!/usr/bin/env bash
set -euo pipefail

root="${1:-$(dirname "$0")/..}"
cd "${root}"
allowlist="${PRIVATE_IP_ALLOWLIST:-.private-ip-allowlist}"

octet='(?:25[0-5]|2[0-4]\d|1\d\d|[1-9]?\d)'
ip4="(?<![\d.])(?:10\.${octet}\.${octet}\.${octet}|192\.168\.${octet}\.${octet}|172\.(?:1[6-9]|2\d|3[01])\.${octet}\.${octet}|100\.(?:6[4-9]|[7-9]\d|1[01]\d|12[0-7])\.${octet}\.${octet}|169\.254\.${octet}\.${octet})(?!\.?\d)"
ip6='(?<![0-9A-Fa-f:])(?i:fe[89ab][0-9a-f]:[0-9a-f:]+|f[cd][0-9a-f]{2}:[0-9a-f:]+)(?![0-9A-Fa-f:])'
host='(?<![\w.-])(?:[A-Za-z0-9](?:[A-Za-z0-9-]*[A-Za-z0-9])?\.)+(?:lan|internal|intranet|localdomain|corp|home\.arpa)(?![\w(-]|\.\w)'
generic='runner|user|username|name|you|me|example|tonearm|ubuntu|nobody|public|default|runneradmin'
home="(?<![\\w.~-])/home/(?!(?i:${generic})(?![\\w.-]))[A-Za-z_][\\w.-]*"
winhome="(?<!\\w)[A-Za-z]:[\\\\/]+(?i:Users)[\\\\/]+(?!(?i:${generic})(?![\\w.-]))[A-Za-z0-9_][\\w.-]*"
proxmox='(?<!\w)(?:CT|LXC)[ #:_-]?\d{3}(?!\d)|(?<![\w-])(?:pct|qm)\s+(?:[a-z]+\s+)?\d{3,}(?!\d)|(?i:vmid)\W{0,3}\d{3,}(?!\d)'
pattern="${ip4}|${ip6}|${host}|${home}|${winhome}|${proxmox}"

is_allowed() {
	local f="$1" m="$2" line
	[[ -f "${allowlist}" ]] || return 1
	while IFS= read -r line; do
		[[ -z "${line}" || "${line}" == \#* ]] && continue
		# shellcheck disable=SC2053
		[[ "${f}" == ${line%%|*} && "${m}" == "${line#*|}" ]] && return 0
	done <"${allowlist}"
	return 1
}

export LC_ALL=C.UTF-8

files=$(git ls-files --cached --others --exclude-standard)

found=0
while IFS= read -r file; do
	[[ -n "${file}" ]] || continue
	case "${file}" in
	Cargo.lock | */Cargo.lock | */package-lock.json | package-lock.json | "${allowlist}") continue ;;
	esac
	[[ -f "${file}" ]] || continue
	hits=$(grep -noIP "${pattern}" -- "${file}") || { rc=$?; [[ ${rc} -eq 1 ]] && continue; echo "::error file=${file}::grep failed (exit ${rc})" >&2; exit 2; }
	while IFS=: read -r line match; do
		if [[ "${match}" =~ (^|\.)example[a-z0-9-]*(\.|$) ]]; then continue; fi
		if is_allowed "${file}" "${match}"; then continue; fi
		echo "::error file=${file},line=${line}::private network detail '${match}' (use 192.0.2.x / tonearm.example.lan, or add it to ${allowlist})" >&2
		found=1
	done <<<"${hits}"
done <<<"${files}"

if [[ "${found}" -ne 0 ]]; then
	exit 1
fi
echo "No private network details found."
