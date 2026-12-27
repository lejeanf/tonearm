#!/usr/bin/env bash
set -euo pipefail

title="${SCAN_TITLE:-Mutation scan}"
marker='Last completed scan:'
salt=475
chunks=(1 2 3 4 5 6 7)
days=(Monday Tuesday Wednesday Thursday Friday Saturday Sunday)
section_limit=8500
data_limit="${SCAN_DATA_LIMIT:-4294967296}"

find_issue() {
	gh api --paginate "repos/${GITHUB_REPOSITORY}/issues?state=all&creator=github-actions%5Bbot%5D&per_page=100" |
		jq -s -c --arg title "${title}" \
			'[add // [] | .[] | select(.title == $title and (.pull_request | not))] | sort_by(.number) | .[0] // empty'
}

code_changed_since() {
	local paths path
	paths="$(git diff --name-only --no-renames "$1" HEAD)" || return 0
	while IFS= read -r path; do
		case "${path}" in
		fuzz/*) ;;
		*.rs | Cargo.toml | */Cargo.toml | Cargo.lock | .cargo/* | crates/*/tests/*) return 0 ;;
		esac
	done <<<"${paths}"
	return 1
}

heading() {
	printf '## Chunk %s (%s)' "$1" "${days[$1 - 1]}"
}

section_of() {
	tr -d '\r' <<<"$1" | awk -v head="## Chunk $2 " '/^## Chunk [1-7] /{on = index($0, head) == 1} on'
}

marker_in() {
	local pattern="(^|"$'\n'")${marker} \`([0-9a-f]{40})\`"
	[[ "$1" =~ ${pattern} ]] && echo "${BASH_REMATCH[2]}"
}

chunk_of() {
	local hash
	hash="$(printf '%s' "${salt}:$1" | sha256sum)"
	echo $((16#${hash:0:8} % ${#chunks[@]} + 1))
}

chunk_files() {
	local files file
	files="$(cargo mutants --workspace --list-files)" || return 1
	while IFS= read -r file; do
		[[ -z "${file}" || "$(chunk_of "${file}")" != "$1" ]] || echo "${file}"
	done <<<"${files}"
}

decision() {
	local scan="$1" picked="$2" reason="$3" matrix
	matrix="$(jq -nc --arg picked "${picked}" --argjson shards "${SHARDS:-24}" \
		'[$picked | split(" ")[] | tonumber as $chunk | range($shards) | {chunk: $chunk, shard: .}]')"
	printf 'scan=%s\nchunks=%s\nmatrix=%s\nreason=%s\n' "${scan}" "${picked}" "${matrix}" "${reason}"
}

decide() {
	local event="$1" pick="$2" chunk issue body last
	if [[ "${event}" == schedule ]]; then
		chunk="${pick##* }"
		[[ "${chunk}" != 0 ]] || chunk=7
	else
		chunk="${pick}"
		if [[ "${chunk}" == all ]]; then
			decision true "${chunks[*]}" "${event} run of every chunk"
			return
		fi
	fi
	if [[ ! "${chunk}" =~ ^[1-7]$ ]]; then
		echo "not a chunk: ${pick}" >&2
		return 64
	fi
	if [[ "${event}" != schedule ]]; then
		decision true "${chunk}" "${event} run of chunk ${chunk}"
		return
	fi
	issue="$(find_issue)" || issue=""
	body="$(jq -r '.body // ""' <<<"${issue}")"
	if ! last="$(marker_in "$(section_of "${body}" "${chunk}")")"; then
		decision true "${chunk}" "chunk ${chunk} has no completed scan on record"
	elif ! git cat-file -e "${last}^{commit}" 2>/dev/null; then
		decision true "${chunk}" "chunk ${chunk}: last scanned commit ${last} is not reachable"
	elif code_changed_since "${last}"; then
		decision true "${chunk}" "chunk ${chunk}: code changed since ${last}"
	else
		decision false "${chunk}" "chunk ${chunk}: unchanged since ${last}"
	fi
}

run_shard() {
	local chunk="$1" shard="$2" count="$3" out="$4/chunk-$1-shard-$2" status=0 extra=() only=() files file
	read -ra extra <<<"${SCAN_ARGS:-}"
	mkdir -p "${out}"
	files="$(chunk_files "${chunk}")"
	if [[ -z "${files}" ]]; then
		: >"${out}/list"
		echo 0 >"${out}/expected"
		echo 0 >"${out}/status"
		return
	fi
	while IFS= read -r file; do
		only+=(--file "${file}")
	done <<<"${files}"
	local select=(mutants --workspace --shard "${shard}/${count}" --sharding round-robin
		--timeout-multiplier 2 --minimum-test-timeout 60
		--build-timeout-multiplier 2 "${only[@]}" "${extra[@]}")
	cargo "${select[@]}" --list >"${out}/list"
	wc -l <"${out}/list" | tr -d ' ' >"${out}/expected"
	CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUNNER="prlimit --data=${data_limit}" \
		timeout --signal=INT --kill-after=60 "${SCAN_LIMIT:-320m}" \
		cargo "${select[@]}" --in-place --output "${out}" || status=$?
	((status != 137)) || status=124
	echo "${status}" >"${out}/status"
	case "${status}" in
	0 | 2 | 3) ;;
	*) return 1 ;;
	esac
}

# shellcheck disable=SC2016
render='
def size: utf8bytelength + 1;
def by_file: group_by(.file) | map({file: .[0].file, names: (map(.name) | sort)});
def listing($heading; $room):
  reduce (by_file[]) as $group ({lines: [], used: 0, left: 0};
    ["", "#### \($group.file) (\($group.names | length))", "```"] as $open
    | (($open | map(size) | add) + 4) as $frame
    | reduce $group.names[] as $name (. + {opened: false};
        (($name | size) + (if .opened then 0 else $frame end)) as $cost
        | if .used + $cost <= $room then
            .lines += (if .opened then [$name] else $open + [$name] end) | .used += $cost | .opened = true
          else .left += 1 end)
    | if .opened then .lines += ["```"] else . end)
  | if .lines == [] and .left == 0 then []
    else ["", "### \($heading)"] + .lines
      + (if .left > 0 then ["", "\(.left) more not shown: the full list is in the `mutation-report` artifact of [the run](\($url))."] else [] end)
    end;
def fitting($room):
  reduce .[] as $row ({rows: [], used: 0, left: 0};
    if .left == 0 and .used + ($row | size) <= $room then .rows += [$row] | .used += ($row | size)
    else .left += 1 end)
  | .rows + (if .left > 0 then ["", "\(.left) more files not shown."] else [] end);
[.outcomes[] | select(.summary == "MissedMutant")] as $missed
| [.outcomes[] | select(.summary == "Timeout")] as $slow
| ([$heading, "", "Scan of `\($sha)`, [run](\($url)).", ""]
   + (if .problems == [] then ["\($marker) `\($sha)`"]
      else ["**Incomplete scan.** What follows does not cover the whole chunk:", ""]
        + (.problems[:10] | map("- " + .))
        + (if (.problems | length) > 10 then ["- \((.problems | length) - 10) more"] else [] end)
      end)
   + ["",
      "| Mutants | Tested | Caught | Survived | Timed out | Unviable |",
      "|---|---|---|---|---|---|",
      "| \(.expected) | \(.outcomes | length) | \([.outcomes[] | select(.summary == "CaughtMutant")] | length) | \($missed | length) | \($slow | length) | \([.outcomes[] | select(.summary == "Unviable")] | length) |"]
  ) as $counts
| ($counts + (if $missed == [] then []
    else ["", "| File | Survivors |", "|---|---|"]
      + ($missed | by_file | map("| \(.file) | \(.names | length) |") | fitting($limit * 0.4 | floor)) end)) as $head
| ($limit - ($head | map(size) | add) - 600) as $room
| ($slow | listing("Timed out"; $room / 4 | floor)) as $timeouts
| $head + ($missed | listing("Survivors"; $room - ($timeouts | map(size) | add // 0))) + $timeouts
| .[]
'

report_chunk() {
	local results="$1" count="$2" chunk="$3" work="$4" shard dir status expected tested total=0
	local problems=()
	: >"${work}/outcomes"
	for ((shard = 0; shard < count; shard++)); do
		dir="${results}/chunk-${chunk}-shard-${shard}"
		local name="shard ${shard}/${count}"
		if ! status="$(cat "${dir}/status" 2>/dev/null)" || ! expected="$(cat "${dir}/expected" 2>/dev/null)"; then
			problems+=("${name}: no result")
			continue
		fi
		total=$((total + expected))
		tested=0
		if [[ -f "${dir}/mutants.out/outcomes.json" ]]; then
			if jq -c '.outcomes[] | select(.scenario | type == "object")
				| {file: .scenario.Mutant.file, name: .scenario.Mutant.name, summary}' \
				"${dir}/mutants.out/outcomes.json" >"${work}/shard" 2>/dev/null; then
				cat "${work}/shard" >>"${work}/outcomes"
				tested="$(jq -s '[.[] | select(.summary | IN("CaughtMutant", "MissedMutant", "Timeout", "Unviable"))] | length' "${work}/shard")"
			elif [[ "${status}" =~ ^[023]$ ]]; then
				problems+=("${name}: unreadable result")
				continue
			fi
		fi
		case "${status}" in
		0 | 2 | 3) ((tested == expected)) || problems+=("${name}: ${tested} of ${expected} tested") ;;
		124) problems+=("${name}: time limit, ${tested} of ${expected} tested") ;;
		4) problems+=("${name}: tests fail without any mutation") ;;
		*) problems+=("${name}: cargo mutants exit ${status}, ${tested} of ${expected} tested") ;;
		esac
	done
	((total > 0 || ${#problems[@]} > 0)) || problems+=("no mutants were found")
	jq -s --argjson expected "${total}" --args \
		'{outcomes: ., expected: $expected, problems: $ARGS.positional}' \
		"${problems[@]}" <"${work}/outcomes" >"${work}/all.json" || exit 1
	if ((${#problems[@]} > 0)); then
		printf "::error::chunk ${chunk}, %s\n" "${problems[@]}" >&2
		return 1
	fi
}

report() {
	local results="$1" count="$2" sha="$3" url="$4" sections="$5" chunk work status=0
	shift 5
	work="$(mktemp -d)"
	mkdir -p "${sections}"
	[[ -z "${SCAN_FULL:-}" ]] || : >"${SCAN_FULL}"
	for chunk in "$@"; do
		report_chunk "${results}" "${count}" "${chunk}" "${work}" || status=1
		render_body "${section_limit}" "${work}/all.json" "${sha}" "${url}" "${chunk}" >"${sections}/chunk-${chunk}.md"
		if [[ -n "${SCAN_FULL:-}" ]]; then
			render_body 100000000 "${work}/all.json" "${sha}" "${url}" "${chunk}" >>"${SCAN_FULL}"
		fi
	done
	rm -rf "${work}"
	return "${status}"
}

render_body() {
	jq -r --argjson limit "$1" --arg sha "$3" --arg url "$4" --arg heading "$(heading "$5")" \
		--arg marker "${marker}" "${render}" "$2"
}

merge() {
	local old="$1" sections="$2" chunk new previous kept
	echo "Mutation scan of the workspace in seven chunks, one a day. A chunk's section is rewritten when it runs."
	for chunk in "${chunks[@]}"; do
		previous="$(section_of "${old}" "${chunk}")"
		if [[ -f "${sections}/chunk-${chunk}.md" ]]; then
			new="$(cat "${sections}/chunk-${chunk}.md")"
			if ! marker_in "${new}" >/dev/null && kept="$(marker_in "${previous}")"; then
				new="${new%%$'\n'*}"$'\n\n'"${marker} \`${kept}\`"$'\n'"${new#*$'\n'}"
			fi
		else
			new="${previous:-$(heading "${chunk}")$'\n\n'Not scanned yet.}"
		fi
		printf '\n%s\n' "${new}"
	done
}

publish() {
	local sections="$1" issue number body reopen=()
	issue="$(find_issue)"
	body="$(mktemp)"
	merge "$(jq -r '.body // ""' <<<"${issue}")" "${sections}" >"${body}"
	if [[ -z "${issue}" ]]; then
		gh api "repos/${GITHUB_REPOSITORY}/issues" -f title="${title}" -F body=@"${body}" --jq .html_url
	else
		number="$(jq -r .number <<<"${issue}")"
		[[ "$(jq -r .state <<<"${issue}")" != closed ]] || reopen=(-f state=open)
		gh api -X PATCH "repos/${GITHUB_REPOSITORY}/issues/${number}" -F body=@"${body}" "${reopen[@]}" --jq .html_url
	fi
	rm -f "${body}"
}

case "${1:-}" in
decide) decide "$2" "$3" ;;
files) chunk_files "$2" ;;
run) run_shard "$2" "$3" "$4" "$5" ;;
report)
	shift
	report "$@"
	;;
publish) publish "$2" ;;
*)
	echo "usage: $0 decide EVENT CRON|CHUNK|all | files CHUNK | run CHUNK SHARD COUNT DIR | report DIR COUNT SHA URL OUT CHUNK... | publish OUT" >&2
	exit 64
	;;
esac
