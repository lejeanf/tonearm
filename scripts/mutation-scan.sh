#!/usr/bin/env bash
set -euo pipefail

title="${SCAN_TITLE:-Mutation scan}"
marker='Last completed scan:'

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

decide() {
	local issue body last pattern
	if [[ "$1" != schedule ]]; then
		printf 'scan=true\nreason=%s run\n' "$1"
		return
	fi
	issue="$(find_issue)" || issue=""
	body="$(jq -r '.body // ""' <<<"${issue}")"
	pattern="(^|"$'\n'")${marker} \`([0-9a-f]{40})\`"
	if [[ ! "${body}" =~ ${pattern} ]]; then
		printf 'scan=true\nreason=no completed scan on record\n'
		return
	fi
	last="${BASH_REMATCH[2]}"
	if ! git cat-file -e "${last}^{commit}" 2>/dev/null; then
		printf 'scan=true\nreason=last scanned commit %s is not reachable\n' "${last}"
	elif code_changed_since "${last}"; then
		printf 'scan=true\nreason=code changed since %s\n' "${last}"
	else
		printf 'scan=false\nreason=unchanged since %s\n' "${last}"
	fi
}

run_shard() {
	local shard="$1" count="$2" out="$3/shard-$1" status=0 extra=()
	read -ra extra <<<"${SCAN_ARGS:-}"
	local select=(mutants --workspace --shard "${shard}/${count}" --sharding round-robin
		--timeout-multiplier 2 --minimum-test-timeout 60 "${extra[@]}")
	mkdir -p "${out}"
	cargo "${select[@]}" --list >"${out}/list"
	wc -l <"${out}/list" | tr -d ' ' >"${out}/expected"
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
    ["", "### \($group.file) (\($group.names | length))", "```"] as $open
    | (($open | map(size) | add) + 4) as $frame
    | reduce $group.names[] as $name (. + {opened: false};
        (($name | size) + (if .opened then 0 else $frame end)) as $cost
        | if .used + $cost <= $room then
            .lines += (if .opened then [$name] else $open + [$name] end) | .used += $cost | .opened = true
          else .left += 1 end)
    | if .opened then .lines += ["```"] else . end)
  | if .lines == [] and .left == 0 then []
    else ["", "## \($heading)"] + .lines
      + (if .left > 0 then ["", "\(.left) more not shown: the full list is in the `mutation-report` artifact of the run."] else [] end)
    end;
[.outcomes[] | select(.summary == "MissedMutant")] as $missed
| [.outcomes[] | select(.summary == "Timeout")] as $slow
| (["Weekly mutation scan of `\($sha)`, [run](\($url)).", ""]
   + (if .problems == [] then ["\($marker) `\($sha)`"]
      else ["**Incomplete scan.** What follows does not cover the whole code:", ""] + (.problems | map("- " + .)) end)
   + ["",
      "| Mutants | Tested | Caught | Survived | Timed out | Unviable |",
      "|---|---|---|---|---|---|",
      "| \(.expected) | \(.outcomes | length) | \([.outcomes[] | select(.summary == "CaughtMutant")] | length) | \($missed | length) | \($slow | length) | \([.outcomes[] | select(.summary == "Unviable")] | length) |"]
   + (if $missed == [] then []
      else ["", "| File | Survivors |", "|---|---|"] + ($missed | by_file | map("| \(.file) | \(.names | length) |")) end)
  ) as $head
| ($limit - ($head | map(size) | add) - 600) as $room
| ($slow | listing("Timed out"; $room / 4 | floor)) as $timeouts
| $head + ($missed | listing("Survivors"; $room - ($timeouts | map(size) | add // 0))) + $timeouts
| .[]
'

report() {
	local results="$1" count="$2" sha="$3" url="$4" shard dir status expected tested total=0
	local work problems=()
	work="$(mktemp -d)"
	: >"${work}/outcomes"
	for ((shard = 0; shard < count; shard++)); do
		dir="${results}/shard-${shard}"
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
		"${problems[@]}" <"${work}/outcomes" >"${work}/all.json"
	render_body 60000 "${work}/all.json" "${sha}" "${url}"
	if [[ -n "${SCAN_FULL:-}" ]]; then
		render_body 100000000 "${work}/all.json" "${sha}" "${url}" >"${SCAN_FULL}"
	fi
	rm -rf "${work}"
	if ((${#problems[@]} > 0)); then
		printf '::error::%s\n' "${problems[@]}" >&2
		return 1
	fi
}

render_body() {
	jq -r --argjson limit "$1" --arg sha "$3" --arg url "$4" --arg marker "${marker}" "${render}" "$2"
}

publish() {
	local body="$1" issue number reopen=()
	issue="$(find_issue)"
	if [[ -z "${issue}" ]]; then
		gh api "repos/${GITHUB_REPOSITORY}/issues" -f title="${title}" -F body=@"${body}" --jq .html_url
		return
	fi
	number="$(jq -r .number <<<"${issue}")"
	[[ "$(jq -r .state <<<"${issue}")" != closed ]] || reopen=(-f state=open)
	gh api -X PATCH "repos/${GITHUB_REPOSITORY}/issues/${number}" -F body=@"${body}" "${reopen[@]}" --jq .html_url
}

case "${1:-}" in
decide) decide "$2" ;;
run) run_shard "$2" "$3" "$4" ;;
report) report "$2" "$3" "$4" "$5" ;;
publish) publish "$2" ;;
*)
	echo "usage: $0 decide EVENT | run SHARD COUNT DIR | report DIR COUNT SHA URL | publish BODY" >&2
	exit 64
	;;
esac
