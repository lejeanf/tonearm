#!/usr/bin/env bash
# Builds one or several branches, pull requests or commits, merged onto main, the way a
# release is built (the trunk interface embedded in the static musl server) and puts the
# result on the beta container made by deploy/beta-ct.sh. See docs/DEVELOPMENT.md, "Beta
# environment".
#
#   scripts/beta-deploy.sh [REF...]    REF: a branch, a PR number or a commit (default: main
#                                      alone). Each REF is merged onto main in that order; a
#                                      conflict stops before anything is built.
#   scripts/beta-deploy.sh --status    what the beta runs now
#   scripts/beta-deploy.sh --rollback  back to the build that ran before the last deploy
#   scripts/beta-deploy.sh --build-only [REF...]   build, print the binary's path, deploy nothing
#
# Runs in Linux (WSL), non-interactive. Settings, all optional, in ~/.config/tonearm-beta.env:
#   BETA_SSH   ssh destination with key login, e.g. a ~/.ssh/config alias  (default tonearm-beta)
#   BETA_URL   the address printed at the end              (default http://<BETA_SSH>:8080)
#   BETA_REPO  GitHub repository for PR numbers and main   (default lejeanf/tonearm)
# main, PR numbers and origin/<branch> come from GitHub; another branch is taken from this
# checkout as it is here (pushed or not), else from GitHub. CHANGELOG.md and app.css are
# merged by union. A PR's code (build scripts included) runs here and as root on the beta:
# deploy only PRs you trust. Builds share one cache under ~/.cache/tonearm-beta.
# The beta shows what it runs: a "Beta" pill in the interface, Settings > Server, and
# /var/lib/tonearm/beta-build.txt.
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
beta() { ssh "${ssh_opts[@]}" -- "${BETA_SSH}" "$@"; }

# Refuses anything that is not a beta: production never takes these builds.
check_beta() {
  beta test -f /etc/tonearm/beta \
    || die "${BETA_SSH} is not a Tonearm beta (no /etc/tonearm/beta), or SSH failed: refusing to deploy"
}

build_file=/var/lib/tonearm/beta-build.txt

status() {
  check_beta
  beta "cat ${build_file} 2>/dev/null || echo 'no build deployed by beta-deploy.sh yet'; /usr/local/bin/tonearm --version; systemctl is-active tonearm mpd"
  echo "url: ${BETA_URL}"
}

rollback() {
  check_beta
  say "rolling back to the previous build"
  beta "bash -s -- $(printf '%q' "${build_file}")" <<'REMOTE' || die "rollback failed: the previous build does not answer /api/health either"
set -e
file="$1"
cd /usr/local/bin
test -f tonearm.prev || { echo "no previous build to go back to" >&2; exit 1; }
mv tonearm tonearm.rolled-back; mv tonearm.prev tonearm; mv tonearm.rolled-back tonearm.prev
if [ -f "${file}.prev" ]; then
  mv "${file}" "${file}.tmp"; mv "${file}.prev" "${file}"; mv "${file}.tmp" "${file}.prev"
fi
systemctl restart tonearm
for _ in $(seq 1 30); do
  curl -fsS -m 2 -o /dev/null http://127.0.0.1:8080/api/health 2>/dev/null && exit 0
  sleep 1
done
journalctl -u tonearm -n 20 --no-pager >&2 || true
exit 1
REMOTE
  status
}

fetch_local() {
  git -C "${mirror}" -c safe.directory="*" fetch -q --prune "${src}" '+refs/heads/*:refs/local/*'
}

# resolve REF -> prints "SHA LABEL" (LABEL without spaces)
resolve() {
  local ref="$1" sha=""
  if [[ "${ref}" =~ ^#?([0-9]+)$ ]]; then
    local n="${BASH_REMATCH[1]}"
    git -C "${mirror}" fetch -q "https://github.com/${BETA_REPO}.git" "+refs/pull/${n}/head:refs/pr/${n}" \
      || die "PR #${n} not found on ${BETA_REPO}"
    echo "$(git -C "${mirror}" rev-parse "refs/pr/${n}") PR#${n}"
  elif [[ "${ref}" == origin/* ]]; then
    ref="${ref#origin/}"
    git -C "${mirror}" fetch -q "https://github.com/${BETA_REPO}.git" "+refs/heads/${ref}:refs/remote/${ref}"       || die "no branch ${ref} on ${BETA_REPO}"
    echo "$(git -C "${mirror}" rev-parse "refs/remote/${ref}") ${ref}"
  elif [[ "${ref}" != "main" ]] && sha="$(git -C "${mirror}" rev-parse -q --verify "refs/local/${ref}^{commit}")"; then
    echo "${sha} ${ref}"
  elif git -C "${mirror}" fetch -q "https://github.com/${BETA_REPO}.git" "+refs/heads/${ref}:refs/remote/${ref}" 2>/dev/null; then
    echo "$(git -C "${mirror}" rev-parse "refs/remote/${ref}") ${ref}"
  elif sha="$(git -C "${mirror}" rev-parse -q --verify "${ref}^{commit}")"; then
    echo "${sha} ${sha:0:7}"
  else
    die "no branch, PR or commit called '${ref}'"
  fi
}

# Checks out main, merges every REF onto it in order, and fills BUILD (one line: what the
# build is made of) and BUILD_LINES (the same, one "label sha subject" per line).
BUILD="" BUILD_LINES=""
prepare() {
  local sha label base files
  fetch_local
  read -r base label < <(resolve main)
  # The same path every time, so cargo's cache of the previous build applies.
  git -C "${mirror}" worktree remove --force "${wt}" 2>/dev/null || rm -rf -- "${wt}"
  git -C "${mirror}" worktree prune
  git -C "${mirror}" worktree add -q --detach "${wt}" "${base}"
  BUILD="main@${base:0:7}"
  BUILD_LINES="main ${base} $(git -C "${mirror}" log -1 --format=%s "${base}")"
  for ref in "$@"; do
    [[ "${ref}" != "main" ]] || continue
    read -r sha label < <(resolve "${ref}")
    say "merging ${label} ($(git -C "${mirror}" log -1 --format='%h %s' "${sha}"))"
    # A throwaway merge commit, never pushed: any identity does.
    if ! git -C "${wt}" -c user.name=beta-deploy -c user.email=beta-deploy@localhost \
      merge -q --no-ff --no-edit -m "beta: merge ${label}" "${sha}" >/dev/null 2>&1; then
      files="$(git -C "${wt}" diff --name-only --diff-filter=U | sed 's/^/    /')"
      git -C "${wt}" merge --abort 2>/dev/null || true
      die "${label} conflicts with ${BUILD}; nothing was built or deployed. Conflicting files:
${files:-    (git reported no file; try merging by hand)}
Rebase ${label} on main (or on the branches before it), or deploy it on its own."
    fi
    BUILD+=" + ${label}@${sha:0:7}"
    BUILD_LINES+=$'\n'"${label} ${sha} $(git -C "${mirror}" log -1 --format=%s "${sha}")"
  done
}

build() {
  # shellcheck source=/dev/null
  if [[ -f "${HOME}/.cargo/env" ]]; then source "${HOME}/.cargo/env"; fi
  command -v cargo >/dev/null || die "cargo not found"
  command -v trunk >/dev/null || die "trunk not found (cargo install trunk --locked)"
  command -v wasm-split-cli >/dev/null || die "wasm-split-cli not found (cargo install --locked wasm_split_cli_support@0.2.5 --features build-binary)"
  rustup target list --installed 2>/dev/null | grep -qx "${musl}" || die "missing Rust target: rustup target add ${musl}"
  command -v musl-gcc >/dev/null || die "missing musl-gcc: sudo apt-get install musl-tools"

  export CARGO_TARGET_DIR="${target_dir}"
  # The interface only depends on these trees: when none changed, the last build of it is
  # reused (trunk is about half of a warm build).
  local ui_key ui_dir
  ui_key="$(git -C "${wt}" rev-parse HEAD:crates/tonearm-ui HEAD:crates/tonearm-proto \
    HEAD:Cargo.lock HEAD:Cargo.toml | sha256sum | cut -c1-16)"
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
  # TONEARM_BETA_BUILD is compiled in: the interface shows it, releases never set it.
  (cd "${wt}" && TONEARM_UI_DIST="${ui_dir}" TONEARM_BETA_BUILD="${BUILD}" \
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
  scp -q "${ssh_opts[@]}" -- "${target_dir}/${musl}/release/tonearm" "${BETA_SSH}:/usr/local/bin/tonearm.new"
  beta "bash -s -- $(printf '%q' "${build_file}") $(printf '%q' "${info}")" <<'REMOTE' || die "deploy failed; the beta runs the previous build again"
set -e
file="$1"
cd /usr/local/bin
chmod 0755 tonearm.new
./tonearm.new --version >/dev/null
cp -p tonearm tonearm.prev
mv tonearm.new tonearm
[ ! -f "${file}" ] || cp -p "${file}" "${file}.prev"
printf '%s\n' "$2" >"${file}"
chmod 0644 "${file}"
systemctl restart tonearm
for _ in $(seq 1 30); do
  curl -fsS -m 2 -o /dev/null http://127.0.0.1:8080/api/health 2>/dev/null && exit 0
  sleep 1
done
echo "the new build does not answer /api/health: putting the previous one back" >&2
journalctl -u tonearm -n 20 --no-pager >&2 || true
mv tonearm.prev tonearm
[ ! -f "${file}.prev" ] || mv "${file}.prev" "${file}"
systemctl restart tonearm
exit 1
REMOTE
}

deploy() {
  local build_only="$1" start
  shift
  start="${SECONDS}"
  mkdir -p "${cache}"
  exec 9>"${cache}/lock"
  flock -n 9 || die "another beta deploy is running"
  [[ -d "${mirror}" ]] || git init -q --bare "${mirror}"
  # Branches append to the same places of these files: keep every side's lines. Set in the
  # mirror only, never in the repository's .gitattributes.
  mkdir -p "${mirror}/info"
  local f
  for f in CHANGELOG.md crates/tonearm-ui/style/app.css; do
    grep -qxF "${f} merge=union" "${mirror}/info/attributes" 2>/dev/null \
      || echo "${f} merge=union" >>"${mirror}/info/attributes"
  done
  [[ "${build_only}" -eq 1 ]] || check_beta
  prepare "$@"
  say "build: ${BUILD}"
  build
  if [[ "${build_only}" -eq 1 ]]; then
    say "built in $((SECONDS - start)) s: ${target_dir}/${musl}/release/tonearm"
    return 0
  fi
  install_remote "build: ${BUILD}
built: $(date -u +%FT%TZ)
${BUILD_LINES}"
  git -C "${mirror}" worktree remove --force "${wt}" 2>/dev/null || true
  say "done in $((SECONDS - start)) s"
  echo "version: $(beta /usr/local/bin/tonearm --version)"
  echo "live:"
  printf '%s\n' "${BUILD_LINES}" | sed 's/^/  /'
  echo "url:     ${BETA_URL}"
}

case "${1:-}" in
  -h|--help) usage ;;
  --status) status ;;
  --rollback) rollback ;;
  --build-only) shift; deploy 1 "$@" ;;
  -*) die "unknown option: $1 (see --help)" ;;
  *) deploy 0 "$@" ;;
esac
