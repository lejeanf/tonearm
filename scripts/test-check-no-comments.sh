#!/usr/bin/env bash
set -euo pipefail

check="$(cd "$(dirname "$0")" && pwd)/check-no-comments.sh"
work="$(mktemp -d)"
trap 'rm -rf -- "${work}"' EXIT
git -C "${work}" init -q
failures=0

run_case() {
	local want="$1" file="$2" content="$3" got=pass out
	mkdir -p "$(dirname "${work}/${file}")"
	printf '%b\n' "${content}" >"${work}/${file}"
	out="$("${check}" "${work}" 2>&1)" || got=fail
	if [[ "${got}" == "${want}" && "${out}" == *"examined: ${file}"* ]]; then
		echo "ok   ${want} ${file}: ${content}"
	else
		echo "FAIL ${file}: ${content}: expected ${want}"
		echo "${out}"
		failures=$((failures + 1))
	fi
	rm "${work}/${file}"
}

run_case fail a.sh '#!/bin/sh\n  # planted'
run_case fail a.sh 'cat <<EOF\ntext\nEOF\n# planted'
run_case fail a.sh 'cat <<EOF\nnever closed'
run_case fail a.toml '# planted'
run_case fail a.yml 'a: 1\n  # planted'
run_case fail a.py '# planted'
run_case fail Makefile 'x:\n\t# planted'
run_case fail a.service '[Unit]\n; planted'
run_case fail .gitignore '# planted'
run_case fail a.rs '/// planted'
run_case fail a.rs '//! planted'
run_case fail a.rs '  // planted'
run_case fail crates/tonearm-ui/src/a.rs '// planted'
run_case fail a.js '/* planted */'
run_case fail a.css '  /* planted */'
run_case fail a.html '<!-- planted -->'
run_case pass a.sh '#!/bin/sh\n# shellcheck disable=SC2086\ntrue'
run_case pass a.sh 'cat <<-"EOF"\n# written into a file\nEOF\ngrep x <<<"abc"'
run_case pass a.rs '// SAFETY: one thread\n// runs here.\nunsafe {}\n#[test]'
run_case pass a.rs 'let x = "\n<!-- text -->";\n<!-- in a string -->'
run_case pass a.html '<!-- Lucide icons (ISC licence) -->'

if "${check}" "${work}" >/dev/null 2>&1; then
	echo "FAIL a tree with nothing to examine passes"
	failures=$((failures + 1))
fi
((failures == 0)) || exit 1
echo "all cases passed"
