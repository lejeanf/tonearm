#!/usr/bin/env bash
# Tonearm: the beta container (guide: docs/DEVELOPMENT.md, "Beta environment").
#
# A second Tonearm container next to production, for testing branches before they are merged:
# MPD streams over HTTP instead of playing on a sound card, the music share is mounted
# read-only, the updater is off (a beta never turns into a release behind your back), and root
# accepts SSH logins with one key only, so scripts/beta-deploy.sh can push builds to it.
#
# It drives deploy/proxmox-setup.sh with a generated settings file, then adds the beta-only
# parts. Run as root on the Proxmox host, from a checkout of this repository. Idempotent: a
# second run with the same arguments changes only what differs.
set -euo pipefail

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
TAG="tonearm-beta"
MARKER_FILE="/etc/tonearm/beta"
UPDATER_DROPIN="/etc/systemd/system/tonearm-update.service.d/beta.conf"
SSHD_DROPIN="/etc/ssh/sshd_config.d/10-tonearm-beta.conf"
# Caches under /var/lib/tonearm that only grow (fetched or computed files, named by content):
# --copy-caches adds what the source has and the beta lacks, and leaves the beta's state alone.
CACHE_DIRS=(radio-logos thumbs lidarr-covers waveform)

DRY_RUN=0
WORKDIR=""
ACTION="setup"
CTID="" IP="" GATEWAY="" DNS="" HWADDR="" BRIDGE="vmbr0" STORAGE="local-lvm"
PUBKEY="" HOSTS="" PROXY="" HOOKSCRIPT="" COPY_FROM="" VERSION="" BINARY=""
MUSIC_HOST_DIR="" MUSIC_UID="" MUSIC_GID="" STREAM_PORT=8000 MEMORY_MB=768
PROD_CTID="${PROD_CTID:-}"

# shellcheck source-path=SCRIPTDIR source=lib/common.sh
source "${SCRIPT_DIR}/lib/common.sh"

usage() {
  cat <<'USAGE'
Tonearm beta container

Usage:
  deploy/beta-ct.sh --ctid N --ip ADDR/CIDR --gateway ADDR --pubkey 'ssh-ed25519 ...' \
                    [options] [--dry-run]           create, or bring in line (idempotent)
  deploy/beta-ct.sh --ctid N --destroy             stop and delete the beta container
  deploy/beta-ct.sh --ctid N --reset ...           --destroy, then create it again
  deploy/beta-ct.sh --ctid N --copy-from N --copy-caches
                                                   add the caches the beta lacks, any time

Required to create:
  --ctid N            Container ID; it must be free or a container this script created
                      (tagged tonearm-beta). Any other container is refused.
  --ip ADDR/CIDR      Fixed address, e.g. 192.0.2.14/24.
  --gateway ADDR      The router.
  --pubkey KEY        The public key allowed to log in as root (one line, in quotes).

Options:
  --dns ADDR          DNS server (default: the gateway).
  --hwaddr MAC        Fixed MAC address, to reserve the address in the router beforehand.
  --bridge NAME       Default vmbr0.            --storage NAME   Default local-lvm.
  --memory MIB        Default 768.              --stream-port N  Default 8000.
  --music DIR         The music directory on the host, mounted read-only at /mnt/music.
  --music-uid N, --music-gid N
                      The owner of DIR (stat -c '%u %g' DIR), mapped 1:1 as in production.
  --hosts LIST        Host names to accept (allowed_hosts), comma separated.
  --proxy LIST        Reverse proxies to trust (trusted_proxies), comma separated.
  --hookscript ID     Proxmox hook script, e.g. local:snippets/wait-nas.sh.
  --copy-from N       Once, when the container is created (or with --copy-state): copy
                      Tonearm's and MPD's state from container N: everything in
                      /var/lib/tonearm and /var/lib/mpd (settings with the cuemix-web and
                      Lidarr addresses, radios, playlists, play counts and ratings, the
                      library database, the caches) except secrets.json (API keys) and the
                      updater's files.
  --prod-ctid N       Production's container ID (or PROD_CTID in the environment): refuse
                      any action on it, as a second guard next to the tonearm-beta tag.
  --copy-state        Copy the state again now (needs --copy-from); the beta's own is replaced.
  --copy-caches       Only add the cache files container N has and the beta lacks (station
                      logos, thumbnails, Lidarr covers, waveforms), services running; the
                      beta's settings, radios and playlists stay. Needs only --ctid and
                      --copy-from. Safe to repeat.
  --version vX.Y.Z    Release to install when creating (default: the latest release).
  --binary PATH       A static binary to install instead of a release.
  -n, --dry-run       Print what would be done, change nothing.
  -h, --help          This help.

Re-running on an existing beta keeps the binary that was deployed into it.
USAGE
}

COPY_NOW=0
parse_args() {
  while [[ $# -gt 0 ]]; do
    local opt="$1"
    case "${opt}" in
      -h|--help) usage; exit 0 ;;
      -n|--dry-run) DRY_RUN=1 ;;
      --destroy) ACTION="destroy" ;;
      --reset) ACTION="reset" ;;
      --copy-state) COPY_NOW=1 ;;
      --copy-caches) ACTION="copy-caches" ;;
      --ctid|--ip|--gateway|--dns|--hwaddr|--bridge|--storage|--memory|--stream-port|--music|--music-uid|--music-gid|--hosts|--proxy|--hookscript|--copy-from|--version|--binary|--pubkey|--prod-ctid)
        [[ $# -ge 2 ]] || die "${opt} needs a value"
        case "${opt}" in
          --ctid) CTID="$2" ;; --ip) IP="$2" ;; --gateway) GATEWAY="$2" ;; --dns) DNS="$2" ;;
          --hwaddr) HWADDR="$2" ;; --bridge) BRIDGE="$2" ;; --storage) STORAGE="$2" ;;
          --memory) MEMORY_MB="$2" ;; --stream-port) STREAM_PORT="$2" ;;
          --music) MUSIC_HOST_DIR="$2" ;; --music-uid) MUSIC_UID="$2" ;; --music-gid) MUSIC_GID="$2" ;;
          --hosts) HOSTS="$2" ;; --proxy) PROXY="$2" ;; --hookscript) HOOKSCRIPT="$2" ;;
          --copy-from) COPY_FROM="$2" ;; --version) VERSION="$2" ;; --binary) BINARY="$2" ;;
          --pubkey) PUBKEY="$2" ;; --prod-ctid) PROD_CTID="$2" ;;
        esac
        shift ;;
      *) log_err "unknown option: ${opt}"; usage >&2; exit 2 ;;
    esac
    shift
  done
  [[ "${CTID}" =~ ^[1-9][0-9]{2,8}$ ]] || die "--ctid N is required (100 or more)"
  [[ -z "${PROD_CTID}" || "${PROD_CTID}" =~ ^[1-9][0-9]{2,8}$ ]] || die "--prod-ctid must be a container ID"
  [[ "${CTID}" != "${PROD_CTID}" ]] || die "--ctid ${CTID} is production (--prod-ctid): refusing"
  [[ "${ACTION}" == "destroy" ]] && return 0
  [[ -z "${COPY_FROM}" || "${COPY_FROM}" =~ ^[1-9][0-9]{2,8}$ ]] || die "--copy-from must be a container ID"
  [[ "${COPY_FROM}" != "${CTID}" ]] || die "--copy-from must be another container"
  if [[ "${ACTION}" == "copy-caches" ]]; then
    [[ -n "${COPY_FROM}" ]] || die "--copy-caches needs --copy-from N"
    return 0
  fi
  is_ipv4_cidr "${IP}" || die "--ip must be a fixed address with its prefix, e.g. 192.0.2.14/24"
  is_ipv4 "${GATEWAY}" || die "--gateway must be an IPv4 address"
  DNS="${DNS:-${GATEWAY}}"
  [[ "${PUBKEY}" =~ ^(ssh-ed25519|ecdsa-sha2-nistp[0-9]+|ssh-rsa)\ [A-Za-z0-9+/=]+(\ [^[:cntrl:]]*)?$ ]] \
    || die "--pubkey must be one public key line, e.g. 'ssh-ed25519 AAAA... comment'"
  [[ "${COPY_NOW}" -eq 0 || -n "${COPY_FROM}" ]] || die "--copy-state needs --copy-from N"
  [[ -z "${VERSION}" || -z "${BINARY}" ]] || die "give --version or --binary, not both"
  [[ "${STREAM_PORT}" =~ ^[1-9][0-9]{3,4}$ ]] || die "--stream-port must be a port from 1000 to 65535"
  [[ "${MEMORY_MB}" =~ ^[1-9][0-9]{2,}$ ]] || die "--memory must be 128 or more"
}

have() { command -v "$1" >/dev/null 2>&1; }
ct_exists() { pct config "$1" >/dev/null 2>&1 || qm config "$1" >/dev/null 2>&1; }
ct_is_beta() { pct config "$1" 2>/dev/null | grep -Eq "^tags:.*(^|[ ;:])${TAG}([;[:space:]]|$)"; }
ct_running() { [[ "$(pct status "$1" 2>/dev/null)" == "status: running" ]]; }
# in_ct CMD... : a shell command inside the beta container.
in_ct() { run pct exec "${CTID}" -- sh -c "$1"; }

preflight() {
  log_step "Preflight"
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    [[ "$(id -u)" -eq 0 ]] || die "run as root on the Proxmox host"
    have pct || die "pct not found: this is not a Proxmox VE host"
  fi
  [[ -x "${SCRIPT_DIR}/proxmox-setup.sh" ]] || die "deploy/proxmox-setup.sh is missing (run from a repository checkout)"
}

destroy() {
  log_step "Destroy container ${CTID}"
  if ! have pct || ! ct_exists "${CTID}"; then
    log_info "no container ${CTID}: nothing to destroy"
    return 0
  fi
  ct_is_beta "${CTID}" || die "container ${CTID} is not tagged ${TAG}: refusing to destroy it"
  if ct_running "${CTID}"; then run pct stop "${CTID}"; fi
  run pct destroy "${CTID}" --purge 1
  did "container ${CTID} destroyed" "destroy container ${CTID}"
}

latest_version() {
  [[ -z "${VERSION}" && -z "${BINARY}" ]] || return 0
  VERSION="$(curl -fsSL https://api.github.com/repos/lejeanf/tonearm/releases/latest \
    | sed -n 's/^ *"tag_name": *"\(v[^"]*\)".*/\1/p' | head -n 1 || true)"
  [[ -n "${VERSION}" ]] || die "could not find the latest release; pass --version vX.Y.Z"
  log_info "latest release: ${VERSION}"
}

write_env() {
  local f="$1"
  {
    printf 'CTID=%s\nCT_HOSTNAME=tonearm-beta\nBRIDGE=%s\nIP=%s\nGATEWAY=%s\nDNS=%s\n' \
      "${CTID}" "${BRIDGE}" "${IP}" "${GATEWAY}" "${DNS}"
    printf 'HWADDR=%s\nTAGS="tonearm;%s"\nSTORAGE=%s\nMEMORY_MB=%s\nONBOOT=1\nSOUND=0\n' \
      "${HWADDR}" "${TAG}" "${STORAGE}" "${MEMORY_MB}"
    printf 'MUSIC_HOST_DIR=%s\nMUSIC_UID=%s\nMUSIC_GID=%s\nMUSIC_READONLY=1\nMPD_HTTPD_PORT=%s\n' \
      "${MUSIC_HOST_DIR}" "${MUSIC_UID}" "${MUSIC_GID}" "${STREAM_PORT}"
    printf 'HOOKSCRIPT=%s\nEXTRA_ALLOWED_HOSTS=%s\nTRUSTED_PROXIES=%s\nADMIN_TOKEN=false\n' \
      "${HOOKSCRIPT}" "${HOSTS}" "${PROXY}"
  } >"${f}"
}

# The container itself, through proxmox-setup.sh. Returns 0 when it was just created.
CREATED=0
setup_container() {
  WORKDIR="$(mktemp -d)"
  write_env "${WORKDIR}/beta.env"
  local -a setup=("${SCRIPT_DIR}/proxmox-setup.sh" --env "${WORKDIR}/beta.env")
  [[ "${DRY_RUN}" -eq 0 ]] || setup+=(--dry-run)
  if have pct && ct_exists "${CTID}"; then
    ct_is_beta "${CTID}" || die "ID ${CTID} is used by a guest that is not tagged ${TAG}: pick a free ID"
    log_step "Container ${CTID} exists: bringing it in line (the deployed binary stays)"
    [[ -z "${BINARY}${VERSION}" ]] || log_warn "--binary/--version are ignored for an existing beta: deploy with scripts/beta-deploy.sh"
    # proxmox-setup's own --configure skips what is already there.
    "${setup[@]}" --ctid "${CTID}" --configure
  else
    latest_version
    if [[ -n "${BINARY}" ]]; then setup+=(--binary "${BINARY}"); else setup+=(--version "${VERSION}"); fi
    log_step "Creating container ${CTID} with proxmox-setup.sh"
    "${setup[@]}"
    CREATED=1
  fi
}

beta_extras() {
  log_step "Beta-only settings inside container ${CTID}"
  in_ct "install -d -m 0755 /etc/tonearm && printf 'This is a Tonearm beta (deploy/beta-ct.sh).\n' >${MARKER_FILE}"

  # The updater stays installed but does nothing here: a signed release must not replace a beta.
  # The unit's ExecStopPost still removes the request, so the path unit does not loop.
  in_ct "install -d -m 0755 ${UPDATER_DROPIN%/*} && printf '[Service]\nExecStart=\nExecStart=/bin/echo \"beta: updates are off, deploy with scripts/beta-deploy.sh\"\n' >${UPDATER_DROPIN} && systemctl daemon-reload"

  in_ct "command -v sshd >/dev/null || { apt-get update -qq && DEBIAN_FRONTEND=noninteractive apt-get install -y -qq openssh-server; }"
  in_ct "printf 'PermitRootLogin prohibit-password\nPasswordAuthentication no\nKbdInteractiveAuthentication no\n' >${SSHD_DROPIN}"
  # The key, added once; other keys already there are left alone.
  # shellcheck disable=SC2016 # $1 is expanded by the container's shell
  run pct exec "${CTID}" -- sh -c 'install -d -m 0700 /root/.ssh && touch /root/.ssh/authorized_keys && chmod 0600 /root/.ssh/authorized_keys && { grep -qxF -- "$1" /root/.ssh/authorized_keys || printf "%s\n" "$1" >>/root/.ssh/authorized_keys; }' sh "${PUBKEY}"
  in_ct "sshd -t && systemctl enable --now ssh >/dev/null 2>&1 && systemctl reload ssh"
  did "SSH: root by key only" "set SSH to root by key only"
}

# Tonearm's and MPD's state from another container, through tar (no temporary copy).
copy_state() {
  log_step "Copying state from container ${COPY_FROM}"
  if [[ "${DRY_RUN}" -eq 0 ]]; then
    if ! ct_exists "${COPY_FROM}" || ! ct_running "${COPY_FROM}"; then die "container ${COPY_FROM} must exist and run"; fi
  fi
  in_ct "systemctl stop tonearm mpd"
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would copy /var/lib/tonearm (without secrets.json and the updater's files) and /var/lib/mpd"
  else
    pct exec "${COPY_FROM}" -- tar -C /var/lib/tonearm -cf - --exclude=./secrets.json --exclude='./update*' . \
      | pct exec "${CTID}" -- tar -C /var/lib/tonearm -xf - --no-same-owner
    pct exec "${COPY_FROM}" -- tar -C /var/lib/mpd -cf - . \
      | pct exec "${CTID}" -- tar -C /var/lib/mpd -xf - --no-same-owner
  fi
  in_ct "chown -R tonearm:tonearm /var/lib/tonearm && chown -R mpd:audio /var/lib/mpd"
  in_ct "systemctl start mpd tonearm"
  did "state copied from ${COPY_FROM}" "copy the state from ${COPY_FROM}"
}

# The cache folders of another container, merged in: files the beta has are kept, the rest is
# added. thumbs/covers.json is the beta's own index of its library, not a cache.
copy_caches() {
  log_step "Copying caches from container ${COPY_FROM}"
  if [[ "${DRY_RUN}" -eq 1 ]]; then
    log_info "would add the files of ${CACHE_DIRS[*]} (in /var/lib/tonearm) that container ${CTID} lacks"
    return 0
  fi
  ct_exists "${CTID}" || die "no container ${CTID}"
  ct_is_beta "${CTID}" || die "container ${CTID} is not tagged ${TAG}: refusing to write into it"
  if ! ct_running "${CTID}" || ! ct_exists "${COPY_FROM}" || ! ct_running "${COPY_FROM}"; then
    die "containers ${CTID} and ${COPY_FROM} must exist and run"
  fi
  # Only the folders the source has; an empty archive when it has none.
  # shellcheck disable=SC2016 # expanded by the source container's shell
  pct exec "${COPY_FROM}" -- sh -c 'cd /var/lib/tonearm && for d; do [ -d "$d" ] && printf "%s
" "$d"; done | tar -cf - --exclude=./thumbs/covers.json --exclude=thumbs/covers.json -T -' sh "${CACHE_DIRS[@]}"     | pct exec "${CTID}" -- tar -C /var/lib/tonearm -xf - --no-same-owner --skip-old-files
  # shellcheck disable=SC2016 # expanded by the beta's shell
  pct exec "${CTID}" -- sh -c 'cd /var/lib/tonearm && for d; do [ -d "$d" ] || continue; chown -R tonearm:tonearm "$d"; echo "  $d: $(find "$d" -type f | wc -l) files"; done' sh "${CACHE_DIRS[@]}"
  did "caches added from ${COPY_FROM}" "add the caches from ${COPY_FROM}"
}

report() {
  log_step "Done"
  [[ "${DRY_RUN}" -eq 0 ]] || { log_info "dry run: nothing was changed"; return 0; }
  local ip="${IP%/*}"
  pct exec "${CTID}" -- systemctl is-active mpd tonearm ssh || log_warn "a service is not running: pct exec ${CTID} -- journalctl -b --no-pager | tail -50"
  log_info "web:    http://${ip}:8080/"
  log_info "stream: http://${ip}:${STREAM_PORT}/"
  log_info "SSH host key (check it on the first connection):"
  pct exec "${CTID}" -- ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub
}

main() {
  parse_args "$@"
  preflight
  case "${ACTION}" in
    destroy) destroy; return 0 ;;
    copy-caches) copy_caches; return 0 ;;
    reset) destroy ;;
  esac
  setup_container
  beta_extras
  if [[ -n "${COPY_FROM}" && ( "${CREATED}" -eq 1 || "${COPY_NOW}" -eq 1 ) ]]; then copy_state; fi
  report
}

if [[ "${BASH_SOURCE[0]}" == "${0}" ]]; then main "$@"; fi
