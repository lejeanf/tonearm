#!/usr/bin/env bash
# Throwaway local Tonearm instances: one server + one MPD + a sample library per name.
# See docs/DEVELOPMENT.md.
#
#   scripts/dev-instance.sh up [NAME] [--port N] [--no-build] [--music DIR] [--cuemix URL]
#                                     [--httpd] [--host ADDR] [--online-covers] [--messy]
#   scripts/dev-instance.sh down [NAME] [--purge]
#   scripts/dev-instance.sh status [NAME]
#   scripts/dev-instance.sh logs [NAME] [-f]
#   scripts/dev-instance.sh port [NAME]      (prints the port NAME maps to)
#
# NAME defaults to the current git branch, else the worktree folder name.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
repo="$(cd "${here}/.." && pwd)"
root="${XDG_STATE_HOME:-${HOME}/.local/state}/tonearm-dev"
cache="${XDG_CACHE_HOME:-${HOME}/.cache}/tonearm-dev"

die() { echo "dev-instance: $*" >&2; exit 1; }

usage() {
  sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
}

sanitize() {
  local n
  n="$(printf '%s' "$1" | tr -c 'A-Za-z0-9._-' '-' | sed 's/^[-.]*//')"
  [[ -n "${n}" ]] || die "name '$1' has no usable characters"
  printf '%s' "${n:0:48}"
}

default_name() {
  local n
  n="$(git -C "${repo}" symbolic-ref --short -q HEAD 2>/dev/null || true)"
  [[ -n "${n}" ]] || n="$(basename "${repo}")"
  sanitize "${n}"
}

derive_port() {
  local sum
  sum="$(printf '%s' "$1" | cksum | cut -d' ' -f1)"
  echo $((18100 + sum % 900))
}

alive() {
  local pidfile="$1" needle="$2" pid
  [[ -f "${pidfile}" ]] || return 1
  pid="$(cat "${pidfile}")"
  [[ "${pid}" =~ ^[0-9]+$ ]] && kill -0 "${pid}" 2>/dev/null || return 1
  tr '\0' ' ' <"/proc/${pid}/cmdline" 2>/dev/null | grep -qF -- "${needle}"
}

running() {
  kill -0 "$(cat "$1" 2>/dev/null || echo 0)" 2>/dev/null
}

stop_pid() {
  local pidfile="$1" needle="$2" pid i
  if alive "${pidfile}" "${needle}"; then
    pid="$(cat "${pidfile}")"
    kill "${pid}" 2>/dev/null || true
    for ((i = 0; i < 100; i++)); do
      kill -0 "${pid}" 2>/dev/null || break
      sleep 0.1
    done
    kill -9 "${pid}" 2>/dev/null || true
  fi
  rm -f "${pidfile}"
}

port_busy() {
  (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null
}

mpd_songs() {
  python3 - "$1" <<'PY' 2>/dev/null || echo 0
import socket, sys
s = socket.socket(socket.AF_UNIX)
s.settimeout(3)
s.connect(sys.argv[1])
s.recv(256)
s.sendall(b"stats\n")
data = b""
while not data.endswith(b"OK\n") and b"ACK" not in data:
    data += s.recv(4096)
for line in data.decode().splitlines():
    if line.startswith("songs:"):
        print(line.split()[1])
        break
else:
    print(0)
PY
}

find_mpd() {
  if [[ -n "${MPD_BIN:-}" ]]; then
    [[ -x "${MPD_BIN}" ]] || die "MPD_BIN=${MPD_BIN} is not an executable file"
    mpd_bin="${MPD_BIN}"
  elif command -v mpd >/dev/null 2>&1; then
    mpd_bin="$(command -v mpd)"
  else
    die "no MPD found: install mpd, or set MPD_BIN (and MPD_LIBRARY_PATH for an extracted copy)"
  fi
}

load_instance() {
  name="$(sanitize "${1:-$(default_name)}")"
  dir="${root}/${name}"
  if [[ -z "${port}" ]]; then
    if [[ -f "${dir}/port" ]]; then port="$(cat "${dir}/port")"; else port="$(derive_port "${name}")"; fi
  fi
}

parse() {
  port="" music="" cuemix="" no_build=0 httpd=0 online_covers=0 messy=0 purge=0 follow=0 host="127.0.0.1" name_arg=""
  while [[ $# -gt 0 ]]; do
    case "$1" in
      --port) [[ $# -ge 2 ]] || die "--port needs a value"; port="$2"; shift ;;
      --music) [[ $# -ge 2 ]] || die "--music needs a directory"; music="$2"; shift ;;
      --cuemix) [[ $# -ge 2 ]] || die "--cuemix needs a URL"; cuemix="$2"; shift ;;
      --host) [[ $# -ge 2 ]] || die "--host needs an address"; host="$2"; shift ;;
      --no-build) no_build=1 ;;
      --httpd) httpd=1 ;;
      --online-covers) online_covers=1 ;;
      --messy) messy=1 ;;
      --purge) purge=1 ;;
      -f) follow=1 ;;
      -h | --help) usage; exit 0 ;;
      -*) die "unknown option $1" ;;
      *) [[ -z "${name_arg}" ]] || die "more than one name given ($name_arg, $1)"; name_arg="$1" ;;
    esac
    shift
  done
  if [[ -n "${port}" ]]; then
    if ! [[ "${port}" =~ ^[0-9]+$ ]] || ((port < 1024 || port > 65535)); then die "--port must be 1024-65535"; fi
  fi
  if [[ -n "${music}" ]]; then
    [[ -d "${music}" ]] || die "--music ${music} is not a directory"
    music="$(cd "${music}" && pwd)"
  fi
  load_instance "${name_arg}"
}

build() {
  local target ui_dist
  target="${cache}/target/$(basename "${repo}")-$(printf '%s' "${repo}" | cksum | cut -d' ' -f1)"
  ui_dist="${repo}/crates/tonearm-ui/dist"
  # shellcheck source=/dev/null
  if [[ -f "${HOME}/.cargo/env" ]]; then source "${HOME}/.cargo/env"; fi
  command -v cargo >/dev/null || die "cargo not found"
  command -v trunk >/dev/null || die "trunk not found (cargo install trunk --locked)"
  command -v wasm-split-cli >/dev/null || die "wasm-split-cli not found (cargo install --locked wasm_split_cli_support@0.2.5 --features build-binary)"
  export CARGO_TARGET_DIR="${target}"
  echo "building the interface"
  (cd "${repo}/crates/tonearm-ui" && trunk build --release)
  echo "building the server (target dir ${target})"
  (cd "${repo}" && TONEARM_UI_DIST="${ui_dist}" cargo build --release --locked -p tonearm)
  mkdir -p "${dir}/bin"
  cp -f "${target}/release/tonearm" "${dir}/bin/tonearm.new"
  mv -f "${dir}/bin/tonearm.new" "${dir}/bin/tonearm"
}

write_mpd_conf() {
  local music_dir="$1" sock="$2" out
  if ((httpd)); then
    out=$(printf 'audio_output {\n  type "httpd"\n  name "Tonearm dev"\n  encoder "flac"\n  port "%s"\n  bind_to_address "%s"\n  always_on "yes"\n}' "$((port + 1000))" "${host}")
  else
    out='audio_output {
  type "null"
  name "Null"
  mixer_type "none"
}'
  fi
  cat >"${dir}/mpd.conf" <<CONF
music_directory "${music_dir}"
playlist_directory "${dir}/playlists"
db_file "${dir}/mpd.db"
state_file "${dir}/mpd.state"
sticker_file "${dir}/sticker.sql"
bind_to_address "${sock}"
filesystem_charset "UTF-8"
auto_update "yes"
${out}
CONF
}

cmd_up() {
  parse "$@"
  local music_dir sock mpd_lp
  mkdir -p "${dir}/state" "${dir}/playlists"
  if alive "${dir}/tonearm.pid" "${dir}/bin/tonearm" || alive "${dir}/mpd.pid" "${dir}/mpd.conf"; then
    [[ -f "${dir}/port" ]] && port="$(cat "${dir}/port")"
  elif port_busy "${port}"; then
    die "port ${port} is in use (name '${name}' maps to it); pass --port N"
  fi
  find_mpd
  mpd_lp="${MPD_LIBRARY_PATH:-}"

  if ((no_build)); then
    [[ -x "${dir}/bin/tonearm" ]] || die "no built binary for '${name}' yet: run without --no-build once"
  else
    build
  fi

  if [[ -n "${music}" ]]; then
    music_dir="${music}"
  else
    music_dir="${dir}/music"
    local samples=()
    ((messy)) && samples=(--messy)
    [[ -f "${dir}/music/.generated" ]] || {
      rm -rf "${dir}/music"
      mkdir -p "${dir}/music"
      python3 "${here}/dev-samples.py" "${dir}/music" "${samples[@]}"
      touch "${dir}/music/.generated"
    }
  fi
  sock="${dir}/mpd.sock"
  ((${#sock} < 100)) || sock="/tmp/tonearm-dev-${port}.sock"
  echo "${sock}" >"${dir}/mpd.sock.path"

  stop_pid "${dir}/tonearm.pid" "${dir}/bin/tonearm"
  write_mpd_conf "${music_dir}" "${sock}"
  if [[ -f "${dir}/music-dir" && "$(cat "${dir}/music-dir")" != "${music_dir}" ]]; then
    stop_pid "${dir}/mpd.pid" "${dir}/mpd.conf"
    rm -f "${dir}/mpd.db"
  fi
  echo "${music_dir}" >"${dir}/music-dir"
  echo "${port}" >"${dir}/port"

  if ! alive "${dir}/mpd.pid" "${dir}/mpd.conf"; then
    rm -f "${sock}"
    LD_LIBRARY_PATH="${mpd_lp}${mpd_lp:+:}${LD_LIBRARY_PATH:-}" LANG=C.UTF-8 \
      nohup setsid "${mpd_bin}" --no-daemon --stderr "${dir}/mpd.conf" >>"${dir}/mpd.log" 2>&1 &
    echo $! >"${dir}/mpd.pid"
    local i
    for ((i = 0; i < 100; i++)); do
      [[ -S "${sock}" ]] && break
      running "${dir}/mpd.pid" || die "MPD exited; see ${dir}/mpd.log"
      sleep 0.1
    done
    [[ -S "${sock}" ]] || die "MPD did not create its socket; see ${dir}/mpd.log"
  fi

  local cover=true cuemix_url="${cuemix}"
  [[ -z "${music}" ]] || ((online_covers)) || cover=false
  [[ -n "${cuemix_url}" ]] || cuemix_url="$(cat "${dir}/cuemix" 2>/dev/null || true)"
  echo "${cuemix_url}" >"${dir}/cuemix"
  env TONEARM_BIND="${host}:${port}" TONEARM_STATE_DIR="${dir}/state" \
    TONEARM_MPD_SOCKET="${sock}" TONEARM_MUSIC_ROOT="${music_dir}" \
    TONEARM_ALLOWED_HOSTS=localhost,127.0.0.1 TONEARM_LOG_LEVEL="${TONEARM_LOG_LEVEL:-info}" \
    TONEARM_COVER_SOURCES="${cover}" ${cuemix_url:+TONEARM_CUEMIX_URL="${cuemix_url}"} \
    TONEARM_UPDATE_API_URL="http://127.0.0.1:9/releases" \
    nohup setsid "${dir}/bin/tonearm" >>"${dir}/tonearm.log" 2>&1 &
  echo $! >"${dir}/tonearm.pid"

  local ok=0 i
  for ((i = 0; i < 150; i++)); do
    if curl -fsS "http://127.0.0.1:${port}/api/health" >/dev/null 2>&1; then ok=1; break; fi
    running "${dir}/tonearm.pid" || die "tonearm exited; see ${dir}/tonearm.log"
    sleep 0.2
  done
  ((ok)) || die "no answer from /api/health after 30 s; see ${dir}/tonearm.log"

  if [[ -z "${music}" ]]; then
    for ((i = 0; i < 100; i++)); do
      [[ "$(mpd_songs "${sock}")" -gt 0 ]] && break
      sleep 0.2
    done
  fi
  echo "instance '${name}' is up: http://127.0.0.1:${port}/  (${dir})"
  if [[ -n "${music}" ]]; then
    if ((online_covers)); then
      echo "library ${music} is read by MPD only; online cover lookups are ON (--online-covers)"
    else
      echo "library ${music} is read by MPD only; online cover lookups are off"
    fi
  fi
  ((httpd)) && echo "listen: http://${host}:$((port + 1000))/"
  return 0
}

cmd_down() {
  parse "$@"
  if [[ ! -d "${dir}" ]]; then
    echo "instance '${name}' does not exist"
    return 0
  fi
  stop_pid "${dir}/tonearm.pid" "${dir}/bin/tonearm"
  stop_pid "${dir}/mpd.pid" "${dir}/mpd.conf"
  rm -f "${dir}/mpd.sock" "$(cat "${dir}/mpd.sock.path" 2>/dev/null || true)"
  if ((purge)); then
    rm -rf "${dir}"
    echo "instance '${name}' stopped and removed"
  else
    echo "instance '${name}' stopped"
  fi
}

status_one() {
  local d="$1" n p t m
  n="$(basename "${d}")"
  p="$(cat "${d}/port" 2>/dev/null || echo '?')"
  t=down; m=down
  alive "${d}/tonearm.pid" "${d}/bin/tonearm" && t=up
  alive "${d}/mpd.pid" "${d}/mpd.conf" && m=up
  printf '%-32s port %-6s tonearm %-5s mpd %-5s http://127.0.0.1:%s/\n' "${n}" "${p}" "${t}" "${m}" "${p}"
}

cmd_status() {
  parse "$@"
  if [[ -n "${name_arg}" ]]; then
    [[ -d "${dir}" ]] || die "no instance '${name}'"
    status_one "${dir}"
  else
    local d found=0
    for d in "${root}"/*/; do
      [[ -d "${d}" ]] || continue
      found=1
      status_one "${d%/}"
    done
    ((found)) || echo "no instances"
  fi
}

cmd_logs() {
  parse "$@"
  [[ -d "${dir}" ]] || die "no instance '${name}'"
  if ((follow)); then
    exec tail -n 50 -F "${dir}/tonearm.log" "${dir}/mpd.log"
  fi
  echo "== tonearm.log"; tail -n 50 "${dir}/tonearm.log" 2>/dev/null || true
  echo "== mpd.log"; tail -n 50 "${dir}/mpd.log" 2>/dev/null || true
}

cmd_port() {
  parse "$@"
  echo "${port}"
}

main() {
  local cmd="${1:-}"
  [[ $# -eq 0 ]] || shift
  case "${cmd}" in
    up) cmd_up "$@" ;;
    down) cmd_down "$@" ;;
    status) cmd_status "$@" ;;
    logs) cmd_logs "$@" ;;
    port) cmd_port "$@" ;;
    -h | --help | help | "") usage ;;
    *) usage >&2; die "unknown command '${cmd}'" ;;
  esac
}

main "$@"
