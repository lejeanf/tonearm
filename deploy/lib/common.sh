# shellcheck shell=bash
# Shared by deploy/linux-setup.sh and deploy/proxmox-setup.sh (sourced; both run from a
# repository checkout). Adapted from cuemix-web, same author.
#
# The sourcing script defines DRY_RUN (0 or 1) and WORKDIR (a temp directory it created, or
# empty) before using run() or exiting.

if [[ -t 1 && -z "${NO_COLOR:-}" ]]; then
  C_RED=$'\033[31m'; C_GREEN=$'\033[32m'; C_YELLOW=$'\033[33m'
  C_BOLD=$'\033[1m'; C_RESET=$'\033[0m'
else
  C_RED=""; C_GREEN=""; C_YELLOW=""; C_BOLD=""; C_RESET=""
fi

log_info() { printf '%s[info]%s  %s\n' "${C_GREEN}" "${C_RESET}" "$*"; }
log_warn() { printf '%s[warn]%s  %s\n' "${C_YELLOW}" "${C_RESET}" "$*" >&2; }
log_err()  { printf '%s[error]%s %s\n' "${C_RED}" "${C_RESET}" "$*" >&2; }
log_step() { printf '\n%s==> %s%s\n' "${C_BOLD}" "$*" "${C_RESET}"; }
die()      { log_err "$*"; exit 1; }

# did PAST WOULD : report a finished action; under --dry-run say what would happen instead,
# so a rehearsal never claims something was changed.
did() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then log_info "would ${2}"; else log_info "${1}"; fi
}

# run CMD... : execute, or only print the command under --dry-run.
run() {
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    printf '%s[dry-run]%s %s\n' "${C_YELLOW}" "${C_RESET}" "$*"
    return 0
  fi
  "$@"
}

cleanup() {
  # Capture the exit status first and re-exit with it: bash otherwise lets the last trap
  # command decide the script's exit status.
  local rc=$?
  if [[ -n "${WORKDIR}" && -d "${WORKDIR}" ]]; then
    rm -rf -- "${WORKDIR}"
  fi
  exit "${rc}"
}
trap cleanup EXIT

# install_if_changed SRC DST MODE : install unless DST already has the same content.
# Returns 1 when nothing changed.
install_if_changed() {
  local src="$1" dst="$2" mode="$3"
  if [[ -f "${dst}" ]] && cmp -s -- "${src}" "${dst}"; then
    log_info "unchanged: ${dst}"
    return 1
  fi
  run install -m "${mode}" -- "${src}" "${dst}"
  did "installed: ${dst}" "install ${dst}"
  return 0
}

# Validators: every value that ends up in a config file or a command line is checked first,
# so none of them can carry quotes, spaces or shell syntax.
is_ipv4() { [[ "$1" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]]; }
is_ipv4_cidr() { [[ "$1" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}/([0-9]|[12][0-9]|3[0-2])$ ]]; }
is_hostname() { is_dns_label "$1"; }
# A DNS name or an IP address, optionally with a leading "*." wildcard.
is_host_entry() { [[ "$1" =~ ^[A-Za-z0-9*][A-Za-z0-9.:*_-]{0,252}$ ]]; }
is_port() { [[ "$1" =~ ^[0-9]{1,5}$ ]] && (( 10#$1 >= 1 && 10#$1 <= 65535 )); }
# host:port, host being an IPv4 address or a bracketed IPv6 address.
is_bind() {
  local host port
  [[ "$1" =~ ^(.+):([0-9]+)$ ]] || return 1
  host="${BASH_REMATCH[1]}"; port="${BASH_REMATCH[2]}"
  is_port "${port}" || return 1
  is_ipv4 "${host}" || [[ "${host}" =~ ^\[[0-9A-Fa-f:.]+\]$ ]]
}
# One DNS label, as the server checks it: 1 to 63 letters, digits or inner hyphens.
is_dns_label() { [[ "$1" =~ ^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?$ ]]; }
# A bracket-less IPv6 literal: hex groups of at most 4 digits, "::" at most once, at most 8
# groups. (Embedded IPv4 forms are not accepted here; the installer errs on the strict side.)
is_ipv6() {
  local v="$1" rest group n=0
  [[ "${v}" =~ ^[0-9A-Fa-f:]+$ && "${v}" == *:* && "${v}" != *:::* ]] || return 1
  [[ "${v}" != *::*::* ]] || return 1
  rest="${v//::/:}"
  rest="${rest#:}"; rest="${rest%:}"
  while IFS= read -r group; do
    [[ "${group}" =~ ^[0-9A-Fa-f]{1,4}$ ]] || return 1
    n=$((n + 1))
  done < <(tr ':' '
' <<<"${rest}")
  if [[ "${v}" == *::* ]]; then (( n <= 7 )); else (( n == 8 )); fi
}
# The cuemix-web address: http://host[:port], nothing else (matches the server's own check:
# every host label valid, or a bracketed IPv6 address).
is_cuemix_url() {
  local rest host port label
  [[ "$1" =~ ^[Hh][Tt][Tt][Pp]://(.+)$ ]] || return 1
  rest="${BASH_REMATCH[1]}"
  rest="${rest%/}"
  if [[ "${rest}" =~ ^\[([^]]*)\](:([0-9]{1,5}))?$ ]]; then
    is_ipv6 "${BASH_REMATCH[1]}" || return 1
    port="${BASH_REMATCH[3]:-}"
  elif [[ "${rest}" =~ ^([^]:/?#@[]+)(:([0-9]{1,5}))?$ ]]; then
    host="${BASH_REMATCH[1]}"; port="${BASH_REMATCH[3]:-}"
    [[ ${#host} -le 253 ]] || return 1
    while IFS= read -r label; do
      is_dns_label "${label}" || return 1
    done < <(tr '.' '
' <<<"${host}")
    [[ "${host}" != *. && "${host}" != .* ]] || return 1
  else
    return 1
  fi
  [[ -z "${port}" ]] || is_port "${port}"
}
is_proxy_entry() { [[ "$1" =~ ^[0-9A-Fa-f.:]+(/[0-9]{1,3})?$ ]]; }
# A whole number from 1 to 65534: an id that exists inside a container (65535 is "nobody").
is_id() { [[ "$1" =~ ^[1-9][0-9]{0,4}$ ]] && (( 10#$1 <= 65534 )); }
# An absolute path of plain characters (it goes into lxc.mount.entry and systemd files).
is_abs_path() { [[ "$1" =~ ^/[A-Za-z0-9._/-]*$ && "$1" != *..* && "$1" != "/" ]]; }
have() { command -v "$1" >/dev/null 2>&1; }
is_stream_port() { [[ "$1" =~ ^[1-9][0-9]{3,4}$ ]] && (( $1 <= 65535 )); }
validate_app_settings() {
  [[ -z "${MPD_HTTPD_PORT}" ]] || is_stream_port "${MPD_HTTPD_PORT}" || die "MPD_HTTPD_PORT must be a port from 1000 to 65535 (got: ${MPD_HTTPD_PORT})"
  [[ "${MPD_ALSA_DEVICE}" =~ ^[A-Za-z0-9_:,.=-]{1,64}$ ]] || die "MPD_ALSA_DEVICE is not a plain ALSA device name, e.g. hw:0,0 (got: ${MPD_ALSA_DEVICE})"
  [[ "${MPD_RELEASE_CARD}" == "0" || "${MPD_RELEASE_CARD}" == "1" ]] || die "MPD_RELEASE_CARD must be 0 or 1 (got: ${MPD_RELEASE_CARD})"
}
is_release_tag() { [[ "$1" =~ ^v[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?$ ]]; }

# split_list "a, b,c" : print the non-empty trimmed items, one per line.
split_list() {
  local item
  while IFS= read -r item; do
    item="${item#"${item%%[![:space:]]*}"}"
    item="${item%"${item##*[![:space:]]}"}"
    [[ -z "${item}" ]] || printf '%s\n' "${item}"
  done < <(tr ',' '\n' <<<"$1")
}

# release_pubkey FILE : the base64 release public key (second line of minisign.pub).
# Prints nothing and returns 1 while the file is the placeholder.
release_pubkey() {
  local key=""
  key="$(sed -n '2p' "$1" 2>/dev/null | tr -d '[:space:]')"
  [[ "${key}" =~ ^RW[A-Za-z0-9+/]{54}$ ]] || return 1
  printf '%s' "${key}"
}
