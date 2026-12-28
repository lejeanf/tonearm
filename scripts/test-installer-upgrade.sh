#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf -- "${work}"' EXIT

export NO_COLOR=1
# shellcheck source=deploy/linux-setup.sh
source "${here}/../deploy/linux-setup.sh"
# shellcheck source=deploy/lib/common.sh
source "${here}/../deploy/lib/common.sh"
trap 'rm -rf -- "${work}"' EXIT

failures=0
ok() { echo "ok   $1"; }
fail() { echo "FAIL $1"; failures=$((failures + 1)); }

steps="${work}/steps"
DRY_RUN=0
UNIT_DST="${work}/tonearm.service"
UNIT_DROPIN_DIR="${work}/tonearm.service.d"
LISTEN_DROPIN_DIR="${work}/tonearm-listen.service.d"
CONF_FILE="${work}/config.toml"
touch "${UNIT_DST}" "${CONF_FILE}"
chown() { :; }
systemctl() { echo "systemctl $*" >>"${steps}"; }
install_binary() { :; }
install_helpers() {
	if [[ -f "${LISTEN_DROPIN_DIR}/10-mpd.conf" ]]; then echo "helpers with password" >>"${steps}"; else echo "helpers" >>"${steps}"; fi
}
install_installer() { :; }
wait_for_health() { :; }
init_helpers() { :; }

(upgrade) >/dev/null
if [[ ! -e "${LISTEN_DROPIN_DIR}" ]]; then
	ok "upgrade: without the installer's MPD the listening helper gets no password"
else
	fail "upgrade: without the installer's MPD the listening helper gets no password"
fi

mkdir -p "${UNIT_DROPIN_DIR}"
printf '[Service]\nLoadCredential=mpd_password:/etc/tonearm/mpd_password\n' >"${UNIT_DROPIN_DIR}/10-mpd.conf"
: >"${steps}"
(upgrade) >/dev/null
if grep -qx 'LoadCredential=mpd_password:/etc/tonearm/mpd_password' "${LISTEN_DROPIN_DIR}/10-mpd.conf" 2>/dev/null; then
	ok "upgrade: the listening helper gets the MPD password"
else
	fail "upgrade: the listening helper gets the MPD password"
fi
if grep -qx 'helpers with password' "${steps}"; then
	ok "upgrade: the password is there before the helper can start"
else
	fail "upgrade: the password is there before the helper can start"
fi
if grep -qx 'systemctl daemon-reload' "${steps}"; then
	ok "upgrade: systemd reads the new settings"
else
	fail "upgrade: systemd reads the new settings"
fi

: >"${steps}"
(upgrade) >/dev/null
if ! grep -qx 'systemctl daemon-reload' "${steps}"; then
	ok "upgrade: a second run changes nothing"
else
	fail "upgrade: a second run changes nothing"
fi

[[ "${failures}" -eq 0 ]] || { echo "${failures} failed"; exit 1; }
