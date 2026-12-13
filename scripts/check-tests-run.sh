#!/usr/bin/env bash
set -euo pipefail

usage() {
  echo "usage: $0 [--prove] [ROOT]" >&2
  exit 2
}

check() {
  local root=$1 ci=$1/.github/workflows/ci.yml missing=0 examined=0
  local spec name script runner
  shopt -s nullglob

  for spec in "$root"/e2e/*.spec.ts; do
    name=$(basename "$spec")
    runner=""
    while read -r script; do
      if grep -qE "npm --prefix e2e run $script( |\"|$)" "$ci"; then
        runner=$script
        break
      fi
    done < <(python3 -I -c '
import json, sys
for script, line in json.load(open(sys.argv[1]))["scripts"].items():
    if sys.argv[2] in line.split():
        print(script)
' "$root/e2e/package.json" "$name")
    examined=$((examined + 1))
    if [[ -n $runner ]]; then
      echo "ok    e2e/$name: npm run $runner"
    else
      echo "NEVER e2e/$name: no npm script that ci.yml runs names it"
      missing=$((missing + 1))
    fi
  done

  for script in "$root"/scripts/test-*.sh; do
    name=scripts/$(basename "$script")
    examined=$((examined + 1))
    if grep -qE "(^|[ \"])$name( |\"|$)" "$ci"; then
      echo "ok    $name: ci.yml"
    else
      echo "NEVER $name: ci.yml does not run it"
      missing=$((missing + 1))
    fi
  done

  local defaults crate
  defaults=$(grep '^default-members' "$root/Cargo.toml" || true)
  for crate in "$root"/crates/*; do
    grep -rqE '#\[(tokio::)?test' "$crate/src" "$crate/tests" 2>/dev/null || continue
    name=$(basename "$crate")
    examined=$((examined + 1))
    if grep -qE "cargo test .*-p $name( |$)" "$ci"; then
      echo "ok    crates/$name tests: cargo test -p $name"
    elif [[ $defaults == *"\"crates/$name\""* ]] && grep -qE 'cargo test --locked *$' "$ci"; then
      echo "ok    crates/$name tests: cargo test (default member)"
    else
      echo "NEVER crates/$name tests: no cargo test in ci.yml reaches them"
      missing=$((missing + 1))
    fi
  done

  echo "$examined test sets examined, $missing that CI never runs"
  [[ $examined -gt 0 && $missing -eq 0 ]]
}

expect_failure() {
  local what=$1 root=$2
  if check "$root" >"$root/out.txt"; then
    echo "NOT CAUGHT: $what"
    return 1
  fi
  echo "caught: $what: $(grep -m1 '^NEVER' "$root/out.txt" || tail -1 "$root/out.txt")"
}

prove() {
  local root=$1
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
  fresh() {
    rm -rf "$work/repo"
    mkdir -p "$work/repo/.github/workflows" "$work/repo/e2e" "$work/repo/scripts" \
      "$work/repo/crates/ran/src" "$work/repo/crates/other/src"
    printf 'default-members = ["crates/ran"]\n' >"$work/repo/Cargo.toml"
    printf '#[test]\n' >"$work/repo/crates/ran/src/lib.rs"
    printf '{"scripts":{"a":"playwright test a.spec.ts"}}\n' >"$work/repo/e2e/package.json"
    touch "$work/repo/e2e/a.spec.ts" "$work/repo/scripts/test-a.sh"
    printf 'run: cargo test --locked\nrun: npm --prefix e2e run a\nrun: scripts/test-a.sh\n' \
      >"$work/repo/.github/workflows/ci.yml"
  }

  fresh
  check "$work/repo" >"$work/repo/out.txt" || {
    echo "a tree where everything runs is refused"
    cat "$work/repo/out.txt"
    return 1
  }
  echo "passes: a tree where everything runs"
  fresh
  touch "$work/repo/e2e/b.spec.ts"
  expect_failure "a spec in no npm script" "$work/repo"
  fresh
  printf '{"scripts":{"a":"playwright test a.spec.ts","b":"playwright test b.spec.ts"}}\n' \
    >"$work/repo/e2e/package.json"
  touch "$work/repo/e2e/b.spec.ts"
  expect_failure "a script ci.yml does not run" "$work/repo"
  fresh
  touch "$work/repo/scripts/test-b.sh"
  expect_failure "a shell test ci.yml does not run" "$work/repo"
  fresh
  printf '#[test]\n' >"$work/repo/crates/other/src/lib.rs"
  expect_failure "a crate whose tests nothing runs" "$work/repo"
  fresh
  rm "$work/repo/e2e/a.spec.ts" "$work/repo/scripts/test-a.sh" "$work/repo/crates/ran/src/lib.rs"
  : >"$work/repo/e2e/.keep"
  expect_failure "nothing to examine" "$work/repo" 2>/dev/null
}

mode=check
if [[ ${1-} == --prove ]]; then
  mode=prove
  shift
fi
[[ $# -le 1 ]] || usage
root=${1:-$(cd "$(dirname "$0")/.." && pwd)}
"$mode" "$root"
