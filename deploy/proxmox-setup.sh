#!/usr/bin/env bash
# Tonearm: Proxmox VE host setup (guide: docs/DEPLOYMENT.md).
#
# Creates an unprivileged Debian 13 LXC container, starts it, pushes the tonearm binary, the
# systemd unit and the example config into it and runs deploy/linux-setup.sh there. Run as
# root on the Proxmox host, from a checkout of this repository, with the settings in
# deploy/proxmox.env (copy deploy/proxmox.env.example).
#
# It never destroys or resizes a container. It creates new ones; with --ctid N it upgrades the
# binary of an existing one, and with --ctid N --configure it adds the music share, the sound
# card and the hook script to a container THIS script created (marked in its description).
# Any other container is refused.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
REPO_DIR="$(cd -- "${SCRIPT_DIR}/.." && pwd)"
ENV_FILE="${SCRIPT_DIR}/proxmox.env"
PUBKEY_FILE="${SCRIPT_DIR}/minisign.pub"
RELEASE_BASE="https://github.com/lejeanf/tonearm/releases/download"
ARCH_TARGET="x86_64-unknown-linux-musl"
# Written into the container's description; how a later run knows it created the container.
MARKER="tonearm-proxmox-setup"
CT_SETUP_DIR="/root/tonearm-setup"

DRY_RUN=0
WORKDIR=""
BINARY_PATH=""
RELEASE_VERSION=""
CTID_ARG=""
CONFIGURE=0

# shellcheck source-path=SCRIPTDIR source=lib/common.sh
source "${SCRIPT_DIR}/lib/common.sh"

usage() {
  cat <<'USAGE'
Tonearm Proxmox VE setup

Creates an unprivileged Debian 13 LXC container and installs Tonearm in it.

Usage:
  deploy/proxmox-setup.sh --binary PATH         [--dry-run]
  deploy/proxmox-setup.sh --version vX.Y.Z      [--dry-run]
  deploy/proxmox-setup.sh --ctid N (--binary PATH | --version vX.Y.Z) [--dry-run]
  deploy/proxmox-setup.sh --ctid N --configure [--binary PATH | --version vX.Y.Z] [--dry-run]
  Every form also takes --env FILE.

The binary (exactly one of):
  --binary PATH     A tonearm binary built for x86_64-unknown-linux-musl, copied to this
                    host (docs/DEPLOYMENT.md shows how to build it).
  --version vX.Y.Z  Download that GitHub release (lejeanf/tonearm), check its SHA-256 sum
                    and, when deploy/minisign.pub is a real key and minisign is installed,
                    its minisign signature.

Other options:
  --ctid N          Upgrade the binary inside the existing container N: pushes the binary
                    and restarts the service. Nothing else about the container or its
                    config changes. Without --ctid the script only works on a container it
                    created itself.
  --configure       With --ctid N: bring a container this script created in line with
                    deploy/proxmox.env: the music share (MUSIC_*), the sound card (SOUND=1)
                    and the hook script (HOOKSCRIPT), then install or update MPD and Tonearm
                    inside it. Every change to the container's config is printed first; the
                    container is stopped for the change and started again. The binary is
                    optional: without one the installed binary is kept. Containers this
                    script did not create are refused. Check it first with --dry-run.
  --env FILE        Read the settings from FILE instead of deploy/proxmox.env.
  -n, --dry-run     Print every action without changing anything. Works on a machine that
                    is not a Proxmox host too (the host checks are skipped).
  -h, --help        Show this help and exit.

Settings come from deploy/proxmox.env (see deploy/proxmox.env.example, every variable is
explained there). Environment: NO_COLOR disables coloured output.

Needs: root, Proxmox VE 8 or newer, pct, pveam, pvesm and curl on the host.
USAGE
}

parse_args() {
  while [[ $# -gt 0 ]]; do
    case "$1" in
      -h|--help) usage; exit 0 ;;
      -n|--dry-run) DRY_RUN=1 ;;
      --binary)
        [[ $# -ge 2 ]] || die "--binary requires a path"
        BINARY_PATH="$2"; shift ;;
      --version)
        [[ $# -ge 2 ]] || die "--version requires a tag, e.g. --version v0.1.0"
        RELEASE_VERSION="$2"; shift ;;
      --ctid)
        [[ $# -ge 2 ]] || die "--ctid requires a container ID"
        CTID_ARG="$2"; shift ;;
      --configure) CONFIGURE=1 ;;
      --env)
        [[ $# -ge 2 ]] || die "--env requires a file"
        ENV_FILE="$2"; shift ;;
      *) log_err "unknown option: $1"; usage >&2; exit 2 ;;
    esac
    shift
  done
  if [[ -n "${BINARY_PATH}" && -n "${RELEASE_VERSION}" ]]; then
    die "give either --binary or --version, not both"
  fi
  if [[ "${CONFIGURE}" -eq 1 && -z "${CTID_ARG}" ]]; then
    die "--configure needs --ctid N: it only reconfigures a container you name"
  fi
  if [[ -z "${BINARY_PATH}" && -z "${RELEASE_VERSION}" && "${CONFIGURE}" -eq 0 ]]; then
    log_err "give the binary to install: --binary PATH or --version vX.Y.Z"
    usage >&2
    exit 2
  fi
  if [[ -n "${RELEASE_VERSION}" ]]; then
    is_release_tag "${RELEASE_VERSION}" || die "--version must look like v0.1.0 (got: ${RELEASE_VERSION})"
  fi
  if [[ -n "${CTID_ARG}" ]]; then
    is_ctid "${CTID_ARG}" || die "--ctid must be a container ID of 100 or more"
  fi
}

is_ctid() { [[ "$1" =~ ^[1-9][0-9]{2,8}$ ]]; }
have() { command -v "$1" >/dev/null 2>&1; }

# On a real run a missing Proxmox tool is fatal; under --dry-run it is only noted, so the
# script can be rehearsed anywhere.
ON_PVE=1

preflight() {
  log_step "Preflight"
  if [[ "${DRY_RUN}" -eq 0 && "$(id -u)" -ne 0 ]]; then
    die "this script must run as root on the Proxmox VE host (try: sudo $0 ...)"
  fi

  local missing=0 cmd
  for cmd in pveversion pct pveam pvesm; do
    have "${cmd}" || missing=1
  done
  if [[ "${missing}" -eq 1 ]]; then
    [[ "${DRY_RUN}" -eq 1 ]] || die "pveversion, pct, pveam and pvesm are required: this is not a Proxmox VE host"
    ON_PVE=0
    log_warn "dry run on a machine without the Proxmox tools: the host checks are skipped"
  else
    local ver major
    ver="$(pveversion 2>/dev/null | head -n 1 || true)"
    major="$(printf '%s\n' "${ver}" | sed -n 's#^pve-manager/\([0-9][0-9]*\)\..*#\1#p')"
    [[ -n "${major}" && "${major}" -ge 8 ]] || die "Proxmox VE 8 or newer is required (found: ${ver:-unknown})"
    log_info "Proxmox VE: ${ver}"
  fi

  have curl || [[ -z "${RELEASE_VERSION}" ]] || die "curl is required to download a release"
  [[ -f "${SCRIPT_DIR}/linux-setup.sh" && -f "${SCRIPT_DIR}/lib/common.sh" ]] \
    || die "deploy/linux-setup.sh is missing (run from a repository checkout)"
  [[ -f "${SCRIPT_DIR}/tonearm.service" ]] || die "missing ${SCRIPT_DIR}/tonearm.service (run from a repository checkout)"
  [[ -f "${REPO_DIR}/config.example.toml" ]] || die "missing ${REPO_DIR}/config.example.toml (run from a repository checkout)"
}

load_settings() {
  log_step "Settings"
  # Bash sets HOSTNAME itself, which is why the variable is CT_HOSTNAME.
  if [[ -f "${ENV_FILE}" ]]; then
    log_info "loading ${ENV_FILE}"
    # shellcheck source=/dev/null
    source "${ENV_FILE}"
  elif [[ "${DRY_RUN}" -eq 1 ]]; then
    log_warn "no ${ENV_FILE}: using the defaults (copy proxmox.env.example to proxmox.env)"
  else
    die "no ${ENV_FILE}: copy deploy/proxmox.env.example to deploy/proxmox.env and edit it"
  fi

  CTID="${CTID:-}"
  CT_HOSTNAME="${CT_HOSTNAME:-tonearm}"
  BRIDGE="${BRIDGE:-vmbr0}"
  IP="${IP:-dhcp}"
  GATEWAY="${GATEWAY:-}"
  DNS="${DNS:-}"
  STORAGE="${STORAGE:-local-lvm}"
  TEMPLATE_STORAGE="${TEMPLATE_STORAGE:-local}"
  CORES="${CORES:-1}"
  MEMORY_MB="${MEMORY_MB:-512}"
  ROOTFS_GB="${ROOTFS_GB:-4}"
  ONBOOT="${ONBOOT:-1}"
  HWADDR="${HWADDR:-}"
  TAGS="${TAGS:-tonearm}"
  SSH_KEY_FILE="${SSH_KEY_FILE:-}"
  HTTP_BIND="${HTTP_BIND:-0.0.0.0:8080}"
  EXTRA_ALLOWED_HOSTS="${EXTRA_ALLOWED_HOSTS:-}"
  TRUSTED_PROXIES="${TRUSTED_PROXIES:-}"
  ADMIN_TOKEN="${ADMIN_TOKEN:-false}"
  CUEMIX_URL="${CUEMIX_URL:-}"

  # --ctid wins over CTID in the file and switches to the upgrade-only mode (or --configure).
  if [[ -n "${CTID_ARG}" ]]; then
    CTID="${CTID_ARG}"
    if [[ "${CONFIGURE}" -eq 1 ]]; then load_extras; fi
    return 0
  fi

  if [[ -n "${CTID}" ]]; then
    is_ctid "${CTID}" || die "CTID must be a whole number of 100 or more"
  fi
  is_hostname "${CT_HOSTNAME}" || die "CT_HOSTNAME is not a valid host name: ${CT_HOSTNAME}"
  [[ "${BRIDGE}" =~ ^[A-Za-z0-9_.-]{1,15}$ ]] || die "BRIDGE is not a valid bridge name: ${BRIDGE}"
  if [[ "${IP}" != "dhcp" ]]; then
    is_ipv4_cidr "${IP}" || die "IP must be 'dhcp' or an address with prefix like 192.0.2.50/24 (got: ${IP})"
    is_ipv4 "${GATEWAY}" || die "GATEWAY must be an IPv4 address when IP is fixed (got: '${GATEWAY}')"
  fi
  [[ -z "${DNS}" ]] || is_ipv4 "${DNS}" || die "DNS must be an IPv4 address (got: ${DNS})"
  [[ "${STORAGE}" =~ ^[A-Za-z0-9_.-]+$ ]] || die "STORAGE is not a valid storage name: ${STORAGE}"
  [[ "${TEMPLATE_STORAGE}" =~ ^[A-Za-z0-9_.-]+$ ]] || die "TEMPLATE_STORAGE is not a valid storage name: ${TEMPLATE_STORAGE}"
  [[ "${CORES}" =~ ^[1-9][0-9]*$ ]] || die "CORES must be a whole number, 1 or more"
  [[ "${MEMORY_MB}" =~ ^[1-9][0-9]{2,}$ && "${MEMORY_MB}" -ge 128 ]] || die "MEMORY_MB must be 128 or more"
  [[ "${ROOTFS_GB}" =~ ^[1-9][0-9]*$ ]] || die "ROOTFS_GB must be a whole number, 1 or more"
  [[ "${ONBOOT}" == "0" || "${ONBOOT}" == "1" ]] || die "ONBOOT must be 0 or 1"
  [[ -z "${HWADDR}" || "${HWADDR}" =~ ^([0-9A-Fa-f]{2}:){5}[0-9A-Fa-f]{2}$ ]] || die "HWADDR must look like BC:24:11:00:00:01 (got: ${HWADDR})"
  [[ "${TAGS}" =~ ^[a-z0-9_-]+(\;[a-z0-9_-]+)*$ ]] || die "TAGS must be tags separated by ';', e.g. tonearm;beta (got: ${TAGS})"
  if [[ -n "${SSH_KEY_FILE}" ]]; then
    [[ -f "${SSH_KEY_FILE}" ]] || die "SSH_KEY_FILE not found: ${SSH_KEY_FILE}"
  fi
  # Validate the app settings here too: a typo fails before the container exists.
  is_bind "${HTTP_BIND}" || die "HTTP_BIND must be host:port, e.g. 0.0.0.0:8080 (got: ${HTTP_BIND})"
  [[ "${ADMIN_TOKEN}" == "true" || "${ADMIN_TOKEN}" == "false" ]] || die "ADMIN_TOKEN must be true or false"
  [[ -z "${CUEMIX_URL}" ]] || is_cuemix_url "${CUEMIX_URL}" \
    || die "CUEMIX_URL must look like http://192.0.2.10:8080 (http only, no path; got: ${CUEMIX_URL})"
  local item
  while IFS= read -r item; do
    is_host_entry "${item}" || die "EXTRA_ALLOWED_HOSTS: invalid entry: ${item}"
  done < <(split_list "${EXTRA_ALLOWED_HOSTS}")
  while IFS= read -r item; do
    is_proxy_entry "${item}" || die "TRUSTED_PROXIES: invalid address or network: ${item}"
  done < <(split_list "${TRUSTED_PROXIES}")

  load_extras

  if [[ "${ON_PVE}" -eq 1 ]]; then
    [[ -d "/sys/class/net/${BRIDGE}/bridge" ]] || die "bridge ${BRIDGE} does not exist on this host (see: ip -br link show type bridge)"
    pvesm status 2>/dev/null | awk -v s="${STORAGE}" 'NR>1 && $1==s {f=1} END {exit !f}' \
      || die "storage ${STORAGE} not found (see: pvesm status)"
    pvesm status 2>/dev/null | awk -v s="${TEMPLATE_STORAGE}" 'NR>1 && $1==s {f=1} END {exit !f}' \
      || die "template storage ${TEMPLATE_STORAGE} not found (see: pvesm status)"
  fi
}

BINARY_FILE=""   # the file that will be pushed

# verify_signature FILE NAME : the file is signed by the release key, for that very name.
verify_signature() {
  local file="$1" name="$2" key comment
  key="$(release_pubkey "${PUBKEY_FILE}")"
  comment="$(minisign -V -P "${key}" -m "${file}" -x "${file}.minisig" -Q)" \
    || die "signature check failed for ${name}: not signed by the release key"
  [[ "${comment}" == "tonearm ${name}" ]] || die "the signature of ${name} names another file ('${comment}'); refusing it"
  log_info "signature ok: ${name}"
}

fetch_release() {
  log_step "Release ${RELEASE_VERSION}"
  local asset="tonearm-${RELEASE_VERSION}-${ARCH_TARGET}" base="${RELEASE_BASE}/${RELEASE_VERSION}"
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    run curl -fsSL -o "<tmp>/${asset}" "${base}/${asset}"
    run curl -fsSL -o "<tmp>/SHA256SUMS" "${base}/SHA256SUMS"
    log_info "would verify the SHA-256 sum, and the minisign signature when the release key is set and minisign is installed"
    BINARY_FILE="<tmp>/${asset}"
    return 0
  fi
  WORKDIR="$(mktemp -d)"
  curl -fsSL -o "${WORKDIR}/${asset}" "${base}/${asset}" \
    || die "cannot download ${base}/${asset} (does the release ${RELEASE_VERSION} exist?)"
  curl -fsSL -o "${WORKDIR}/SHA256SUMS" "${base}/SHA256SUMS" || die "cannot download ${base}/SHA256SUMS"

  # The sum line for exactly this asset, checked against the downloaded file.
  grep -F -- "  ${asset}" "${WORKDIR}/SHA256SUMS" >"${WORKDIR}/asset.sha256" \
    || die "SHA256SUMS has no entry for ${asset}"
  (cd "${WORKDIR}" && sha256sum -c asset.sha256) || die "SHA-256 mismatch for ${asset}: refusing it"

  if release_pubkey "${PUBKEY_FILE}" >/dev/null; then
    if have minisign; then
      curl -fsSL -o "${WORKDIR}/${asset}.minisig" "${base}/${asset}.minisig" || die "cannot download the signature ${asset}.minisig"
      curl -fsSL -o "${WORKDIR}/SHA256SUMS.minisig" "${base}/SHA256SUMS.minisig" || die "cannot download SHA256SUMS.minisig"
      verify_signature "${WORKDIR}/${asset}" "${asset}"
      verify_signature "${WORKDIR}/SHA256SUMS" "SHA256SUMS"
    else
      log_warn "minisign is not installed: ONLY the SHA-256 sum was checked, and it comes from the same place as the binary. Install it (apt install minisign) and re-run to verify the signature."
    fi
  else
    log_warn "deploy/minisign.pub is still the placeholder: the signature was NOT checked, only the SHA-256 sum (which comes from the same place as the binary)."
  fi
  BINARY_FILE="${WORKDIR}/${asset}"
}

prepare_binary() {
  if [[ -n "${RELEASE_VERSION}" ]]; then
    fetch_release
    return 0
  fi
  log_step "Binary"
  [[ -f "${BINARY_PATH}" || "${DRY_RUN}" -eq 1 ]] || die "binary not found: ${BINARY_PATH}"
  if [[ -f "${BINARY_PATH}" ]] && have file; then
    # A dynamically linked build would not start in a bare container: refuse it early.
    file -L -- "${BINARY_PATH}" | grep -Eq 'ELF 64-bit.*x86-64.*(statically linked|static-pie linked)' \
      || die "${BINARY_PATH} is not a static x86-64 Linux executable (build it for ${ARCH_TARGET}): $(file -L -- "${BINARY_PATH}")"
  fi
  BINARY_FILE="${BINARY_PATH}"
  log_info "using ${BINARY_FILE}"
}

# Music share, sound card and hook script. Everything here edits the container's Proxmox config:
# it is shown first, in full, and only applied to a container that is stopped.

# The container ids Proxmox hands out start at 100000 on the host (the default subuid and
# subgid range of root: root:100000:65536).
ID_BASE=100000
ID_RANGE=65536
# Where Proxmox keeps the container configs (overridable only for the tests of this script).
PVE_LXC_DIR="${PVE_LXC_DIR:-/etc/pve/lxc}"

# A container id that is mapped 1:1 onto the same host id has to be allowed in /etc/subuid
# and /etc/subgid, and the host is the one place that can allow it.
# subid_covers FILE START COUNT : root may use host ids START .. START+COUNT-1 by FILE.
subid_covers() {
  local file="$1" start="$2" count="$3"
  [[ -r "${file}" ]] || return 1
  awk -F: -v s="${start}" -v c="${count}" \
    '$1 == "root" && $2 + 0 <= s + 0 && $2 + $3 >= s + c { found = 1 } END { exit !found }' "${file}"
}

# idmap_lines TYPE ID... : the lxc.idmap lines for a container whose ids 0..65535 map to
# 100000.. except the given ids (ascending), which map to the same id on the host.
idmap_lines() {
  local kind="$1" cursor=0 id
  shift
  for id in "$@"; do
    if [[ "${id}" -gt "${cursor}" ]]; then
      printf 'lxc.idmap: %s %d %d %d\n' "${kind}" "${cursor}" "$((ID_BASE + cursor))" "$((id - cursor))"
    fi
    printf 'lxc.idmap: %s %d %d 1\n' "${kind}" "${id}" "${id}"
    cursor=$((id + 1))
  done
  if [[ "${cursor}" -lt "${ID_RANGE}" ]]; then
    printf 'lxc.idmap: %s %d %d %d\n' "${kind}" "${cursor}" "$((ID_BASE + cursor))" "$((ID_RANGE - cursor))"
  fi
}

# Reads and checks MUSIC_*, SOUND, HOST_AUDIO_GID, HOOKSCRIPT and the MPD settings.
load_extras() {
  MUSIC_HOST_DIR="${MUSIC_HOST_DIR:-}"
  MUSIC_CT_DIR="${MUSIC_CT_DIR:-/mnt/music}"
  MUSIC_UID="${MUSIC_UID:-}"
  MUSIC_GID="${MUSIC_GID:-}"
  SOUND="${SOUND:-0}"
  HOST_AUDIO_GID="${HOST_AUDIO_GID:-29}"
  HOOKSCRIPT="${HOOKSCRIPT:-}"
  MPD_ALSA_DEVICE="${MPD_ALSA_DEVICE:-hw:0,0}"
  MPD_RELEASE_CARD="${MPD_RELEASE_CARD:-1}"
  MUSIC_READONLY="${MUSIC_READONLY:-0}"
  MPD_HTTPD_PORT="${MPD_HTTPD_PORT:-}"

  [[ "${MUSIC_READONLY}" == "0" || "${MUSIC_READONLY}" == "1" ]] || die "MUSIC_READONLY must be 0 or 1 (got: ${MUSIC_READONLY})"
  if [[ -n "${MPD_HTTPD_PORT}" ]]; then
    [[ "${MPD_HTTPD_PORT}" =~ ^[1-9][0-9]{3,4}$ && "${MPD_HTTPD_PORT}" -le 65535 ]] || die "MPD_HTTPD_PORT must be a port from 1000 to 65535 (got: ${MPD_HTTPD_PORT})"
    [[ "${SOUND:-0}" != "1" ]] || die "MPD_HTTPD_PORT and SOUND=1 exclude each other: MPD plays on one output"
  fi
  is_abs_path "${MUSIC_CT_DIR}" || die "MUSIC_CT_DIR must be an absolute path of plain characters (got: ${MUSIC_CT_DIR})"
  if [[ -n "${MUSIC_HOST_DIR}" ]]; then
    is_abs_path "${MUSIC_HOST_DIR}" || die "MUSIC_HOST_DIR must be an absolute path of plain characters: letters, digits, . _ - and / (got: ${MUSIC_HOST_DIR})"
    is_id "${MUSIC_UID}" || die "MUSIC_UID is required with MUSIC_HOST_DIR: the numeric user id that owns the music files on the host, 1 to 65534 (see: stat -c %u ${MUSIC_HOST_DIR})"
    is_id "${MUSIC_GID}" || die "MUSIC_GID is required with MUSIC_HOST_DIR: the numeric group id that owns the music files on the host, 1 to 65534 (see: stat -c %g ${MUSIC_HOST_DIR})"
    if [[ "${ON_PVE}" -eq 1 ]]; then
      [[ -d "${MUSIC_HOST_DIR}" ]] || die "MUSIC_HOST_DIR does not exist on this host: ${MUSIC_HOST_DIR}"
      local owner
      owner="$(stat -c '%u:%g' -- "${MUSIC_HOST_DIR}" 2>/dev/null || true)"
      [[ "${owner}" == "${MUSIC_UID}:${MUSIC_GID}" ]] \
        || log_warn "${MUSIC_HOST_DIR} is owned by ${owner}, not ${MUSIC_UID}:${MUSIC_GID}: the container's tonearm user will write as ${MUSIC_UID}:${MUSIC_GID}"
    fi
  elif [[ -n "${MUSIC_UID}${MUSIC_GID}" ]]; then
    log_warn "MUSIC_UID/MUSIC_GID are ignored without MUSIC_HOST_DIR"
  fi
  [[ "${SOUND}" == "0" || "${SOUND}" == "1" ]] || die "SOUND must be 0 or 1 (got: ${SOUND})"
  is_id "${HOST_AUDIO_GID}" || die "HOST_AUDIO_GID must be a group id from 1 to 65534 (got: ${HOST_AUDIO_GID})"
  [[ "${MPD_ALSA_DEVICE}" =~ ^[A-Za-z0-9_:,.=-]{1,64}$ ]] || die "MPD_ALSA_DEVICE is not a plain ALSA device name, e.g. hw:0,0 (got: ${MPD_ALSA_DEVICE})"
  [[ "${MPD_RELEASE_CARD}" == "0" || "${MPD_RELEASE_CARD}" == "1" ]] || die "MPD_RELEASE_CARD must be 0 or 1 (got: ${MPD_RELEASE_CARD})"
  if [[ "${SOUND}" == "1" && "${ON_PVE}" -eq 1 ]]; then
    [[ -d /dev/snd ]] || die "SOUND=1 but this host has no /dev/snd: no sound card is visible to Proxmox (see: aplay -l)"
    local audio_gid
    audio_gid="$(getent group audio | cut -d: -f3 || true)"
    [[ "${audio_gid}" == "${HOST_AUDIO_GID}" ]] \
      || log_warn "the host's audio group has gid '${audio_gid:-none}', HOST_AUDIO_GID is ${HOST_AUDIO_GID}: set HOST_AUDIO_GID to the gid shown by: getent group audio"
  fi
  if [[ -n "${HOOKSCRIPT}" ]]; then
    [[ "${HOOKSCRIPT}" =~ ^[A-Za-z0-9_.-]+:snippets/[A-Za-z0-9_.-]+$ ]] \
      || die "HOOKSCRIPT must look like local:snippets/name.sh (got: ${HOOKSCRIPT})"
    if [[ "${ON_PVE}" -eq 1 ]]; then
      local path
      path="$(pvesm path "${HOOKSCRIPT}" 2>/dev/null || true)"
      [[ -n "${path}" && -f "${path}" ]] || die "HOOKSCRIPT ${HOOKSCRIPT} does not exist (expected the file in the snippets directory of that storage)"
      [[ -x "${path}" ]] || die "HOOKSCRIPT ${path} is not executable: chmod +x it (Proxmox refuses a hook script that is not)"
    fi
  fi
}

# The plan: what the container's config should contain.
PLAN_MP_HOST=""          # bind mount source on the host ("" = no music share)
PLAN_MP_CT=""            # ... and where it appears in the container
PLAN_MP_OPTS=""          # ",ro=1" for a read-only share
declare -a PLAN_LINES=() # lines for /etc/pve/lxc/<id>.conf that pct cannot set
PLAN_HOOK=""
declare -a PLAN_UIDS=() PLAN_GIDS=()

build_plan() {
  PLAN_MP_HOST="" PLAN_MP_CT="" PLAN_MP_OPTS="" PLAN_HOOK="" PLAN_LINES=() PLAN_UIDS=() PLAN_GIDS=()
  local -a uids=() gids=()
  if [[ -n "${MUSIC_HOST_DIR}" ]]; then
    PLAN_MP_HOST="${MUSIC_HOST_DIR}"
    PLAN_MP_CT="${MUSIC_CT_DIR}"
    [[ "${MUSIC_READONLY:-0}" != "1" ]] || PLAN_MP_OPTS=",ro=1"
    uids+=("${MUSIC_UID}")
    gids+=("${MUSIC_GID}")
  fi
  if [[ "${SOUND}" == "1" ]]; then
    gids+=("${HOST_AUDIO_GID}")
  fi
  # Ascending and unique, as idmap_lines wants them.
  if [[ "${#uids[@]}" -gt 0 ]]; then mapfile -t PLAN_UIDS < <(printf '%s\n' "${uids[@]}" | sort -n -u); fi
  if [[ "${#gids[@]}" -gt 0 ]]; then mapfile -t PLAN_GIDS < <(printf '%s\n' "${gids[@]}" | sort -n -u); fi
  if [[ "${#PLAN_UIDS[@]}" -gt 0 || "${#PLAN_GIDS[@]}" -gt 0 ]]; then
    # Both kinds, always: a container with only a gid map would have no uid map at all.
    local line
    while IFS= read -r line; do PLAN_LINES+=("${line}"); done < <(idmap_lines u "${PLAN_UIDS[@]}")
    while IFS= read -r line; do PLAN_LINES+=("${line}"); done < <(idmap_lines g "${PLAN_GIDS[@]}")
  fi
  if [[ "${SOUND}" == "1" ]]; then
    # 116 is the ALSA character device major number.
    PLAN_LINES+=("lxc.cgroup2.devices.allow: c 116:* rwm")
    PLAN_LINES+=("lxc.mount.entry: /dev/snd dev/snd none bind,optional,create=dir")
  fi
  PLAN_HOOK="${HOOKSCRIPT}"
}

# The host must allow root to hand out the ids that are mapped 1:1. When it does not: say
# exactly which lines to add, and stop. This script never edits /etc/subuid or /etc/subgid.
check_subids() {
  [[ "${#PLAN_UIDS[@]}" -gt 0 || "${#PLAN_GIDS[@]}" -gt 0 ]] || return 0
  log_step "Host id ranges (/etc/subuid, /etc/subgid)"
  if [[ "${ON_PVE}" -eq 0 ]]; then
    log_info "(not a Proxmox host) would check that root may use: uids ${PLAN_UIDS[*]:-none}, gids ${PLAN_GIDS[*]:-none}"
    return 0
  fi
  local -a missing_u=() missing_g=()
  local id
  subid_covers /etc/subuid "${ID_BASE}" "${ID_RANGE}" || missing_u+=("${ID_BASE}:${ID_RANGE}")
  subid_covers /etc/subgid "${ID_BASE}" "${ID_RANGE}" || missing_g+=("${ID_BASE}:${ID_RANGE}")
  for id in "${PLAN_UIDS[@]}"; do subid_covers /etc/subuid "${id}" 1 || missing_u+=("${id}:1"); done
  for id in "${PLAN_GIDS[@]}"; do subid_covers /etc/subgid "${id}" 1 || missing_g+=("${id}:1"); done
  if [[ "${#missing_u[@]}" -eq 0 && "${#missing_g[@]}" -eq 0 ]]; then
    log_info "root may use the ids this plan maps 1:1"
    return 0
  fi
  log_err "the host does not yet allow root to map these ids into the container."
  log_err "This script does not edit /etc/subuid or /etc/subgid. Add exactly these lines yourself, then run it again:"
  local m
  for m in "${missing_u[@]}"; do printf '    echo "root:%s" >> /etc/subuid\n' "${m}" >&2; done
  for m in "${missing_g[@]}"; do printf '    echo "root:%s" >> /etc/subgid\n' "${m}" >&2; done
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_warn "dry run: a real run would stop here until those lines exist; the rest is shown as if they did"
    return 0
  fi
  exit 1
}

# conf_head ID : the container's own settings, without the snapshot sections that follow.
conf_head() {
  [[ "${ON_PVE}" -eq 1 && -r "${PVE_LXC_DIR}/$1.conf" ]] || return 0
  awk '/^\[/ { exit } { print }' "${PVE_LXC_DIR}/$1.conf"
}

# Decides what has to change in container ID (printed, nothing applied): fills TODO_MP,
# TODO_LINES and TODO_HOOK, and dies where the container already says something different.
declare -a TODO_LINES=()
TODO_MP="" TODO_HOOK=""
diff_plan() {
  local id="$1" head line n
  TODO_MP="" TODO_HOOK="" TODO_LINES=()
  head="$(conf_head "${id}")"

  if [[ -n "${PLAN_MP_HOST}" ]]; then
    # Existing mount points: mpN: <source>,mp=<target>,...
    local same="" clash="" used=""
    while IFS= read -r line; do
      [[ -n "${line}" ]] || continue
      n="${line%%:*}"; n="${n#mp}"
      used+=" ${n}"
      if [[ "${line}" == *": ${PLAN_MP_HOST},"* && ",${line}," == *",mp=${PLAN_MP_CT},"* ]]; then
        same="${line}"
      elif [[ ",${line}," == *",mp=${PLAN_MP_CT},"* ]]; then
        clash="${line}"
      fi
    done < <(grep -E '^mp[0-9]+: ' <<<"${head}" || true)
    [[ -z "${clash}" ]] || die "container ${id} already has a different mount at ${PLAN_MP_CT} (${clash}); remove or change it yourself first."
    if [[ -n "${same}" ]]; then
      log_info "already there: ${same}"
    else
      local free=0
      while [[ " ${used} " == *" ${free} "* ]]; do free=$((free + 1)); done
      TODO_MP="${free}"
    fi
  fi

  if [[ "${#PLAN_LINES[@]}" -gt 0 ]]; then
    local -a want_idmap=() have_idmap=()
    for line in "${PLAN_LINES[@]}"; do
      if [[ "${line}" == lxc.idmap:* ]]; then want_idmap+=("${line}"); fi
    done
    mapfile -t have_idmap < <(grep -E '^lxc\.idmap:' <<<"${head}" || true)
    if [[ "${#have_idmap[@]}" -gt 0 ]]; then
      # Compare as sets. A different map is somebody's decision: never rewrite it.
      if [[ "$(printf '%s\n' "${have_idmap[@]}" | sort)" != "$(printf '%s\n' "${want_idmap[@]}" | sort)" ]]; then
        log_err "container ${id} already has an id map that differs from the one this plan needs."
        log_err "It has:"; printf '    %s\n' "${have_idmap[@]}" >&2
        log_err "It needs:"; printf '    %s\n' "${want_idmap[@]}" >&2
        die "I will not rewrite an existing id map: fix it by hand (pct stop ${id}; edit /etc/pve/lxc/${id}.conf) and run again."
      fi
    fi
    for line in "${PLAN_LINES[@]}"; do
      if ! grep -qxF -- "${line}" <<<"${head}"; then TODO_LINES+=("${line}"); fi
    done
  fi

  if [[ -n "${PLAN_HOOK}" ]]; then
    local cur
    cur="$(sed -n 's/^hookscript: //p' <<<"${head}")"
    if [[ "${cur}" == "${PLAN_HOOK}" ]]; then
      log_info "already there: hookscript: ${cur}"
    elif [[ -n "${cur}" ]]; then
      die "container ${id} already has the hook script ${cur}; remove it yourself (pct set ${id} --delete hookscript) or leave HOOKSCRIPT empty."
    else
      TODO_HOOK="${PLAN_HOOK}"
    fi
  fi
}

extras_wanted() {
  [[ -n "${MUSIC_HOST_DIR}" || "${SOUND}" == "1" || -n "${HOOKSCRIPT}" ]]
}

# Prints the changes. Returns 1 when there is nothing to change.
show_changes() {
  local id="$1" line
  if [[ -z "${TODO_MP}" && "${#TODO_LINES[@]}" -eq 0 && -z "${TODO_HOOK}" ]]; then
    log_info "container ${id} already has everything this plan needs: nothing to change in its config"
    return 1
  fi
  log_info "Changes to the config of container ${id} (/etc/pve/lxc/${id}.conf):"
  [[ -z "${TODO_MP}" ]] || printf '    + mp%s: %s,mp=%s%s      (pct set %s -mp%s ...)\n' "${TODO_MP}" "${PLAN_MP_HOST}" "${PLAN_MP_CT}" "${PLAN_MP_OPTS}" "${id}" "${TODO_MP}"
  [[ -z "${TODO_HOOK}" ]] || printf '    + hookscript: %s      (pct set %s --hookscript ...)\n' "${TODO_HOOK}" "${id}"
  for line in "${TODO_LINES[@]}"; do printf '    + %s\n' "${line}"; done
  return 0
}

# Inserts LINES into the container's own section (before any [snapshot] section). pmxcfs
# takes a plain write, so the file is rewritten in place, from a copy.
conf_add_lines() {
  local id="$1"; shift
  local conf="${PVE_LXC_DIR}/${id}.conf" add tmp
  add="$(mktemp)"; tmp="$(mktemp)"
  printf '%s\n' "$@" >"${add}"
  awk -v addfile="${add}" '
    function flush(   l) { while ((getline l < addfile) > 0) print l; close(addfile); done = 1 }
    /^\[/ && !done { flush() }
    { print }
    END { if (!done) flush() }
  ' "${conf}" >"${tmp}"
  cat -- "${tmp}" >"${conf}"
  rm -f -- "${add}" "${tmp}"
}

# Applies what diff_plan found, on a container that is not running.
apply_changes() {
  local id="$1"
  if [[ -n "${TODO_MP}" ]]; then
    run pct set "${id}" "-mp${TODO_MP}" "${PLAN_MP_HOST},mp=${PLAN_MP_CT}${PLAN_MP_OPTS}"
  fi
  if [[ -n "${TODO_HOOK}" ]]; then
    run pct set "${id}" --hookscript "${TODO_HOOK}"
  fi
  if [[ "${#TODO_LINES[@]}" -gt 0 ]]; then
    if [[ "${DRY_RUN}" -eq 1 ]]; then
      printf '%s[dry-run]%s append to /etc/pve/lxc/%s.conf (before any snapshot section): %s\n' "${C_YELLOW}" "${C_RESET}" "${id}" "${#TODO_LINES[@]} lines"
    else
      conf_add_lines "${id}" "${TODO_LINES[@]}"
    fi
  fi
  did "container ${id} configured" "configure container ${id}"
}

TEMPLATE_VOLID=""

ensure_template() {
  log_step "Debian 13 container template"
  if [[ "${ON_PVE}" -eq 0 ]]; then
    log_info "(not a Proxmox host) would find or download debian-13-standard on ${TEMPLATE_STORAGE}"
    TEMPLATE_VOLID="${TEMPLATE_STORAGE}:vztmpl/debian-13-standard_<version>_amd64.tar.zst"
    return 0
  fi
  local found name=""
  found="$(pveam list "${TEMPLATE_STORAGE}" 2>/dev/null \
    | awk '{print $1}' | grep -E 'vztmpl/debian-13-standard_[^ ]*_amd64\.tar\.' | sort -V | tail -n 1 || true)"
  if [[ -n "${found}" ]]; then
    TEMPLATE_VOLID="${found}"
    log_info "template present: ${TEMPLATE_VOLID}"
    return 0
  fi
  log_info "template missing on ${TEMPLATE_STORAGE}; downloading"
  run pveam update || log_warn "pveam update failed; using the cached template list"
  name="$(pveam available --section system 2>/dev/null \
    | awk '{print $2}' | grep -E '^debian-13-standard_[^ ]*_amd64\.tar\.' | sort -V | tail -n 1 || true)"
  if [[ -z "${name}" ]]; then
    [[ "${DRY_RUN}" -eq 1 ]] || die "no Debian 13 standard template is available through pveam (pveam available --section system)"
    name="debian-13-standard_<version>_amd64.tar.zst"
  fi
  run pveam download "${TEMPLATE_STORAGE}" "${name}"
  TEMPLATE_VOLID="${TEMPLATE_STORAGE}:vztmpl/${name}"
  log_info "template: ${TEMPLATE_VOLID}"
}

# ct_exists ID : a guest with this ID exists on the host (container or VM).
ct_exists() {
  [[ "${ON_PVE}" -eq 1 ]] || return 1
  pct config "$1" >/dev/null 2>&1 || qm config "$1" >/dev/null 2>&1
}

# ct_is_ours ID : the container's description carries our marker.
ct_is_ours() {
  pct config "$1" 2>/dev/null | grep -qF -- "${MARKER}"
}

choose_ctid() {
  if [[ -z "${CTID}" ]]; then
    if [[ "${ON_PVE}" -eq 1 ]]; then
      CTID="$(pvesh get /cluster/nextid 2>/dev/null | tr -d '"[:space:]' || true)"
      [[ "${CTID}" =~ ^[0-9]+$ ]] || die "could not get a free container ID from Proxmox; set CTID in ${ENV_FILE}"
      log_info "CTID not set: using the next free ID, ${CTID}"
    else
      CTID="<next free ID>"
    fi
  fi
}

create_container() {
  log_step "LXC container"
  choose_ctid
  if ct_exists "${CTID}"; then
    if pct config "${CTID}" >/dev/null 2>&1 && ct_is_ours "${CTID}"; then
      log_info "container ${CTID} was created by this script: reusing it (its settings are not changed)"
      if extras_wanted; then
        log_warn "the music share, sound card and hook script are NOT applied to an existing container here. To add them: deploy/proxmox-setup.sh --ctid ${CTID} --configure (try --dry-run first)."
      fi
      return 0
    fi
    die "ID ${CTID} is already used by a guest this script did not create. Pick a free CTID in ${ENV_FILE}, or, to upgrade the binary inside an existing container, pass --ctid ${CTID} explicitly."
  fi

  if [[ "${IP}" != "dhcp" && "${ON_PVE}" -eq 1 ]] && have ping && ping -c1 -W1 "${IP%/*}" >/dev/null 2>&1; then
    die "${IP%/*} already answers a ping: choose a free address (IP in ${ENV_FILE})"
  fi

  local net="name=eth0,bridge=${BRIDGE}"
  [[ -z "${HWADDR}" ]] || net+=",hwaddr=${HWADDR}"
  if [[ "${IP}" == "dhcp" ]]; then net+=",ip=dhcp"; else net+=",ip=${IP},gw=${GATEWAY}"; fi
  local -a args=(
    --hostname "${CT_HOSTNAME}"
    --unprivileged 1
    --features nesting=1
    --ostype debian
    --arch amd64
    --cores "${CORES}"
    --memory "${MEMORY_MB}"
    --swap 0
    --rootfs "${STORAGE}:${ROOTFS_GB}"
    --net0 "${net}"
    --onboot "${ONBOOT}"
    --start 0
    --tags "${TAGS}"
    --description "${MARKER}: Tonearm music player web interface (unprivileged Debian 13)"
  )
  [[ -z "${DNS}" ]] || args+=(--nameserver "${DNS}")
  [[ -z "${SSH_KEY_FILE}" ]] || args+=(--ssh-public-keys "${SSH_KEY_FILE}")
  run pct create "${CTID}" "${TEMPLATE_VOLID}" "${args[@]}"
  did "container ${CTID} created" "create container ${CTID}"
  configure_extras "${CTID}"
}

# Music share, sound card and hook script for a container that is not running.
configure_extras() {
  local id="$1"
  if ! extras_wanted; then
    log_info "no music share, sound card or hook script asked for (MUSIC_HOST_DIR, SOUND, HOOKSCRIPT)"
    return 0
  fi
  diff_plan "${id}"
  show_changes "${id}" || return 0
  apply_changes "${id}"
}

start_container() {
  log_step "Start container ${CTID}"
  if [[ "${ON_PVE}" -eq 1 && "$(pct status "${CTID}" 2>/dev/null || true)" == "status: running" ]]; then
    log_info "container ${CTID} already running"
  else
    run pct start "${CTID}"
  fi
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    run pct exec "${CTID}" -- sh -c 'wait for a default route'
    return 0
  fi
  local i
  for i in $(seq 1 60); do
    if pct exec "${CTID}" -- sh -c 'ip -4 route show default | grep -q .' >/dev/null 2>&1; then
      log_info "container network is up (after about $((i * 2)) s)"
      return 0
    fi
    sleep 2
  done
  die "container ${CTID} has no default route after 120 s; check the bridge (${BRIDGE}), the gateway and the DHCP server"
}

# push_and_install MODE : 0 = new container, 1 = replace the binary only, 2 = --configure
# (a full, repeatable install; without a binary of ours the installed one stays).
push_and_install() {
  local mode="$1" upgrade_only=0 keep_binary=0
  if [[ "${mode}" -eq 1 ]]; then upgrade_only=1; fi
  if [[ "${mode}" -eq 2 && -z "${BINARY_FILE}" ]]; then keep_binary=1; fi
  log_step "Install into container ${CTID}"
  run pct exec "${CTID}" -- install -d -m 0700 "${CT_SETUP_DIR}" "${CT_SETUP_DIR}/deploy" "${CT_SETUP_DIR}/deploy/lib"
  run pct push "${CTID}" "${SCRIPT_DIR}/linux-setup.sh" "${CT_SETUP_DIR}/deploy/linux-setup.sh" --perms 0755
  run pct push "${CTID}" "${SCRIPT_DIR}/lib/common.sh" "${CT_SETUP_DIR}/deploy/lib/common.sh" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm.service" "${CT_SETUP_DIR}/deploy/tonearm.service" --perms 0644
  # The root helpers' units and the release key (installed even by an upgrade).
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm-update.service" "${CT_SETUP_DIR}/deploy/tonearm-update.service" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm-update.path" "${CT_SETUP_DIR}/deploy/tonearm-update.path" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm-host.service" "${CT_SETUP_DIR}/deploy/tonearm-host.service" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm-host.path" "${CT_SETUP_DIR}/deploy/tonearm-host.path" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm-mixer.socket" "${CT_SETUP_DIR}/deploy/tonearm-mixer.socket" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm-mixer@.service" "${CT_SETUP_DIR}/deploy/tonearm-mixer@.service" --perms 0644
  run pct push "${CTID}" "${PUBKEY_FILE}" "${CT_SETUP_DIR}/deploy/minisign.pub" --perms 0644
  run pct push "${CTID}" "${REPO_DIR}/config.example.toml" "${CT_SETUP_DIR}/config.example.toml" --perms 0644

  local -a setup
  if [[ "${keep_binary}" -eq 1 ]]; then
    # The installed file is its own source: the installer sees no change and keeps it.
    setup=("${CT_SETUP_DIR}/deploy/linux-setup.sh" --binary /usr/local/bin/tonearm)
  else
    run pct push "${CTID}" "${BINARY_FILE}" "${CT_SETUP_DIR}/tonearm" --perms 0755
    setup=("${CT_SETUP_DIR}/deploy/linux-setup.sh" --binary "${CT_SETUP_DIR}/tonearm")
  fi
  if [[ "${upgrade_only}" -eq 1 ]]; then
    run pct exec "${CTID}" -- "${setup[@]}" --upgrade
  else
    # Without a sound card MPD streams over HTTP (MPD_HTTPD_PORT), or gets a null output so
    # the player runs silently.
    local mpd_output="null"
    [[ -z "${MPD_HTTPD_PORT}" ]] || mpd_output="httpd"
    [[ "${SOUND}" != "1" ]] || mpd_output="alsa"
    # The installer asks nothing here, and keeps what is configured already. --configure also
    # applies the share and the sound settings it was asked for.
    local -a settings=("MUSIC_GID=${MUSIC_GID}")
    setup+=(--yes)
    if [[ "${mode}" -eq 2 ]]; then
      setup+=(--reconfigure)
      [[ -z "${MUSIC_HOST_DIR}" ]] || settings+=("MUSIC_CT_DIR=${MUSIC_CT_DIR}")
      if [[ "${mpd_output}" != "null" ]]; then
        settings+=("MPD_OUTPUT=${mpd_output}" "MPD_ALSA_DEVICE=${MPD_ALSA_DEVICE}"
          "MPD_RELEASE_CARD=${MPD_RELEASE_CARD}" "MPD_HTTPD_PORT=${MPD_HTTPD_PORT:-8000}")
      fi
    else
      settings+=("MUSIC_CT_DIR=${MUSIC_CT_DIR}"
        "HTTP_BIND=${HTTP_BIND}"
        "SERVER_HOSTNAME=${CT_HOSTNAME}"
        "EXTRA_ALLOWED_HOSTS=${EXTRA_ALLOWED_HOSTS}"
        "TRUSTED_PROXIES=${TRUSTED_PROXIES}"
        "ADMIN_TOKEN=${ADMIN_TOKEN}"
        "MPD_OUTPUT=${mpd_output}"
        "MPD_ALSA_DEVICE=${MPD_ALSA_DEVICE}"
        "MPD_RELEASE_CARD=${MPD_RELEASE_CARD}"
        "MPD_HTTPD_PORT=${MPD_HTTPD_PORT:-8000}"
        "CUEMIX_URL=${CUEMIX_URL}")
    fi
    # `env` hands the validated settings to the installer without any shell parsing them.
    run pct exec "${CTID}" -- env "${settings[@]}" "${setup[@]}"
  fi
  run pct exec "${CTID}" -- rm -rf -- "${CT_SETUP_DIR}"
}

upgrade_existing() {
  log_step "Existing container ${CTID} (binary upgrade only)"
  if [[ "${ON_PVE}" -eq 1 ]]; then
    pct config "${CTID}" >/dev/null 2>&1 || die "no container ${CTID} on this host (see: pct list)"
    [[ "$(pct status "${CTID}")" == "status: running" ]] \
      || die "container ${CTID} is not running; start it first (pct start ${CTID}), then re-run"
    pct exec "${CTID}" -- test -f /etc/systemd/system/tonearm.service \
      || die "container ${CTID} has no Tonearm installed (no /etc/systemd/system/tonearm.service); this mode only upgrades"
  fi
  log_info "only the binary (and the updater's helper units) are replaced and the service restarted; the config and the container settings stay as they are"
  prepare_binary
  push_and_install 1
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_step "Dry run finished: nothing was changed"
    log_info "would have upgraded container ${CTID}"
    return 0
  fi
  log_step "Done"
  log_info "upgraded container ${CTID}; check: pct exec ${CTID} -- journalctl -u tonearm -n 20 --no-pager"
}

# --ctid N --configure: the container's config (music share, sound card, hook script), then
# MPD and Tonearm inside it. Only for a container this script created.
configure_existing() {
  log_step "Existing container ${CTID} (--configure)"
  local was_running=0
  if [[ "${ON_PVE}" -eq 1 ]]; then
    pct config "${CTID}" >/dev/null 2>&1 || die "no container ${CTID} on this host (see: pct list)"
    ct_is_ours "${CTID}" \
      || die "container ${CTID} was not created by this script (its description lacks '${MARKER}'): --configure changes only containers this script created. Nothing was touched."
    [[ "$(pct status "${CTID}")" != "status: running" ]] || was_running=1
    log_info "container ${CTID} was created by this script; it is $([[ "${was_running}" -eq 1 ]] && echo running || echo stopped)"
  else
    log_info "(not a Proxmox host) would check that container ${CTID} exists and was created by this script"
  fi

  BINARY_FILE=""
  if [[ -n "${BINARY_PATH}" || -n "${RELEASE_VERSION}" ]]; then
    prepare_binary
  else
    log_info "no --binary or --version: the Tonearm binary inside the container stays as it is"
  fi

  extras_wanted || log_warn "nothing to add to the container's config: MUSIC_HOST_DIR, SOUND and HOOKSCRIPT are all unset in ${ENV_FILE}"
  build_plan
  check_subids
  log_step "Container config"
  diff_plan "${CTID}"
  if show_changes "${CTID}"; then
    if [[ "${was_running}" -eq 1 ]]; then
      log_info "container ${CTID} will be stopped for this change and started again afterwards"
      run pct shutdown "${CTID}" --timeout 60 --forceStop 1
    fi
    apply_changes "${CTID}"
  fi
  start_container
  if [[ "${BINARY_FILE}" == "" && "${ON_PVE}" -eq 1 ]]; then
    pct exec "${CTID}" -- test -x /usr/local/bin/tonearm \
      || die "container ${CTID} has no Tonearm binary yet: give --binary PATH or --version vX.Y.Z"
  fi
  push_and_install 2
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_step "Dry run finished: nothing was changed"
    log_info "would have configured container ${CTID}"
    return 0
  fi
  log_step "Done"
  log_info "container ${CTID} configured. Check: pct exec ${CTID} -- systemctl status mpd tonearm --no-pager"
}

provision() {
  prepare_binary
  # Plan the music share and sound card before anything exists, so a missing subuid line
  # stops the run while there is still nothing to clean up.
  build_plan
  check_subids
  ensure_template
  create_container
  start_container
  push_and_install 0
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_step "Dry run finished: nothing was changed"
    log_info "would have created container ${CTID:-<next free ID>} and installed Tonearm in it (it would listen on port ${HTTP_BIND##*:})"
    return 0
  fi
  log_step "Done"
  local ip=""
  ip="$(pct exec "${CTID}" -- hostname -I 2>/dev/null | awk '{print $1}' || true)"
  log_info "Tonearm is running in container ${CTID}${ip:+: http://${ip}:${HTTP_BIND##*:}/}"
  log_info "The container was created with: unprivileged, nesting on, no swap, tag 'tonearm'."
  log_info "Logs: pct exec ${CTID} -- journalctl -u tonearm -f   (shell: pct enter ${CTID})"
  [[ "${ADMIN_TOKEN}" != "true" ]] || log_info "Pairing link: pct exec ${CTID} -- runuser -u tonearm -- /usr/local/bin/tonearm --config /etc/tonearm/config.toml --pair-link"
}

main() {
  parse_args "$@"
  preflight
  load_settings
  if [[ -n "${CTID_ARG}" && "${CONFIGURE}" -eq 1 ]]; then
    configure_existing
  elif [[ -n "${CTID_ARG}" ]]; then
    upgrade_existing
  else
    provision
  fi
}

if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then main "$@"; fi
