#!/usr/bin/env python3
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UI = ROOT / "crates/tonearm-ui"

MUTATIONS = [
    (
        'a value of some files said for all',
        'what_every_file_shares',
        'only what every file shares is said once',
        'src/views/tidy_changes.rs',
        '.filter(|(_, n)| **n == files.len())',
        '.filter(|(_, n)| **n >= 1)',
    ),
    (
        'unfolded rows in path order',
        'what_every_file_shares',
        'rows go by track',
        'src/views/tidy_changes.rs',
        '(number.unwrap_or(u32::MAX), file.clone())',
        '(number.map_or(0, |_| 0), file.clone())',
    ),
    (
        "a run that keeps the first batch's values",
        'the_batches_of_a_run_add_up',
        'differing old values are not said',
        'src/views/tidy_changes.rs',
        'if held.old != s.old {',
        'if held.old.is_empty() {',
    ),
    (
        'typed values dropped for the suggestion',
        'an_edited_value_goes_to_every_file',
        'a typed value reaches every file that differs',
        'src/views/tidy_fix.rs',
        'Some(i) if untouched && !case.mixed',
        'Some(i) if !case.mixed',
    ),
    (
        'a mixed folder applied whole',
        'a_mixed_folder_is_never_applied_whole',
        'a mixed folder is never applied whole',
        'src/views/tidy_fix.rs',
        'Some(i) if untouched && !case.mixed',
        'Some(i) if untouched',
    ),
    (
        'an empty input written',
        'an_empty_input_leaves_the_tag_alone',
        'an empty input leaves the tag alone',
        'src/views/tidy_fix.rs',
        'if value.is_empty() {\n            continue;',
        'if false {\n            continue;',
    ),
    (
        'per file changes dropped from an edit',
        'an_edited_value_goes_to_every_file',
        'a typed value reaches every file that differs',
        'src/views/tidy_fix.rs',
        'edits.extend(case.per_file.iter().cloned());',
        '',
    ),
]


def run(name):
    out = subprocess.run(
        ["cargo", "test", "--locked", "-p", "tonearm-ui", name],
        cwd=ROOT,
        capture_output=True,
        text=True,
        errors="replace",
    )
    return out.returncode, out.stdout + out.stderr


def main():
    wanted = sys.argv[1:]
    chosen = [m for m in MUTATIONS if not wanted or any(w in m[0] for w in wanted)]
    if not chosen:
        print("no mutation matches")
        return 2
    code, out = run("tidy_")
    if code != 0:
        print("baseline is RED:\n" + out[-4000:])
        return 2
    print("baseline green")
    missed = 0
    for what, test, expected, file, old, new in chosen:
        path = UI / file
        original = path.read_bytes()
        newline = "\r\n" if b"\r\n" in original else "\n"
        text = original.decode()
        old, new = old.replace("\n", newline), new.replace("\n", newline)
        if text.count(old) != 1:
            print(f"SKIP      {what}: anchor found {text.count(old)} times in {file}")
            missed += 1
            continue
        try:
            path.write_bytes(text.replace(old, new).encode())
            code, out = run(test)
        finally:
            path.write_bytes(original)
        assert path.read_bytes() == original, f"{file} was not restored"
        if code != 0 and expected in out:
            print(f"caught    {what}: {test} fails")
        else:
            missed += 1
            kind = "SURVIVED" if code == 0 else "RED FOR ANOTHER REASON"
            print(f"{kind}  {what}\n{out[-3000:]}")
    print(f"{len(chosen) - missed} of {len(chosen)} caught")
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
