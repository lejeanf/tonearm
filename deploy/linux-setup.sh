#!/usr/bin/env bash
# Tonearm installer for a Linux machine with systemd: Debian or Ubuntu (tested), Fedora or
# Arch (best effort), a VM, a small board, or a Proxmox container (deploy/proxmox-setup.sh
# runs it inside). Guide: docs/INSTALL.md.
#
# On a machine with nothing but this file, it downloads the signed release, checks the minisign
# signature and runs the installer inside it. It asks its questions on the terminal, keeps
# what is already configured, and is safe to run again.
#
#   sudo bash install.sh                  # guided install, or change an install
#   sudo tonearm-install --upgrade        # the latest release, nothing else changes
set -euo pipefail

REPOSITORY="https://github.com/lejeanf/tonearm"
# The release key (deploy/minisign.pub): the one thing a downloaded installer must carry.
RELEASE_KEY="RWSR+fqD+64ZmpAjIYJYMONY/5OlxtCdL6uAU9JF4d+96H9R1QERvJIK"
ARCH_TARGET="x86_64-unknown-linux-musl"

SCRIPT_PATH="${BASH_SOURCE[0]:-}"
SCRIPT_DIR="$(cd -- "$(dirname -- "${SCRIPT_PATH:-.}")" && pwd)"
REPO_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
UNIT_SRC="${SCRIPT_DIR}/tonearm.service"
HELPER_UNITS=(tonearm-update.service tonearm-update.path tonearm-host.service tonearm-host.path)
PUBKEY_SRC="${SCRIPT_DIR}/minisign.pub"
PUBKEY_DST="/etc/tonearm/minisign.pub"
CONFIG_EXAMPLE="${REPO_DIR}/config.example.toml"

SERVICE_USER="tonearm"
BIN="/usr/local/bin/tonearm"
INSTALLER_DIR="/usr/local/lib/tonearm"
INSTALLER_CMD="/usr/local/sbin/tonearm-install"
CONF_DIR="/etc/tonearm"
CONF_FILE="${CONF_DIR}/config.toml"
STATE_DIR="/var/lib/tonearm"
UNIT_DST="/etc/systemd/system/tonearm.service"
UNIT_DROPIN_DIR="/etc/systemd/system/tonearm.service.d"
MPD_CONF="/etc/mpd.conf"
MPD_DROPIN_DIR="/etc/systemd/system/mpd.service.d"
MPD_PASSWORD_FILE="${CONF_DIR}/mpd_password"
# Directory of MPD's control socket; systemd creates it (RuntimeDirectory=tonearm-mpd).
MPD_OWN_SOCKET="/run/tonearm-mpd/socket"
MPD_STATE_DIR="/var/lib/mpd"
MPD_RUNDIR="${MPD_OWN_SOCKET%/*}"; MPD_RUNDIR="${MPD_RUNDIR#/run/}"   # the name RuntimeDirectory= wants

DRY_RUN=0
WORKDIR=""
BINARY_SRC=""
RELEASE_VERSION=""
BINARY_ONLY=0
FORCE_CONFIG=0
ASSUME_YES=0
RECONFIGURE=0
ENV_FILE=""
INTERACTIVE=0
MPD_CHANGED=0     # a file MPD reads changed in this run: restart it (a restart stops playback)
GRANT_ACL=0       # the user agreed to give the service users access to the music folder
declare -a ORIG_ARGS=()

usage() {
  cat <<'USAGE'
Tonearm installer (Linux with systemd)

Usage:
  sudo bash install.sh [options]          guided: asks, then installs or updates settings
  sudo tonearm-install [options]          the same, once installed

Options:
  --upgrade        Only install the latest release (or --version/--binary) and restart:
                   no questions, the settings stay. Also --binary-only.
  --version vX.Y.Z Install that release (downloaded, minisign and SHA-256 checked).
  --binary PATH    Install this static tonearm binary instead of downloading one.
  -y, --yes        No questions: settings come from the environment, existing ones are kept.
  --reconfigure    With --yes: a setting given in the environment replaces the installed one.
  --env FILE       Read settings (VAR=value) from FILE.
  --force-config   Write /etc/tonearm/config.toml anew (the old one is kept as a .bak file).
  -n, --dry-run    Print every action without changing the system.
  -h, --help       Show this help and exit.

Settings (environment variables; deploy/linux-setup.env is read when it exists):
  MUSIC_DIR            the music folder                      (also MUSIC_CT_DIR; /mnt/music)
  MPD                  1: install and configure MPD, the player behind Tonearm; 0: use an
                       MPD that already runs                 (default 1)
  MPD_SOCKET, MPD_TCP  with MPD=0: its unix socket, or host:port
  MPD_PASSWORD         with MPD=0: its password (secret)
  MPD_OUTPUT           alsa: a sound card; httpd: an MP3 stream over HTTP; null: no sound
  MPD_ALSA_DEVICE      the ALSA device                       (default hw:0,0)
  MPD_HTTPD_PORT       the stream's TCP port                 (default 8000)
  MPD_RELEASE_CARD     1: MPD gives the sound card back when playback stops (default 1)
  HTTP_PORT            the web interface's port, 1024 or higher (default 8080)
  HTTP_BIND            host:port instead of HTTP_PORT        (default 0.0.0.0:8080)
  PUBLIC_URL           the address you type in the browser, e.g. http://music.example.lan
  SERVER_HOSTNAME      name announced as <name>.local        (default: the hostname)
  EXTRA_ALLOWED_HOSTS  more Host names, comma separated
  TRUSTED_PROXIES      reverse proxy addresses or networks, comma separated
  ADMIN_TOKEN          true: only paired devices may use admin actions (default false)
  LIDARR_URL, LIDARR_API_KEY (secret)
  CUEMIX_URL           your cuemix-web server, http://host[:port]
  FANART_KEY, DISCOGS_TOKEN, LASTFM_KEY     cover sources (secrets)
  MUSIC_GID            group id that owns the music files
  GRANT_ACCESS         1: give the service users access to the folder (read, and write for
                       tonearm) with ACLs where it is missing
  NO_COLOR             disable coloured output

Secrets are never accepted as options, only from the environment, --env or a hidden prompt.
The Host names the server accepts are the hostname, this machine's IP addresses and the ones
listed; anything else gets HTTP 421 (docs/INSTALL.md).
USAGE
}

parse_args() {
  ORIG_ARGS=("$@")
  while [[ $# -gt 0 ]]; do
    case "$1" in
      -h|--help) usage; exit 0 ;;
      -n|--dry-run) DRY_RUN=1 ;;
      --upgrade|--binary-only) BINARY_ONLY=1 ;;
      --force-config) FORCE_CONFIG=1 ;;
      -y|--yes|--non-interactive) ASSUME_YES=1 ;;
      --reconfigure) RECONFIGURE=1 ;;
      --binary|--version|--env)
        [[ $# -ge 2 ]] || { printf '%s requires a value\n' "$1" >&2; exit 2; }
        case "$1" in
          --binary) BINARY_SRC="$2" ;;
          --version) RELEASE_VERSION="$2" ;;
          --env) ENV_FILE="$2" ;;
        esac
        shift
        ;;
      *) printf 'unknown option: %s\n' "$1" >&2; usage >&2; exit 2 ;;
    esac
    shift
  done
  [[ -z "${BINARY_SRC}" || -z "${RELEASE_VERSION}" ]] || { echo "give either --binary or --version" >&2; exit 2; }
}

# --- Getting a release ----------------------------------------------------------------------
# These run before lib/common.sh exists, when this file is all there is.

say()  { printf '%s\n' "$*"; }
fail() { printf '[error] %s\n' "$*" >&2; exit 1; }
have() { command -v "$1" >/dev/null 2>&1; }

# install_packages NAME... : with the distribution's package manager.
install_packages() {
  if have apt-get; then
    DEBIAN_FRONTEND=noninteractive apt-get update -qq
    DEBIAN_FRONTEND=noninteractive apt-get install -y -qq --no-install-recommends "$@"
  elif have dnf; then
    dnf install -y -q "$@"
  elif have pacman; then
    pacman -Sy --noconfirm --needed "$@"
  else
    fail "no apt-get, dnf or pacman here: install these yourself, then run this again: $*"
  fi
}

# verify_download DIR NAME : NAME in DIR is signed by the release key, for that very name.
verify_download() {
  local comment
  comment="$(minisign -V -P "${RELEASE_KEY}" -m "$1/$2" -x "$1/$2.minisig" -Q)" \
    || fail "signature check failed for $2: not signed by the release key"
  [[ "${comment}" == "tonearm $2" ]] || fail "the signature of $2 names another file; refusing it"
  say "signature ok: $2"
}

# download_release TAG DIR NAME... : each file with its signature, verified.
download_release() {
  local tag="$1" dir="$2" name
  shift 2
  for name in "$@"; do
    curl -fsSL -o "${dir}/${name}" "${REPOSITORY}/releases/download/${tag}/${name}" \
      || fail "cannot download ${name} of ${tag} (does that release have it?)"
    curl -fsSL -o "${dir}/${name}.minisig" "${REPOSITORY}/releases/download/${tag}/${name}.minisig" \
      || fail "cannot download the signature of ${name}"
    verify_download "${dir}" "${name}"
  done
}

latest_tag() {
  local url
  url="$(curl -fsSLI -o /dev/null -w '%{url_effective}' "${REPOSITORY}/releases/latest")" \
    || fail "cannot reach ${REPOSITORY}"
  printf '%s' "${url##*/}"
}

# Whether the files this installer needs lie next to it (a checkout, or the installed copy).
have_files() { [[ -n "${SCRIPT_PATH}" && -f "${SCRIPT_DIR}/lib/common.sh" && -f "${CONFIG_EXAMPLE}" ]]; }

# Downloads the release's installer files and binary, then runs that installer in this one's
# place: the units and the binary always match.
fetch_and_run() {
  [[ "$(id -u)" -eq 0 ]] || fail "run the installer as root: sudo bash $(basename -- "${SCRIPT_PATH:-install.sh}")"
  [[ "$(uname -m)" == "x86_64" ]] || fail "releases are built for x86_64 only; build tonearm for $(uname -m) and use --binary from a checkout"
  local -a missing=()
  have curl || missing+=(curl ca-certificates)
  have minisign || missing+=(minisign)
  [[ "${#missing[@]}" -eq 0 ]] || install_packages "${missing[@]}"

  local tag="${RELEASE_VERSION}" dir
  [[ -n "${tag}" ]] || tag="$(latest_tag)"
  [[ "${tag}" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]] || fail "not a release tag: ${tag}"
  say "Tonearm ${tag}"
  dir="$(mktemp -d "${TMPDIR:-/tmp}/tonearm-release.XXXXXX")"
  RELEASE_DIR="${dir}"
  trap 'rm -rf -- "${RELEASE_DIR}"' EXIT
  local binary="tonearm-${tag}-${ARCH_TARGET}" bundle="tonearm-${tag}-installer.tar.gz"
  download_release "${tag}" "${dir}" "${binary}" "${bundle}"
  mkdir "${dir}/files"
  tar -xzf "${dir}/${bundle}" -C "${dir}/files" --no-same-owner
  chmod 0755 "${dir}/${binary}"

  local -a args=()
  local skip=0 a
  for a in "${ORIG_ARGS[@]}"; do
    if [[ "${skip}" -eq 1 ]]; then skip=0; continue; fi
    if [[ "${a}" == "--version" ]]; then skip=1; continue; fi
    args+=("${a}")
  done
  local rc=0
  bash "${dir}/files/deploy/linux-setup.sh" "${args[@]}" --binary "${dir}/${binary}" || rc=$?
  exit "${rc}"
}

# --- Questions --------------------------------------------------------------------------------
# On the terminal itself (fd 3), so that `curl ... | sudo bash` can still ask.

open_terminal() {
  INTERACTIVE=0
  [[ "${ASSUME_YES}" -eq 0 && "${BINARY_ONLY}" -eq 0 ]] || return 0
  if { exec 3<>/dev/tty; } 2>/dev/null; then INTERACTIVE=1; fi
}

tell() { printf '%s\n' "$*" >&3; }

# ask QUESTION DEFAULT : prints the answer; Enter keeps DEFAULT.
ask() {
  local answer=""
  if [[ -n "$2" ]]; then printf '%s [%s]: ' "$1" "$2" >&3; else printf '%s: ' "$1" >&3; fi
  IFS= read -r answer <&3 || die "no answer: run with --yes to install without questions"
  printf '%s' "${answer:-$2}"
}

# ask_secret QUESTION : typed without echo; empty keeps what there is.
ask_secret() {
  local answer=""
  # Echo goes off before the question shows, so that nothing typed or pasted early appears.
  # (This runs in a command substitution: the trap is its own.)
  trap 'stty echo <&3 2>/dev/null || true' EXIT
  stty -echo <&3 2>/dev/null || true
  printf '%s: ' "$1" >&3
  IFS= read -rs answer <&3 || die "no answer: run with --yes to install without questions"
  printf '\n' >&3
  printf '%s' "${answer}"
}

# yes_no QUESTION y|n
yes_no() {
  local answer
  answer="$(ask "$1 (y/n)" "$2")"
  [[ "${answer}" =~ ^[Yy] ]]
}

# --- Settings ---------------------------------------------------------------------------------

# Remember what was given before the defaults hide it.
declare -A GIVEN=()
SETTING_NAMES=(MUSIC_DIR MPD MPD_SOCKET MPD_TCP MPD_OUTPUT MPD_ALSA_DEVICE MPD_HTTPD_PORT MPD_RELEASE_CARD
  HTTP_BIND HTTP_PORT PUBLIC_URL SERVER_HOSTNAME EXTRA_ALLOWED_HOSTS TRUSTED_PROXIES ADMIN_TOKEN
  LIDARR_URL CUEMIX_URL)
SECRET_VARS=(MPD_PASSWORD LIDARR_API_KEY FANART_KEY DISCOGS_TOKEN LASTFM_KEY)

load_given() {
  local env_file="${ENV_FILE:-${SCRIPT_DIR}/linux-setup.env}"
  if [[ -f "${env_file}" ]]; then
    log_info "loading ${env_file}"
    # shellcheck source=/dev/null
    source "${env_file}"
  elif [[ -n "${ENV_FILE}" ]]; then
    die "no such file: ${ENV_FILE}"
  fi
  # The Proxmox name of the same setting.
  MUSIC_DIR="${MUSIC_DIR:-${MUSIC_CT_DIR:-}}"
  local name
  for name in "${SETTING_NAMES[@]}"; do
    [[ -z "${!name:-}" ]] || GIVEN[${name}]="${!name}"
  done
  if [[ -n "${GIVEN[HTTP_PORT]:-}" && -z "${GIVEN[HTTP_BIND]:-}" ]]; then
    GIVEN[HTTP_BIND]="0.0.0.0:${GIVEN[HTTP_PORT]}"
  fi
  # Children (apt, systemctl) have no business with the secrets.
  for name in "${SECRET_VARS[@]}"; do export -n "${name?}" 2>/dev/null || true; done
  MUSIC_GID="${MUSIC_GID:-}"
  GRANT_ACCESS="${GRANT_ACCESS:-0}"
  [[ -z "${MUSIC_GID}" ]] || is_id "${MUSIC_GID}" || die "MUSIC_GID must be a group id from 1 to 65534 (got: ${MUSIC_GID})"
}

# toml_get FILE SECTION KEY : the raw value after "=", empty when the key is not set.
toml_get() {
  [[ -r "$1" ]] || return 0
  SECTION="$2" KEY="$3" awk '
    /^[[:space:]]*\[/ { section = $0; gsub(/[[:space:]]/, "", section); next }
    section == "[" ENVIRON["SECTION"] "]" && $0 ~ "^[[:space:]]*" ENVIRON["KEY"] "[[:space:]]*=" {
      sub(/^[^=]*=[[:space:]]*/, ""); sub(/[[:space:]]*$/, ""); print; exit
    }' "$1"
}

# toml_put FILE SECTION KEY RAW_VALUE : replace the key in its section, or add it there.
toml_put() {
  local file="$1" tmp
  tmp="$(mktemp "${TMPDIR:-/tmp}/tonearm-toml.XXXXXX")"
  SECTION="$2" KEY="$3" VALUE="$4" awk '
    function emit() { print ENVIRON["KEY"] " = " ENVIRON["VALUE"]; done = 1 }
    /^[[:space:]]*\[/ {
      if (inside && !done) emit()
      section = $0; gsub(/[[:space:]]/, "", section)
      inside = (section == "[" ENVIRON["SECTION"] "]")
      print; next
    }
    inside && $0 ~ "^[[:space:]]*" ENVIRON["KEY"] "[[:space:]]*=" { if (!done) emit(); next }
    { print }
    END { if (!done) { if (!inside) print "\n[" ENVIRON["SECTION"] "]"; emit() } }
  ' "${file}" >"${tmp}"
  cat -- "${tmp}" >"${file}"
  rm -f -- "${tmp}"
}

unquote() { local v="$1"; v="${v#\"}"; printf '%s' "${v%\"}"; }
# ["a", "b"] -> a,b
untoml_list() { printf '%s' "$1" | tr -d '[]" '; }

# The binary that answers `setup` questions: the installed one, or under --dry-run the new one.
tool() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then printf '%s' "${BINARY_SRC}"; else printf '%s' "${BIN}"; fi
}

# What the machine is set up with now; empty on a fresh install.
declare -A CURRENT=()
CURRENT_RELEASE=1
load_current() {
  CURRENT=()
  [[ "${FORCE_CONFIG}" -eq 0 && -r "${CONF_FILE}" ]] || return 0
  CURRENT[MUSIC_DIR]="$(unquote "$(toml_get "${CONF_FILE}" library music_root)")"
  CURRENT[HTTP_BIND]="$(unquote "$(toml_get "${CONF_FILE}" web bind)")"
  CURRENT[SERVER_HOSTNAME]="$(unquote "$(toml_get "${CONF_FILE}" web hostname)")"
  CURRENT[EXTRA_ALLOWED_HOSTS]="$(untoml_list "$(toml_get "${CONF_FILE}" web allowed_hosts)")"
  CURRENT[TRUSTED_PROXIES]="$(untoml_list "$(toml_get "${CONF_FILE}" web trusted_proxies)")"
  CURRENT[ADMIN_TOKEN]="$(toml_get "${CONF_FILE}" web admin_token)"
  CURRENT[CUEMIX_URL]="$(unquote "$(toml_get "${CONF_FILE}" room cuemix_url)")"
  CURRENT[MPD_SOCKET]="$(unquote "$(toml_get "${CONF_FILE}" mpd socket)")"
  CURRENT[MPD_TCP]="$(unquote "$(toml_get "${CONF_FILE}" mpd tcp)")"
  CURRENT[MPD]=0
  if [[ -r "${MPD_CONF}" ]] && grep -q '^# Written by Tonearm' "${MPD_CONF}"; then
    CURRENT[MPD]=1
    local read_back spec
    read_back="$("$(tool)" setup read-output "${MPD_CONF}" 2>/dev/null || true)"
    spec="${read_back%%$'\n'*}"
    case "${spec}" in
      alsa:*) CURRENT[MPD_OUTPUT]=alsa; CURRENT[MPD_ALSA_DEVICE]="${spec#alsa:}" ;;
      httpd:*) CURRENT[MPD_OUTPUT]=httpd; CURRENT[MPD_HTTPD_PORT]="${spec#httpd:}" ;;
      null) CURRENT[MPD_OUTPUT]=null ;;
    esac
    [[ "${read_back}" != *$'\n'keep ]] || CURRENT_RELEASE=0
  fi
  # Settings saved from the interface win over the file.
  if [[ -d "${STATE_DIR}" && "${DRY_RUN}" -eq 0 ]]; then
    CURRENT[LIDARR_URL]="$(as_service get lidarr.url 2>/dev/null || true)"
    local saved
    saved="$(as_service get room.cuemix_url 2>/dev/null || true)"
    [[ -z "${saved}" ]] || CURRENT[CUEMIX_URL]="${saved}"
  fi
}

as_service() { runuser -u "${SERVICE_USER}" -- "${BIN}" --config "${CONF_FILE}" setup "$@"; }

# The value to start from: what is installed, unless --reconfigure says otherwise.
setting() {
  local name="$1" fallback="$2"
  if [[ -n "${GIVEN[${name}]:-}" && ( "${RECONFIGURE}" -eq 1 || -z "${CURRENT[${name}]:-}" ) ]]; then
    printf '%s' "${GIVEN[${name}]}"
  else
    printf '%s' "${CURRENT[${name}]:-${fallback}}"
  fi
}

default_music_dir() {
  local d home=""
  [[ -z "${SUDO_USER:-}" ]] || home="$(getent passwd "${SUDO_USER}" | cut -d: -f6 || true)"
  for d in /mnt/music /srv/music ${home:+"${home}/Music"}; do
    [[ ! -d "${d}" ]] || { printf '%s' "${d}"; return; }
  done
  printf '/srv/music'
}

resolve_settings() {
  MUSIC_DIR="$(setting MUSIC_DIR "$(default_music_dir)")"
  MPD="$(setting MPD 1)"
  MPD_SOCKET="$(setting MPD_SOCKET /run/mpd/socket)"
  [[ "${MPD}" != "0" || "${MPD_SOCKET}" != "${MPD_OWN_SOCKET}" ]] || MPD_SOCKET=/run/mpd/socket
  MPD_TCP="$(setting MPD_TCP "")"
  MPD_OUTPUT="$(setting MPD_OUTPUT alsa)"
  MPD_ALSA_DEVICE="$(setting MPD_ALSA_DEVICE hw:0,0)"
  MPD_HTTPD_PORT="$(setting MPD_HTTPD_PORT 8000)"
  MPD_RELEASE_CARD="$(setting MPD_RELEASE_CARD "${CURRENT_RELEASE}")"
  [[ -z "${GIVEN[MPD_RELEASE_CARD]:-}" || "${RECONFIGURE}" -eq 0 ]] || MPD_RELEASE_CARD="${GIVEN[MPD_RELEASE_CARD]}"
  HTTP_BIND="$(setting HTTP_BIND 0.0.0.0:8080)"
  SERVER_HOSTNAME="$(setting SERVER_HOSTNAME "$(hostname -s 2>/dev/null || cat /etc/hostname 2>/dev/null || echo tonearm)")"
  EXTRA_ALLOWED_HOSTS="$(setting EXTRA_ALLOWED_HOSTS "")"
  TRUSTED_PROXIES="$(setting TRUSTED_PROXIES "")"
  ADMIN_TOKEN="$(setting ADMIN_TOKEN false)"
  LIDARR_URL="$(setting LIDARR_URL "")"
  CUEMIX_URL="$(setting CUEMIX_URL "")"
  if [[ -n "${GIVEN[PUBLIC_URL]:-}" && ( "${RECONFIGURE}" -eq 1 || ! -r "${CONF_FILE}" ) ]]; then
    add_host "$(host_of "${GIVEN[PUBLIC_URL]}")"
  fi
}

# host_of URL_OR_NAME : the Host name in it.
host_of() {
  local v="$1"
  v="${v#*://}"; v="${v%%/*}"
  if [[ "${v}" == \[*\]* ]]; then v="${v#[}"; v="${v%%]*}"; elif [[ "${v}" == *:* && "${v#*:}" != *:* ]]; then v="${v%%:*}"; fi
  printf '%s' "${v}"
}

add_host() {
  [[ -n "$1" ]] || return 0
  is_host_entry "$1" || die "not a host name or address: $1"
  [[ ",${EXTRA_ALLOWED_HOSTS}," == *",$1,"* ]] || EXTRA_ALLOWED_HOSTS="${EXTRA_ALLOWED_HOSTS:+${EXTRA_ALLOWED_HOSTS},}$1"
}

is_mpd_tcp() {
  local re='^(\[[0-9A-Fa-f:.]+\]|[A-Za-z0-9._-]+):[0-9]{1,5}$'
  [[ "$1" =~ ${re} ]]
}
is_socket_path() { [[ "$1" =~ ^/[A-Za-z0-9._/-]+$ ]]; }
is_stream_port() { [[ "$1" =~ ^[1-9][0-9]{3,4}$ ]] && (( $1 <= 65535 )); }

check_settings() {
  [[ "${MPD}" == "0" || "${MPD}" == "1" ]] || die "MPD must be 0 or 1 (got: ${MPD})"
  [[ "${MPD_OUTPUT}" =~ ^(alsa|httpd|null)$ ]] || die "MPD_OUTPUT must be alsa, httpd or null (got: ${MPD_OUTPUT})"
  is_stream_port "${MPD_HTTPD_PORT}" || die "MPD_HTTPD_PORT must be a port from 1000 to 65535 (got: ${MPD_HTTPD_PORT})"
  [[ "${MPD_ALSA_DEVICE}" =~ ^[A-Za-z0-9_:,.=-]{1,64}$ ]] || die "MPD_ALSA_DEVICE is not a plain ALSA device name, e.g. hw:0,0 (got: ${MPD_ALSA_DEVICE})"
  [[ "${MPD_RELEASE_CARD}" == "0" || "${MPD_RELEASE_CARD}" == "1" ]] || die "MPD_RELEASE_CARD must be 0 or 1 (got: ${MPD_RELEASE_CARD})"
  is_bind "${HTTP_BIND}" || die "HTTP_BIND must be host:port, e.g. 0.0.0.0:8080 (got: ${HTTP_BIND})"
  [[ "${HTTP_BIND##*:}" -ge 1024 ]] || die "the port must be 1024 or higher (the service has no privileges); put a reverse proxy in front for 80 or 443"
  [[ "${MPD}" != "1" || "${MPD_OUTPUT}" != "httpd" || "${MPD_HTTPD_PORT}" != "${HTTP_BIND##*:}" ]] \
    || die "the audio stream and the web interface cannot share port ${MPD_HTTPD_PORT}"
  is_hostname "${SERVER_HOSTNAME}" || die "SERVER_HOSTNAME is not a valid host name: ${SERVER_HOSTNAME}"
  [[ "${ADMIN_TOKEN}" == "true" || "${ADMIN_TOKEN}" == "false" ]] || die "ADMIN_TOKEN must be true or false (got: ${ADMIN_TOKEN})"
  [[ -z "${CUEMIX_URL}" ]] || is_cuemix_url "${CUEMIX_URL}" \
    || die "CUEMIX_URL must look like http://192.0.2.10:8080 (http only, no path; got: ${CUEMIX_URL})"
  [[ -z "${MPD_TCP}" ]] || is_mpd_tcp "${MPD_TCP}" || die "MPD_TCP must be host:port (got: ${MPD_TCP})"
  is_socket_path "${MPD_SOCKET}" || die "MPD_SOCKET must be an absolute path (got: ${MPD_SOCKET})"
  local item
  while IFS= read -r item; do
    is_host_entry "${item}" || die "EXTRA_ALLOWED_HOSTS: invalid entry: ${item}"
  done < <(split_list "${EXTRA_ALLOWED_HOSTS}")
  while IFS= read -r item; do
    is_proxy_entry "${item}" || die "TRUSTED_PROXIES: invalid address or network: ${item}"
  done < <(split_list "${TRUSTED_PROXIES}")
  local tidy
  tidy="$("$(tool)" setup folder "${MUSIC_DIR}")" || die "the music folder ${MUSIC_DIR} cannot be used"
  MUSIC_DIR="${tidy}"
}

# --- The music folder -------------------------------------------------------------------------

# probe USER : what USER finds in the music folder; fails when it cannot read it.
probe() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    "${BINARY_SRC}" setup probe "${MUSIC_DIR}"
  else
    runuser -u "$1" -- "${BIN}" setup probe "${MUSIC_DIR}"
  fi
}

# Lets USER into the folder with ACLs: search on the folders above it, read inside (and write
# for the service, which saves covers). The owner and the groups of the files stay as they are.
grant_access() {
  local user="$1" perms="rX" dir
  [[ "${user}" != "${SERVICE_USER}" ]] || perms="rwX"
  have setfacl || run install_packages acl
  dir="$(dirname -- "${MUSIC_DIR}")"
  while [[ "${dir}" != "/" ]]; do
    run setfacl -m "u:${user}:x" -- "${dir}"
    dir="$(dirname -- "${dir}")"
  done
  run setfacl -R -m "u:${user}:${perms}" -- "${MUSIC_DIR}"
  run setfacl -R -d -m "u:${user}:${perms}" -- "${MUSIC_DIR}"
  did "gave ${user} access to ${MUSIC_DIR}" "give ${user} access to ${MUSIC_DIR}"
}

ask_music_dir() {
  local answer report tidy
  tell ""
  tell "1. Where is your music? Full path of the folder."
  while true; do
    answer="$(ask "   Music folder" "${MUSIC_DIR}")"
    if ! tidy="$("$(tool)" setup folder "${answer}" 2>&3)"; then continue; fi
    MUSIC_DIR="${tidy}"
    if [[ ! -d "${MUSIC_DIR}" ]]; then
      if yes_no "   ${MUSIC_DIR} does not exist. Create it" n; then
        run install -d -m 2775 -o "${SERVICE_USER}" -g "${SERVICE_USER}" -- "${MUSIC_DIR}"
      else
        yes_no "   Use it anyway (mount your music there later)" n && return 0
        continue
      fi
    fi
    ensure_music_group
    if report="$(probe "${SERVICE_USER}" 2>&1)"; then
      tell "   ${report//$'\n'/$'\n'   }"
      [[ "${report}" != "0 audio files"* ]] || yes_no "   Use this folder anyway" y || continue
      if [[ "${report}" == *"Read only"* ]] \
        && yes_no "   Let Tonearm save covers and tag changes there (adds ACLs, owners stay)" n; then
        grant_access "${SERVICE_USER}"
      fi
      return 0
    fi
    tell "   ${report}"
    if yes_no "   Give the Tonearm services access to it (adds ACLs, owners stay)" y; then
      GRANT_ACL=1
      grant_access "${SERVICE_USER}"
      if report="$(probe "${SERVICE_USER}" 2>&1)"; then
        tell "   ${report//$'\n'/$'\n'   }"
        return 0
      fi
      tell "   ${report}"
    fi
    yes_no "   Choose another folder" y || return 0
  done
}

# Playback devices as "hw:0,0<TAB>name".
sound_devices() {
  [[ -r /proc/asound/pcm && -e /dev/snd ]] || return 0
  sed -n 's/^\([0-9]\{2\}\)-\([0-9]\{2\}\): \([^:]*\) :.*playback.*/\1 \2 \3/p' /proc/asound/pcm \
    | while read -r card dev name; do printf 'hw:%d,%d\t%s\n' "$((10#${card}))" "$((10#${dev}))" "${name% }"; done
}

ask_player() {
  tell ""
  tell "2. The player. Tonearm plays through MPD."
  tell "   1) Install and set up MPD here (recommended)"
  tell "   2) Use an MPD that already runs"
  local choice
  choice="$(ask "   Choice" "$([[ "${MPD}" == "1" ]] && echo 1 || echo 2)")"
  if [[ "${choice}" == "2" ]]; then
    MPD=0
    [[ "${MPD_SOCKET}" != "${MPD_OWN_SOCKET}" ]] || MPD_SOCKET=/run/mpd/socket
    local where
    while true; do
      where="$(ask "   Its unix socket, or host:port" "${MPD_TCP:-${MPD_SOCKET}}")"
      if is_socket_path "${where}"; then MPD_SOCKET="${where}"; MPD_TCP=""; break; fi
      if is_mpd_tcp "${where}"; then MPD_TCP="${where}"; break; fi
      tell "   Type a path such as /run/mpd/socket, or an address such as 192.0.2.30:6600."
    done
    local pw
    pw="$(ask_secret "   Its password (hidden; Enter: none, or keep the saved one)")"
    [[ -z "${pw}" ]] || MPD_PASSWORD="${pw}"
    tell "   Point its music_directory at ${MUSIC_DIR}."
    return 0
  fi
  MPD=1

  tell ""
  tell "3. Where should the sound go?"
  local -a ids=() labels=()
  local id name
  while IFS=$'\t' read -r id name; do
    ids+=("${id}")
    labels+=("Sound card: ${name} (${id})")
  done < <(sound_devices)
  ids+=(httpd null)
  labels+=("Stream over the network (MP3 over HTTP)" "Nowhere (no sound, for trying things)")
  local i default=""
  for i in "${!ids[@]}"; do
    tell "   $((i + 1))) ${labels[i]}"
    case "${MPD_OUTPUT}" in
      alsa) [[ "${ids[i]}" != "${MPD_ALSA_DEVICE}" ]] || default=$((i + 1)) ;;
      *) [[ "${ids[i]}" != "${MPD_OUTPUT}" ]] || default=$((i + 1)) ;;
    esac
  done
  [[ -n "${default}" ]] || default=1
  while true; do
    choice="$(ask "   Choice" "${default}")"
    [[ "${choice}" =~ ^[0-9]+$ ]] && (( choice >= 1 && choice <= ${#ids[@]} )) && break
  done
  case "${ids[choice - 1]}" in
    httpd)
      MPD_OUTPUT=httpd
      local stream
      while true; do
        stream="$(ask "   Stream port (1000 to 65535)" "${MPD_HTTPD_PORT}")"
        is_stream_port "${stream}" && break
      done
      MPD_HTTPD_PORT="${stream}"
      ;;
    null) MPD_OUTPUT=null ;;
    *) MPD_OUTPUT=alsa; MPD_ALSA_DEVICE="${ids[choice - 1]}" ;;
  esac
}

ask_web() {
  tell ""
  local port host="${HTTP_BIND%:*}"
  while true; do
    port="$(ask "4. Port of the web interface (1024 or higher)" "${HTTP_BIND##*:}")"
    if is_port "${port}" && (( port >= 1024 )); then
      [[ "${MPD}" == "1" && "${MPD_OUTPUT}" == "httpd" && "${port}" == "${MPD_HTTPD_PORT}" ]] || break
      tell "   The audio stream uses that port."
    fi
  done
  HTTP_BIND="${host}:${port}"
  tell ""
  tell "5. What will you type in the browser? This machine's IP address and ${SERVER_HOSTNAME}.local"
  tell "   always work. Add any other name or URL (Enter: none, comma separated)."
  local answer item bad
  while true; do
    answer="$(ask "   Addresses" "${EXTRA_ALLOWED_HOSTS}")"
    [[ "${answer}" != "-" ]] || answer=""
    bad=""
    while IFS= read -r item; do
      is_host_entry "$(host_of "${item}")" || bad="${item}"
    done < <(split_list "${answer}")
    [[ -n "${bad}" ]] || break
    tell "   Not a host name or address: ${bad}"
  done
  EXTRA_ALLOWED_HOSTS=""
  while IFS= read -r item; do
    add_host "$(host_of "${item}")"
  done < <(split_list "${answer}")
}

# ask_optional VAR LABEL CHECK : "-" clears, Enter keeps.
ask_optional() {
  local -n ref="$1"
  local answer
  while true; do
    answer="$(ask "$2" "${ref}")"
    if [[ "${answer}" == "-" ]]; then ref=""; return 0; fi
    if [[ -z "${answer}" ]] || "$3" "${answer}"; then ref="${answer}"; return 0; fi
    tell "   That does not look right."
  done
}

is_proxy_list() { local i; while IFS= read -r i; do is_proxy_entry "${i}" || return 1; done < <(split_list "$1"); }
is_http_url() { [[ "$1" =~ ^https?://[^[:space:]]+$ ]]; }

# has_secret NAME : saved already.
has_secret() { [[ "${DRY_RUN}" -eq 0 && -d "${STATE_DIR}" && -x "${BIN}" ]] && as_service has-secret "$1" >/dev/null 2>&1; }

# ask_key VAR SECRET LABEL
ask_key() {
  local -n ref="$1"
  local hint="Enter: skip" answer
  if has_secret "$2"; then hint="set; Enter: keep"; fi
  answer="$(ask_secret "$3 (hidden; ${hint})")"
  [[ -z "${answer}" ]] || ref="${answer}"
}

ask_extras() {
  tell ""
  tell "Optional. Enter skips (or keeps); - clears. All of it can be changed later."
  ask_optional TRUSTED_PROXIES "6. Reverse proxy address, if one is in front" is_proxy_list
  if yes_no "7. Require pairing a device before it may change settings" "$([[ "${ADMIN_TOKEN}" == true ]] && echo y || echo n)"; then
    ADMIN_TOKEN=true
  else
    ADMIN_TOKEN=false
  fi
  ask_optional LIDARR_URL "8. Lidarr address, e.g. http://192.0.2.20:8686" is_http_url
  [[ -z "${LIDARR_URL}" ]] || ask_key LIDARR_API_KEY lidarr_api_key "   Lidarr API key"
  ask_optional CUEMIX_URL "9. cuemix-web address (room volume)" is_cuemix_url
  tell "10. Extra cover sources"
  ask_key FANART_KEY covers_fanart_tv "   fanart.tv key"
  ask_key DISCOGS_TOKEN covers_discogs "   Discogs token"
  ask_key LASTFM_KEY covers_lastfm "   Last.fm key"
}

ask_all() {
  [[ "${INTERACTIVE}" -eq 1 ]] || return 0
  tell ""
  if [[ -r "${CONF_FILE}" && "${FORCE_CONFIG}" -eq 0 ]]; then
    tell "Tonearm is configured. Enter keeps the value shown in brackets."
  else
    tell "A few questions, the required ones first. Enter takes the value in brackets."
  fi
  ask_music_dir
  ask_player
  ask_web
  ask_extras
}

# --- Installing -------------------------------------------------------------------------------

preflight() {
  log_step "Preflight"
  [[ -f "${UNIT_SRC}" ]] || die "missing ${UNIT_SRC} (run from a repository checkout)"
  [[ -f "${CONFIG_EXAMPLE}" ]] || die "missing ${CONFIG_EXAMPLE} (run from a repository checkout)"
  [[ -f "${BINARY_SRC}" ]] || die "binary not found: ${BINARY_SRC}"
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    [[ "$(id -u)" -eq 0 ]] || die "this script must run as root (try: sudo $0 ...)"
    [[ -d /run/systemd/system ]] || die "systemd is not running on this machine; Tonearm is installed as a systemd service"
  fi
  log_info "binary: ${BINARY_SRC}"
}

ensure_packages() {
  log_step "Packages"
  # curl is used by the health check below.
  if have curl; then
    log_info "packages present: curl"
    return 0
  fi
  run install_packages curl ca-certificates
}

ensure_mpd_package() {
  [[ "${MPD}" -eq 1 ]] || return 0
  local -a wanted=()
  have mpd || wanted+=(mpd)
  # amixer finds the card's volume control; without it MPD scales the sound itself.
  [[ "${MPD_OUTPUT}" != "alsa" || -n "${CUEMIX_URL}" ]] || have amixer || wanted+=(alsa-utils)
  if [[ ${#wanted[@]} -eq 0 ]]; then
    log_info "mpd is installed"
    return 0
  fi
  run install_packages "${wanted[@]}"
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

# set_config FILE SECTION KEY RAW : on a fresh config always; on a kept one only when the value
# differs from what is installed, so an untouched answer leaves the file byte for byte.
set_config() {
  local file="$1" section="$2" key="$3" value="$4" old
  old="$(toml_get "${file}" "${section}" "${key}")"
  case "${value}" in
    \[*) [[ "$(untoml_list "${old}")" != "$(untoml_list "${value}")" ]] || return 0 ;;
    *) [[ "${old}" != "${value}" ]] || return 0 ;;
  esac
  toml_put "${file}" "${section}" "${key}" "${value}"
}

install_config() {
  log_step "Configuration"
  run install -d -m 0750 -o root -g "${SERVICE_USER}" "${CONF_DIR}"
  local tmp fresh=0 forward=false hosts
  tmp="$(mktemp "${TMPDIR:-/tmp}/tonearm-config.XXXXXX")"
  if [[ -e "${CONF_FILE}" && "${FORCE_CONFIG}" -eq 0 ]]; then
    cat -- "${CONF_FILE}" >"${tmp}"
  else
    fresh=1
    tr -d '\r' <"${CONFIG_EXAMPLE}" >"${tmp}"
  fi

  [[ -z "${TRUSTED_PROXIES//[[:space:],]/}" ]] || forward=true
  if [[ "${fresh}" -eq 1 ]]; then
    hosts="$(build_allowed_hosts | toml_list)"
  else
    hosts="$(split_list "${EXTRA_ALLOWED_HOSTS}" | toml_list)"
  fi
  set_config "${tmp}" web bind "\"${HTTP_BIND}\""
  set_config "${tmp}" web hostname "\"${SERVER_HOSTNAME}\""
  set_config "${tmp}" web allowed_hosts "${hosts}"
  if [[ "${fresh}" -eq 1 || "$(untoml_list "$(toml_get "${tmp}" web trusted_proxies)")" != "${TRUSTED_PROXIES// /}" ]]; then
    set_config "${tmp}" web trust_forwarded_headers "${forward}"
    set_config "${tmp}" web trusted_proxies "$(split_list "${TRUSTED_PROXIES}" | toml_list)"
  fi
  set_config "${tmp}" web admin_token "${ADMIN_TOKEN}"
  [[ "$(unquote "$(toml_get "${tmp}" library music_root)")" == "${MUSIC_DIR}" ]] \
    || "$(tool)" setup set-folder "${tmp}" "${MUSIC_DIR}"
  if [[ "${MPD}" -eq 1 ]]; then
    set_config "${tmp}" mpd socket "\"${MPD_OWN_SOCKET}\""
    sed -i '/^tcp = /d' "${tmp}"
  else
    set_config "${tmp}" mpd socket "\"${MPD_SOCKET}\""
    if [[ -n "${MPD_TCP}" ]]; then
      set_config "${tmp}" mpd tcp "\"${MPD_TCP}\""
    else
      sed -i '/^tcp = /d' "${tmp}"
    fi
  fi
  [[ "${fresh}" -eq 0 || -z "${CUEMIX_URL}" ]] || enable_room "${tmp}" "${CUEMIX_URL}"

  if [[ -e "${CONF_FILE}" ]] && cmp -s -- "${tmp}" "${CONF_FILE}"; then
    log_info "unchanged: ${CONF_FILE}"
  elif [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would write ${CONF_FILE}, root:${SERVICE_USER} 0640, with:"
    grep -E '^(bind|hostname|allowed_hosts|trust_forwarded_headers|trusted_proxies|admin_token|music_root|cuemix_url|socket|tcp) = ' "${tmp}" | sed 's/^/    /'
  else
    [[ ! -e "${CONF_FILE}" ]] || cp -p -- "${CONF_FILE}" "${CONF_FILE}.bak-$(date +%Y%m%d%H%M%S)"
    # root owns it, the service group reads it: the service cannot rewrite its own config.
    install -m 0640 -o root -g "${SERVICE_USER}" -- "${tmp}" "${CONF_FILE}"
    log_info "wrote ${CONF_FILE}"
  fi
  rm -f -- "${tmp}"
}

# save_secret NAME VALUE : through stdin, never on a command line. A saved one is replaced
# only when it was typed at the prompt or with --reconfigure.
save_secret() {
  local name="$1" value="$2"
  [[ -n "${value}" ]] || return 0
  if [[ "${DRY_RUN}" -eq 1 ]]; then log_info "would save the secret ${name}"; return 0; fi
  if [[ "${INTERACTIVE}" -eq 0 && "${RECONFIGURE}" -eq 0 ]] && has_secret "${name}"; then
    log_info "keeping the saved ${name}"
    return 0
  fi
  as_service set-secret "${name}" <<<"${value}" || die "could not save ${name}"
  log_info "saved ${name}"
}

# save_setting KEY VALUE : a setting the interface can change later.
save_setting() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then log_info "would save ${1}"; return 0; fi
  as_service set "$1" "$2" || log_warn "${1} was not saved: set it in Settings"
}

# Integrations: stored where Settings stores them, so they stay editable there.
seed_settings() {
  log_step "Integrations"
  run install -d -m 0700 -o "${SERVICE_USER}" -g "${SERVICE_USER}" "${STATE_DIR}"
  [[ "${LIDARR_URL}" == "${CURRENT[LIDARR_URL]:-}" ]] || save_setting lidarr.url "${LIDARR_URL}"
  # A fresh install has the room address in config.toml; a later change is saved over it.
  [[ -z "${CURRENT[MUSIC_DIR]:-}" || "${CUEMIX_URL}" == "${CURRENT[CUEMIX_URL]:-}" ]] \
    || save_setting room.cuemix_url "${CUEMIX_URL}"
  save_secret lidarr_api_key "${LIDARR_API_KEY:-}"
  save_secret covers_fanart_tv "${FANART_KEY:-}"
  save_secret covers_discogs "${DISCOGS_TOKEN:-}"
  save_secret covers_lastfm "${LASTFM_KEY:-}"
  [[ "${MPD}" -eq 1 ]] || save_secret mpd_password "${MPD_PASSWORD:-}"
}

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

# The group of the music files: MUSIC_GID, else the group of the folder, else a new one.
# `tonearm` joins it to write (covers, downloads), `mpd` joins it to read; MPD's unit makes
# the folder read-only for MPD on top of that. A person's own group (a folder in /home) is
# never joined: it would open far more than the music (ACLs do that job there).
MUSIC_GROUP=""
ensure_music_group() {
  log_step "Music group"
  local gid="${MUSIC_GID}" name=""
  if [[ -z "${gid}" && -d "${MUSIC_DIR}" && "${MUSIC_DIR}" != /home/* ]]; then
    gid="$(stat -c %g -- "${MUSIC_DIR}" 2>/dev/null || true)"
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
  [[ "${MUSIC_GROUP}" == "${SERVICE_USER}" ]] || run usermod -aG "${MUSIC_GROUP}" "${SERVICE_USER}"
}

# Once MPD is there: it joins the music group, and gets the same ACLs when those were needed.
mpd_access() {
  [[ "${MPD}" -eq 1 ]] || return 0
  run usermod -aG "${MUSIC_GROUP},audio" mpd
  [[ "${GRANT_ACL}" -eq 0 ]] || grant_access mpd
}

# Says what each service user finds, and what to do when one cannot read the folder.
check_music() {
  log_step "Music folder"
  if [[ ! -d "${MUSIC_DIR}" ]]; then
    log_warn "${MUSIC_DIR} does not exist: mount or copy your music there, then press Test in Settings > Library"
    return 0
  fi
  [[ "${DRY_RUN}" -eq 0 ]] || { log_info "would check ${MUSIC_DIR}"; return 0; }
  local -a users=("${SERVICE_USER}")
  [[ "${MPD}" -eq 0 ]] || users+=(mpd)
  local user report
  for user in "${users[@]}"; do
    report="$(probe "${user}" 2>&1)" || true
    if [[ "${GRANT_ACCESS}" == "1" && ( "${report}" == *"Can't read"* \
      || ( "${user}" == "${SERVICE_USER}" && "${report}" == *"Read only"* ) ) ]]; then
      grant_access "${user}"
      report="$(probe "${user}" 2>&1)" || true
    fi
    # MPD only reads, by design.
    [[ "${user}" == "${SERVICE_USER}" ]] || report="${report%$'\n'Read only*}"
    log_info "${user}: ${report//$'\n'/; }"
    [[ "${report}" != *"Can't read"* ]] \
      || log_warn "give ${user} access, then re-run: sudo GRANT_ACCESS=1 tonearm-install --yes"
  done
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
  local password="$1" spec="null"
  local -a flags=()
  printf '# Written by Tonearm'"'"'s installer. Settings (or a re-run of the installer) changes the\n'
  printf '# folder and the output; other edits are lost on a re-run.\n'
  printf '# Tonearm talks to MPD over the socket below; the password comes from\n'
  printf '# %s (a systemd credential for the service).\n\n' "${MPD_PASSWORD_FILE}"
  printf 'music_directory       "%s"\n' "${MUSIC_DIR}"
  printf 'playlist_directory    "%s/playlists"\n' "${MPD_STATE_DIR}"
  printf 'db_file               "%s/tag_cache"\n' "${MPD_STATE_DIR}"
  printf 'state_file            "%s/state"\n' "${MPD_STATE_DIR}"
  printf 'sticker_file          "%s/sticker.sql"\n\n' "${MPD_STATE_DIR}"
  printf '# The socket is the only way in; no TCP port. Its directory (%s) belongs to the\n' "${MPD_OWN_SOCKET%/*}"
  printf '# group tonearm and is closed to everybody else.\n'
  printf 'bind_to_address       "%s"\n' "${MPD_OWN_SOCKET}"
  printf 'password              "%s@read,add,control,admin"\n\n' "${password}"
  printf '# The library is scanned on request, never behind your back.\n'
  printf 'auto_update           "no"\n'
  printf '# After a restart the queue comes back, paused instead of starting to play.\n'
  printf 'restore_paused        "yes"\n\n'
  printf 'decoder {\n  plugin "ffmpeg"\n  enabled "yes"\n}\n\n'
  [[ "${MPD_RELEASE_CARD}" -eq 1 ]] || flags+=(--keep-card)
  # Without cuemix-web the player turns the volume itself.
  [[ -n "${CUEMIX_URL}" ]] || flags+=(--volume)
  case "${MPD_OUTPUT}" in
    alsa) spec="alsa:${MPD_ALSA_DEVICE}" ;;
    httpd) spec="httpd:${MPD_HTTPD_PORT}" ;;
  esac
  "$(tool)" setup render-output "${spec}" "${flags[@]}"
}

# The systemd drop-in for Debian's mpd.service.
render_mpd_dropin() {
  cat <<EOF
# Written by Tonearm's installer. Hardens MPD and puts its socket where Tonearm can reach it.
[Service]
# The socket lives in ${MPD_OWN_SOCKET%/*} (0750, group tonearm). Debian's own mpd.socket is
# masked: MPD listens on this one socket and nowhere else.
# MPD starts as its own user: with no capabilities, a root MPD could not even write
# its state directory (mpd:audio 0750). Its supplementary groups (audio, music) still apply.
User=mpd
Group=${SERVICE_USER}
RuntimeDirectory=${MPD_RUNDIR}
RuntimeDirectoryMode=0750

# Read-only everywhere except MPD's own database and state (zz-library.conf keeps the music
# read-only too).
ProtectSystem=strict
ReadWritePaths=${MPD_STATE_DIR}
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

# The drop-in that gives the Tonearm service the MPD password.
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
EOF
}

# The music folder in the units' sandboxes; Settings rewrites the same files.
install_folder_dropins() {
  local tmp
  tmp="$(mktemp -d "${TMPDIR:-/tmp}/tonearm-dropin.XXXXXX")"
  run install -d -m 0755 "${UNIT_DROPIN_DIR}"
  "$(tool)" setup dropin tonearm "${MUSIC_DIR}" >"${tmp}/tonearm.conf"
  put_file "${tmp}/tonearm.conf" "${UNIT_DROPIN_DIR}/20-library.conf" 0644 root:root || true
  if [[ "${MPD}" -eq 1 ]]; then
    run install -d -m 0755 "${MPD_DROPIN_DIR}"
    "$(tool)" setup dropin mpd "${MUSIC_DIR}" >"${tmp}/mpd.conf"
    if put_file "${tmp}/mpd.conf" "${MPD_DROPIN_DIR}/zz-library.conf" 0644 root:root; then MPD_CHANGED=1; fi
  fi
  rm -rf -- "${tmp}"
}

# Switching to an MPD of one's own: Tonearm's configuration of this one goes, Debian's comes
# back, and Settings no longer treats it as Tonearm's to change.
release_mpd() {
  [[ -r "${MPD_CONF}" ]] && grep -q '^# Written by Tonearm' "${MPD_CONF}" || return 0
  if [[ -e "${MPD_CONF}.dpkg-orig-tonearm" ]]; then
    run mv -f -- "${MPD_CONF}.dpkg-orig-tonearm" "${MPD_CONF}"
  else
    run mv -f -- "${MPD_CONF}" "${MPD_CONF}.tonearm-removed"
  fi
  run rm -f -- "${MPD_DROPIN_DIR}/tonearm.conf" "${MPD_DROPIN_DIR}/zz-library.conf"
  run systemctl unmask mpd.socket
  run systemctl daemon-reload
  run systemctl try-restart mpd.service || log_warn "mpd did not restart with its own configuration (journalctl -u mpd)"
  did "gave MPD back its own configuration" "give MPD back its own configuration"
}

install_mpd() {
  if [[ "${MPD}" -eq 0 ]]; then
    log_step "MPD"
    log_info "using your own MPD ($([[ -n "${MPD_TCP}" ]] && echo "${MPD_TCP}" || echo "${MPD_SOCKET}")); its music_directory should be ${MUSIC_DIR}"
    [[ ! -e "${UNIT_DROPIN_DIR}/10-mpd.conf" ]] || run rm -f -- "${UNIT_DROPIN_DIR}/10-mpd.conf"
    release_mpd
    install_folder_dropins
    run systemctl daemon-reload
    return 0
  fi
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
  install_folder_dropins

  # The database, playlists and state: MPD's own, never inside the music share.
  run install -d -m 0750 -o mpd -g audio "${MPD_STATE_DIR}" "${MPD_STATE_DIR}/playlists"
  # Debian's socket activation would open /run/mpd/socket (and a TCP port in some setups).
  if [[ "$(systemctl is-enabled mpd.socket 2>/dev/null || true)" != "masked" ]]; then
    run systemctl disable --now mpd.socket || true   # the unit may not exist
    run systemctl mask mpd.socket
  fi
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
      [[ -S "${MPD_OWN_SOCKET}" ]] && { log_info "MPD is listening on ${MPD_OWN_SOCKET}"; return 0; }
      sleep 1
    done
    log_err "MPD did not open ${MPD_OWN_SOCKET}; the last journal lines:"
    journalctl -u mpd.service -n 25 --no-pager >&2 || true
    die "MPD did not start (systemctl status mpd; journalctl -u mpd)"
  fi
}

# The root helpers: the service writes a request file in its state directory, a path unit
# starts the matching oneshot service (`tonearm update-apply`, `tonearm host-apply`). The
# release key goes to /etc/tonearm, where the binary looks for it while its own compiled-in
# key is the placeholder.
install_helpers() {
  log_step "Helpers (updates, and Settings changes)"
  local unit changed=0
  for unit in "${HELPER_UNITS[@]}"; do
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
  run systemctl enable --now tonearm-update.path tonearm-host.path
}

# Runs the helpers once without a request: they write their status files, so the interface
# knows they are there. The state directory exists once the service has started.
init_helpers() {
  run systemctl start tonearm-update.service \
    || log_warn "the updater helper did not run (journalctl -u tonearm-update); installing from the interface will say so"
  run systemctl start tonearm-host.service \
    || log_warn "the settings helper did not run (journalctl -u tonearm-host); the folder and output cannot be changed from the interface"
}

# A copy of this installer on the machine, so it can be run again: sudo tonearm-install
install_installer() {
  log_step "Installer"
  local f
  run install -d -m 0755 "${INSTALLER_DIR}" "${INSTALLER_DIR}/deploy" "${INSTALLER_DIR}/deploy/lib"
  for f in linux-setup.sh lib/common.sh tonearm.service minisign.pub "${HELPER_UNITS[@]}"; do
    [[ -f "${SCRIPT_DIR}/${f}" ]] || continue
    install_if_changed "${SCRIPT_DIR}/${f}" "${INSTALLER_DIR}/deploy/${f}" "$([[ "${f}" == linux-setup.sh ]] && echo 0755 || echo 0644)" || true
  done
  install_if_changed "${CONFIG_EXAMPLE}" "${INSTALLER_DIR}/config.example.toml" 0644 || true
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would write ${INSTALLER_CMD}"
  else
    printf '#!/bin/sh\nexec %s/deploy/linux-setup.sh "$@"\n' "${INSTALLER_DIR}" >"${INSTALLER_CMD}"
    chmod 0755 "${INSTALLER_CMD}"
  fi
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

check_player() {
  local _
  for _ in $(seq 1 10); do
    [[ "$(curl -fsS --max-time 2 "$1" 2>/dev/null)" != *'"mpd_connected":false'* ]] && return 0
    sleep 1
  done
  log_warn "Tonearm runs but cannot reach MPD: check its address and password (journalctl -u tonearm)"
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
      check_player "${url}"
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
  printf '\nMusic folder: %s. Change it, the audio output and the integrations in Settings.\n' "${MUSIC_DIR}"
  printf 'Everything else: sudo tonearm-install. Upgrade: sudo tonearm-install --upgrade.\n'
  if [[ "${ADMIN_TOKEN}" == "true" ]]; then
    printf '\nAdmin token is ON. Print the pairing link (the token is never logged) with:\n'
    printf '  runuser -u %s -- %s --config %s --pair-link\n' "${SERVICE_USER}" "${BIN}" "${CONF_FILE}"
    printf 'Open it once on each device that may use admin actions; swap the host in the link for the address above if .local does not resolve (keep the #pair=... part).\n'
  else
    printf '\nAdmin token is OFF: every device on the network may use admin actions. To require pairing, run sudo tonearm-install.\n'
  fi
  printf '\nLogs: journalctl -u tonearm -f     Hardening: systemd-analyze security tonearm\n'
}

upgrade() {
  [[ -f "${UNIT_DST}" || "${DRY_RUN}" -eq 1 ]] || die "--upgrade needs an installed Tonearm; run without it first"
  HTTP_BIND="$(unquote "$(toml_get "${CONF_FILE}" web bind)")"
  HTTP_BIND="${HTTP_BIND:-0.0.0.0:8080}"
  install_binary
  install_helpers
  install_installer
  run systemctl restart tonearm.service
  wait_for_health
  init_helpers
}

main() {
  parse_args "$@"
  if [[ -z "${BINARY_SRC}" ]]; then
    # The installed copy changes settings with the installed binary; an upgrade, a version
    # or a first install downloads a release.
    if [[ -z "${RELEASE_VERSION}" && "${BINARY_ONLY}" -eq 0 && -x "${BIN}" ]] && have_files; then
      BINARY_SRC="${BIN}"
    else
      fetch_and_run
    fi
  elif ! have_files; then
    fail "--binary needs the installer's files: run deploy/linux-setup.sh from a checkout"
  fi
  # shellcheck source-path=SCRIPTDIR source=lib/common.sh
  source "${SCRIPT_DIR}/lib/common.sh"
  preflight
  if [[ "${BINARY_ONLY}" -eq 1 ]]; then
    upgrade
    return 0
  fi
  load_given
  ensure_packages
  ensure_user
  install_binary
  load_current
  resolve_settings
  open_terminal
  ask_all
  check_settings
  ensure_mpd_package
  ensure_music_group
  mpd_access
  install_unit
  install_config
  seed_settings
  install_mpd
  install_helpers
  install_installer
  start_mpd
  check_music
  start_service
  wait_for_health
  init_helpers
  print_summary
}

main "$@"
