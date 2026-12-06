# shellcheck shell=bash
# Shared by deploy/linux-setup.sh and deploy/proxmox-setup.sh (sourced; both run from a
# repository checkout). Adapted from cuemix-web, same author.
#
# The sourcing script defines DRY_RUN (0 or 1) and WORKDIR (a temp directory it created, or
# empty) before using run() or exiting.

# ---------------------------------------------------------------------------
# Logging (colours only on an interactive terminal, honours NO_COLOR)
# ---------------------------------------------------------------------------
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

# ---------------------------------------------------------------------------
# Validators: every value that ends up in a config file or a command line is checked first,
# so none of them can carry quotes, spaces or shell syntax.
# ---------------------------------------------------------------------------
is_ipv4() { [[ "$1" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}$ ]]; }
is_ipv4_cidr() { [[ "$1" =~ ^([0-9]{1,3}\.){3}[0-9]{1,3}/([0-9]|[12][0-9]|3[0-2])$ ]]; }
is_hostname() { [[ "$1" =~ ^[A-Za-z0-9]([A-Za-z0-9-]{0,61}[A-Za-z0-9])?$ ]]; }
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
is_proxy_entry() { [[ "$1" =~ ^[0-9A-Fa-f.:]+(/[0-9]{1,3})?$ ]]; }
# A whole number from 1 to 65534: an id that exists inside a container (65535 is "nobody").
is_id() { [[ "$1" =~ ^[1-9][0-9]{0,4}$ ]] && (( 10#$1 <= 65534 )); }
# An absolute path of plain characters (it goes into lxc.mount.entry and systemd files).
is_abs_path() { [[ "$1" =~ ^/[A-Za-z0-9._/-]*$ && "$1" != *..* && "$1" != "/" ]]; }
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
