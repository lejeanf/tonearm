#!/usr/bin/env bash
# Tonearm: Proxmox VE host setup (guide: docs/DEPLOYMENT.md).
#
# Creates an unprivileged Debian 13 LXC container, starts it, pushes the tonearm binary, the
# systemd unit and the example config into it and runs deploy/linux-setup.sh there. Run as
# root on the Proxmox host, from a checkout of this repository, with the settings in
# deploy/proxmox.env (copy deploy/proxmox.env.example).
#
# It only ever creates a container: it never destroys, resizes or reconfigures one, and it
# refuses to touch a container it did not create unless you name it with --ctid.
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
      *) log_err "unknown option: $1"; usage >&2; exit 2 ;;
    esac
    shift
  done
  if [[ -n "${BINARY_PATH}" && -n "${RELEASE_VERSION}" ]]; then
    die "give either --binary or --version, not both"
  fi
  if [[ -z "${BINARY_PATH}" && -z "${RELEASE_VERSION}" ]]; then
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

# ---------------------------------------------------------------------------
# Settings
# ---------------------------------------------------------------------------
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
  SSH_KEY_FILE="${SSH_KEY_FILE:-}"
  HTTP_BIND="${HTTP_BIND:-0.0.0.0:8080}"
  EXTRA_ALLOWED_HOSTS="${EXTRA_ALLOWED_HOSTS:-}"
  TRUSTED_PROXIES="${TRUSTED_PROXIES:-}"
  ADMIN_TOKEN="${ADMIN_TOKEN:-false}"
  CUEMIX_URL="${CUEMIX_URL:-}"

  # --ctid wins over CTID in the file and switches to the upgrade-only mode.
  if [[ -n "${CTID_ARG}" ]]; then
    CTID="${CTID_ARG}"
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

  if [[ "${ON_PVE}" -eq 1 ]]; then
    [[ -d "/sys/class/net/${BRIDGE}/bridge" ]] || die "bridge ${BRIDGE} does not exist on this host (see: ip -br link show type bridge)"
    pvesm status 2>/dev/null | awk -v s="${STORAGE}" 'NR>1 && $1==s {f=1} END {exit !f}' \
      || die "storage ${STORAGE} not found (see: pvesm status)"
    pvesm status 2>/dev/null | awk -v s="${TEMPLATE_STORAGE}" 'NR>1 && $1==s {f=1} END {exit !f}' \
      || die "template storage ${TEMPLATE_STORAGE} not found (see: pvesm status)"
  fi
}

# ---------------------------------------------------------------------------
# The binary
# ---------------------------------------------------------------------------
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

# ---------------------------------------------------------------------------
# Template and container
# ---------------------------------------------------------------------------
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
      return 0
    fi
    die "ID ${CTID} is already used by a guest this script did not create. Pick a free CTID in ${ENV_FILE}, or, to upgrade the binary inside an existing container, pass --ctid ${CTID} explicitly."
  fi

  if [[ "${IP}" != "dhcp" && "${ON_PVE}" -eq 1 ]] && have ping && ping -c1 -W1 "${IP%/*}" >/dev/null 2>&1; then
    die "${IP%/*} already answers a ping: choose a free address (IP in ${ENV_FILE})"
  fi

  local net="name=eth0,bridge=${BRIDGE}"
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
    --tags tonearm
    --description "${MARKER}: Tonearm music player web interface (unprivileged Debian 13)"
  )
  [[ -z "${DNS}" ]] || args+=(--nameserver "${DNS}")
  [[ -z "${SSH_KEY_FILE}" ]] || args+=(--ssh-public-keys "${SSH_KEY_FILE}")
  run pct create "${CTID}" "${TEMPLATE_VOLID}" "${args[@]}"
  log_info "container ${CTID} created"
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

# ---------------------------------------------------------------------------
# Install inside the container
# ---------------------------------------------------------------------------
push_and_install() {
  local upgrade_only="$1"
  log_step "Install into container ${CTID}"
  run pct exec "${CTID}" -- install -d -m 0700 "${CT_SETUP_DIR}" "${CT_SETUP_DIR}/deploy" "${CT_SETUP_DIR}/deploy/lib"
  run pct push "${CTID}" "${SCRIPT_DIR}/linux-setup.sh" "${CT_SETUP_DIR}/deploy/linux-setup.sh" --perms 0755
  run pct push "${CTID}" "${SCRIPT_DIR}/lib/common.sh" "${CT_SETUP_DIR}/deploy/lib/common.sh" --perms 0644
  run pct push "${CTID}" "${SCRIPT_DIR}/tonearm.service" "${CT_SETUP_DIR}/deploy/tonearm.service" --perms 0644
  run pct push "${CTID}" "${REPO_DIR}/config.example.toml" "${CT_SETUP_DIR}/config.example.toml" --perms 0644
  run pct push "${CTID}" "${BINARY_FILE}" "${CT_SETUP_DIR}/tonearm" --perms 0755

  local -a setup=("${CT_SETUP_DIR}/deploy/linux-setup.sh" --binary "${CT_SETUP_DIR}/tonearm")
  [[ "${upgrade_only}" -eq 0 ]] || setup+=(--binary-only)
  if [[ "${upgrade_only}" -eq 1 ]]; then
    run pct exec "${CTID}" -- "${setup[@]}"
  else
    # `env` hands the validated settings to the installer without any shell parsing them.
    run pct exec "${CTID}" -- env \
      "HTTP_BIND=${HTTP_BIND}" \
      "SERVER_HOSTNAME=${CT_HOSTNAME}" \
      "EXTRA_ALLOWED_HOSTS=${EXTRA_ALLOWED_HOSTS}" \
      "TRUSTED_PROXIES=${TRUSTED_PROXIES}" \
      "ADMIN_TOKEN=${ADMIN_TOKEN}" \
      "CUEMIX_URL=${CUEMIX_URL}" \
      "${setup[@]}"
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
  log_info "only the binary is replaced and the service restarted; the config and the container settings stay as they are"
  prepare_binary
  push_and_install 1
  log_step "Done"
  log_info "upgraded container ${CTID}; check: pct exec ${CTID} -- journalctl -u tonearm -n 20 --no-pager"
}

provision() {
  prepare_binary
  ensure_template
  create_container
  start_container
  push_and_install 0
  log_step "Done"
  local ip=""
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    ip="$(pct exec "${CTID}" -- hostname -I 2>/dev/null | awk '{print $1}' || true)"
  fi
  log_info "Tonearm is running in container ${CTID}${ip:+: http://${ip}:${HTTP_BIND##*:}/}"
  log_info "The container was created with: unprivileged, nesting on, no swap, tag 'tonearm'."
  log_info "Logs: pct exec ${CTID} -- journalctl -u tonearm -f   (shell: pct enter ${CTID})"
  [[ "${ADMIN_TOKEN}" != "true" ]] || log_info "Pairing link: pct exec ${CTID} -- runuser -u tonearm -- /usr/local/bin/tonearm --config /etc/tonearm/config.toml --pair-link"
}

main() {
  parse_args "$@"
  preflight
  load_settings
  if [[ -n "${CTID_ARG}" ]]; then
    upgrade_existing
  else
    provision
  fi
}

main "$@"
