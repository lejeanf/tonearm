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
CONFIG_EXAMPLE="${REPO_DIR}/config.example.toml"

SERVICE_USER="tonearm"
BIN="/usr/local/bin/tonearm"
CONF_DIR="/etc/tonearm"
CONF_FILE="${CONF_DIR}/config.toml"
STATE_DIR="/var/lib/tonearm"
UNIT_DST="/etc/systemd/system/tonearm.service"

DRY_RUN=0
WORKDIR=""
BINARY_SRC=""
BINARY_ONLY=0
FORCE_CONFIG=0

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
                   the config are left alone (an upgrade).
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
  # curl is the only extra tool: the health check below uses it.
  if command -v curl >/dev/null 2>&1; then
    log_info "curl present"
    return 0
  fi
  command -v apt-get >/dev/null 2>&1 || die "curl is missing and apt-get is not available; install curl, then re-run"
  run env DEBIAN_FRONTEND=noninteractive apt-get update -qq
  run env DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends curl ca-certificates
}

ensure_user() {
  log_step "Service user"
  if id -u "${SERVICE_USER}" >/dev/null 2>&1; then
    log_info "user ${SERVICE_USER} exists"
    return 0
  fi
  run useradd --system --user-group --no-create-home --home-dir "${STATE_DIR}" \
    --shell /usr/sbin/nologin "${SERVICE_USER}"
  log_info "created system user ${SERVICE_USER}"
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
  log_info "installed: ${BIN}"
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
  [[ -z "${CUEMIX_URL}" ]] || enable_room "${tmp}" "${CUEMIX_URL}"

  if [[ -e "${CONF_FILE}" ]]; then
    run cp -p -- "${CONF_FILE}" "${CONF_FILE}.bak-$(date +%Y%m%d%H%M%S)"
  fi
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would write ${CONF_FILE}, root:${SERVICE_USER} 0640, with:"
    grep -E '^(bind|hostname|allowed_hosts|trust_forwarded_headers|trusted_proxies|admin_token|cuemix_url) = ' "${tmp}" | sed 's/^/    /'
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
}

# TODO(M2): install tonearm-update here (the root updater script, its systemd timer and path
# units), as deploy/ will carry them. Not built yet: until then upgrades go through
# `deploy/proxmox-setup.sh --ctid N --binary PATH` or `linux-setup.sh --binary-only`.
install_updater() { :; }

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
  printf '\nThis version shows sample data; the music player arrives in milestone M1.\n'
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
    run systemctl restart tonearm.service
    wait_for_health
    return 0
  fi
  ensure_packages
  ensure_user
  install_binary
  install_unit
  install_config
  read_installed_settings
  install_updater
  start_service
  wait_for_health
  print_summary
}

main "$@"
