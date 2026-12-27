#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf "${work}"' EXIT

cat >"${work}/cargo" <<'FAKE'
#!/usr/bin/env bash
for arg in "$@"; do
	if [[ -n "${arg}" && "${arg}" == "${FAKE_RED:-}" ]]; then
		echo "test ${arg} ... FAILED"
		exit 101
	fi
	if [[ "${arg}" != "${FAKE_ABSENT:-}" ]]; then
		echo "test ${arg} ... ok"
	fi
done
FAKE
chmod +x "${work}/cargo"

what="a folder that may not be entered called read-only"
name="a_folder_that_may_not_be_entered_is_not_called_read_only"
source_file="${here}/../crates/tonearm/src/tidy/tags.rs"
before="$(cksum <"${source_file}")"
failures=0

expect() {
	local label="$1" code="$2" text="$3" got=0 out
	shift 3
	out="$(env PATH="${work}:${PATH}" "$@" python3 "${here}/prove-guards.py" "${what}" 2>&1)" || got=$?
	if [[ "${got}" == "${code}" && "${out}" == *"${text}"* ]]; then
		echo "ok   ${label}"
	else
		echo "FAIL ${label}: exit ${got}, expected ${code} and \"${text}\""
		echo "${out}" | tail -5
		failures=$((failures + 1))
	fi
}

expect "a chosen test that is red stops the run" 2 "baseline is RED" FAKE_RED="${name}"
expect "a chosen test that does not exist stops the run" 2 "no test named ${name}" FAKE_ABSENT="${name}"
expect "a green baseline says what it ran" 1 "baseline green: 1 test(s) examined" FAKE_NONE=1

if [[ "$(cksum <"${source_file}")" != "${before}" ]]; then
	echo "FAIL the source file was not restored"
	failures=$((failures + 1))
fi

echo "3 cases examined, ${failures} failed"
if ((failures > 0)); then
	exit 1
fi
