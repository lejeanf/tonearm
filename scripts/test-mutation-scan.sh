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
if [[ " $* " == *" --list-files "* ]]; then
	[[ -z "${CARGO_LIST_FAIL:-}" ]] || exit 1
	cat "${CARGO_FILES}"
	exit 0
fi
if [[ " $* " == *" --list "* ]]; then
	files=()
	while (($#)); do
		[[ "$1" != --file ]] || files+=("$2")
		shift
	done
	((${#files[@]})) || mapfile -t files <"${CARGO_FILES}"
	for file in "${files[@]}"; do printf '%s:1:1: a\n%s:2:1: b\n' "${file}" "${file}"; done
else
	printf '%s\n' "${CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER:-}" >"${RUNNER_LOG}"
	ulimit -d >"${ULIMIT_LOG}"
	sleep "${CARGO_SLEEP:-0}"
	exit "${CARGO_EXIT:-0}"
fi
STUB
chmod +x "${work}/bin/gh" "${work}/bin/cargo"
export PATH="${work}/bin:${PATH}"
export GH_LOG="${work}/gh.log" GH_ISSUES="${work}/issues.json" GH_SENT="${work}/sent.md" CARGO_LOG="${work}/cargo.log" CARGO_FILES="${work}/files"
export RUNNER_LOG="${work}/runner.log" ULIMIT_LOG="${work}/ulimit.log"

issue() {
	jq -n --arg body "$1" --arg state "${2:-open}" --arg title "${3:-Mutation scan}" \
		'[{number: 7, title: $title, state: $state, body: $body}]' >"${GH_ISSUES}"
}

record() { printf '## Chunk %s (Day)\n\nLast completed scan: \x60%s\x60\n' "$1" "$2"; }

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
	local want="$1" event="$2" pick="$3" what="$4" got
	got="$(cd "${repo}" && "${scan}" decide "${event}" "${pick}" | sed -n 's/^scan=//p')" || got=error
	check "decide: ${what} -> ${want}" test "${got}" = "${want}"
}

output() {
	(cd "${repo}" && "${scan}" decide "$1" "$2" | sed -n "s/^$3=//p")
}

cron() { echo "43 2 * * $1"; }

base="$(commit crates/a/src/lib.rs)"
marker="$(record 3 "${base}")"

issue "${marker}"
decide false schedule "$(cron 3)" "nothing changed"
decide true schedule "$(cron 4)" "another chunk has no record"
decide true workflow_dispatch 3 "manual run of an unchanged chunk"
commit docs/x.md README.md crates/a/README.md e2e/x.spec.ts fuzz/fuzz_targets/a.rs scripts/a.sh >/dev/null
decide false schedule "$(cron 3)" "docs, browser tests, fuzz and scripts only"
issue "$(printf 'intro\r\n\r\n## Chunk 3 (Wednesday)\r\n\r\nLast completed scan: \x60%s\x60\r\nrest\r' "${base}")"
decide false schedule "$(cron 3)" "marker with CRLF line endings"
for path in crates/a/src/lib.rs crates/a/tests/t.rs crates/a/tests/fixtures/f.bin Cargo.toml crates/a/Cargo.toml Cargo.lock .cargo/config.toml; do
	before="$(git -C "${repo}" rev-parse HEAD)"
	issue "$(record 3 "${before}")"
	commit "${path}" >/dev/null
	decide true schedule "$(cron 3)" "changed ${path}"
done
head="$(git -C "${repo}" rev-parse HEAD)"
issue "$(record 2 "${base}"; echo; record 3 "${head}"; echo; record 4 "${base}")"
decide false schedule "$(cron 3)" "only its own section counts"
decide true schedule "$(cron 2)" "an older record in an earlier section"
issue "$(printf '## Chunk 3 (Wednesday)\n\nnothing\n\n'; record 4 "${head}")"
decide true schedule "$(cron 3)" "no record, the next section has one"
issue "$(record 3 abc)"
decide true schedule "$(cron 3)" "unparsable marker"
issue "$(record 3 0123456789012345678901234567890123456789)"
decide true schedule "$(cron 3)" "unreachable commit"
echo '[]' >"${GH_ISSUES}"
decide true schedule "$(cron 3)" "no issue yet"
issue "$(record 3 "${head}")" open "Something else"
decide true schedule "$(cron 3)" "marker in another issue"
GH_FAIL=1 decide true schedule "$(cron 3)" "issues cannot be read"

echo '[]' >"${GH_ISSUES}"
for day in 1 2 3 4 5 6; do
	check "decide: weekday ${day} scans chunk ${day}" test "$(output schedule "$(cron ${day})" chunks)" = "${day}"
done
check "decide: Sunday scans chunk 7" test "$(output schedule "$(cron 0)" chunks)" = 7
check "decide: a manual run of one chunk" test "$(output workflow_dispatch 5 chunks)" = 5
check "decide: a manual run of all" test "$(output workflow_dispatch all chunks)" = "1 2 3 4 5 6 7"
check "decide: a shard for every part of every chunk" \
	test "$(SHARDS=3 output workflow_dispatch all matrix | jq -c '[length, ([.[] | "\(.chunk)/\(.shard)"] | unique | length), .[0], .[-1]]')" \
	= '[21,21,{"chunk":1,"shard":0},{"chunk":7,"shard":2}]'
for bad in 0 8 x ""; do
	check "decide: chunk '${bad}' is refused" test "$(output workflow_dispatch "${bad}" scan 2>/dev/null || echo refused)" = refused
done

mutant() {
	jq -n --arg file "$1" --arg name "$2" --arg summary "$3" \
		'{scenario: {Mutant: {file: $file, name: ($file + ":" + $name)}}, summary: $summary}'
}

shard() {
	local dir="$1/chunk-${CHUNK:-1}-shard-$2" status="$3" expected="$4"
	shift 4
	mkdir -p "${dir}/mutants.out"
	echo "${status}" >"${dir}/status"
	echo "${expected}" >"${dir}/expected"
	printf '%s\n' "$@" | jq -s '{outcomes: ([{scenario: "Baseline", summary: "Success"}] + .)}' \
		>"${dir}/mutants.out/outcomes.json"
}

sha=1111111111111111111111111111111111111111
report() {
	local dir="$1" count="$2" status=0 chunk
	shift 2
	(($#)) || set -- 1
	rm -rf "${work}/sections"
	"${scan}" report "${dir}" "${count}" "${sha}" https://example.invalid/run "${work}/sections" "$@" 2>"${work}/err" || status=$?
	: >"${work}/body.md"
	for chunk in "$@"; do
		cat "${work}/sections/chunk-${chunk}.md" >>"${work}/body.md" 2>/dev/null || true
	done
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
check "report: a section for the chunk" has "${work}/body.md" "## Chunk 1 (Monday)"
check "report: records the commit" has "${work}/body.md" "Last completed scan: \`${sha}\`"
check "report: counts" has "${work}/body.md" "| 5 | 5 | 2 | 1 | 1 | 1 |"
check "report: survivors by file" has "${work}/body.md" "#### src/b.rs (1)"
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
echo '{"outcomes": [' >"${r}/chunk-1-shard-1/mutants.out/outcomes.json"
unfinished "a truncated result file" "${r}" "shard 1/2: unreadable result"

r="${work}/nothing"
shard "${r}" 0 0 0
shard "${r}" 1 0 0
check "report: no mutants at all is red" test "$(report "${r}" 2)" != 0
check "report: no mutants at all records no commit" lacks "${work}/body.md" "Last completed scan:"

r="${work}/two"
CHUNK=2 shard "${r}" 0 0 1 "$(mutant src/two.rs '1:1: x' MissedMutant)"
CHUNK=5 shard "${r}" 0 124 4 "$(mutant src/five.rs '1:1: y' MissedMutant)"
check "report: one unfinished chunk is red" test "$(report "${r}" 1 2 5)" != 0
check "report: the finished chunk records the commit" has "${work}/sections/chunk-2.md" "Last completed scan: \`${sha}\`"
check "report: the unfinished one does not" lacks "${work}/sections/chunk-5.md" "Last completed scan:"
check "report: chunks keep their own results" lacks "${work}/sections/chunk-2.md" "src/five.rs"
check "report: writes only the chunks of the run" test "$(cd "${work}/sections" && echo *)" = "chunk-2.md chunk-5.md"

r="${work}/huge"
for chunk in 1 2 3 4 5 6 7; do
	many=()
	for i in $(seq 1 600); do
		many+=("{\"scenario\":{\"Mutant\":{\"file\":\"crates/tonearm/src/quite/long/path/f$((i % 45)).rs\",\"name\":\"crates/tonearm/src/quite/long/path/f$((i % 45)).rs:${i}:1: replace a_rather_long_function_name with Default::default()\"}},\"summary\":\"$( ((i % 2)) && echo MissedMutant || echo Timeout)\"}")
	done
	CHUNK=${chunk} shard "${r}" 0 2 600 "${many[@]}"
done
check "report: thousands of survivors stay green" test "$(SCAN_FULL="${work}/full.md" report "${r}" 1 1 2 3 4 5 6 7)" = 0
check "report: says what was left out" has "${work}/body.md" "more not shown"
check "report: keeps the commit of every chunk" test "$(grep -c "^Last completed scan: \`${sha}\`" "${work}/body.md")" = 7
check "report: the full list has every one" test "$(grep -c '^crates/.*a_rather_long' "${work}/full.md")" = 4200
echo '[]' >"${GH_ISSUES}"
"${scan}" publish "${work}/sections" >/dev/null
check "publish: seven full sections fit an issue" test "$(wc -c <"${GH_SENT}")" -le 62000
check "publish: all seven are there" test "$(grep -c '^## Chunk [1-7] ' "${GH_SENT}")" = 7

publish() {
	: >"${GH_LOG}"
	rm -rf "${GH_SENT}" "${work}/sections"
	mkdir -p "${work}/sections"
	printf '## Chunk 2 (Tuesday)\n\n%s\n' "$1" >"${work}/sections/chunk-2.md"
	"${scan}" publish "${work}/sections" >/dev/null
}

section() { awk -v head="## Chunk $1 " '/^## Chunk [1-7] /{on = index($0, head) == 1} on' "${GH_SENT}"; }

echo '[]' >"${GH_ISSUES}"
publish "the body"
check "publish: creates the issue" has "${GH_LOG}" "repos/owner/repo/issues -f title=Mutation scan"
check "publish: sends the body" has "${GH_SENT}" "the body"
check "publish: a place for every chunk" test "$(grep -c '^## Chunk [1-7] ' "${GH_SENT}")" = 7
check "publish: says what was never scanned" test "$(grep -c '^Not scanned yet' "${GH_SENT}")" = 6
check "publish: looks only at the workflow's own issues" has "${GH_LOG}" "creator=github-actions%5Bbot%5D"
check "publish: looks at closed issues too" has "${GH_LOG}" "state=all"

old="$(
	printf 'intro\r\n\r\n'
	for chunk in 1 2 3 4 5 6 7; do
		printf '## Chunk %s (Day)\r\n\r\nLast completed scan: \x60%040d\x60\r\n\r\nresults of %s\r\n\r\n' "${chunk}" "${chunk}" "${chunk}"
	done
)"
issue "${old}" open
publish "new results"
check "publish: updates in place" has "${GH_LOG}" "-X PATCH repos/owner/repo/issues/7"
check "publish: does not create a second one" lacks "${GH_LOG}" "-f title="
for chunk in 1 3 4 5 6 7; do
	check "publish: leaves section ${chunk} alone" test "$(section ${chunk} | sed '/^$/d' | tr '\n' '|')" \
		= "## Chunk ${chunk} (Day)|Last completed scan: \`$(printf '%040d' ${chunk})\`|results of ${chunk}|"
done
section 2 >"${work}/two.md"
check "publish: rewrites the section of the run" has "${work}/two.md" "new results"
check "publish: and drops its old results" lacks "${work}/two.md" "results of 2"
check "publish: an unfinished chunk keeps its last completed commit" has "${work}/two.md" "Last completed scan: \`$(printf '%040d' 2)\`"
publish "Last completed scan: \`${sha}\`"
check "publish: a finished chunk replaces the commit" test "$(section 2 | grep -c '^Last completed scan:')" = 1
check "publish: with the new one" has "${GH_SENT}" "Last completed scan: \`${sha}\`"

issue old closed
publish x
check "publish: reopens a closed issue" has "${GH_LOG}" "-f state=open"
if GH_FAIL=1 publish x 2>/dev/null; then listed=0; else listed=1; fi
check "publish: fails when issues cannot be listed" test "${listed}" = 1
check "publish: and creates nothing" lacks "${GH_LOG}" "-f title="

run_shard() {
	: >"${CARGO_LOG}"
	rm -rf "${work}/out"
	local status=0
	"${scan}" run "$@" >/dev/null 2>&1 || status=$?
	echo "${status}"
}

printf 'crates/a/src/f%s.rs\n' $(seq 1 60) >"${CARGO_FILES}"
printf '%s\n' crates/a/src/lib.rs crates/a/build.rs crates/tonearm/src/tidy/id3.rs >>"${CARGO_FILES}"

part() {
	local chunk
	for chunk in 1 2 3 4 5 6 7; do
		check "partition: chunk ${chunk} runs" test "$(run_shard "${chunk}" 0 1 "${work}/out")" = 0
		cat "${work}/out/chunk-${chunk}-shard-0/list" >>"$1"
	done
}

: >"${work}/scanned"
part "${work}/scanned"
full="$(cargo mutants --workspace --list | sort)"
check "partition: the seven chunks are the full list" test "$(sort "${work}/scanned")" = "${full}"
check "partition: no mutant is in two chunks" test -z "$(sort "${work}/scanned" | uniq -d)"

of() {
	local chunk
	for chunk in 1 2 3 4 5 6 7; do
		! grep -qxF "$1" <<<"$("${scan}" files "${chunk}")" || printf '%s' "${chunk}"
	done
}

check "partition: a path keeps its chunk" test "$(of crates/tonearm/src/tidy/id3.rs) $(of crates/a/src/lib.rs) $(of crates/a/build.rs)" = "7 7 6"
before="$("${scan}" files 3)"
echo crates/a/src/added.rs >>"${CARGO_FILES}"
check "partition: a new file lands in exactly one chunk" test "$(of crates/a/src/added.rs | wc -c | tr -d ' ')" = 1
check "partition: and moves no other" test "$("${scan}" files 3 | grep -vxF crates/a/src/added.rs)" = "${before}"

check "run: caught everything is green" test "$(run_shard 7 1 4 "${work}/out")" = 0
check "run: records the status" test "$(cat "${work}/out/chunk-7-shard-1/status")" = 0
check "run: records the expected count" test "$(cat "${work}/out/chunk-7-shard-1/expected")" = "$(($("${scan}" files 7 | wc -l) * 2))"
check "run: asks for its own shard" has "${CARGO_LOG}" "--shard 1/4 --sharding round-robin"
check "run: asks for its own files" has "${CARGO_LOG}" "--file crates/a/src/lib.rs"
check "run: and not for those of another chunk" lacks "${CARGO_LOG}" "--file crates/a/build.rs"
check "run: scans the whole workspace" has "${CARGO_LOG}" "mutants --workspace"
check "run: a build that hangs is cut off" has "${CARGO_LOG}" "--build-timeout-multiplier 2"

under_runner() {
	local runner
	read -ra runner <"${RUNNER_LOG}"
	"${runner[@]}" "$@" >/dev/null 2>&1
}

allocates() { under_runner python3 -c "bytearray($1 << 20)"; }
refused() { ! allocates "$1"; }

check "memory: test binaries get a data limit of 4 GiB" test "$(cat "${RUNNER_LOG}")" = "prlimit --data=4294967296"
check "memory: cargo, rustc and the linker get none" test "$(cat "${ULIMIT_LOG}")" = "$(ulimit -d)"
check "memory: an allocation well under the limit works" allocates 1024
check "memory: one over the limit fails" refused 5120
check "memory: arguments reach the test binary" test "$(read -ra runner <"${RUNNER_LOG}" && "${runner[@]}" printf '%s|' --exact -q --data=1)" = "--exact|-q|--data=1|"
SCAN_DATA_LIMIT=$((256 << 20)) run_shard 7 1 4 "${work}/out" >/dev/null
check "memory: the limit can be set" refused 512

for code in 2 3; do
	check "run: cargo mutants exit ${code} is green" test "$(CARGO_EXIT=${code} run_shard 7 0 1 "${work}/out")" = 0
done
for code in 1 4 70; do
	check "run: cargo mutants exit ${code} is red" test "$(CARGO_EXIT=${code} run_shard 7 0 1 "${work}/out")" != 0
done
check "run: a shard over its limit is red" test "$(SCAN_LIMIT=1 CARGO_SLEEP=20 run_shard 7 0 1 "${work}/out")" != 0
check "run: and records it" test "$(cat "${work}/out/chunk-7-shard-0/status")" = 124
check "run: passes extra arguments on" test "$(SCAN_ARGS='--re x' run_shard 7 0 1 "${work}/out")" = 0
check "run: extra arguments reach the listing and the scan" test "$(grep -c -- '--re x' "${CARGO_LOG}")" = 2
check "run: a failing file listing is red" test "$(CARGO_LIST_FAIL=1 run_shard 7 0 1 "${work}/out")" != 0
check "run: and leaves no status" test ! -e "${work}/out/chunk-7-shard-0/status"
echo crates/a/build.rs >"${CARGO_FILES}"
check "run: a chunk with no files is green" test "$(run_shard 7 0 1 "${work}/out")" = 0
check "run: and never runs the whole code instead" test "$(grep -vc -- '--list-files' "${CARGO_LOG}")" = 0
check "run: with nothing expected" test "$(cat "${work}/out/chunk-7-shard-0/expected")" = 0

((failures == 0)) || {
	echo "${failures} failure(s)"
	exit 1
}
