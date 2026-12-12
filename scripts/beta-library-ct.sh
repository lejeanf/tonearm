#!/usr/bin/env bash
set -euo pipefail

ROOT="${TESTLIB_ROOT:-}"
HERE="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
GEN="${TESTLIB_GEN:-${HERE}/beta-library-gen.py}"

LIB_PATH=/srv/tonearm-testlib
MUSIC_PATH="${LIB_PATH}/music"
STATE_PATH=/var/lib/tonearm-test
MPD_STATE_PATH=/var/lib/mpd/testlib

LIB="${ROOT}${LIB_PATH}"
MUSIC="${ROOT}${MUSIC_PATH}"
STATE="${ROOT}${STATE_PATH}"
MPD_STATE="${ROOT}${MPD_STATE_PATH}"
CONF="${ROOT}/etc/tonearm/config.toml"
TEST_CONF="${ROOT}/etc/tonearm/config.test.toml"
MPD_CONF="${ROOT}/etc/mpd.conf"
TEST_MPD_CONF="${ROOT}/etc/mpd.test.conf"
DROPIN="${ROOT}/etc/systemd/system/tonearm.service.d/zz-testlib.conf"
MPD_DROPIN="${ROOT}/etc/systemd/system/mpd.service.d/zz-testlib.conf"

die() { echo "beta-library: $*" >&2; exit 1; }
say() { echo "==> $*"; }
in_test_mode() { [[ -f "${DROPIN}" && -f "${MPD_DROPIN}" ]]; }

ensure_ffmpeg() {
  command -v ffmpeg >/dev/null && return 0
  say "installing ffmpeg (used to generate the tones)"
  apt-get update -qq
  DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends ffmpeg >/dev/null
}

generate() {
  ensure_ffmpeg
  say "generating the test library in ${MUSIC_PATH}"
  rm -rf -- "${LIB}"
  (umask 022 && mkdir -p "${MUSIC}" && python3 "${GEN}" "${MUSIC}" --lock-list "${LIB}/locked.list")
  chown -R tonearm:tonearm "${LIB}"
  local kind path
  while read -r kind path; do
    chown root:root "${MUSIC}/${path}"
    if [[ "${kind}" == d ]]; then chmod 0755 "${MUSIC}/${path}"; else chmod 0444 "${MUSIC}/${path}"; fi
  done <"${LIB}/locked.list"
  touch "${LIB}/complete"
}

wipe_state() {
  rm -rf -- "${STATE}" "${MPD_STATE}"
}

mpd_state_dirs() {
  install -d -m 0750 "${MPD_STATE}" "${MPD_STATE}/playlists"
  chown -R mpd:audio "${MPD_STATE}"
}

install_if_changed() {
  local file="$1" mode="$2" group="$3" new
  new="$(cat)"
  if [[ -f "${file}" && "$(cat -- "${file}")" == "${new}" ]]; then return 0; fi
  mkdir -p "${file%/*}"
  printf '%s\n' "${new}" >"${file}.new"
  chown "root:${group}" "${file}.new"
  chmod "${mode}" "${file}.new"
  mv -- "${file}.new" "${file}"
  CHANGED=1
}

set_key() {
  local file="$1" pattern="$2" line="$3"
  grep -Eq "${pattern}" "${file}" || return 1
  sed -E "s|${pattern}.*|${line}|" "${file}"
}

test_config() {
  local out
  out="$(set_key "${CONF}" '^state_dir *=' "state_dir = \"${STATE_PATH}\"")" \
    || die "no state_dir line in ${CONF}"
  grep -Eq '^music_root *=' <<<"${out}" || die "no music_root line in ${CONF}"
  sed -E "s|^music_root *=.*|music_root = \"${MUSIC_PATH}\"|" <<<"${out}"
}

test_mpd_config() {
  local key
  for key in music_directory playlist_directory db_file state_file sticker_file; do
    grep -Eq "^${key}[[:space:]]" "${MPD_CONF}" || die "no ${key} line in ${MPD_CONF}"
  done
  sed -E \
    -e "s|^(music_directory[[:space:]]+).*|\\1\"${MUSIC_PATH}\"|" \
    -e "s|^(playlist_directory[[:space:]]+).*|\\1\"${MPD_STATE_PATH}/playlists\"|" \
    -e "s|^(db_file[[:space:]]+).*|\\1\"${MPD_STATE_PATH}/tag_cache\"|" \
    -e "s|^(state_file[[:space:]]+).*|\\1\"${MPD_STATE_PATH}/state\"|" \
    -e "s|^(sticker_file[[:space:]]+).*|\\1\"${MPD_STATE_PATH}/sticker.sql\"|" \
    "${MPD_CONF}"
}

write_test_files() {
  local conf mpd_conf
  conf="$(test_config)"
  mpd_conf="$(test_mpd_config)"
  install_if_changed "${TEST_CONF}" 0640 tonearm <<<"${conf}"
  install_if_changed "${TEST_MPD_CONF}" 0640 audio <<<"${mpd_conf}"
  install_if_changed "${DROPIN}" 0644 root <<EOF
[Service]
ExecStart=
ExecStart=/usr/local/bin/tonearm --config /etc/tonearm/config.test.toml
StateDirectory=
StateDirectory=tonearm-test
WorkingDirectory=${STATE_PATH}
ReadWritePaths=${LIB_PATH}
InaccessiblePaths=-/mnt/music
EOF
  install_if_changed "${MPD_DROPIN}" 0644 root <<EOF
[Service]
ExecStart=
ExecStart=/usr/bin/mpd --systemd /etc/mpd.test.conf
InaccessiblePaths=-/mnt/music
EOF
}

restart() {
  systemctl daemon-reload
  systemctl restart mpd tonearm
  local _
  for _ in $(seq 1 30); do
    if curl -fsS -m 2 -o /dev/null http://127.0.0.1:8080/api/health 2>/dev/null; then return 0; fi
    sleep 1
  done
  die "Tonearm does not answer /api/health: journalctl -u tonearm -u mpd -n 50"
}

to_test() {
  [[ -f "${LIB}/complete" ]] || { wipe_state; generate; }
  CHANGED=0
  write_test_files
  mpd_state_dirs
  if [[ "${CHANGED}" -eq 0 ]] && systemctl is-active --quiet tonearm mpd; then
    say "already on the test library"
    return 0
  fi
  restart
  say "the beta now uses the test library ${MUSIC_PATH}"
}

to_real() {
  if [[ ! -f "${DROPIN}" && ! -f "${MPD_DROPIN}" ]]; then
    say "already on the real library"
    return 0
  fi
  rm -f -- "${DROPIN}" "${MPD_DROPIN}"
  restart
  say "the beta now uses the real share, read-only, with its own state"
}

reset() {
  local was_test=0
  if in_test_mode; then
    was_test=1
    systemctl stop tonearm mpd
  fi
  rm -f -- "${LIB}/complete"
  wipe_state
  generate
  if [[ "${was_test}" -eq 1 ]]; then
    CHANGED=0
    write_test_files
    mpd_state_dirs
    restart
  fi
  say "test library regenerated; the real share and state were not touched"
}

status() {
  if in_test_mode; then echo "mode: test library"; else echo "mode: real share (read-only)"; fi
  if [[ -f "${LIB}/complete" ]]; then
    echo "test files: $(find "${MUSIC}" -type f -not -path '*/.tonearm-*' | wc -l)"
    echo "in the trash: $(find "${MUSIC}" -type f -path '*/.tonearm-trash/*' -not -name .mpdignore | wc -l)"
  else
    echo "test files: not generated"
  fi
  systemctl is-active tonearm mpd || true
}

tree() {
  [[ -d "${MUSIC}" ]] || die "the test library is not generated"
  (cd "${MUSIC}" && find . -mindepth 1 -printf '%M %-8u %8s  %P\n' | LC_ALL=C sort -k4)
}

main() {
  [[ $# -eq 1 ]] || die "usage: beta-library-ct.sh test|real|reset|status|tree"
  [[ -f "${ROOT}/etc/tonearm/beta" ]] || die "not a Tonearm beta (no /etc/tonearm/beta): refusing"
  case "$1" in
    test) to_test ;;
    real) to_real ;;
    reset) reset ;;
    status) status ;;
    tree) tree ;;
    *) die "usage: beta-library-ct.sh test|real|reset|status|tree" ;;
  esac
}

main "$@"
