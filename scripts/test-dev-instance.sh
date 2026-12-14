#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
script="${here}/dev-instance.sh"
work="$(mktemp -d)"
trap 'if [[ -n "${live_name:-}" ]]; then "${script}" down "${live_name}" >/dev/null 2>&1 || true; fi; rm -rf "${work}"' EXIT
export XDG_STATE_HOME="${work}/state" XDG_CACHE_HOME="${work}/cache"

failures=0
fail() { echo "FAIL: $*"; failures=$((failures + 1)); }

diff -u - <("${script}" --help) <<'EOF' || fail "--help changed"
Throwaway local Tonearm instances: one server + one MPD + a sample library per name.
See docs/DEVELOPMENT.md.

  scripts/dev-instance.sh up [NAME] [--port N] [--no-build] [--music DIR] [--cuemix URL]
                                    [--httpd] [--host ADDR] [--online-covers] [--messy]
  scripts/dev-instance.sh down [NAME] [--purge]
  scripts/dev-instance.sh status [NAME]
  scripts/dev-instance.sh logs [NAME] [-f]
  scripts/dev-instance.sh port [NAME]      (prints the port NAME maps to)

NAME defaults to the current git branch, else the worktree folder name.
EOF

p1="$("${script}" port alpha)"
p2="$("${script}" port beta)"
[[ "${p1}" == "$("${script}" port alpha)" ]] || fail "port is not stable"
[[ "${p1}" != "${p2}" ]] || fail "alpha and beta share port ${p1}"
for p in "${p1}" "${p2}" "$("${script}" port feat/some_branch)"; do
  ((p >= 18100 && p <= 18999)) || fail "port ${p} outside 18100-18999"
done
[[ "$("${script}" port feat/x)" == "$("${script}" port feat-x)" ]] || fail "slash and dash names differ"
[[ "$("${script}" port a --port 20000)" == 20000 ]] || fail "--port ignored"
[[ "$("${script}" port --port 20001 a)" == 20001 ]] || fail "option before name ignored"
[[ -n "$("${script}" port)" ]] || fail "default name has no port"

for bad in "up --port 80" "up --port abc" "up --bogus" "up a b" "up --music /nonexistent-dir" "frobnicate" "up --port"; do
  # shellcheck disable=SC2086
  if "${script}" ${bad} >/dev/null 2>&1; then fail "should be refused: ${bad}"; fi
done
[[ "$("${script}" status)" == "no instances" ]] || fail "status of an empty root"
"${script}" down never-created >/dev/null || fail "down of an unknown instance must succeed"

python3 "${here}/dev-samples.py" "${work}/music" >/dev/null
tracks="$(find "${work}/music" -name '*.flac' | wc -l)"
((tracks >= 20)) || fail "only ${tracks} sample tracks"
find "${work}/music" -name '*.flac' | while read -r f; do
  [[ "$(head -c 4 "${f}")" == fLaC ]] || { echo "FAIL: ${f} is not FLAC"; exit 1; }
done || failures=$((failures + 1))
[[ -f "${work}/music/Aurora Vale/Glass Harbor/cover.jpg" ]] || fail "missing cover.jpg"
[[ ! -f "${work}/music/Aurora Vale/Night Signals/cover.jpg" ]] || fail "unexpected cover.jpg"

bin="${1:-${TONEARM_BIN:-${here}/../target/release/tonearm}}"
mpd="${MPD_BIN:-$(command -v mpd || true)}"
if [[ -x "${bin}" && -n "${mpd}" ]]; then
  live_name="selftest-$$"
  mkdir -p "${XDG_STATE_HOME}/tonearm-dev/${live_name}/bin"
  cp "${bin}" "${XDG_STATE_HOME}/tonearm-dev/${live_name}/bin/tonearm"
  "${script}" up "${live_name}" --no-build
  port="$("${script}" port "${live_name}")"
  curl -fsS "http://127.0.0.1:${port}/api/health" >/dev/null || fail "health"
  hits="$(curl -fsS "http://127.0.0.1:${port}/api/library/search?q=Low%20Tide")"
  [[ "${hits}" == *"Aurora Vale"* ]] || fail "library search did not find the sample artist: ${hits}"
  "${script}" status "${live_name}" | grep -q 'tonearm up' || fail "status says down"
  "${script}" down "${live_name}"
  "${script}" down "${live_name}"
  if curl -fsS "http://127.0.0.1:${port}/api/health" >/dev/null 2>&1; then fail "still answering after down"; fi
  live_name=""
else
  echo "live cycle skipped (needs MPD and a built tonearm binary)"
fi

if [[ "${failures}" -ne 0 ]]; then
  echo "${failures} case(s) failed"
  exit 1
fi
echo "all cases passed"
