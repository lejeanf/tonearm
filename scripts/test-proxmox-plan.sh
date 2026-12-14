#!/usr/bin/env bash
# Tests the planning half of deploy/proxmox-setup.sh: the id maps, the subuid/subgid check and
# the diff against a container config (what would change, and that a second run changes
# nothing). Runs against temporary files: no Proxmox host needed.
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
tmp="$(mktemp -d)"
trap 'rm -rf -- "${tmp}"' EXIT

export NO_COLOR=1
# shellcheck source=deploy/proxmox-setup.sh
source "${here}/../deploy/proxmox-setup.sh"
# The script's own cleanup trap is replaced by ours above; the tests never set WORKDIR.
trap 'rm -rf -- "${tmp}"' EXIT

failures=0
ok() { echo "ok   $1"; }
fail() { echo "FAIL $1"; failures=$((failures + 1)); }
# expect_eq NAME EXPECTED GOT
expect_eq() {
	if [[ "$2" == "$3" ]]; then ok "$1"; else
		fail "$1"
		printf '  expected:\n%s\n  got:\n%s\n' "$2" "$3"
	fi
}

expect_eq "idmap: no 1:1 ids is the plain range" \
	"lxc.idmap: u 0 100000 65536" "$(idmap_lines u)"
expect_eq "idmap: one id in the middle" \
	"lxc.idmap: u 0 100000 1000
lxc.idmap: u 1000 1000 1
lxc.idmap: u 1001 101001 64535" "$(idmap_lines u 1000)"
expect_eq "idmap: two ids, the first one low" \
	"lxc.idmap: g 0 100000 29
lxc.idmap: g 29 29 1
lxc.idmap: g 30 100030 970
lxc.idmap: g 1000 1000 1
lxc.idmap: g 1001 101001 64535" "$(idmap_lines g 29 1000)"
expect_eq "idmap: neighbouring ids leave no empty range" \
	"lxc.idmap: g 0 100000 1000
lxc.idmap: g 1000 1000 1
lxc.idmap: g 1001 1001 1
lxc.idmap: g 1002 101002 64534" "$(idmap_lines g 1000 1001)"
expect_eq "idmap: the last id of the container" \
	"lxc.idmap: u 0 100000 65534
lxc.idmap: u 65534 65534 1
lxc.idmap: u 65535 165535 1" "$(idmap_lines u 65534)"

cat >"${tmp}/subuid" <<'EOF'
root:100000:65536
root:1000:1
other:2000:1
EOF
if subid_covers "${tmp}/subuid" 100000 65536; then ok "subid: the default range is covered"; else fail "subid: default range"; fi
if subid_covers "${tmp}/subuid" 1000 1; then ok "subid: root:1000:1 covers 1000"; else fail "subid: 1000"; fi
if ! subid_covers "${tmp}/subuid" 1001 1; then ok "subid: 1001 is not covered"; else fail "subid: 1001"; fi
if ! subid_covers "${tmp}/subuid" 2000 1; then ok "subid: another user's line does not count"; else fail "subid: other user"; fi
if ! subid_covers "${tmp}/nope" 1000 1; then ok "subid: a missing file covers nothing"; else fail "subid: missing file"; fi

ON_PVE=1
DRY_RUN=0
PVE_LXC_DIR="${tmp}/lxc"
mkdir -p "${PVE_LXC_DIR}"
MUSIC_HOST_DIR=/srv/media/music MUSIC_CT_DIR=/mnt/music MUSIC_UID=1000 MUSIC_GID=1000
SOUND=1 HOST_AUDIO_GID=29 HOOKSCRIPT=local:snippets/hook.sh
build_plan

base='arch: amd64
cores: 1
hostname: tonearm
unprivileged: 1'

write_conf() { printf '%s\n' "$1" >"${PVE_LXC_DIR}/210.conf"; }

write_conf "${base}"
diff_plan 210 >/dev/null
expect_eq "plan: a fresh container gets mp0" "0" "${TODO_MP}"
expect_eq "plan: and the hook script" "local:snippets/hook.sh" "${TODO_HOOK}"
expect_eq "plan: and 10 config lines" "10" "${#TODO_LINES[@]}"

write_conf "${base}
mp0: /srv/other,mp=/mnt/other
mp1: /srv/more,mp=/mnt/more"
diff_plan 210 >/dev/null
expect_eq "plan: the first free mount point index is used" "2" "${TODO_MP}"

write_conf "${base}
mp0: /srv/media/music,mp=/mnt/music
mp1: /srv/more,mp=/mnt/more"
diff_plan 210 >/dev/null
expect_eq "plan: the music mount already there is kept" "" "${TODO_MP}"

write_conf "${base}
mp0: /srv/else,mp=/mnt/music"
if (diff_plan 210 >/dev/null 2>&1); then fail "plan: another mount at the same path must stop"; else ok "plan: another mount at the same path stops"; fi

write_conf "${base}
lxc.idmap: u 0 100000 65536
lxc.idmap: g 0 100000 65536"
if (diff_plan 210 >/dev/null 2>&1); then fail "plan: a different id map must stop"; else ok "plan: a different id map is never rewritten"; fi

write_conf "${base}
hookscript: local:snippets/other.sh"
if (diff_plan 210 >/dev/null 2>&1); then fail "plan: another hook script must stop"; else ok "plan: another hook script stops"; fi

# A snapshot section repeats settings of its own: they are not the container's.
write_conf "${base}

[before-update]
mp0: /srv/media/music,mp=/mnt/music
lxc.idmap: u 0 100000 65536
hookscript: local:snippets/other.sh"
diff_plan 210 >/dev/null
expect_eq "plan: lines in a snapshot section are ignored" "0" "${TODO_MP}"

# Applying inserts before the snapshot section; a second diff then finds nothing to do.
conf_add_lines 210 "${TODO_LINES[@]}"
first_section="$(grep -n '^\[' "${PVE_LXC_DIR}/210.conf" | head -n 1 | cut -d: -f1)"
last_added="$(grep -n '^lxc.mount.entry' "${PVE_LXC_DIR}/210.conf" | head -n 1 | cut -d: -f1)"
if [[ "${last_added}" -lt "${first_section}" ]]; then ok "apply: lines go in before the snapshot section"; else fail "apply: lines landed in the snapshot"; fi
write_conf "$(sed -n '/^\[/q;p' "${PVE_LXC_DIR}/210.conf")
mp0: /srv/media/music,mp=/mnt/music
hookscript: local:snippets/hook.sh"
diff_plan 210 >/dev/null
expect_eq "again: nothing to add" "0" "${#TODO_LINES[@]}"
expect_eq "again: no mount to add" "" "${TODO_MP}"
expect_eq "again: no hook script to add" "" "${TODO_HOOK}"
if show_changes 210 >/dev/null; then fail "again: show_changes must report nothing to do"; else ok "again: show_changes reports nothing to do"; fi

# Without a music share or sound there is no id map at all.
MUSIC_HOST_DIR="" SOUND=0 HOOKSCRIPT=""
build_plan
expect_eq "plan: nothing asked for, nothing planned" "0" "${#PLAN_LINES[@]}"

# A read-only share (the beta container) mounts with ro=1; the default stays read-write.
MUSIC_HOST_DIR=/srv/media/music MUSIC_READONLY=1
build_plan
expect_eq "plan: read-only share" ",ro=1" "${PLAN_MP_OPTS}"
MUSIC_READONLY=0
build_plan
expect_eq "plan: read-write share by default" "" "${PLAN_MP_OPTS}"

refused() {
	local name="$1" out
	shift
	if out="$( (export "${@?}"; validate_app_settings) 2>&1)"; then
		fail "settings: ${name} accepted"
	elif [[ "${out}" == *"${1%%=*}"* ]]; then
		ok "settings: ${name} refused"
	else
		fail "settings: ${name} refused for another reason: ${out}"
	fi
}
MPD_ALSA_DEVICE=hw:0,0 MPD_RELEASE_CARD=1 MPD_HTTPD_PORT=""
if (validate_app_settings >/dev/null 2>&1); then ok "settings: the defaults pass"; else fail "settings: defaults refused"; fi
refused "an ALSA device with a space" "MPD_ALSA_DEVICE=hw 0"
refused "a release card of 2" MPD_RELEASE_CARD=2
refused "port 0" MPD_HTTPD_PORT=0
refused "port 70000" MPD_HTTPD_PORT=70000

if [[ "${failures}" -gt 0 ]]; then
	echo "${failures} test(s) failed"
	exit 1
fi
echo "all passed"
