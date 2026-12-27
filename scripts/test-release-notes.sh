#!/usr/bin/env bash
set -euo pipefail

here="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
trap 'rm -rf -- "${work}"' EXIT
failures=0

result() {
	if [[ "$2" == "$3" ]]; then
		echo "ok   $1"
	else
		printf 'FAIL %s\n--- expected\n%s\n--- got\n%s\n' "$1" "$2" "$3"
		failures=$((failures + 1))
	fi
}

cat >"${work}/changelog.md" <<'MD'
# Changelog

Words about the file.

## [Unreleased]

- Not out yet.

## [1.10.0] - 2026-02-01

### Added

- **A thing** that takes
  two lines.
  - A part of it,
    also on two lines.
- Another thing.

A paragraph
in two lines.

### Fixed

- A fix.

## [1.1.0] - 2026-01-01

- The older one.

## [1.0.0] - 2025-12-01

### Added

## [0.9.0] - 2025-11-01

- The first one.
MD

want="$(
	cat <<'MD'
### Added

- **A thing** that takes two lines.
  - A part of it, also on two lines.
- Another thing.

A paragraph in two lines.

### Fixed

- A fix.
MD
)"

notes() { "${here}/release-notes.sh" "$1" "${work}/changelog.md" 2>/dev/null || echo refused; }

result "one section, with its wrapped lines joined" "${want}" "$(notes 1.10.0)"
result "a tag name works too" "${want}" "$(notes v1.10.0)"
result "a version is not taken for a longer one" "- The older one." "$(notes 1.1.0)"
result "the last section ends with the file" "- The first one." "$(notes 0.9.0)"
result "headings alone are not notes" refused "$(notes 1.0.0)"
result "a version without a section is refused" refused "$(notes 2.0.0)"

((failures == 0)) || {
	echo "${failures} failure(s)"
	exit 1
}
