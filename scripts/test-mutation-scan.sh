#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
scan="${here}/mutation-scan.sh"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT
failures=0

export GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@example.invalid
export GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@example.invalid
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_NOSYSTEM=1
export GITHUB_REPOSITORY=owner/repo
export SCAN_TITLE="Mutation scan"

check() {
	local what="$1"
	shift
	if "$@"; then
		echo "ok   ${what}"
	else
		echo "FAIL ${what}"
		failures=$((failures + 1))
	fi
}

has() { grep -qF -- "$2" "$1"; }
lacks() { ! grep -qF -- "$2" "$1"; }

mkdir -p "${work}/bin"
cat >"${work}/bin/gh" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"${GH_LOG}"
case "$*" in
*--paginate*) [[ -z "${GH_FAIL:-}" ]] || exit 1; cat "${GH_ISSUES}" ;;
*) for arg in "$@"; do [[ "${arg}" != body=@* ]] || cp "${arg#body=@}" "${GH_SENT}"; done ;;
esac
STUB
cat >"${work}/bin/cargo" <<'STUB'
#!/usr/bin/env bash
printf '%s\n' "$*" >>"${CARGO_LOG}"
if [[ " $* " == *" --list "* ]]; then
	printf 'a\nb\n'
else
	sleep "${CARGO_SLEEP:-0}"
	exit "${CARGO_EXIT:-0}"
fi
STUB
chmod +x "${work}/bin/gh" "${work}/bin/cargo"
export PATH="${work}/bin:${PATH}"
export GH_LOG="${work}/gh.log" GH_ISSUES="${work}/issues.json" GH_SENT="${work}/sent.md" CARGO_LOG="${work}/cargo.log"

issue() {
	jq -n --arg body "$1" --arg state "${2:-open}" --arg title "${3:-Mutation scan}" \
		'[{number: 7, title: $title, state: $state, body: $body}]' >"${GH_ISSUES}"
}

repo="${work}/repo"
git init -q "${repo}"
commit() {
	local path
	for path in "$@"; do
		mkdir -p "${repo}/$(dirname "${path}")"
		echo "x${RANDOM}" >>"${repo}/${path}"
	done
	git -C "${repo}" add -A
	git -C "${repo}" commit -qm c
	git -C "${repo}" rev-parse HEAD
}

decide() {
	local want="$1" event="$2" what="$3" got
	got="$(cd "${repo}" && "${scan}" decide "${event}" | sed -n 's/^scan=//p')" || got=error
	check "decide: ${what} -> ${want}" test "${got}" = "${want}"
}

base="$(commit crates/a/src/lib.rs)"
marker="Last completed scan: \`${base}\`"

issue "${marker}"
decide false schedule "nothing changed"
decide true workflow_dispatch "manual run of an unchanged tree"
commit docs/x.md README.md crates/a/README.md e2e/x.spec.ts fuzz/fuzz_targets/a.rs scripts/a.sh >/dev/null
decide false schedule "docs, browser tests, fuzz and scripts only"
issue "$(printf 'intro\r\n%s\r\nrest\r' "${marker}")"
decide false schedule "marker with CRLF line endings"
for path in crates/a/src/lib.rs crates/a/tests/t.rs crates/a/tests/fixtures/f.bin Cargo.toml crates/a/Cargo.toml Cargo.lock .cargo/config.toml; do
	before="$(git -C "${repo}" rev-parse HEAD)"
	issue "Last completed scan: \`${before}\`"
	commit "${path}" >/dev/null
	decide true schedule "changed ${path}"
done
issue "no marker here"
decide true schedule "no marker"
issue "Last completed scan: \`abc\`"
decide true schedule "unparsable marker"
issue "Last completed scan: \`0123456789012345678901234567890123456789\`"
decide true schedule "unreachable commit"
echo '[]' >"${GH_ISSUES}"
decide true schedule "no issue yet"
issue "Last completed scan: \`$(git -C "${repo}" rev-parse HEAD)\`" open "Something else"
decide true schedule "marker in another issue"
GH_FAIL=1 decide true schedule "issues cannot be read"

mutant() {
	jq -n --arg file "$1" --arg name "$2" --arg summary "$3" \
		'{scenario: {Mutant: {file: $file, name: ($file + ":" + $name)}}, summary: $summary}'
}

shard() {
	local dir="$1/shard-$2" status="$3" expected="$4"
	shift 4
	mkdir -p "${dir}/mutants.out"
	echo "${status}" >"${dir}/status"
	echo "${expected}" >"${dir}/expected"
	printf '%s\n' "$@" | jq -s '{outcomes: ([{scenario: "Baseline", summary: "Success"}] + .)}' \
		>"${dir}/mutants.out/outcomes.json"
}

sha=1111111111111111111111111111111111111111
report() {
	local status=0
	"${scan}" report "$1" "$2" "${sha}" https://example.invalid/run >"${work}/body.md" 2>"${work}/err" || status=$?
	echo "${status}"
}

r="${work}/clean"
shard "${r}" 0 2 3 \
	"$(mutant src/b.rs '1:1: replace one' MissedMutant)" \
	"$(mutant src/a.rs '2:2: replace two' CaughtMutant)" \
	"$(mutant src/a.rs '3:3: replace three' Timeout)"
shard "${r}" 1 0 2 \
	"$(mutant src/a.rs '4:4: replace four' Unviable)" \
	"$(mutant src/b.rs '5:5: replace five' CaughtMutant)"
check "report: survivors and timeouts stay green" test "$(report "${r}" 2)" = 0
check "report: records the commit" has "${work}/body.md" "Last completed scan: \`${sha}\`"
check "report: counts" has "${work}/body.md" "| 5 | 5 | 2 | 1 | 1 | 1 |"
check "report: survivors by file" has "${work}/body.md" "### src/b.rs (1)"
check "report: names the survivor" has "${work}/body.md" "src/b.rs:1:1: replace one"
check "report: names the timed out mutant" has "${work}/body.md" "src/a.rs:3:3: replace three"
check "report: caught mutants are not listed" lacks "${work}/body.md" "replace two"

unfinished() {
	local what="$1" dir="$2" named="$3"
	check "report: ${what} is red" test "$(report "${dir}" 2)" != 0
	check "report: ${what} is named" has "${work}/body.md" "${named}"
	check "report: ${what} records no commit" lacks "${work}/body.md" "Last completed scan:"
	check "report: ${what} says incomplete" has "${work}/body.md" "Incomplete"
}

ok_shard() { shard "$1" 0 0 1 "$(mutant src/a.rs '1:1: x' CaughtMutant)"; }

r="${work}/missing"
ok_shard "${r}"
unfinished "a shard with no result" "${r}" "shard 1/2: no result"

r="${work}/slow"
ok_shard "${r}"
shard "${r}" 1 124 4 "$(mutant src/c.rs '1:1: y' MissedMutant)"
unfinished "a shard over its time limit" "${r}" "shard 1/2: time limit, 1 of 4 tested"
check "report: keeps the survivors of an unfinished shard" has "${work}/body.md" "src/c.rs:1:1: y"

r="${work}/baseline"
ok_shard "${r}"
shard "${r}" 1 4 4
unfinished "a failing baseline" "${r}" "shard 1/2: tests fail without any mutation"

r="${work}/tool"
ok_shard "${r}"
shard "${r}" 1 70 4
unfinished "a tool error" "${r}" "shard 1/2: cargo mutants exit 70"

r="${work}/short"
ok_shard "${r}"
shard "${r}" 1 2 3 "$(mutant src/c.rs '1:1: y' MissedMutant)"
unfinished "fewer outcomes than mutants" "${r}" "shard 1/2: 1 of 3 tested"

r="${work}/corrupt"
ok_shard "${r}"
shard "${r}" 1 0 1
echo '{"outcomes": [' >"${r}/shard-1/mutants.out/outcomes.json"
unfinished "a truncated result file" "${r}" "shard 1/2: unreadable result"

r="${work}/nothing"
shard "${r}" 0 0 0
shard "${r}" 1 0 0
check "report: no mutants at all is red" test "$(report "${r}" 2)" != 0
check "report: no mutants at all records no commit" lacks "${work}/body.md" "Last completed scan:"

r="${work}/huge"
many=()
for i in $(seq 1 3000); do
	many+=("{\"scenario\":{\"Mutant\":{\"file\":\"src/f$((i % 40)).rs\",\"name\":\"src/f$((i % 40)).rs:${i}:1: replace a_rather_long_function_name with Default::default()\"}},\"summary\":\"MissedMutant\"}")
done
shard "${r}" 0 2 3000 "${many[@]}"
check "report: thousands of survivors stay green" test "$(SCAN_FULL="${work}/full.md" report "${r}" 1)" = 0
check "report: body fits an issue" test "$(wc -c <"${work}/body.md")" -le 62000
check "report: says what was left out" has "${work}/body.md" "more not shown"
check "report: every file keeps its count" has "${work}/body.md" "| src/f39.rs | 75 |"
check "report: keeps the commit" has "${work}/body.md" "Last completed scan: \`${sha}\`"
check "report: the full list has every survivor" test "$(grep -c 'a_rather_long' "${work}/full.md")" = 3000

publish() {
	: >"${GH_LOG}"
	rm -f "${GH_SENT}"
	echo "the body" >"${work}/body.md"
	"${scan}" publish "${work}/body.md" >/dev/null
}

echo '[]' >"${GH_ISSUES}"
publish
check "publish: creates the issue" has "${GH_LOG}" "repos/owner/repo/issues -f title=Mutation scan"
check "publish: sends the body" has "${GH_SENT}" "the body"
check "publish: looks only at the workflow's own issues" has "${GH_LOG}" "creator=github-actions%5Bbot%5D"
check "publish: looks at closed issues too" has "${GH_LOG}" "state=all"
issue old open
publish
check "publish: updates in place" has "${GH_LOG}" "-X PATCH repos/owner/repo/issues/7"
check "publish: does not create a second one" lacks "${GH_LOG}" "-f title="
issue old closed
publish
check "publish: reopens a closed issue" has "${GH_LOG}" "-f state=open"
if GH_FAIL=1 publish 2>/dev/null; then listed=0; else listed=1; fi
check "publish: fails when issues cannot be listed" test "${listed}" = 1
check "publish: and creates nothing" lacks "${GH_LOG}" "-f title="

run_shard() {
	: >"${CARGO_LOG}"
	rm -rf "${work}/out"
	local status=0
	"${scan}" run "$@" >/dev/null 2>&1 || status=$?
	echo "${status}"
}

check "run: caught everything is green" test "$(run_shard 1 4 "${work}/out")" = 0
check "run: records the status" test "$(cat "${work}/out/shard-1/status")" = 0
check "run: records the expected count" test "$(cat "${work}/out/shard-1/expected")" = 2
check "run: asks for its own shard" has "${CARGO_LOG}" "--shard 1/4 --sharding round-robin"
check "run: scans the whole workspace" has "${CARGO_LOG}" "mutants --workspace"
for code in 2 3; do
	check "run: cargo mutants exit ${code} is green" test "$(CARGO_EXIT=${code} run_shard 0 1 "${work}/out")" = 0
done
for code in 1 4 70; do
	check "run: cargo mutants exit ${code} is red" test "$(CARGO_EXIT=${code} run_shard 0 1 "${work}/out")" != 0
done
check "run: a shard over its limit is red" test "$(SCAN_LIMIT=1 CARGO_SLEEP=20 run_shard 0 1 "${work}/out")" != 0
check "run: and records it" test "$(cat "${work}/out/shard-0/status")" = 124
check "run: passes extra arguments on" test "$(SCAN_ARGS='--file x.rs' run_shard 0 1 "${work}/out")" = 0
check "run: extra arguments reach the listing and the scan" test "$(grep -c -- '--file x.rs' "${CARGO_LOG}")" = 2

((failures == 0)) || {
	echo "${failures} failure(s)"
	exit 1
}
