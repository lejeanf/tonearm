#!/usr/bin/env bash
set -euo pipefail

cd "${1:-$(dirname "$0")/..}"

templates='^(config\.example\.toml|deploy/proxmox\.env\.example)$'
# shellcheck disable=SC2016
program='
function quoted(before) { return gsub(/["\047]/, "&", before) % 2 }
function top() { return depth ? frame[depth] : "" }
function push(f) { frame[++depth] = f }
function pop() { if (depth) depth-- }
function single_line(f) { return f == "sq" || f == "dq" }
function trailing(s,    i, n, c, t, rest, before, prev) {
	n = length(s)
	for (i = 1; i <= n; i++) {
		c = substr(s, i, 1); t = top(); rest = substr(s, i); before = substr(s, 1, i - 1); prev = substr(s, i - 1, 1)
		if (t == "sq") {
			if (c == "\\" && (kind == "slash" || kind == "hash" && FILENAME ~ /\.py$/)) i++
			else if (c == "\047") pop()
		} else if (t == "ansi") {
			if (c == "\\") i++
			else if (c == "\047") pop()
		} else if (t == "dq") {
			if (c == "\\") i++
			else if (c == "\"") pop()
			else if (kind == "shell" && substr(rest, 1, 2) == "$(") { push("paren"); i++ }
		} else if (t == "sq3" || t == "dq3") {
			if (c == "\\" && t == "dq3") i++
			else if (substr(rest, 1, 3) == (t == "sq3" ? "\047\047\047" : "\"\"\"")) { pop(); i += 2 }
		} else if (t == "tpl") {
			if (c == "\\") i++
			else if (c == "`") pop()
			else if (substr(rest, 1, 2) == "${") { push("brace"); i++ }
		} else if (t ~ /^raw/) {
			if (index(rest, "\"" substr(t, 4)) == 1) { i += length(t) - 3; pop() }
		} else if (kind == "slash") {
			if (rest ~ /^\/\*/ || rest ~ /^\/\// && FILENAME !~ /\.css$/) return before !~ /^[ \t]*$/
			if (c == "\"") push("dq")
			else if (FILENAME ~ /\.rs$/) {
				if (c == "r" && before ~ /(^|[^A-Za-z0-9_])[bc]?$/ && match(rest, /^r#*"/)) { push("raw" substr(rest, 2, RLENGTH - 2)); i += RLENGTH - 1 }
				else if (c == "\047" && match(rest, /^\047(\\.[^\047]*|[^\\\047])\047/)) i += RLENGTH - 1
			} else if (c == "\047") push("sq")
			else if (FILENAME ~ /\.css$/) { if (match(rest, /^url\([^)"\047]*\)/)) i += RLENGTH - 1 }
			else if (c == "`") push("tpl")
			else if (c == "{" && depth) push("brace")
			else if (c == "}") pop()
			else if (c == "/" && before ~ /(^|[(,=:[!&|?{};+*%<>~^-]|(^|[^A-Za-z0-9_.])(return|typeof|case|in|of|delete|void|throw|new|else|do|yield|await))[ \t]*$/ && match(rest, /^\/(\\.|\[(\\.|[^]\\])*\]|[^\/\\[])+\//)) i += RLENGTH - 1
		} else if (kind == "markup") {
			if (rest ~ /^<!--/) return before !~ /^[ \t]*$/
		} else if (c == "#") {
			if (kind == "hash" || i == 1 || prev ~ (FILENAME ~ /\.sh$/ ? "[ \t;&|()]" : "[ \t]")) return before !~ /^[ \t]*$/ && !allowed(before, rest)
		} else if (c == "\\") i++
		else if (kind == "hash") {
			if (substr(rest, 1, 3) == "\"\"\"") { push("dq3"); i += 2 }
			else if (substr(rest, 1, 3) == "\047\047\047") { push("sq3"); i += 2 }
			else if (c == "\"") push("dq")
			else if (c == "\047") push("sq")
		} else if (c == "\"" || c == "\047") {
			if (FILENAME ~ /\.sh$/ || i == 1 || prev ~ /[ \t([{,:=]/) push(c == "\"" ? "dq" : prev == "$" ? "ansi" : "sq")
		} else if (c == "(") push("paren")
		else if (c == ")") pop()
	}
	if (kind == "hash") while (single_line(top())) pop()
	if (kind == "slash" && FILENAME !~ /\.rs$/) while (single_line(top())) pop()
	if (kind == "shell" && FILENAME !~ /\.sh$/) depth = 0
	return 0
}
function allowed(before, rest) {
	if (rest ~ /^# shellcheck [a-z-]+=[^ ]+( [a-z-]+=[^ ]+)*$/) return 1
	return FILENAME ~ /\.ya?ml$/ && rest ~ /^# v[0-9]+(\.[0-9]+)*$/ && before ~ /uses: +[^ @]+@[0-9a-f]+ +$/ && match(before, /@[0-9a-f]+/) && RLENGTH == 41
}
function bad(at) { print "::error file=" FILENAME ",line=" at "::" FILENAME ":" at ": comment: " substr($0, 1, 120); found = 1 }
FNR == 1 { depth = 0 }
{ line = $0; sub(/^[ \t]+/, "", line) }
tag != "" { if (line == tag) tag = ""; next }
(kind == "shell" || kind == "hash") && line ~ /^#/ && !(FNR == 1 && line ~ /^#!/) && line !~ /^# shellcheck [a-z-]+=[^ ]+( [a-z-]+=[^ ]+)*$/ { bad(FNR) }
kind == "unit" && line ~ /^[#;]/ { bad(FNR) }
kind == "markup" && line ~ /^<!--/ && line !~ /^<!-- Lucide icons \(ISC licence/ { bad(FNR) }
(kind == "slash" || kind == "markup") && line ~ /^(\/\/|\/\*)/ {
	if (line ~ /^\/\/ SAFETY:/ || (safety && FNR == safety + 1 && line ~ /^\/\/ /)) safety = FNR; else bad(FNR)
}
kind != "unit" && FILENAME !~ /(^|\/)(\.gitignore|\.gitattributes|\.private-ip-allowlist)$/ && trailing($0) { bad(FNR) }
kind == "shell" && match(line, /(^|[^<])<<-?[ \t]*["\047]?[A-Za-z_][A-Za-z0-9_]*/) && !quoted(substr(line, 1, RSTART)) {
	tag = substr(line, RSTART, RLENGTH); sub(/^.*<<-?[ \t]*["\047]?/, "", tag)
}
END { if (tag != "") { print "::error file=" FILENAME "::" FILENAME ": heredoc " tag " never ends"; found = 1 } exit found }
'

examined=0
failed=0
while IFS= read -r -d '' file; do
	[[ -f "${file}" ]] || continue
	case "${file##*/}" in
	*.sh | *.yml | *.yaml | Makefile) kind='shell' ;;
	*.toml | *.py | .gitignore | .gitattributes | .private-ip-allowlist) kind='hash' ;;
	*.service | *.socket | *.path | *.timer) kind='unit' ;;
	*.rs | *.js | *.mjs | *.cjs | *.ts | *.css) kind='slash' ;;
	*.html | *.svg) kind='markup' ;;
	*) continue ;;
	esac
	if [[ "${file}" =~ ${templates} ]]; then
		echo "skipped, operator template: ${file}"
		continue
	fi
	echo "examined: ${file}"
	examined=$((examined + 1))
	awk -v kind="${kind}" "${program}" "${file}" || failed=1
done < <(git ls-files -z --cached --others --exclude-standard)

echo "${examined} file(s) examined"
((examined > 0 && failed == 0))
