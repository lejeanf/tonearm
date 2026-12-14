#!/usr/bin/env bash
set -euo pipefail

cd "${1:-$(dirname "$0")/..}"

pending='^crates/tonearm-(ui|proto)/src/.*'
templates='^(config\.example\.toml|deploy/proxmox\.env\.example)$'
# shellcheck disable=SC2016
program='
function quoted(before) { return gsub(/["\047]/, "&", before) % 2 }
function bad(at) { print "::error file=" FILENAME ",line=" at "::" FILENAME ":" at ": comment: " substr($0, 1, 120); found = 1 }
{ line = $0; sub(/^[ \t]+/, "", line) }
tag != "" { if (line == tag) tag = ""; next }
(kind == "shell" || kind == "hash") && line ~ /^#/ && !(FNR == 1 && line ~ /^#!/) && line !~ /^# shellcheck [a-z-]+=[^ ]+( [a-z-]+=[^ ]+)*$/ { bad(FNR) }
kind == "unit" && line ~ /^[#;]/ { bad(FNR) }
kind == "markup" && line ~ /^<!--/ && line !~ /^<!-- Lucide icons \(ISC licence/ { bad(FNR) }
(kind == "slash" || kind == "markup") && line ~ /^(\/\/|\/\*)/ {
	if (line ~ /^\/\/ SAFETY:/ || (safety && FNR == safety + 1 && line ~ /^\/\/ /)) safety = FNR; else bad(FNR)
}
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
	if [[ "${file}" =~ ${pending} ]]; then
		echo "skipped, still to sweep: ${file}"
		continue
	fi
	echo "examined: ${file}"
	examined=$((examined + 1))
	awk -v kind="${kind}" "${program}" "${file}" || failed=1
done < <(git ls-files -z --cached --others --exclude-standard)

echo "${examined} file(s) examined"
((examined > 0 && failed == 0))
