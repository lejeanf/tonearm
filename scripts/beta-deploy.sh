#!/usr/bin/env bash
# Builds a branch, a pull request or a commit the way a release is built (the trunk interface
# embedded in the static musl server) and puts it on the beta container made by
# deploy/beta-ct.sh. See docs/DEVELOPMENT.md, "Beta environment".
#
#   scripts/beta-deploy.sh [REF]       REF: a branch (default main), a PR number, or a commit
#   scripts/beta-deploy.sh --rollback  back to the binary that ran before the last deploy
#   scripts/beta-deploy.sh --status    what the beta runs now
#   scripts/beta-deploy.sh --build-only [REF]   build, print the binary's path, deploy nothing
#
# Runs in Linux (WSL), non-interactive. Settings, all optional, in ~/.config/tonearm-beta.env:
#   BETA_SSH   ssh destination with key login, e.g. a ~/.ssh/config alias  (default tonearm-beta)
#   BETA_URL   the address printed at the end              (default http://<BETA_SSH>:8080)
#   BETA_REPO  GitHub repository for PR numbers and main   (default lejeanf/tonearm)
# A branch that exists in this checkout is built as it is here (pushed or not); main and PR
# numbers come from GitHub. Builds share one cache under ~/.cache/tonearm-beta.
set -euo pipefail

here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# The repository whose branches are built. A worktree made by Windows git points to its
# repository with a Windows path (gitdir: D:/...), which Linux git cannot follow.
src="$(cd "${here}/.." && pwd)"
if [[ -f "${src}/.git" ]]; then
  gitdir="$(sed -n 's/^gitdir: //p' "${src}/.git")"
  if [[ "${gitdir}" =~ ^([A-Za-z]):/(.*)$ ]]; then
    gitdir="/mnt/$(tr '[:upper:]' '[:lower:]' <<<"${BASH_REMATCH[1]}")/${BASH_REMATCH[2]}"
  fi
  src="${gitdir%/worktrees/*}"
fi
cache="${XDG_CACHE_HOME:-${HOME}/.cache}/tonearm-beta"
mirror="${cache}/repo.git"
wt="${cache}/worktree"
target_dir="${cache}/target"
musl="x86_64-unknown-linux-musl"

die() { echo "beta-deploy: $*" >&2; exit 1; }
say() { echo "==> $*"; }

usage() {
  sed -n '2,/^set -euo/p' "${BASH_SOURCE[0]}" | sed '$d' | sed 's/^# \{0,1\}//'
}

conf="${XDG_CONFIG_HOME:-${HOME}/.config}/tonearm-beta.env"
# shellcheck source=/dev/null
[[ ! -f "${conf}" ]] || source "${conf}"
BETA_SSH="${BETA_SSH:-tonearm-beta}"
BETA_URL="${BETA_URL:-http://${BETA_SSH}:8080}"
BETA_REPO="${BETA_REPO:-lejeanf/tonearm}"
ssh_opts=(-o BatchMode=yes -o ConnectTimeout=10)

# shellcheck disable=SC2029 # the remote commands are built here on purpose
beta() { ssh "${ssh_opts[@]}" "${BETA_SSH}" "$@"; }

# Refuses anything that is not a beta: production never takes these builds.
check_beta() {
  beta test -f /etc/tonearm/beta \
    || die "${BETA_SSH} is not a Tonearm beta (no /etc/tonearm/beta), or SSH failed: refusing to deploy"
}

status() {
  check_beta
  beta 'cat /etc/tonearm/beta-build 2>/dev/null || echo "no build deployed by beta-deploy.sh yet"; /usr/local/bin/tonearm --version; systemctl is-active tonearm mpd'
  echo "url: ${BETA_URL}"
}

rollback() {
  check_beta
  say "rolling back to the previous binary"
  beta 'set -e; cd /usr/local/bin; test -f tonearm.prev || { echo "no previous binary" >&2; exit 1; }
    mv tonearm tonearm.rolled-back; mv tonearm.prev tonearm; mv tonearm.rolled-back tonearm.prev
    [ ! -f /etc/tonearm/beta-build.prev ] || { mv /etc/tonearm/beta-build /etc/tonearm/beta-build.tmp; mv /etc/tonearm/beta-build.prev /etc/tonearm/beta-build; mv /etc/tonearm/beta-build.tmp /etc/tonearm/beta-build.prev; }
    systemctl restart tonearm'
  status
}

# resolve REF -> prints "SHA LABEL"
resolve() {
  local ref="$1" sha=""
  git -C "${mirror}" -c safe.directory="*" fetch -q --prune "${src}" '+refs/heads/*:refs/local/*'
  if [[ "${ref}" =~ ^[0-9]+$ ]]; then
    git -C "${mirror}" fetch -q "https://github.com/${BETA_REPO}.git" "+refs/pull/${ref}/head:refs/pr/${ref}" \
      || die "PR #${ref} not found on ${BETA_REPO}"
    sha="$(git -C "${mirror}" rev-parse "refs/pr/${ref}")"
    echo "${sha} PR #${ref}"
  elif [[ "${ref}" != "main" ]] && sha="$(git -C "${mirror}" rev-parse -q --verify "refs/local/${ref}^{commit}")"; then
    echo "${sha} ${ref}"
  elif git -C "${mirror}" fetch -q "https://github.com/${BETA_REPO}.git" "+refs/heads/${ref}:refs/remote/${ref}" 2>/dev/null; then
    sha="$(git -C "${mirror}" rev-parse "refs/remote/${ref}")"
    echo "${sha} ${ref}"
  elif sha="$(git -C "${mirror}" rev-parse -q --verify "${ref}^{commit}")"; then
    echo "${sha} ${ref}"
  else
    die "no branch, PR or commit called '${ref}'"
  fi
}

build() {
  local sha="$1"
  # shellcheck source=/dev/null
  if [[ -f "${HOME}/.cargo/env" ]]; then source "${HOME}/.cargo/env"; fi
  command -v cargo >/dev/null || die "cargo not found"
  command -v trunk >/dev/null || die "trunk not found (cargo install trunk --locked)"
  rustup target list --installed 2>/dev/null | grep -qx "${musl}" || die "missing Rust target: rustup target add ${musl}"
  command -v musl-gcc >/dev/null || die "missing musl-gcc: sudo apt-get install musl-tools"

  # The same path every time, so cargo's cache of the previous build applies.
  git -C "${mirror}" worktree remove --force "${wt}" 2>/dev/null || rm -rf -- "${wt}"
  git -C "${mirror}" worktree prune
  git -C "${mirror}" worktree add -q --detach "${wt}" "${sha}"
  export CARGO_TARGET_DIR="${target_dir}"
  # The interface only depends on these trees: when none changed, the last build of it is
  # reused (trunk is about half of a warm build).
  local ui_key ui_dir
  ui_key="$(git -C "${mirror}" rev-parse "${sha}:crates/tonearm-ui" "${sha}:crates/tonearm-proto" \
    "${sha}:Cargo.lock" "${sha}:Cargo.toml" | sha256sum | cut -c1-16)"
  ui_dir="${cache}/ui/${ui_key}"
  if [[ -f "${ui_dir}/index.html" ]]; then
    say "interface unchanged since an earlier build: reusing it"
  else
    say "building the interface (trunk)"
    (cd "${wt}/crates/tonearm-ui" && trunk build --release >"${cache}/trunk.log" 2>&1) \
      || { tail -n 30 "${cache}/trunk.log" >&2; die "trunk build failed (full log: ${cache}/trunk.log)"; }
    mkdir -p "${cache}/ui"
    rm -rf -- "${ui_dir}.tmp"
    cp -a "${wt}/crates/tonearm-ui/dist" "${ui_dir}.tmp"
    mv -- "${ui_dir}.tmp" "${ui_dir}"
    # Keep the five most recent.
    find "${cache}/ui" -mindepth 1 -maxdepth 1 -type d -printf '%T@ %p\n' | sort -rn | tail -n +6 \
      | cut -d' ' -f2- | xargs -r rm -rf --
  fi
  say "building the server (${musl})"
  (cd "${wt}" && TONEARM_UI_DIST="${ui_dir}" \
    cargo build --release --locked --target "${musl}" -p tonearm >"${cache}/cargo.log" 2>&1) \
    || { tail -n 30 "${cache}/cargo.log" >&2; die "cargo build failed (full log: ${cache}/cargo.log)"; }
  file -L -- "${target_dir}/${musl}/release/tonearm" | grep -Eq 'statically linked|static-pie linked' \
    || die "the build is not a static binary"
}

# Swap the binary, keep the old one as tonearm.prev, restart, and put it back when the new
# one does not answer /api/health within 30 s.
install_remote() {
  local info="$1"
  say "copying to ${BETA_SSH}"
  scp -q "${ssh_opts[@]}" "${target_dir}/${musl}/release/tonearm" "${BETA_SSH}:/usr/local/bin/tonearm.new"
  beta "bash -s -- $(printf '%q' "${info}")" <<'REMOTE' || die "deploy failed; the beta runs the previous build again"
set -e
cd /usr/local/bin
chmod 0755 tonearm.new
./tonearm.new --version >/dev/null
cp -p tonearm tonearm.prev
mv tonearm.new tonearm
[ ! -f /etc/tonearm/beta-build ] || cp -p /etc/tonearm/beta-build /etc/tonearm/beta-build.prev
printf '%s\n' "$1" >/etc/tonearm/beta-build
systemctl restart tonearm
for _ in $(seq 1 30); do
  curl -fsS -m 2 -o /dev/null http://127.0.0.1:8080/api/health && exit 0
  sleep 1
done
echo "the new build does not answer /api/health: putting the previous one back" >&2
journalctl -u tonearm -n 20 --no-pager >&2 || true
mv tonearm.prev tonearm
[ ! -f /etc/tonearm/beta-build.prev ] || mv /etc/tonearm/beta-build.prev /etc/tonearm/beta-build
systemctl restart tonearm
exit 1
REMOTE
}

deploy() {
  local ref="$1" build_only="${2:-0}" start sha label subject info
  start="${SECONDS}"
  mkdir -p "${cache}"
  exec 9>"${cache}/lock"
  flock -n 9 || die "another beta deploy is running"
  [[ -d "${mirror}" ]] || git init -q --bare "${mirror}"
  [[ "${build_only}" -eq 1 ]] || check_beta
  read -r sha label < <(resolve "${ref}")
  subject="$(git -C "${mirror}" log -1 --format='%h %s' "${sha}")"
  say "${label}: ${subject}"
  build "${sha}"
  if [[ "${build_only}" -eq 1 ]]; then
    say "built in $((SECONDS - start)) s: ${target_dir}/${musl}/release/tonearm"
    return 0
  fi
  info="ref=${label} commit=${sha} built=$(date -u +%FT%TZ)"
  install_remote "${info}"
  git -C "${mirror}" worktree remove --force "${wt}" 2>/dev/null || true
  say "done in $((SECONDS - start)) s"
  echo "version: $(beta /usr/local/bin/tonearm --version)"
  echo "commit:  ${subject} (${label})"
  echo "url:     ${BETA_URL}"
}

case "${1:-}" in
  -h|--help) usage ;;
  --status) status ;;
  --rollback) rollback ;;
  --build-only) deploy "${2:-main}" 1 ;;
  -*) die "unknown option: $1 (see --help)" ;;
  *) deploy "${1:-main}" ;;
esac
