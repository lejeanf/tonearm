#!/usr/bin/env bash
# shellcheck disable=SC2016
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
run_case fail a.sh 'true # planted'
run_case fail a.sh 'true;# planted'
run_case fail a.sh 'x="$(echo "a # b")" # planted'
run_case fail a.sh 'x=\047one\ntwo\047 # planted'
run_case fail a.toml 'a = "#" # planted'
run_case fail a.py 'a = 1# planted'
run_case fail a.py 'a = """\n# text\n""" # planted'
run_case fail a.yml 'a: don\047t # planted'
run_case fail a.yml '- uses: a/b@v1 # v1'
run_case fail a.yml '- uses: a/b@0000000000000000000000000000000000000000 # planted'
run_case fail Makefile 'x:\n\ttrue # planted'
run_case fail a.rs 'let a = 1; // planted'
run_case fail a.rs 'let a = 1; /* planted */'
run_case fail a.rs 'fn f<\047a>(x: &\047a str) { g(\047"\047) } // planted'
run_case fail a.rs 'let a = r#"\n"// text"\n"#; // planted'
run_case fail a.js 'let a = /[/"]/; // planted'
run_case fail a.ts 'let a = `${b("}")}\n//`; // planted'
run_case fail a.css 'a { b: c } /* planted */'
run_case fail a.html '<p></p><!-- planted -->'
run_case pass a.sh '#!/bin/sh\n# shellcheck disable=SC2086\ntrue'
run_case pass a.sh 'cat <<-"EOF"\n# written into a file\nEOF\ngrep x <<<"abc"'
run_case pass a.rs '// SAFETY: one thread\n// runs here.\nunsafe {}\n#[test]'
run_case pass a.rs 'let x = "\n<!-- text -->";\n<!-- in a string -->'
run_case pass a.html '<!-- Lucide icons (ISC licence) -->'
run_case pass a.sh 'true # shellcheck disable=SC2086'
run_case pass a.sh 'echo ${#x} $# $((10#1)) a#b \\# "a # b" \047a # b\047 $\047\\\047 # b\047'
run_case pass a.sh 'x=\047\n  a # b\n\047\ny="$(printf \047%s\047 "a # b")"'
run_case pass a.toml 'a = \047c:\\\047\nb = "# c"\nc = """\nd # e\n"""'
run_case pass a.yml '- uses: a/b@0000000000000000000000000000000000000000 # v1.2.3\n- run: echo "a # b" a#b'
run_case pass a.rs 'let a = ("//", "\\" //", \047"\047, r#"" //"#, b"/*");\nlet b = "\n  x // y";'
run_case pass a.js 'let a = ["//", \047/*\047, /\\/\\/*/, `//`];\nlet b = c / d / e;'
run_case pass a.css 'a { b: url(//example.lan/x); c: "/*" }'
run_case pass a.service '[Service]\nExecStart=true # an argument'
run_case pass .gitignore 'a #b'

if "${check}" "${work}" >/dev/null 2>&1; then
	echo "FAIL a tree with nothing to examine passes"
	failures=$((failures + 1))
fi
((failures == 0)) || exit 1
echo "all cases passed"
