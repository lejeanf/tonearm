#!/usr/bin/env bash
set -euo pipefail

here="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"
remote_dir=/usr/local/lib/tonearm-testlib

usage() {
  cat <<'USAGE'
Usage: scripts/beta-library.sh test|real|reset|status|tree

  test    point the beta's Tonearm and MPD at the writable test library (generated first)
  real    back to the real share, read-only, with the beta's own state
  reset   delete the test library and its state, and generate both again
  status  which library the beta uses
  tree    every file of the test library, its trash included, with owner and permissions

Runs in Linux (WSL). BETA_SSH (default tonearm-beta) is read from ~/.config/tonearm-beta.env.
USAGE
}

case "${1:-}" in
  test|real|reset|status|tree) ;;
  -h|--help) usage; exit 0 ;;
  *) usage >&2; exit 2 ;;
esac
[[ $# -eq 1 ]] || { usage >&2; exit 2; }

conf="${XDG_CONFIG_HOME:-${HOME}/.config}/tonearm-beta.env"
# shellcheck source=/dev/null
[[ ! -f "${conf}" ]] || source "${conf}"
BETA_SSH="${BETA_SSH:-tonearm-beta}"
ssh_opts=(-o BatchMode=yes -o ConnectTimeout=10)

# shellcheck disable=SC2029
beta() { ssh "${ssh_opts[@]}" -- "${BETA_SSH}" "$@"; }

beta test -f /etc/tonearm/beta \
  || { echo "beta-library: ${BETA_SSH} is not a Tonearm beta, or SSH failed: refusing" >&2; exit 1; }
beta mkdir -p "${remote_dir}"
scp -q "${ssh_opts[@]}" -- "${here}/beta-library-ct.sh" "${here}/beta-library-gen.py" "${BETA_SSH}:${remote_dir}/"
beta bash "${remote_dir}/beta-library-ct.sh" "$1"
