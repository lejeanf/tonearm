#!/usr/bin/env bash
# Fails if a tracked (or not yet ignored) file contains a private network detail:
#   - an IPv4 address in 10/8, 172.16/12, 192.168/16, 100.64/10 (CGNAT, Tailscale) or
#     169.254/16 (link-local), or an IPv6 link-local / unique-local address;
#   - a real-looking internal hostname (*.lan, *.internal, *.home.arpa, ...).
#   - a user's home directory (/home/<name>, C:\Users\<name>, C:/Users/<name>); generic names
#     (runner, user, username, name, you, me, example, tonearm, ubuntu, nobody, Public,
#     Default) and placeholders (<name>, $USER, %USERNAME%) are fine;
#   - a Proxmox container or VM reference: CT or LXC followed by a 3-digit id, pct or qm
#     with a sub-command and an id, or "vmid" followed by an id.
# Real-looking *.local names are not checked: they cannot be told from code.
# Documentation addresses (192.0.2.x, 198.51.100.x, 203.0.113.x), loopback and 0.0.0.0 are
# fine, and so is any name with an "example" label (tonearm.example.lan).
#
#   scripts/check-private-ips.sh [ROOT]
#
# False positives (a version string that looks like an address, a field access
# written like a hostname) go in .private-ip-allowlist: one "<path-glob>|<exact match>" per line, "*" for
# any path. Needs bash, git and GNU grep (-P). scripts/test-check-private-ips.sh tests it.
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

is_allowed() { # file match
	local f="$1" m="$2" line
	[[ -f "${allowlist}" ]] || return 1
	while IFS= read -r line; do
		[[ -z "${line}" || "${line}" == \#* ]] && continue
		# shellcheck disable=SC2053 # the path part is a glob on purpose
		[[ "${f}" == ${line%%|*} && "${m}" == "${line#*|}" ]] && return 0
	done <"${allowlist}"
	return 1
}

# grep -P needs a UTF-8 or single-byte locale; under any other it errors on every file.
export LC_ALL=C.UTF-8

# Collected first: a failure of git inside a process substitution would go unnoticed.
files=$(git ls-files --cached --others --exclude-standard)

found=0
while IFS= read -r file; do
	[[ -n "${file}" ]] || continue
	case "${file}" in
	Cargo.lock | */Cargo.lock | */package-lock.json | package-lock.json | "${allowlist}") continue ;;
	esac
	[[ -f "${file}" ]] || continue
	# Exit 1 is "no match"; anything above is an error, which must fail the check, not pass it.
	hits=$(grep -noIP "${pattern}" -- "${file}") || { rc=$?; [[ ${rc} -eq 1 ]] && continue; echo "::error file=${file}::grep failed (exit ${rc})" >&2; exit 2; }
	while IFS=: read -r line match; do
		# A hostname is fine when one of its labels starts with "example".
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
