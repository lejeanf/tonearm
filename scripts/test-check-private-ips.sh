#!/usr/bin/env bash
# Tests scripts/check-private-ips.sh on fixture trees. The fixtures are assembled from
# pieces so that this file itself holds no address the check would flag.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
check="${here}/check-private-ips.sh"
work="$(mktemp -d)"
trap 'rm -rf -- "${work}"' EXIT

failures=0
dot=.
colon=:

# case NAME EXPECT(pass|fail) CONTENT [ALLOWLIST]
run_case() {
	local name="$1" expect="$2" content="$3" allow="${4:-}" dir status
	dir="${work}/${name}"
	mkdir -p "${dir}"
	git -C "${dir}" init -q
	printf '%s\n' "${content}" >"${dir}/doc.md"
	if [[ -n "${allow}" ]]; then printf '%s\n' "${allow}" >"${dir}/.private-ip-allowlist"; fi
	if "${check}" "${dir}" >/dev/null 2>&1; then status=pass; else status=fail; fi
	if [[ "${status}" == "${expect}" ]]; then
		echo "ok   ${name}"
	else
		echo "FAIL ${name}: expected ${expect}, got ${status}"
		failures=$((failures + 1))
	fi
}

ip() { local IFS=.; echo "$*"; }

run_case rfc1918_10 fail "server at $(ip 10 1 2 3)"
run_case rfc1918_192 fail "host $(ip 192 168 0 10):8080"
run_case rfc1918_172 fail "gw $(ip 172 20 0 1)"
run_case rfc1918_172_edge_in fail "gw $(ip 172 31 255 255)"
run_case rfc1918_172_edge_out pass "public $(ip 172 32 0 1) and $(ip 172 15 0 1)"
run_case cgnat fail "tailnet $(ip 100 101 5 6)"
run_case cgnat_out pass "range end $(ip 100 128 0 1)"
run_case linklocal fail "zeroconf $(ip 169 254 1 2)"
run_case ipv6_linklocal fail "addr fe80${colon}${colon}1234"
run_case ipv6_ula fail "addr fd12${colon}${colon}1"
run_case doc_192 pass "example $(ip 192 0 2 10), $(ip 198 51 100 7), $(ip 203 0 113 9)"
run_case loopback pass "listen on $(ip 127 0 0 1):3000, $(ip 0 0 0 0) and ::1"
run_case example_host pass "open https://tonearm.example.lan/ or media.example.com"
run_case real_lan_host fail "open https://nas${dot}lan/ now"
run_case real_internal_host fail "ssh pi${dot}internal"
run_case mdns_local_not_checked pass "ssh pi${dot}local"
run_case home_arpa fail "box${dot}home.arpa"
run_case version_like_is_flagged fail "version $(ip 10 2 3 4) released"
run_case version_like_allowlisted pass "version $(ip 10 2 3 4) released" "doc.md|$(ip 10 2 3 4)"
run_case allowlist_other_path fail "version $(ip 10 2 3 4) released" "other.md|$(ip 10 2 3 4)"
run_case allowlist_star pass "version $(ip 10 2 3 4) released" "*|$(ip 10 2 3 4)"
run_case five_part_not_ip pass "build 1.$(ip 10 2 3 4) done"
run_case field_access_internal_flagged fail "let a = self${dot}internal;"

# Home directories and Proxmox references (assembled from pieces, like the addresses).
home=/home/
bs=$'\\'
drive=C:
lower_drive=d:
run_case home_dir fail "cd ${home}alice/music"
run_case home_dir_no_slash fail "cd ${home}alice"
run_case home_runner pass "path ${home}runner/work/tonearm"
run_case home_user_generic pass "path ${home}user/music and ${home}ubuntu/x"
run_case home_placeholder pass "path ${home}<name>/music, ${home}\$USER/x, ${home}*/y"
run_case home_prefix_word pass "the ${home}"
run_case home_allowlisted pass "cd ${home}alice/music" "doc.md|${home}alice"
run_case win_backslash fail "open C:${bs}Users${bs}alice${bs}Music"
run_case win_slash fail "open ${drive}/Users/alice/Music"
run_case win_doubled fail "open \"C:${bs}${bs}Users${bs}${bs}alice\""
run_case win_lower fail "open ${lower_drive}/users/alice"
run_case win_placeholder pass "open C:${bs}Users${bs}<name>${bs}Music and C:/Users/%USERNAME%/x"
run_case win_generic pass "open C:${bs}Users${bs}Public and C:/Users/you/x and C:/Users/runneradmin/y"
ct=CT
lxc=pct
vm=vmid
run_case proxmox_ct fail "see ${ct} 160 for it"
run_case proxmox_ct_nospace fail "in ${ct}160"
run_case proxmox_pct fail "run ${lxc} exec 160 -- ls"
run_case proxmox_vmid fail "set ${vm}=160 in the script"
run_case proxmox_vmid_colon fail "${vm}: 1234"
run_case proxmox_container_word pass "a ${ct} scan, ACT 160 and ${ct} 12, ${lxc} exec \$id, ${vm}=\$VMID"

if [[ "${failures}" -ne 0 ]]; then
	echo "${failures} case(s) failed" >&2
	exit 1
fi
echo "all cases passed"
