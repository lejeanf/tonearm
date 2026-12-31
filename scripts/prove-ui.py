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
        "browser",
        "a Discover menu that does not say what was chosen",
        "podcasts.spec.ts|the discover menus say what was chosen",
        "Category: Music",
        "src/views/podcasts.rs",
        'Some(v) => format!("{name}: {}", v.label),',
        "Some(_) => any.to_owned(),",
    ),
    (
        "browser",
        "Discover choices lost after opening a show",
        "podcasts.spec.ts|the discover menus say what was chosen",
        "Category: Music",
        "src/views/podcasts.rs",
        "<DiscoverShows open=open kept=kept/>",
        "<DiscoverShows open=open kept=Kept::new()/>",
    ),
    (
        "unit",
        'any address of the release notes made a link',
        'only_https_addresses_become_links',
        'is no link',
        'src/views/release_notes.rs',
        'if address.starts_with("https://") {',
        'if !address.is_empty() {',
    ),
    (
        "unit",
        'a value of some files said for all',
        'what_every_file_shares',
        'only what every file shares is said once',
        'src/views/tidy_changes.rs',
        '.filter(|(_, n)| **n == files.len())',
        '.filter(|(_, n)| **n >= 1)',
    ),
    (
        "unit",
        'unfolded rows in path order',
        'what_every_file_shares',
        'rows go by track',
        'src/views/tidy_changes.rs',
        '(number.unwrap_or(u32::MAX), file.clone())',
        '(number.map_or(0, |_| 0), file.clone())',
    ),
    (
        "unit",
        "a run that keeps the first batch's values",
        'the_batches_of_a_run_add_up',
        'differing old values are not said',
        'src/views/tidy_changes.rs',
        'if held.old != s.old {',
        'if held.old.is_empty() {',
    ),
    (
        "unit",
        'typed values dropped for the suggestion',
        'a_typed_value_reaches_every_file',
        'assertion `left == right` failed',
        'src/views/tidy_case.rs',
        'if typed == shown.value {\n                continue;\n            }\n            let kept = typed.is_empty() && suggested',
        'if choice.is_some() || typed == shown.value {\n                continue;\n            }\n            let kept = typed.is_empty() && suggested',
    ),
    (
        "unit",
        'a mixed folder applied whole',
        'a_folder_that_is_not_one_album',
        'never applied whole',
        'src/views/tidy_case.rs',
        'picked.filter(|c| !c.whole)',
        'picked.filter(|_| false)',
    ),
    (
        "unit",
        'an empty input written',
        'a_typed_value_reaches_every_file',
        'assertion `left == right` failed',
        'src/views/tidy_case.rs',
        'typed.is_empty() && (shown.value != shown.now || *field == "Title")',
        'false',
    ),
    (
        "unit",
        'per file changes dropped from an edit',
        'a_folder_that_is_not_one_album',
        'right: 2',
        'src/views/tidy_case.rs',
        '.filter(|c| !have.contains(&(c.file.clone(), c.field.clone())))',
        '.filter(|_| false)',
    ),
    (
        "unit",
        'a dial released while its writes are on the way',
        'a_dial_is_held_while_touched_or_unanswered',
        'writes are on their way',
        'src/room.rs',
        'self.down || self.unanswered > 0 || self.settling',
        'self.down || self.settling',
    ),
    (
        "browser",
        'another suggestion chosen for an album stops the page',
        'tidy.spec.ts|certain albums are apart, and the bulk fix sends exactly them',
        'Expected: "2011"',
        'src/views/tidy_fix.rs',
        'owner.try_with_value(|o| o.with(|| Form::new(case, choice)))',
        'owner.try_with_value(|_| Form::new(case, choice))',
    ),
    (
        "browser",
        'an album that was not written is not named',
        'tidy-walk.spec.ts|five albums are written in a row on a phone without waiting',
        '4 written',
        'src/views/tidy_fix.rs',
        '            } else {\n                Done::Failed\n            };',
        '            } else {\n                Done::Written\n            };',
    ),
    (
        "browser",
        'a setting tapped back before the server answers',
        'updates.spec.ts|a setting changed back before the server answers',
        'Weekly \u00b7 manual install',
        'src/ui.rs',
        'if want == known.get_value() {',
        'if want == server.get_untracked() {',
    ),
    (
        "browser",
        'the keep playing switch tapped back before the server answers',
        'keep-playing.spec.ts|the switch turned back before the server answers',
        "getByRole('switch', { name: 'Keep playing' })",
        'src/ui.rs',
        'if want == known.get_value() {',
        'if want == server.get_untracked() {',
    ),
    (
        "browser",
        'a delayed send that cannot find the toast store',
        'room.spec.ts|a quick turn always sends its last value',
        'Expected: -41',
        'src/ui.rs',
        '.or_else(|| STORE.get())',
        '.or_else(|| None)',
    ),
    (
        "browser",
        'a dial held for ever by a command without an answer',
        'room.spec.ts|a level that is never answered',
        'The server did not answer',
        'src/ws.rs',
        'done(Err(UNANSWERED.to_owned()));',
        'drop(done);',
    ),
    (
        "unit",
        'a dial that holds its return level and greys during a fade',
        'a_fade_out_shows_the_live_level',
        'grey during a fade',
        'src/room.rs',
        'level.fading.is_none() && !level.on',
        '!intent(level)',
    ),
    (
        "browser",
        'a last value dropped when the dial goes away',
        'room.spec.ts|lifting the finger, hiding the page and leaving it',
        'Expected: -',
        'src/room.rs',
        'me.flush();\n            hidden.remove();',
        'hidden.remove();',
    ),
    (
        "browser",
        "rows of the last catalog kept when the list is drawn again",
        "the list stops at its last artist",
        "Expected: 500",
        "src/views/music.rs",
        "while el.child_element_count() > 1 {",
        "while el.child_element_count() > 1 && el.child_element_count() == 0 {",
    ),
    (
        "browser",
        "no end of the list",
        "Back to top brings back",
        "getByRole('button', { name: 'Back to top' })",
        "src/views/music.rs",
        '"Back to top"',
        '"Top"',
    ),
    (
        "browser",
        "the rail capped at 460 px",
        "A-Z rail at desktop",
        "rail fits the visible list at scrollTop 0",
        "src/views/music.rs",
        "let height = (bottom - top).max(RAIL_MIN);",
        "let height = (bottom - top).clamp(RAIL_MIN, 460.0);",
    ),
    (
        "browser",
        "the rail not following the scroll",
        "A-Z rail at 375 px",
        "rail fits the visible list at scrollTop",
        "src/views/music.rs",
        "f64::from(sh.scroll_top()),\n                    f64::from(sh.scroll_height()),\n                );",
        "0.0,\n                    f64::from(sh.scroll_height()),\n                );",
    ),
    (
        "browser",
        "the rail running past the end of the list",
        "Back to top brings back",
        "toBeGreaterThanOrEqual",
        "src/views/music.rs",
        "let bottom = (fit.floor - RAIL_GAP).min(extent - fit.tail - scrolled);",
        "let bottom = fit.floor - RAIL_GAP + 0.0 * (extent - fit.tail - scrolled);",
    ),
    (
        "browser",
        "bars anchored to the layout viewport in a Home Screen app",
        "standalone",
        "standalone rules found",
        "style/app.css",
        "@media (display-mode:standalone) and (max-width:899px){",
        "@media (display-mode:fullscreen) and (max-width:899px){",
    ),
    (
        "browser",
        "bars placed from 100lvh, below WebKit's short layout viewport",
        "a status bar short",
        "not clipped",
        "style/app.css",
        "min(100%, 100lvh - var(--safe)) - var(--tab));height:auto",
        "100lvh - var(--safe) - var(--tab));height:auto",
    ),
    (
        "unit",
        "the letter filter forgetting the artist of an album",
        "the_letter_filter_gives_the_same_results",
        "filtered differs",
        "src/library.rs",
        "l.add(about);",
        "let _ = about;",
    ),
    (
        "unit",
        "a search taken as one phrase",
        "an_artist_and_an_album_are_searched_together",
        "right: [10]",
        "../tonearm-proto/src/library.rs",
        "let words: Vec<String> = key.split(' ').map(str::to_owned).collect();",
        "let words: Vec<String> = vec![key.clone()];",
    ),
    (
        "browser",
        "the search box's focus ring drawn outside it, under the header",
        "library.spec.ts|shows its whole ring under the header",
        "focus ring covered at the top",
        "style/app.css",
        "box-shadow:inset 0 0 0 2px var(--accent)",
        "box-shadow:0 0 0 2px var(--accent)",
    ),
    (
        "browser",
        "the highlight left stale after a jump into undrawn chunks",
        "A-Z highlight after a long jump",
        "highlight follows the first visible artist after jumping to",
        "src/views/music.rs",
        "settle(measure, queued, UNDRAWN_TRIES);",
        "let _ = UNDRAWN_TRIES;",
    ),
    (
        "browser",
        "the rail moving under the finger during a drag",
        "A-Z rail drag at 1280 px",
        "rail box changed during the drag",
        "src/views/music.rs",
        "                && pane.at.is_none()\n",
        "",
    ),
    (
        "browser",
        "the scroll thrown back to the first rows when the library changes",
        "keeps the place in the list",
        "scroll position kept across the redraw",
        "src/views/music.rs",
        "                add_rows(st, &c, &el, kept);",
        "                let _ = kept;",
    ),
    (
        "browser",
        "a part chunk sized as a whole chunk while off screen",
        "keeps the place in the list",
        "same first artist on screen",
        "src/views/music.rs",
        "    if rows < CHUNK_ROWS {\n        format!",
        "    if rows < 1 {\n        format!",
    ),
    (
        "browser",
        "the drag state dropped when the library changes",
        "held while the library changes",
        "rail kept its box while the library changed",
        "src/views/music.rs",
        "                s.built = painted;\n                s.range = None;",
        "                s.built = painted;\n                s.range = None;\n                s.at = None;",
    ),
    (
        "browser",
        "the rail refitted while a letter is held",
        "A-Z rail drag at 1280 px",
        "rail box changed during the drag",
        "src/views/music.rs",
        "    if st.get_value().at.is_none() {\n        place_rail(rail, fit, scrolled, extent);",
        "    if st.get_value().at.is_none() || true {\n        place_rail(rail, fit, scrolled, extent);",
    ),
    (
        "browser",
        "the sticky rail sliding up to the header during a drag",
        "A-Z rail drag at 390 px",
        "rail box changed during the drag",
        "src/views/music.rs",
        "        if before.is_none()\n            && let Some(sh) = shell()",
        "        if before.is_none() && before.is_some()\n            && let Some(sh) = shell()",
    ),
    (
        "browser",
        "an earlier change in the card's log with nothing to open it",
        "tidy.spec.ts|an earlier change in the card",
        "getByRole('button', { name: 'Tags: Sample Quartet · Night Trains' })",
        "src/views/tidy_run.rs",
        '''<button class="link" type="button" aria-expanded=move || open.get().to_string() on:click=move |_| open.update(|o| *o = !*o)>
                {b.label.clone()}
            </button>''',
        "<span>{b.label.clone()}</span>",
    ),
    (
        "browser",
        "the artist walk staying put after a merge",
        "tidy.spec.ts|takes the artists one at a time, desktop",
        "2 of 3",
        "src/views/tidy_spell.rs",
        "walk.steps.mark(|now| after(now, Done::Merged));",
        "walk.steps.problem.try_set(None);",
    ),
    (
        "browser",
        "the artist walk refusing a merge while tags are written",
        "tidy.spec.ts|takes the artists one at a time, desktop",
        "toBeEnabled",
        "src/views/tidy_spell.rs",
        "open && walk.w.writable())",
        "open && walk.w.open())",
    ),
    (
        "browser",
        "a Back that leads nowhere on the first artist",
        "tidy.spec.ts|takes the artists one at a time, desktop",
        "toHaveCount",
        "src/views/tidy_spell.rs",
        "{(i > 0)",
        "{(i + 1 > 0)",
    ),
    (
        "browser",
        "albums waiting to be written lost without a question",
        "tidy-walk.spec.ts|five albums are written in a row",
        "dialog",
        "src/views/tidy_queue.rs",
        "    e.prevent_default();\n    e.set_return_value(\"Albums are still waiting to be written.\");\n",
        "    let _ = e;\n",
    ),
    (
        "browser",
        "a refused album that keeps its old line",
        "tidy-walk.spec.ts|a file refused by a change to several albums",
        "1 file not written",
        "src/views/tidy_albums.rs",
        "(a.id.clone(), a.issues.clone(), a.refused.clone())",
        "(a.id.clone(), a.issues.clone())",
    ),
    (
        "unit",
        "a vinyl side left out under Before",
        "a_vinyl_side_is_what_stood_there_before",
        "left: (\"\", \"\")",
        "src/views/tidy_case.rs",
        "was: row.shown(field),",
        "was: old(row, field),",
    ),
    (
        "unit",
        "a vinyl side left out of the comparison",
        "a_vinyl_side_is_shown_before_its_number",
        "left: (\"\", \"1\")",
        "src/views/tidy_diff.rs",
        "let before = row.shown(field);",
        "let before = row.value(field).unwrap_or_default();",
    ),
    (
        "browser",
        "the artist walk with a Skip that stays",
        "tidy.spec.ts|takes the artists one at a time, desktop",
        "3 of 3",
        "src/views/tidy_spell.rs",
        "walk.steps.mark(|now| after(now, Done::Skipped));",
        "walk.steps.problem.set(None);",
    ),
    (
        "browser",
        "the artist walk with a Back that stays",
        "tidy.spec.ts|takes the artists one at a time, desktop",
        "1 of 3",
        "src/views/walk.rs",
        "self.go(i - 1);",
        "self.go(i);",
    ),
    (
        "browser",
        "the artist walk with no end",
        "tidy.spec.ts|takes the artists one at a time, desktop",
        "2 merged · 1 skipped · 0 left",
        "src/views/tidy_spell.rs",
        "_ => end(walk).into_any(),",
        "_ => ().into_any(),",
    ),
    (
        "browser",
        "the log of earlier changes shown only while a job runs",
        "tidy.spec.ts|the log of earlier changes",
        "getByRole('region', { name: 'Earlier changes' })",
        "src/views/tidy.rs",
        "<Show when=move || tab.get() == 2 && !w.walking.get() && !w.status.with(|s| s.running)>",
        "<Show when=move || tab.get() == 9 && !w.walking.get() && !w.status.with(|s| s.running)>",
    ),
    (
        "browser",
        "merge all sending a tie's first spelling",
        "tidy.spec.ts|Merge all asks once",
        "Merge all (3)",
        "src/views/tidy_albums.rs",
        "None if tied(g) => {",
        "None if false => {",
    ),
    (
        "unit",
        "merge all guessing a tie",
        "merge_all_leaves_a_tie_alone",
        "a tie is not guessed",
        "src/views/tidy_albums.rs",
        "None if tied(g) => {",
        "None if false => {",
    ),
    (
        "unit",
        "merge all ignoring the chosen spelling",
        "merge_all_keeps_the_most_used",
        "a chosen spelling wins",
        "src/views/tidy_albums.rs",
        "            .get(&group_key(g))\n            .filter(",
        "            .get(\"\")\n            .filter(",
    ),
    (
        "unit",
        "a skip that forgets a merge",
        "a_merged_artist_stays_merged",
        "a merge is not forgotten",
        "src/views/tidy_spell.rs",
        "if now == Done::Merged { now } else { how }",
        "if now == Done::No { now } else { how }",
    ),
    (
        "browser",
        "the artist walk deaf to S on a focused spelling choice",
        "tidy.spec.ts|the walk keys work while a spelling choice has focus",
        "2 of 3",
        "src/views/walk.rs",
        "let typing = !choosing && within(\"input,textarea,select\");",
        "let typing = within(\"input,textarea,select\");",
    ),
    (
        "browser",
        "the artist walk taking the arrows from a focused spelling choice",
        "tidy.spec.ts|the walk keys work while a spelling choice has focus",
        "toBeChecked",
        "src/views/walk.rs",
        "            \"ArrowRight\" | \"ArrowLeft\" if choosing => false,\n",
        "",
    ),
    (
        "browser",
        "Back throwing the page to the top",
        "scroll-restore.spec.ts|artists, an artist, an album and back twice",
        "artist page after the browser's Back",
        "src/app.rs",
        "place::restore(back);",
        "let _ = back;",
    ),
    (
        "browser",
        "the place restored by its offset alone",
        "scroll-restore.spec.ts|a row added above while away",
        "playlists with one more above",
        "src/place.rs",
        ".and_then(|a| drawn(&shell, a, place.y));",
        ".and_then(|_| None::<Element>);",
    ),
    (
        "browser",
        "the page under the player drawn again when it closes",
        "scroll-restore.spec.ts|search results",
        "search results never jump while the player closes",
        "src/app.rs",
        "if r != Route::Player && r != from {\n            if let Some(back) = TRAIL.with_borrow(Trail::place) {",
        "if r != Route::Player {\n            if let Some(back) = TRAIL.with_borrow(Trail::place).filter(|_| r != from) {",
    ),
    (
        "browser",
        "a click or tap leaves the page to the return",
        "scroll-restore.spec.ts|a click or tap ends the return",
        "the page stays where the person has it",
        "src/place.rs",
        "let _ = window_event_listener(leptos::ev::pointerdown, |_| cancel());",
        "",
    ),
    (
        "browser",
        "the wheel leaves the page to the return",
        "scroll-restore.spec.ts|the wheel ends the return",
        "the page stays where the person has it",
        "src/place.rs",
        "let _ = window_event_listener(leptos::ev::wheel, |_| cancel());",
        "",
    ),
    (
        "browser",
        "a touch leaves the page to the return",
        "scroll-restore.spec.ts|a touch ends the return",
        "the page stays where the person has it",
        "src/place.rs",
        "let _ = window_event_listener(leptos::ev::touchstart, |_| cancel());",
        "",
    ),
    (
        "browser",
        "a key leaves the page to the return",
        "scroll-restore.spec.ts|a key ends the return",
        "the page stays where the person has it",
        "src/place.rs",
        "let _ = window_event_listener(leptos::ev::keydown, |_| cancel());",
        "",
    ),
    (
        "browser",
        "the return applied again every frame",
        "scroll-restore.spec.ts|costs nothing while the page sits still",
        "nothing runs once the place is reached",
        "src/place.rs",
        "observer.observe(&main);",
        "observer.observe(&main);\n    let again = place.clone();\n    let _ = set_interval_with_handle(move || apply(&again), Duration::from_millis(16));",
    ),
    (
        "browser",
        "a search Stop that can be pressed again",
        "covers-search.spec.ts|Stop says Stopping at once",
        "toBeDisabled",
        "src/views/job_card.rs",
        "                asked.set(true);\n                on_stop();",
        "                on_stop();",
    ),
    (
        "browser",
        "a cover search that hides the server's stopping state",
        "covers-search.spec.ts|Stop says Stopping at once",
        "Stopping…",
        "src/views/covers.rs",
        "stopping=Signal::derive(move || bulk.with(|b| b.stopping))\n                            on_stop",
        "stopping=Signal::derive(|| false)\n                            on_stop",
    ),
    (
        "browser",
        "a tag lookup that hides the server's stopping state",
        "tidy.spec.ts|Stop on a lookup says Stopping at once",
        "Stopping…",
        "src/views/tidy_albums.rs",
        "stopping=Signal::derive(move || s.read(|o| o.job.stopping))",
        "stopping=Signal::derive(|| false)",
    ),
    (
        "unit",
        "Recent lists the oldest album first",
        "the_newest_album_comes_first",
        "left == right",
        "src/views/recent.rs",
        "all.sort_by_key(|a| std::cmp::Reverse(a.added));",
        "all.sort_by_key(|a| a.added);",
    ),
]


def sh(cmd, cwd, env=None):
    out = subprocess.run(cmd, cwd=cwd, env=env, capture_output=True, text=True, errors="replace")
    return out.returncode, out.stdout + out.stderr


def unit(name):
    return sh(["cargo", "test", "--locked", "-p", "tonearm-ui", *([name] if name else [])], ROOT)


def build():
    code, out = sh(["trunk", "build", "--release"], UI)
    if code != 0:
        return code, out
    env = dict(os.environ, TONEARM_UI_DIST=str(UI / "dist"))
    return sh(["cargo", "build", "--locked", "-p", "tonearm", "--bin", "tonearm", "--features", "fake-mpd", "--example", "fake_mpd"], ROOT, env)


def browser(grep):
    target = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target")) / "debug"
    env = dict(os.environ, TONEARM_BIN=str(target / "tonearm"), TONEARM_FAKE_MPD=str(target / "examples/fake_mpd"))
    e2e = Path(os.environ.get("E2E_DIR", ROOT / "e2e"))
    spec, _, grep = grep.rpartition("|")
    args = ["npx", "playwright", "test", spec or SPEC, "--reporter=line", "--retries=0"]
    return sh(args + (["-g", grep] if grep else []), e2e, env)


def check(kind, test):
    if kind == "unit":
        return unit(test)
    code, out = build()
    if code != 0:
        return code, "BUILD FAILED\n" + out
    return browser(test)


def main():
    wanted = sys.argv[1:]
    chosen = [m for m in MUTATIONS if not wanted or any(w in m[1] for w in wanted)]
    if not chosen:
        print("no mutation matches")
        return 2
    kinds = {m[0] for m in chosen}
    baselines = {(m[0], m[2].rpartition("|")[0]) for m in chosen}
    for kind, spec in sorted(baselines):
        code, out = check(kind, f"{spec}|" if spec else "")
        if code != 0:
            print(f"{kind} {spec} baseline is RED:\n" + out[-4000:])
            return 2
        print(f"{kind} {spec} baseline green")
    missed = 0
    for kind, what, test, expected, file, old, new in chosen:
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
            code, out = check(kind, test)
        finally:
            path.write_bytes(original)
        assert path.read_bytes() == original, f"{file} was not restored"
        if code != 0 and expected in out:
            print(f"caught    {kind:7} {what}: {test} failed with {expected!r}")
        else:
            missed += 1
            label = "SURVIVED" if code == 0 else "RED FOR ANOTHER REASON"
            print(f"{label}  {kind} {what}\n{out[-3000:]}")
    if "browser" in kinds:
        build()
    print(f"{len(chosen) - missed} of {len(chosen)} caught")
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
