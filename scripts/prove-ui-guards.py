#!/usr/bin/env python3
import os
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
UI = ROOT / "crates/tonearm-ui"
SPEC = "artists-list.spec.ts"

MUTATIONS = [
    (
        "rows of the last catalog kept when the list is drawn again",
        "the list stops at its last artist",
        "Expected: 500",
        "src/views/music.rs",
        "while el.child_element_count() > 1 {",
        "while el.child_element_count() > 1 && el.child_element_count() == 0 {",
    ),
    (
        "no end of the list",
        "Back to top brings back",
        "getByRole('button', { name: 'Back to top' })",
        "src/views/music.rs",
        '"Back to top"',
        '"Top"',
    ),
    (
        "the rail capped at 460 px",
        "A-Z rail at desktop",
        "rail fits the visible list at scrollTop 0",
        "src/views/music.rs",
        "let height = (bottom - top).max(RAIL_MIN);",
        "let height = (bottom - top).clamp(RAIL_MIN, 460.0);",
    ),
    (
        "the rail not following the scroll",
        "A-Z rail at 375 px",
        "rail fits the visible list at scrollTop",
        "src/views/music.rs",
        "f64::from(sh.scroll_top()),\n                    f64::from(sh.scroll_height()),\n                );",
        "0.0,\n                    f64::from(sh.scroll_height()),\n                );",
    ),
    (
        "the rail running past the end of the list",
        "Back to top brings back",
        "toBeGreaterThanOrEqual",
        "src/views/music.rs",
        "let bottom = (fit.floor - RAIL_GAP).min(extent - fit.tail - scrolled);",
        "let bottom = fit.floor - RAIL_GAP + 0.0 * (extent - fit.tail - scrolled);",
    ),
    (
        "bars anchored to the layout viewport in a Home Screen app",
        "standalone",
        "standalone bars placed from the large viewport",
        "style/app.css",
        "@media (display-mode:standalone){",
        "@media (display-mode:fullscreen){",
    ),
    (
        "the highlight left stale after a jump into undrawn chunks",
        "A-Z highlight after a long jump",
        "highlight follows the first visible artist after jumping to",
        "src/views/music.rs",
        "settle(measure, queued, UNDRAWN_TRIES);",
        "let _ = UNDRAWN_TRIES;",
    ),
    (
        "the rail moving under the finger during a drag",
        "A-Z rail drag at 1280 px",
        "rail box changed during the drag",
        "src/views/music.rs",
        "                && pane.at.is_none()\n",
        "",
    ),
    (
        "the scroll thrown back to the first rows when the library changes",
        "keeps the place in the list",
        "scroll position kept across the redraw",
        "src/views/music.rs",
        "                add_rows(st, &c, &el, kept);",
        "                let _ = kept;",
    ),
    (
        "a part chunk sized as a whole chunk while off screen",
        "keeps the place in the list",
        "same first artist on screen",
        "src/views/music.rs",
        "    if rows < CHUNK_ROWS {\n        format!",
        "    if rows < 1 {\n        format!",
    ),
    (
        "the drag state dropped when the library changes",
        "held while the library changes",
        "rail kept its box while the library changed",
        "src/views/music.rs",
        "                s.built = painted;\n                s.range = None;",
        "                s.built = painted;\n                s.range = None;\n                s.at = None;",
    ),
    (
        "the rail refitted while a letter is held",
        "A-Z rail drag at 1280 px",
        "rail box changed during the drag",
        "src/views/music.rs",
        "    if st.get_value().at.is_none() {\n        place_rail(rail, fit, scrolled, extent);",
        "    if st.get_value().at.is_none() || true {\n        place_rail(rail, fit, scrolled, extent);",
    ),
    (
        "the sticky rail sliding up to the header during a drag",
        "A-Z rail drag at 390 px",
        "rail box changed during the drag",
        "src/views/music.rs",
        "        if before.is_none()\n            && let Some(sh) = shell()",
        "        if before.is_none() && before.is_some()\n            && let Some(sh) = shell()",
    ),
]


def sh(cmd, cwd, env=None):
    out = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, errors="replace")
    return out.returncode, out.stdout + out.stderr


def build():
    code, out = sh(["trunk", "build", "--release"], UI)
    if code != 0:
        return code, out
    env = dict(os.environ, TONEARM_UI_DIST=str(UI / "dist"))
    return sh(["cargo", "build", "--locked", "-p", "tonearm", "--bin", "tonearm", "--example", "fake_mpd"], ROOT, env)


def browser(grep):
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug"
    env = dict(os.environ, TONEARM_BIN=str(target / "tonearm"), TONEARM_FAKE_MPD=str(target / "examples/fake_mpd"))
    e2e = Path(os.environ.get("E2E_DIR", ROOT / "e2e"))
    args = ["npx", "playwright", "test", SPEC, "--reporter=line", "--retries=0"]
    return sh(args + (["-g", grep] if grep else []), e2e, env)


def main():
    wanted = sys.argv[1:]
    chosen = [m for m in MUTATIONS if not wanted or any(w in m[0] for w in wanted)]
    if not chosen:
        print("no mutation matches")
        return 2
    code, out = build()
    if code == 0:
        code, out = browser("")
    if code != 0:
        print("baseline is RED:\n" + out[-4000:])
        return 2
    print("baseline green")
    missed = 0
    for what, test, expected, file, old, new in chosen:
        path = UI / file
        original = path.read_bytes()
        text = original.decode()
        if text.count(old) != 1:
            print(f"SKIP      {what}: anchor found {text.count(old)} times in {file}")
            missed += 1
            continue
        try:
            path.write_bytes(text.replace(old, new).encode())
            code, out = build()
            if code == 0:
                code, out = browser(test)
            else:
                out = "BUILD FAILED\n" + out
        finally:
            path.write_bytes(original)
        assert path.read_bytes() == original, f"{file} was not restored"
        if code != 0 and expected in out:
            print(f"caught    {what}: {test} failed with {expected!r}")
        else:
            missed += 1
            kind = "SURVIVED" if code == 0 else "RED FOR ANOTHER REASON"
            print(f"{kind}  {what}\n{out[-3000:]}")
    build()
    print(f"{len(chosen) - missed} of {len(chosen)} caught")
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
