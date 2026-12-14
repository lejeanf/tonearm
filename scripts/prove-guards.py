#!/usr/bin/env python3
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
SRC = "crates/tonearm/src/"

MUTATIONS = [
    (
        "a list route with a small body limit",
        "routes::as_many",
        "routes that refuse what the page can send",
        "web/duplicates_api.rs",
        "const MAX_PATHS_JSON: usize = 8 * 1024 * 1024;",
        "const MAX_PATHS_JSON: usize = 16 * 1024;",
    ),
    (
        "a changing route nobody declared",
        "routes::every",
        "declare in tests/guards/routes.rs",
        "web/duplicates_api.rs",
        '.route("/api/duplicates/fix", post(fix))',
        '.route("/api/duplicates/fix", post(fix))\n'
        '        .route("/api/duplicates/again", post(flag))',
    ),
    (
        "a batch that stops at its first failure",
        "batch::",
        "did not move",
        "duplicates/mod.rs",
        "let gave_up = r == Err(Refused::NoAnswer);",
        "let gave_up = r.is_err();",
    ),
    (
        "a flag request refused whole for one bad item",
        "batch::",
        "a batch refused whole",
        "duplicates/mod.rs",
        'Err(why) => failed.push(format!("{path}: {why}")),',
        "Err(why) => return Err(Refused::Other(why)),",
    ),
    (
        "system wording in a failure",
        "batch::",
        "system wording reached the page",
        "trash/mover.rs",
        'Self::ReadOnly => "it cannot be written: read-only, or no permission",',
        'Self::ReadOnly => "Permission denied (os error 13)",',
    ),
    (
        "a hidden trash folder",
        "batch::",
        "somewhere hidden",
        "trash/bin.rs",
        'pub const TRASH_DIR: &str = "_Tonearm_Trash";',
        'pub const TRASH_DIR: &str = ".tonearm-trash";',
    ),
    (
        "a file call on the request thread",
        "off_thread::no_request",
        "on the thread that answers requests",
        "duplicates/mod.rs",
        "self.check_request(&paths).await?;\n"
        "        let _w = self.writing.lock().await;\n"
        "        let me = self.clone();\n"
        "        let flagged",
        "self.check_request(&paths).await?;\n"
        "        let _ = std::fs::metadata(self.root.join(&paths[0]));\n"
        "        let _w = self.writing.lock().await;\n"
        "        let me = self.clone();\n"
        "        let flagged",
    ),
    (
        "an item described after it moved",
        "crash::a_kill",
        "killed at",
        "trash/bin.rs",
        "let moved = write_info(&self.entry_dir(id), &entry)\n"
        "            .map_err(Refused::from)\n"
        "            .and_then(|()| match (entry.units.as_slice(), expect) {\n"
        "                ([unit], Some(_)) => {\n"
        "                    mover::move_path(&self.root, &source(unit), &self.at(id, unit), expect)\n"
        "                }\n"
        "                (units, _) => move_all(&self.root, units, &source, |u| self.at(id, u)),\n"
        "            });",
        "let moved = match (entry.units.as_slice(), expect) {\n"
        "            ([unit], Some(_)) => {\n"
        "                mover::move_path(&self.root, &source(unit), &self.at(id, unit), expect)\n"
        "            }\n"
        "            (units, _) => move_all(&self.root, units, &source, |u| self.at(id, u)),\n"
        "        }\n"
        "        .and_then(|()| write_info(&self.entry_dir(id), &entry).map_err(Refused::from));",
    ),
    (
        "ID3 frames the tag library drops are not put back",
        "tag_merge|an_artist_merge_keeps_what_a_tagger_wrote_in_id3",
        "Mp3V23 TSOP",
        "tidy/tags.rs",
        "    id3::put_back(&mut copy, source.kind, held.as_ref(), &fields)?;\n",
        "",
    ),
    (
        "the merge of an artist stops on a sort-name frame",
        "tag_paths|merging_an_artist_writes_every_file",
        "would lose a tag it holds (",
        "tidy/tags.rs",
        "    id3::put_back(&mut copy, source.kind, held.as_ref(), &fields)?;\n",
        "",
    ),
    (
        "an ALBUM ARTIST comment kept beside the new album artist",
        "tag_merge|an_artist_merge_keeps_what_a_tagger_wrote_in_vorbis_comments",
        "Flac ALBUM ARTIST",
        "tidy/tags.rs",
        ".filter(|(k, _)| k.eq_ignore_ascii_case(key) || named(k))",
        ".filter(|(k, _)| k.eq_ignore_ascii_case(key) || (false && named(k)))",
    ),
    (
        "a doubled frame put back after the one that was kept",
        "tag_merge|an_artist_merge_keeps_what_a_tagger_wrote_in_id3",
        "the same user text twice",
        "tidy/id3.rs",
        "out.splice(at..at, was.into_iter().cloned().chain(added));",
        "out.splice(at..at, added.into_iter().chain(was.into_iter().rev().cloned()));",
    ),
    (
        "an edit listed under the name before the write",
        "tidy_changes|an_edit_of_a_garbled_album",
        "the edit is listed under the readable name",
        "tidy/work.rs",
        "let label = format!(\"Edit: {}\", label_after(of, &changes));",
        "let label = format!(\"Edit: {}\", label_of(of));",
    ),
    (
        "a fix listed under the name before the write",
        "tidy_changes|a_fix_of_a_garbled_album",
        "the fix is listed under the readable name",
        "tidy/work.rs",
        ".map(|g| names_after(g, &chosen.changes));",
        ".map(|g| names_after(g, &[]));",
    ),
    (
        "a confident fix listed under the name before the write",
        "tidy_changes|a_confident_fix_of_a_garbled_album",
        "the confident fix is listed under the readable name",
        "tidy/work.rs",
        "[(g, c)] => format!(\"Tags: {}\", label_after(g, c)),",
        "[(g, _)] => format!(\"Tags: {}\", label_of(g)),",
    ),
    (
        "a listed change with no summary",
        "tidy_changes|a_listed_change_says",
        "what the change says it changed",
        "tidy/journal.rs",
        "summary: self.summary(),",
        "summary: Vec::new(),",
    ),
    (
        "a summary that counts each field once",
        "tidy_changes|a_listed_change_says",
        "what the change says it changed",
        "tidy/journal.rs",
        "held.files = held.files.saturating_add(1);",
        "",
    ),
    (
        "a summary that keeps the first old value",
        "tidy_changes|a_listed_change_says",
        "what the change says it changed",
        "tidy/journal.rs",
        "if held.old != old {",
        "if held.old.is_empty() {",
    ),
    (
        "an unfolded rename without its paths",
        "tidy_changes|a_rename_is_listed",
        "the paths of the rename",
        "tidy/journal.rs",
        ".map(|m| Rename {",
        ".take(0)\n                .map(|m| Rename {",
    ),
    (
        "an album to fix that names no file",
        "tidy_changes|an_album_to_fix_lists",
        "every file of the folder",
        "tidy/mod.rs",
        "files: g.songs.iter().map(|s| s.uri.clone()).collect(),",
        "files: Vec::new(),",
    ),
]


def run(name):
    target, _, name = name.rpartition("|")
    out = subprocess.run(
        ["cargo", "test", "--locked", "-p", "tonearm", "--test", target or "guards", name,
         "--", "--nocapture", "--test-threads=1"],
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
    code, out = run("")
    if code != 0:
        print("baseline is RED:\n" + out[-4000:])
        return 2
    print("baseline green")
    missed = 0
    for what, test, expected, file, old, new in chosen:
        path = ROOT / SRC / file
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
            why = next(line for line in out.splitlines() if expected in line)
            print(f"caught    {what}: {why.strip()[:200]}")
        else:
            missed += 1
            kind = "SURVIVED" if code == 0 else "RED FOR ANOTHER REASON"
            print(f"{kind}  {what}\n{out[-3000:]}")
    print(f"{len(chosen) - missed} of {len(chosen)} caught")
    return 1 if missed else 0


if __name__ == "__main__":
    sys.exit(main())
