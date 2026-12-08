#!/usr/bin/env bash
# Tonearm installer for a Debian (or Ubuntu) machine with systemd: a Proxmox container
# (deploy/proxmox-setup.sh runs this inside it), a VM, or a small board.
#
# Creates the `tonearm` system user, installs the binary, the hardened unit and
# /etc/tonearm/config.toml, starts the service and waits for /api/health. Safe to run again:
# an existing config.toml is kept (unless --force-config), the binary is swapped atomically.
#
#   sudo deploy/linux-setup.sh --binary PATH [--dry-run]
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
UNIT_SRC="${SCRIPT_DIR}/tonearm.service"
UPDATE_UNITS=(tonearm-update.service tonearm-update.path)
PUBKEY_SRC="${SCRIPT_DIR}/minisign.pub"
PUBKEY_DST="/etc/tonearm/minisign.pub"
CONFIG_EXAMPLE="${REPO_DIR}/config.example.toml"

SERVICE_USER="tonearm"
BIN="/usr/local/bin/tonearm"
CONF_DIR="/etc/tonearm"
CONF_FILE="${CONF_DIR}/config.toml"
STATE_DIR="/var/lib/tonearm"
UNIT_DST="/etc/systemd/system/tonearm.service"
UNIT_DROPIN_DIR="/etc/systemd/system/tonearm.service.d"
MPD_CONF="/etc/mpd.conf"
MPD_DROPIN_DIR="/etc/systemd/system/mpd.service.d"
MPD_PASSWORD_FILE="${CONF_DIR}/mpd_password"
# Directory of MPD's control socket; systemd creates it (RuntimeDirectory=tonearm-mpd).
MPD_SOCKET="/run/tonearm-mpd/socket"
MPD_STATE_DIR="/var/lib/mpd"
MPD_RUNDIR="${MPD_SOCKET%/*}"; MPD_RUNDIR="${MPD_RUNDIR#/run/}"   # the name RuntimeDirectory= wants

DRY_RUN=0
WORKDIR=""
BINARY_SRC=""
BINARY_ONLY=0
FORCE_CONFIG=0
MPD_CHANGED=0     # a file MPD reads changed in this run: restart it (a restart stops playback)

# shellcheck source-path=SCRIPTDIR source=lib/common.sh
source "${SCRIPT_DIR}/lib/common.sh"

usage() {
  cat <<'USAGE'
Tonearm installer (Debian / Ubuntu with systemd)

Usage:
  sudo deploy/linux-setup.sh --binary PATH [options]

Options:
  --binary PATH    The static tonearm binary to install (required).
  --binary-only    Only swap the binary and restart the service: the user, the unit and
                   the config are left alone (an upgrade). The updater's helper units and
                   the release key are installed or refreshed too.
  --force-config   Overwrite /etc/tonearm/config.toml (the old file is kept as
                   config.toml.bak-<time>). Without it an existing config is never touched.
  -n, --dry-run    Print every action without changing the system.
  -h, --help       Show this help and exit.

Settings (environment variables; deploy/linux-setup.env is read when it exists):
  HTTP_BIND            host:port the server binds to        (default 0.0.0.0:8080)
  SERVER_HOSTNAME      name announced as <name>.local       (default: this machine's hostname)
  EXTRA_ALLOWED_HOSTS  more Host names, comma separated     (default: none)
  TRUSTED_PROXIES      reverse proxy addresses or networks, comma separated; also turns on
                       trust_forwarded_headers              (default: none)
  ADMIN_TOKEN          true: only paired devices may use admin actions (default false)
  MPD                  1: install and configure MPD, the player behind Tonearm; 0: skip it
                       and use your own (default 1)
  MUSIC_CT_DIR         where the music share is mounted      (default /mnt/music)
  MUSIC_GID            group id that owns the music share (the group `music` is created
                       with it; `tonearm` may write, `mpd` only reads). Default: the group
                       of MUSIC_CT_DIR, else a system-chosen id
  MPD_OUTPUT           alsa: play on the sound card; httpd: an MP3 stream over HTTP, no
                       sound card; null: no sound (a test)  (default alsa)
  MPD_HTTPD_PORT       the stream's TCP port with MPD_OUTPUT=httpd (default 8000)
  MPD_ALSA_DEVICE      the ALSA device                       (default hw:0,0)
  MPD_RELEASE_CARD     1: MPD gives the sound card back when playback stops (default 1)
  CUEMIX_URL           address of your cuemix-web server, http://host[:port]; the room card
                       uses it (default: none, set it later in Settings)
  NO_COLOR             disable coloured output

The Host names the server accepts are the hostname, this machine's IP addresses and
EXTRA_ALLOWED_HOSTS; anything else gets HTTP 421 (see docs/DEPLOYMENT.md).
USAGE
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      -h|--help) usage; exit 0 ;;
      -n|--dry-run) DRY_RUN=1 ;;
      --binary-only) BINARY_ONLY=1 ;;
      --force-config) FORCE_CONFIG=1 ;;
      --binary)
        [[ $# -ge 2 ]] || die "--binary requires a path"
        BINARY_SRC="$2"
        shift
        ;;
      *) log_err "unknown option: $1"; usage >&2; exit 2 ;;
    esac
    shift
  done
  [[ -n "${BINARY_SRC}" ]] || { log_err "--binary PATH is required"; usage >&2; exit 2; }
  [[ -f "${BINARY_SRC}" ]] || die "binary not found: ${BINARY_SRC}"
}

load_settings() {
  local env_file="${SCRIPT_DIR}/linux-setup.env"
  if [[ -f "${env_file}" ]]; then
    log_info "loading ${env_file}"
    # shellcheck source=/dev/null
    source "${env_file}"
  fi
  HTTP_BIND="${HTTP_BIND:-0.0.0.0:8080}"
  SERVER_HOSTNAME="${SERVER_HOSTNAME:-$(hostname -s 2>/dev/null || echo tonearm)}"
  EXTRA_ALLOWED_HOSTS="${EXTRA_ALLOWED_HOSTS:-}"
  TRUSTED_PROXIES="${TRUSTED_PROXIES:-}"
  ADMIN_TOKEN="${ADMIN_TOKEN:-false}"
  MPD="${MPD:-1}"
  MUSIC_CT_DIR="${MUSIC_CT_DIR:-/mnt/music}"
  MUSIC_GID="${MUSIC_GID:-}"
  MPD_OUTPUT="${MPD_OUTPUT:-alsa}"
  MPD_HTTPD_PORT="${MPD_HTTPD_PORT:-8000}"
  MPD_ALSA_DEVICE="${MPD_ALSA_DEVICE:-hw:0,0}"
  MPD_RELEASE_CARD="${MPD_RELEASE_CARD:-1}"

  [[ "${MPD}" == "0" || "${MPD}" == "1" ]] || die "MPD must be 0 or 1 (got: ${MPD})"
  is_abs_path "${MUSIC_CT_DIR}" || die "MUSIC_CT_DIR must be an absolute path of plain characters (got: ${MUSIC_CT_DIR})"
  [[ -z "${MUSIC_GID}" ]] || is_id "${MUSIC_GID}" || die "MUSIC_GID must be a group id from 1 to 65534 (got: ${MUSIC_GID})"
  [[ "${MPD_OUTPUT}" =~ ^(alsa|httpd|null)$ ]] || die "MPD_OUTPUT must be alsa, httpd or null (got: ${MPD_OUTPUT})"
  [[ "${MPD_HTTPD_PORT}" =~ ^[1-9][0-9]{3,4}$ && "${MPD_HTTPD_PORT}" -le 65535 ]] || die "MPD_HTTPD_PORT must be a port from 1000 to 65535 (got: ${MPD_HTTPD_PORT})"
  [[ "${MPD_ALSA_DEVICE}" =~ ^[A-Za-z0-9_:,.=-]{1,64}$ ]] || die "MPD_ALSA_DEVICE is not a plain ALSA device name, e.g. hw:0,0 (got: ${MPD_ALSA_DEVICE})"
  [[ "${MPD_RELEASE_CARD}" == "0" || "${MPD_RELEASE_CARD}" == "1" ]] || die "MPD_RELEASE_CARD must be 0 or 1 (got: ${MPD_RELEASE_CARD})"
  CUEMIX_URL="${CUEMIX_URL:-}"

  is_bind "${HTTP_BIND}" || die "HTTP_BIND must be host:port, e.g. 0.0.0.0:8080 (got: ${HTTP_BIND})"
  is_hostname "${SERVER_HOSTNAME}" || die "SERVER_HOSTNAME is not a valid host name: ${SERVER_HOSTNAME}"
  [[ "${ADMIN_TOKEN}" == "true" || "${ADMIN_TOKEN}" == "false" ]] \
    || die "ADMIN_TOKEN must be true or false (got: ${ADMIN_TOKEN})"
  [[ -z "${CUEMIX_URL}" ]] || is_cuemix_url "${CUEMIX_URL}" \
    || die "CUEMIX_URL must look like http://192.0.2.10:8080 (http only, no path; got: ${CUEMIX_URL})"
  local item
  while IFS= read -r item; do
    is_host_entry "${item}" || die "EXTRA_ALLOWED_HOSTS: invalid entry: ${item}"
  done < <(split_list "${EXTRA_ALLOWED_HOSTS}")
  while IFS= read -r item; do
    is_proxy_entry "${item}" || die "TRUSTED_PROXIES: invalid address or network: ${item}"
  done < <(split_list "${TRUSTED_PROXIES}")
}

preflight() {
  log_step "Preflight"
  [[ -f "${UNIT_SRC}" ]] || die "missing ${UNIT_SRC} (run from a repository checkout)"
  [[ -f "${CONFIG_EXAMPLE}" ]] || die "missing ${CONFIG_EXAMPLE} (run from a repository checkout)"
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    [[ "$(id -u)" -eq 0 ]] || die "this script must run as root (try: sudo $0 ...)"
    [[ -d /run/systemd/system ]] || die "systemd is not running on this machine; Tonearm is installed as a systemd service"
  fi
  log_info "binary: ${BINARY_SRC}"
}

ensure_packages() {
  log_step "Packages"
  # curl is used by the health check below; mpd (with its ffmpeg decoder) is the player.
  local -a want=()
  command -v curl >/dev/null 2>&1 || want+=(curl ca-certificates)
  if [[ "${MPD}" -eq 1 ]] && ! dpkg -s mpd >/dev/null 2>&1; then
    want+=(mpd)
  fi
  if [[ "${#want[@]}" -eq 0 ]]; then
    log_info "packages present: curl$([[ "${MPD}" -eq 0 ]] || printf ', mpd')"
    return 0
  fi
  command -v apt-get >/dev/null 2>&1 || die "apt-get is not available; install ${want[*]} yourself, then re-run"
  run env DEBIAN_FRONTEND=noninteractive apt-get update -qq
  run env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "${want[@]}"
}

ensure_user() {
  log_step "Service user"
  if id -u "${SERVICE_USER}" >/dev/null 2>&1; then
    log_info "user ${SERVICE_USER} exists"
    return 0
  fi
  run useradd --system --user-group --no-create-home --home-dir "${STATE_DIR}" \
    --shell /usr/sbin/nologin "${SERVICE_USER}"
  did "created system user ${SERVICE_USER}" "create the system user ${SERVICE_USER}"
}

# Replaces the running binary atomically (a plain copy over a running executable fails with
# "text file busy").
install_binary() {
  log_step "Binary"
  if [[ -f "${BIN}" ]] && cmp -s -- "${BINARY_SRC}" "${BIN}"; then
    log_info "unchanged: ${BIN}"
    return 0
  fi
  run install -m 0755 -o root -g root -- "${BINARY_SRC}" "${BIN}.new"
  run mv -f -- "${BIN}.new" "${BIN}"
  did "installed: ${BIN}" "install ${BIN}"
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    # Fails here, not later in the journal, when the file is not a runnable Linux binary.
    log_info "version: $("${BIN}" --version)"
  fi
}

install_unit() {
  log_step "systemd unit"
  if install_if_changed "${UNIT_SRC}" "${UNIT_DST}" 0644; then
    run systemctl daemon-reload
  fi
}

# toml_list "a, b" : ["a", "b"]. The items were validated: no quote can reach this point.
toml_list() {
  local out="" item
  while IFS= read -r item; do
    out+="${out:+, }\"${item}\""
  done
  printf '[%s]' "${out}"
}

# Allowed Host names: the hostname, this machine's addresses, then the extra names. IP
# addresses and *.local are accepted by the server anyway; listing them makes the config
# say what the installer saw.
build_allowed_hosts() {
  local ips="" ip
  ips="$(hostname -I 2>/dev/null || true)"
  {
    printf '%s\n' "${SERVER_HOSTNAME}"
    for ip in ${ips}; do
      [[ "${ip}" =~ ^[0-9.]+$ ]] && printf '%s\n' "${ip}"
    done
    split_list "${EXTRA_ALLOWED_HOSTS}"
  } | awk '!seen[$0]++'
}

# enable_room FILE URL : uncomment the example's [room] section and set the address.
enable_room() {
  local file="$1" url="$2"
  [[ "$(grep -c '^# \[room\]$' "${file}")" -eq 1 && "$(grep -c '^# cuemix_url = ' "${file}")" -eq 1 ]] \
    || die "config.example.toml has no single commented [room] section: the installer needs updating"
  # The address contains no | & or backslash (validated), so sed needs no escaping.
  sed -i -e 's|^# \[room\]$|[room]|' -e "s|^# cuemix_url = .*|cuemix_url = \"${url}\"|" "${file}"
}

# set_key FILE KEY VALUE : replace the single `KEY = ...` line of the example config.
set_key() {
  local file="$1" key="$2" value="$3"
  [[ "$(grep -c "^${key} = " "${file}")" -eq 1 ]] \
    || die "config.example.toml has no single '${key} = ' line: the installer needs updating"
  # The values contain no | & or backslash (validated), so sed needs no escaping.
  sed -i "s|^${key} = .*|${key} = ${value}|" "${file}"
}

install_config() {
  log_step "Configuration"
  run install -d -m 0750 -o root -g "${SERVICE_USER}" "${CONF_DIR}"
  if [[ -e "${CONF_FILE}" && "${FORCE_CONFIG}" -eq 0 ]]; then
    log_info "keeping existing ${CONF_FILE} (use --force-config to replace it)"
    return 0
  fi

  local tmp proxies_toml forward=false
  tmp="$(mktemp "${TMPDIR:-/tmp}/tonearm-config.XXXXXX")"
  tr -d '\r' <"${CONFIG_EXAMPLE}" >"${tmp}"
  proxies_toml="$(split_list "${TRUSTED_PROXIES}" | toml_list)"
  [[ -z "${TRUSTED_PROXIES//[[:space:],]/}" ]] || forward=true
  set_key "${tmp}" bind "\"${HTTP_BIND}\""
  set_key "${tmp}" hostname "\"${SERVER_HOSTNAME}\""
  set_key "${tmp}" allowed_hosts "$(build_allowed_hosts | toml_list)"
  set_key "${tmp}" trust_forwarded_headers "${forward}"
  set_key "${tmp}" trusted_proxies "${proxies_toml}"
  set_key "${tmp}" admin_token "${ADMIN_TOKEN}"
  set_key "${tmp}" music_root "\"${MUSIC_CT_DIR}\""
  [[ -z "${CUEMIX_URL}" ]] || enable_room "${tmp}" "${CUEMIX_URL}"

  if [[ -e "${CONF_FILE}" ]]; then
    run cp -p -- "${CONF_FILE}" "${CONF_FILE}.bak-$(date +%Y%m%d%H%M%S)"
  fi
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would write ${CONF_FILE}, root:${SERVICE_USER} 0640, with:"
    grep -E '^(bind|hostname|allowed_hosts|trust_forwarded_headers|trusted_proxies|admin_token|music_root|cuemix_url) = ' "${tmp}" | sed 's/^/    /'
  else
    # root owns it, the service group reads it: the service cannot rewrite its own config.
    install -m 0640 -o root -g "${SERVICE_USER}" -- "${tmp}" "${CONF_FILE}"
    log_info "wrote ${CONF_FILE}"
  fi
  rm -f -- "${tmp}"
}

# When the config was kept, what the server really uses (bind, admin token) is in the file,
# not in this run's environment: the health probe and the summary must follow the file.
read_installed_settings() {
  [[ -f "${CONF_FILE}" ]] || return 0
  local v
  v="$(sed -n 's/^bind = "\(.*\)"$/\1/p' "${CONF_FILE}" | head -n 1 || true)"
  [[ -z "${v}" ]] || HTTP_BIND="${v}"
  v="$(sed -n 's/^admin_token = \(true\|false\)$/\1/p' "${CONF_FILE}" | head -n 1 || true)"
  [[ -z "${v}" ]] || ADMIN_TOKEN="${v}"
  v="$(sed -n 's/^hostname = "\(.*\)"$/\1/p' "${CONF_FILE}" | head -n 1 || true)"
  [[ -z "${v}" ]] || SERVER_HOSTNAME="${v}"
  v="$(sed -n 's/^music_root = "\(.*\)"$/\1/p' "${CONF_FILE}" | head -n 1 || true)"
  if [[ -n "${v}" && "${v}" != "${MUSIC_CT_DIR}" ]]; then
    log_warn "the kept ${CONF_FILE} has music_root = \"${v}\", the share is at ${MUSIC_CT_DIR}: edit that line (nothing reads it before the library arrives) or re-run with --force-config."
  fi
}


# ---------------------------------------------------------------------------
# MPD: the music share, the player, its hardening
# ---------------------------------------------------------------------------

# put_file SRC DST MODE OWNER:GROUP : install, or keep when the content is the same (the
# owner and mode are enforced either way). Returns 1 when nothing changed.
put_file() {
  local src="$1" dst="$2" mode="$3" owner="$4" changed=0
  if [[ -f "${dst}" ]] && cmp -s -- "${src}" "${dst}"; then
    log_info "unchanged: ${dst}"
  else
    run install -m "${mode}" -- "${src}" "${dst}"
    did "installed: ${dst}" "install ${dst}"
    changed=1
  fi
  run chown "${owner}" -- "${dst}"
  run chmod "${mode}" -- "${dst}"
  [[ "${changed}" -eq 1 ]]
}

# The group of the music share: MUSIC_GID, else the group of the directory, else any id.
# `tonearm` joins it to write (covers, downloads), `mpd` joins it to read; MPD's unit makes
# the share read-only for MPD on top of that.
MUSIC_GROUP=""
ensure_music_group() {
  log_step "Music group"
  local gid="${MUSIC_GID}" name=""
  if [[ -z "${gid}" && -d "${MUSIC_CT_DIR}" ]]; then
    gid="$(stat -c %g -- "${MUSIC_CT_DIR}" 2>/dev/null || true)"
    # 0 is root and 65534 is the unmapped "nobody": neither is a group to join.
    [[ "${gid}" =~ ^[0-9]+$ && "${gid}" -ne 0 && "${gid}" -ne 65534 ]] || gid=""
  fi
  if [[ -n "${gid}" ]]; then
    name="$(getent group "${gid}" | cut -d: -f1 || true)"
    if [[ -n "${name}" ]]; then
      log_info "group ${name} (gid ${gid}) already exists: using it"
    else
      run groupadd --gid "${gid}" music
      did "created group music (gid ${gid})" "create the group music (gid ${gid})"
      name="music"
    fi
  else
    name="music"
    if getent group music >/dev/null 2>&1; then
      log_info "group music exists"
    else
      run groupadd --system music
      did "created group music" "create the group music"
    fi
  fi
  MUSIC_GROUP="${name}"
  run usermod -aG "${MUSIC_GROUP}" "${SERVICE_USER}"
  if [[ "${MPD}" -eq 1 ]]; then
    run usermod -aG "${MUSIC_GROUP},audio" mpd
  fi
  if [[ -d "${MUSIC_CT_DIR}" ]]; then
    log_info "music share: $(stat -c '%U:%G %a' -- "${MUSIC_CT_DIR}" 2>/dev/null || echo unreadable) ${MUSIC_CT_DIR}"
  else
    log_warn "${MUSIC_CT_DIR} does not exist: mount the music share there (MUSIC_HOST_DIR in deploy/proxmox.env); MPD starts and finds nothing until then"
  fi
}

mpd_password() {
  if [[ -s "${MPD_PASSWORD_FILE}" ]]; then
    cat -- "${MPD_PASSWORD_FILE}"
  elif [[ "${DRY_RUN}" -eq 1 ]]; then
    printf '<generated>'
  else
    # Random letters and digits only: nothing to quote in mpd.conf. No pipe that closes early:
    # under pipefail a SIGPIPE would abort the script.
    local raw
    raw="$(head -c 48 /dev/urandom | base64 -w0 | tr -d '/+=')"
    printf '%s' "${raw:0:32}"
  fi
}

# Prints the MPD configuration. The password is taken from the argument.
render_mpd_conf() {
  local password="$1" release=""
  printf '# Written by Tonearm'"'"'s installer (deploy/linux-setup.sh): re-running it overwrites this\n'
  printf '# file. Tonearm talks to MPD over the socket below; the password comes from\n'
  printf '# %s (a systemd credential for the service).\n\n' "${MPD_PASSWORD_FILE}"
  printf 'music_directory       "%s"\n' "${MUSIC_CT_DIR}"
  printf 'playlist_directory    "%s/playlists"\n' "${MPD_STATE_DIR}"
  printf 'db_file               "%s/tag_cache"\n' "${MPD_STATE_DIR}"
  printf 'state_file            "%s/state"\n' "${MPD_STATE_DIR}"
  printf 'sticker_file          "%s/sticker.sql"\n\n' "${MPD_STATE_DIR}"
  printf '# The socket is the only way in; no TCP port. Its directory (%s) belongs to the\n' "${MPD_SOCKET%/*}"
  printf '# group tonearm and is closed to everybody else.\n'
  printf 'bind_to_address       "%s"\n' "${MPD_SOCKET}"
  printf 'password              "%s@read,add,control,admin"\n\n' "${password}"
  printf '# The library is scanned on request, never behind your back.\n'
  printf 'auto_update           "no"\n'
  printf '# After a restart the queue comes back, paused instead of starting to play.\n'
  printf 'restore_paused        "yes"\n\n'
  printf 'decoder {\n  plugin "ffmpeg"\n  enabled "yes"\n}\n\n'
  [[ "${MPD_RELEASE_CARD}" -eq 0 ]] || release=$'  # Closed when playback stops, so another player can take the card.\n  always_on "no"\n'
  if [[ "${MPD_OUTPUT}" == "alsa" ]]; then
    printf 'audio_output {\n  type "alsa"\n  name "Tonearm"\n  device "%s"\n  # The volume is the amplifier'"'"'s: MPD does not touch the card'"'"'s mixer.\n  mixer_type "none"\n%s}\n' \
      "${MPD_ALSA_DEVICE}" "${release}"
  elif [[ "${MPD_OUTPUT}" == "httpd" ]]; then
    printf 'audio_output {\n  type "httpd"\n  name "Tonearm (HTTP stream)"\n  encoder "lame"\n  bitrate "320"\n  format "44100:16:2"\n  port "%s"\n  bind_to_address "0.0.0.0"\n  mixer_type "none"\n  # Listeners come and go: the stream stays up while MPD plays.\n  always_on "yes"\n  tags "yes"\n}\n' \
      "${MPD_HTTPD_PORT}"
  else
    printf 'audio_output {\n  type "null"\n  name "Tonearm (no sound)"\n  mixer_type "none"\n  # Plays in real time without a sound card, for tests.\n  sync "yes"\n}\n'
  fi
}

# The systemd drop-in for Debian's mpd.service.
render_mpd_dropin() {
  cat <<EOF
# Written by Tonearm's installer. Hardens MPD and puts its socket where Tonearm can reach it.
[Service]
# The socket lives in ${MPD_SOCKET%/*} (0750, group tonearm). Debian's own mpd.socket is
# masked: MPD listens on this one socket and nowhere else.
# MPD starts as its own user: with no capabilities, a root MPD could not even write
# its state directory (mpd:audio 0750). Its supplementary groups (audio, music) still apply.
User=mpd
Group=${SERVICE_USER}
RuntimeDirectory=${MPD_RUNDIR}
RuntimeDirectoryMode=0750

# Read-only everywhere except MPD's own database and state; the music share is READ-ONLY
# for MPD (Tonearm writes to it, MPD never needs to).
ProtectSystem=strict
ReadWritePaths=${MPD_STATE_DIR}
ReadOnlyPaths=-${MUSIC_CT_DIR}
ProtectHome=yes
PrivateTmp=yes
# /dev/snd must stay visible: no PrivateDevices.
NoNewPrivileges=yes
CapabilityBoundingSet=
AmbientCapabilities=
RestrictSUIDSGID=yes
LockPersonality=yes
ProtectKernelTunables=yes
ProtectKernelModules=yes
ProtectKernelLogs=yes
ProtectControlGroups=yes
ProtectClock=yes
ProtectHostname=yes
RestrictNamespaces=yes
RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6
UMask=0027
EOF
}

# The drop-in that gives the Tonearm service the MPD password and the share.
render_tonearm_dropin() {
  cat <<EOF
# Written by Tonearm's installer.
[Unit]
Wants=mpd.service
After=mpd.service

[Service]
# The MPD password, as a credential named mpd_password: the service reads it from
# \$CREDENTIALS_DIRECTORY and never needs the file itself.
LoadCredential=mpd_password:${MPD_PASSWORD_FILE}
# The one place besides the state directory that Tonearm may write (covers, downloads).
ReadWritePaths=-${MUSIC_CT_DIR}
EOF
}

install_mpd() {
  [[ "${MPD}" -eq 1 ]] || { log_step "MPD"; log_info "MPD=0: not installing MPD; Tonearm expects one at the socket in ${CONF_FILE}"; return 0; }
  log_step "MPD"
  local tmp password
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/tonearm-mpd.XXXXXX")"

  # The password: kept when it exists, so a re-run never logs Tonearm out of MPD.
  password="$(mpd_password)"
  if [[ ! -s "${MPD_PASSWORD_FILE}" ]]; then
    if [[ "${DRY_RUN}" -eq 1 ]]; then
      log_info "would create ${MPD_PASSWORD_FILE} (root:root 0600) with a random password"
    else
      (umask 077 && printf '%s\n' "${password}" >"${MPD_PASSWORD_FILE}")
      chown root:root -- "${MPD_PASSWORD_FILE}"
      log_info "created ${MPD_PASSWORD_FILE} (root:root 0600)"
    fi
    MPD_CHANGED=1
  fi
  password="${password%$'\n'}"

  # Keep Debian's own file the first time, in case you want it back.
  if [[ -f "${MPD_CONF}" && ! -e "${MPD_CONF}.dpkg-orig-tonearm" ]] && ! grep -q 'Written by Tonearm' "${MPD_CONF}"; then
    run cp -p -- "${MPD_CONF}" "${MPD_CONF}.dpkg-orig-tonearm"
  fi
  render_mpd_conf "${password}" >"${tmp}/mpd.conf"
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would write ${MPD_CONF} (root:${SERVICE_USER} 0640):"
    sed 's/^/    /; s/password              ".*@/password              "<password>@/' "${tmp}/mpd.conf"
  fi
  if put_file "${tmp}/mpd.conf" "${MPD_CONF}" 0640 "root:${SERVICE_USER}"; then MPD_CHANGED=1; fi

  run install -d -m 0755 "${MPD_DROPIN_DIR}"
  render_mpd_dropin >"${tmp}/mpd-dropin.conf"
  if put_file "${tmp}/mpd-dropin.conf" "${MPD_DROPIN_DIR}/tonearm.conf" 0644 root:root; then MPD_CHANGED=1; fi

  run install -d -m 0755 "${UNIT_DROPIN_DIR}"
  render_tonearm_dropin >"${tmp}/tonearm-dropin.conf"
  put_file "${tmp}/tonearm-dropin.conf" "${UNIT_DROPIN_DIR}/10-mpd.conf" 0644 root:root || true
  rm -rf -- "${tmp}"

  # The database, playlists and state: MPD's own, never inside the music share.
  run install -d -m 0750 -o mpd -g audio "${MPD_STATE_DIR}" "${MPD_STATE_DIR}/playlists"
  # Debian's socket activation would open /run/mpd/socket (and a TCP port in some setups).
  run systemctl disable --now mpd.socket || true   # the unit may not exist
  run systemctl mask mpd.socket
  run systemctl daemon-reload
}

start_mpd() {
  [[ "${MPD}" -eq 1 ]] || return 0
  log_step "MPD service"
  run systemctl enable mpd.service
  if [[ "${MPD_CHANGED}" -eq 1 ]]; then
    run systemctl restart mpd.service
  else
    run systemctl start mpd.service
  fi
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    local i
    for i in $(seq 1 15); do
      [[ -S "${MPD_SOCKET}" ]] && { log_info "MPD is listening on ${MPD_SOCKET}"; return 0; }
      sleep 1
    done
    log_err "MPD did not open ${MPD_SOCKET}; the last journal lines:"
    journalctl -u mpd.service -n 25 --no-pager >&2 || true
    die "MPD did not start (systemctl status mpd; journalctl -u mpd)"
  fi
}

# The updater's root helper: tonearm-update.path watches for the request the service writes
# (/var/lib/tonearm/update-request) and starts tonearm-update.service, which runs
# `tonearm update-apply` as root (sandboxed: it may only write /usr/local/bin, the state
# directory and its own /var/lib/tonearm-update). The release key goes to /etc/tonearm, where
# the binary looks for it while its own compiled-in key is the placeholder.
install_updater() {
  log_step "Updater"
  local unit changed=0
  for unit in "${UPDATE_UNITS[@]}"; do
    [[ -f "${SCRIPT_DIR}/${unit}" ]] || die "missing ${SCRIPT_DIR}/${unit} (run from a repository checkout)"
    if install_if_changed "${SCRIPT_DIR}/${unit}" "/etc/systemd/system/${unit}" 0644; then changed=1; fi
  done
  run install -d -m 0750 -o root -g "${SERVICE_USER}" "${CONF_DIR}"
  if [[ -f "${PUBKEY_SRC}" ]]; then
    install_if_changed "${PUBKEY_SRC}" "${PUBKEY_DST}" 0644 || true
    if grep -q PLACEHOLDER "${PUBKEY_SRC}"; then
      log_warn "deploy/minisign.pub is the placeholder: the updater cannot verify releases until the real key is installed (docs/RELEASING.md)"
    fi
  fi
  [[ "${changed}" -eq 0 ]] || run systemctl daemon-reload
  run systemctl enable --now tonearm-update.path
}

# Runs the helper once without a request: it writes /var/lib/tonearm/update-status.json, so the
# interface knows the helper is there (and which version it keeps for a rollback). The state
# directory exists once the service has started.
init_updater() {
  run systemctl start tonearm-update.service     || log_warn "the updater helper did not run (journalctl -u tonearm-update); installing from the interface will say so"
}

start_service() {
  log_step "Service"
  run systemctl enable tonearm.service
  run systemctl restart tonearm.service
}

# Port and a connectable host from HTTP_BIND (a wildcard bind is probed through loopback).
health_url() {
  local host="${HTTP_BIND%:*}" port="${HTTP_BIND##*:}"
  case "${host}" in 0.0.0.0|"[::]") host="127.0.0.1" ;; esac
  printf 'http://%s:%s/api/health' "${host}" "${port}"
}

wait_for_health() {
  log_step "Health check"
  local url i
  url="$(health_url)"
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    run curl -fsS "${url}"
    return 0
  fi
  for i in $(seq 1 30); do
    if curl -fsS --max-time 2 "${url}" >/dev/null 2>&1; then
      log_info "healthy after ${i} s: $(curl -fsS --max-time 2 "${url}")"
      return 0
    fi
    sleep 1
  done
  log_err "no healthy answer from ${url} after 30 s; the last journal lines:"
  journalctl -u tonearm.service -n 25 --no-pager >&2 || true
  die "Tonearm did not become healthy (systemctl status tonearm; journalctl -u tonearm)"
}

print_summary() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_step "Dry run finished: nothing was changed"
    printf 'After a real run, Tonearm answers on port %s of this machine.\n' "${HTTP_BIND##*:}"
    return 0
  fi
  log_step "Done"
  local port="${HTTP_BIND##*:}" ips="" ip shown=0
  ips="$(hostname -I 2>/dev/null || true)"
  printf 'Open Tonearm at:\n'
  for ip in ${ips}; do
    [[ "${ip}" =~ ^[0-9.]+$ ]] || continue
    printf '  http://%s:%s/\n' "${ip}" "${port}"
    shown=1
  done
  printf '  http://%s.local:%s/   (when mDNS works on your network)\n' "${SERVER_HOSTNAME}" "${port}"
  [[ "${shown}" -eq 1 ]] || printf '  (no IPv4 address found: use this machine'"'"'s address)\n'
  printf '\nThe player and the queue are live (MPD, music share %s). The Library, Radios and Settings pages still show sample data and say so.\n' "${MUSIC_CT_DIR}"
  if [[ "${ADMIN_TOKEN}" == "true" ]]; then
    printf '\nAdmin token is ON. Print the pairing link (the token is never logged) with:\n'
    printf '  runuser -u %s -- %s --config %s --pair-link\n' "${SERVICE_USER}" "${BIN}" "${CONF_FILE}"
    printf 'Open it once on each device that may use admin actions; swap the host in the link for the address above if .local does not resolve (keep the #pair=... part).\n'
  else
    printf '\nAdmin token is OFF: every device on the network may use admin actions. To require pairing, set admin_token = true in /etc/tonearm/config.toml and restart the service.\n'
  fi
  printf '\nLogs: journalctl -u tonearm -f     Hardening: systemd-analyze security tonearm\n'
}

main() {
  parse_args "$@"
  load_settings
  preflight
  if [[ "${BINARY_ONLY}" -eq 1 ]]; then
    [[ -f "${UNIT_DST}" || "${DRY_RUN}" -eq 1 ]] || die "--binary-only needs an installed service; run without it first"
    read_installed_settings
    install_binary
    install_updater
    run systemctl restart tonearm.service
    wait_for_health
    init_updater
    return 0
  fi
  ensure_packages
  ensure_user
  ensure_music_group
  install_binary
  install_unit
  install_config
  read_installed_settings
  install_mpd
  install_updater
  start_mpd
  start_service
  wait_for_health
  init_updater
  print_summary
}

main "$@"
