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
        '.route("/api/duplicates/fix", gated(post(fix)))',
        '.route("/api/duplicates/fix", gated(post(fix)))\n'
        '        .route("/api/duplicates/again", post(flag))',
    ),
    (
        "a batch that stops at its first failure",
        "batch::",
        "did not move",
        "duplicates/mod.rs",
        "let gave_up = r == Err(FileError::NoAnswer);",
        "let gave_up = r.is_err();",
    ),
    (
        "a flag request refused whole for one bad item",
        "batch::",
        "a batch refused whole",
        "duplicates/mod.rs",
        'Err(why) => failed.push(format!("{path}: {why}")),',
        "Err(why) => return Err(FileError::Other(why)),",
    ),
    (
        "system wording in a failure",
        "batch::",
        "system wording reached the page",
        "fileerror.rs",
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
        "            .map_err(FileError::from)\n"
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
        "        .and_then(|()| write_info(&self.entry_dir(id), &entry).map_err(FileError::from));",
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
        "out.splice(at..at, was.into_iter().cloned());",
        "out.splice(at..at, was.into_iter().rev().cloned());",
    ),
    (
        "a write that leaves a file that no longer parses",
        "tag_safety|a_file_with_wrong_bytes_never_loses_its_sound",
        "the written file does not parse",
        "tidy/tags.rs",
        "    check(source, &guard.0, &before, edits)?;\n    files::same_owner",
        "    check(source, &guard.0, &before, edits)?;\n"
        "    OpenOptions::new().write(true).open(&guard.0)?.set_len(16)?;\n"
        "    files::same_owner",
    ),
    (
        "a write that cuts a file the inspector cannot read",
        "tag_safety|a_file_cut_short_anywhere_is_never_made_worse",
        "the sound changed",
        "tidy/tags.rs",
        "    check(source, &guard.0, &before, edits)?;\n    files::same_owner",
        "    check(source, &guard.0, &before, edits)?;\n"
        "    if !matches!(source.kind, FileType::Mpeg | FileType::Flac) {\n"
        "        OpenOptions::new().write(true).open(&guard.0)?.set_len(16)?;\n"
        "    }\n"
        "    files::same_owner",
    ),
    (
        "an ID3 frame the edit does not name written in other bytes",
        "tag_safety|a_file_with_wrong_bytes_is_never_made_worse",
        "TCON",
        "tidy/id3.rs",
        "        if lost == 0 || was.len() < kept {",
        "        if lost == 0 || was.len() <= kept {",
    ),
    (
        "a damaged AIFF taken for an MP3",
        "tag_safety|a_file_with_wrong_bytes_never_loses_its_sound",
        "the written file does not parse",
        "tidy/tags.rs",
        "        if !mpeg {\n            return Err(FileError::Unreadable);",
        "        if !mpeg && false {\n            return Err(FileError::Unreadable);",
    ),
    (
        "a year that is not a year makes the file unreadable",
        "tag_quirks|an_id3_file_with_an_unknown_year_is_still_read",
        "Unreadable",
        "tidy/tags.rs",
        "        Err(FileError::Unreadable) => {\n            Ok(pass_in(",
        "        Err(FileError::Unreadable) if false => {\n            Ok(pass_in(",
    ),
    (
        "a restore that drops a copy that differs from the file at home",
        "lib|trash::mover::tests::a_copy_across_disks_that_fails",
        "a copy that differs is not dropped",
        "trash/mover.rs",
        "        if x[..n] != y[..n] {\n            return Ok(false);",
        "        if x[..n] != y[..n] {\n            return Ok(true);",
    ),
    (
        "a rename that names only the album it is on",
        "tidy::work::tests::jobs::a_rename_names",
        "a file being renamed",
        "tidy/work.rs",
        "self.at(&m.from, &m.to, &album.label);",
        'self.at(&album.label, "", "");',
    ),
    (
        "a failed move that is only counted",
        "tidy::work::tests::jobs::a_file_that_cannot_move",
        "the failed file is already logged",
        "tidy/work.rs",
        "self.line(&album.label, &m.from, &m.to, outcome, why);",
        "if why.is_empty() {\n"
        "                        self.line(&album.label, &m.from, &m.to, outcome, why);\n"
        "                    }",
    ),
    (
        "a fix that counts the album's tracks, not the files it writes",
        "tidy::work::tests::jobs::a_bulk_fix_counts",
        "one track has nothing to change",
        "tidy/mod.rs",
        "sure: Self::certain(g, found.as_ref()).map(|s| s.0),",
        "sure: Self::certain(g, found.as_ref())\n"
        "                .map(|s| Sure { files: count(g.songs.len()), ..s.0 }),",
    ),
    (
        "a bulk fix that counts an album as done at its first file",
        "tidy::work::tests::jobs::a_bulk_fix_counts",
        "left: [0, 1, 2",
        "tidy/work.rs",
        "*left = left.saturating_sub(1);",
        "*left = 0;",
    ),
    (
        "a tag write published before its album total is known",
        "tidy::work::tests::jobs::a_bulk_fix_counts",
        "a tag write published without both totals",
        "tidy/work.rs",
        "self.work.update(|s| s.albums_total = count(albums));\n"
        "        self.progress(\"Writing tags\", total);",
        "self.progress(\"Writing tags\", total);\n"
        "        self.work.update(|s| s.albums_total = count(albums));",
    ),
    (
        "a tag undo that ends without a word",
        "tidy::work::tests::jobs::undoing_a_tag_change",
        "Undid the tag changes",
        "tidy/work.rs",
        'format!("Undid the tag changes in {of}")',
        "String::new()",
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
    (
        "the library rescanned before the merges settle",
        "tidy::work::tests::jobs::a_merge_during_the_settle_delay",
        "a new merge restarts the settle delay",
        "tidy/work.rs",
        "if this.work.line().queue.settled(turn) && !this.work.status().running {",
        "if !this.work.status().running {",
    ),
    (
        "the library rescanned early, seen over HTTP",
        "tag_paths|a_merge_during_the_settle_delay",
        "a merge added during the delay postpones the rescan",
        "tidy/work.rs",
        "if this.work.line().queue.settled(turn) && !this.work.status().running {",
        "if !this.work.status().running {",
    ),
    (
        "a merge job that waits for its own rescan",
        "tidy::work::tests::jobs::a_merge_started_while_another_writes",
        "the job ends without waiting for the rescan",
        "tidy/work.rs",
        "this.run(ready.clone(), job, !merging).await;",
        "this.run(ready.clone(), job, true).await;",
    ),
    (
        "a merge refused while another writes",
        "tidy::work::tests::jobs::a_merge_started_while_another_writes",
        "a merge queues behind the one that writes",
        "tidy/work.rs",
        "match self.queue.join(batches) {",
        "match Join::Start {",
    ),
    (
        "the end of a merge job decided apart from its queue",
        "tidy::work::tests::jobs::a_batch_that_arrives_as_the_job_ends",
        "a job that found the queue empty takes no more batches",
        "jobs.rs",
        "            self.open = false;\n            self.ending.send_replace(true);\n",
        "",
    ),
    (
        "a spelling offered again while its merge is under way",
        "tidy::work::tests::jobs::a_merged_spelling_leaves_the_list",
        "a merge under way is not offered again",
        "tidy/mod.rs",
        ".is_none_or(|n| !merges.hides(&analyze::spelling_key(&n.name)))",
        ".is_none_or(|_| true)",
    ),
    (
        "merge all as one undo for every artist",
        "tidy::work::tests::jobs::merge_all_is_one_job",
        "one undo per artist",
        "tidy/work.rs",
        "            .filter_map(|n| self.spelling_of(&s, n).ok())\n            .collect();",
        "            .filter_map(|n| self.spelling_of(&s, n).ok())\n            .take(1)\n            .collect();",
    ),
    (
        "a rescan under way that holds back the next merge",
        "tidy::work::tests::jobs::a_merge_asked_while_the_library_rescans",
        "a merge does not wait for a rescan under way",
        "tidy/work.rs",
        "        let written = self.work.line().slot.written.clone();",
        "        let written = self.work.line().slot.written.clone();\n"
        '        self.work.begin("Updating the library", false);',
    ),
    (
        "a merge written during a rescan left without its own",
        "tidy::work::tests::jobs::a_merge_asked_while_the_library_rescans",
        "exactly one more rescan follows",
        "tidy/work.rs",
        "if this.work.line().queue.settled(turn) && !this.work.status().running {",
        "if this.work.line().queue.settled(turn) && !this.work.status().running && turn < 3 {",
    ),
    (
        "a merge refused because the job before it ends slowly",
        "tidy::work::tests::jobs::a_merge_asked_while_a_job_takes_long",
        "a merge waits for the job that is ending",
        "tidy/work.rs",
        "const ENDING_PATIENCE: Duration = Duration::from_secs(600);",
        "const ENDING_PATIENCE: Duration = Duration::from_secs(2);",
    ),
    (
        "a count that wraps past the page's range",
        "lib|util::tests::a_count_too_big",
        "a count past the range must not wrap",
        "util.rs",
        "u32::try_from(n).unwrap_or(u32::MAX)",
        "n as u32",
    ),
    (
        "a merge placed without looking at a job that is ending",
        "tidy::work::tests::jobs::a_merge_waits_for_each_of_two_jobs",
        "job that is ending",
        "jobs.rs",
        "if *self.ending.borrow() {\n            Join::Wait",
        "if false {\n            Join::Wait",
    ),
    (
        "a job's first step that forgets the merges that joined it",
        "tidy::work::tests::jobs::a_merge_that_joins_a_job_before",
        "would forget the merge that joined",
        "tidy/work.rs",
        "it.keep_for_retry(merges.record().unwrap_or_else(|| Again {",
        "it.keep_for_retry(None::<Again>.unwrap_or_else(|| Again {",
    ),
    (
        "two writers of one file sharing a temporary name",
        "lib|fsutil::tests::concurrent_writes",
        "two writers of one file got in each other's way",
        "fsutil.rs",
        'let tmp = sibling(path, "", &format!(".{}-{n}.tmp", std::process::id()));',
        'let _ = n;\n    let tmp = sibling(path, ".", ".tmp");\n    let _ = std::fs::remove_file(&tmp);',
    ),
    (
        "an undo that does not wait for a write given up",
        "lib|tidy::work::tests::jobs::an_undo_asked_at_once",
        "the late write outlived the undo",
        "tidy/work.rs",
        "        self.late.ended().await;\n",
        "",
    ),
    (
        "a rename that goes on after a file with no answer",
        "lib|tidy::work::tests::jobs::a_move_that_does_not_answer",
        "nothing after it moves",
        "tidy/work.rs",
        "done.push(m);\n                            self.work.ask_stop();\n"
        "                            break;\n",
        "done.push(m);\n",
    ),
    (
        "a temporary name left by renaming onto a second name of the file",
        "lib|a_second_name_of_the_same_file",
        "no temporary name stays",
        "trash/mover.rs",
        "    files::drop_second_name(&aside, target);\n",
        "",
    ),
    (
        "a full disk taken for a read-only one",
        "full::a_full_music_disk",
        "a full disk is not read-only",
        "tidy/files.rs",
        "    may_write(root).map_err(of_folder)\n",
        "    let probe = root.join(format!(\".tonearm-write-test-{}\", std::process::id()));\n"
        "    may_write(root).map_err(of_folder)?;\n"
        "    std::fs::File::create(&probe)?;\n"
        "    let _ = std::fs::remove_file(&probe);\n"
        "    Ok(())\n",
    ),
    (
        "a flag called done that is not on disk",
        "full::a_full_state_disk",
        "was called done",
        "duplicates/store.rs",
        "            self.save(&next)?;\n",
        "            let _ = self.save(&next);\n",
    ),
    (
        "a flag left on the old name of a renamed file",
        "tidy_changes|a_flagged_copy_stays_flagged",
        "the flag stayed on the old name",
        "tidy/work.rs",
        "duplicates.map_or(Ok(()), |d| d.follow(&steps))",
        "duplicates.map_or(Ok(()), |_| Ok::<(), String>(drop(steps)))",
    ),
    (
        "a cover mark called done that is not on disk",
        "lib|a_mark_that_cannot_be_saved",
        "could not be saved",
        "covers/store.rs",
        "                format!(\"the mark could not be saved: {e}\")\n"
        "            })?;\n",
        "                format!(\"the mark could not be saved: {e}\")\n"
        "            })\n"
        "            .ok();\n",
    ),
    (
        "an automation change kept though it was not saved",
        "lib|a_change_that_cannot_be_saved_is_taken_back",
        "assertion `left == right` failed",
        "automation/store.rs",
        "        self.save(&next)?;\n        self.data = next;\n",
        "        self.data = next;\n        self.save(&self.data)?;\n",
    ),
    (
        "an automation's run that could not be saved left unsaid",
        "lib|a_run_that_cannot_be_saved",
        "can't be saved",
        "automation/store.rs",
        "self.runs_unsaved = self.save(&self.data).err().unwrap_or_default();",
        "let _ = self.save(&self.data);",
    ),
    (
        "a restored album silent about its unsaved rating",
        "ratings|an_album_comes_back",
        "the lost rating was not said",
        "trash/mod.rs",
        "            done.warnings\n"
        "                .push(format!(\"The album's rating could not be saved: {e}\"));\n",
        "            drop(e);\n",
    ),
    (
        "a trash emptied without freeing space, unsaid",
        "full::a_full_music_disk",
        "nothing says the space did not come back",
        "trash/mod.rs",
        "            bin.failed(why.to_owned());\n",
        "            let _ = why;\n",
    ),
    (
        "a song left in the trash by a failed move and on no list",
        "lib|a_file_that_stays_in_the_trash",
        "a song in the trash is on no list",
        "trash/bin.rs",
        "if moved.is_ok() || holds_more_than_info(&self.entry_dir(id)) {",
        "if moved.is_ok() {",
    ),
    (
        "a flag given to another file under the logged name",
        "lib|another_size_counts_only",
        "assertion `left == right` failed",
        "duplicates/orphans.rs",
        "(l.bytes == entry.bytes || t.edited)",
        "true",
    ),
    (
        "a flag given to a second file renamed to the same name",
        "lib|a_flag_never_lands_on_another_file",
        "the flag landed on another file",
        "duplicates/orphans.rs",
        "if ours && !t.taken && ",
        "if ours && ",
    ),
    (
        "a flag given to a file put there outside the log",
        "lib|a_file_put_there_outside_the_log",
        "a file from elsewhere got the flag",
        "duplicates/orphans.rs",
        "\n                && l.changed_ms <= t.ended_ms.saturating_add(SLACK_MS)",
        "",
    ),
    (
        "the flag of a file renamed late in a long batch lost",
        "lib|a_file_renamed_late_in_a_long_batch",
        "a file renamed at minute 15 lost its flag",
        "duplicates/orphans.rs",
        "l.changed_ms <= t.ended_ms.saturating_add(SLACK_MS)",
        "l.changed_ms <= t.touched_ms.saturating_add(SLACK_MS)",
    ),
    (
        "a file changed after the end of a batch given a flag",
        "lib|a_file_renamed_late_in_a_long_batch",
        "changed after the end of the batch",
        "duplicates/orphans.rs",
        "l.changed_ms <= t.ended_ms.saturating_add(SLACK_MS)",
        "l.changed_ms > 0",
    ),
    (
        "an old batch saved again later cut short, not doubted",
        "lib|an_old_batch_saved_again_later",
        "a file put there later got the flag",
        "tidy/journal.rs",
        "if rewritten || at > latest {",
        "if at > latest {\n            return latest;\n        }\n        if rewritten {",
    ),
    (
        "an old batch allowed ten seconds for each rename",
        "lib|an_old_batch_saved_again_later",
        "a file put there later got the flag",
        "tidy/journal.rs",
        "const PER_MOVE_MS: u64 = 1000;",
        "const PER_MOVE_MS: u64 = 10 * 1000;",
    ),
    (
        "the end of an old batch taken from a file written again",
        "lib|a_batch_written_again_later",
        "ended days later",
        "tidy/journal.rs",
        "if rewritten || at > latest {",
        "if rewritten {",
    ),
    (
        "an old batch that ends with the undo of another",
        "lib|a_batch_written_again_later",
        "ended with the undo",
        "tidy/journal.rs",
        "if rewritten || at > latest {",
        "if at > latest {",
    ),
    (
        "an old batch that runs into the next one",
        "lib|a_batch_without_an_end",
        "the next one had begun",
        "tidy/journal.rs",
        "let next = written.iter().map(|w| w.0).find(|id| *id > batch.id);",
        "let next = None;",
    ),
    (
        "a long run of an older version given too little time",
        "lib|a_long_run_by_an_older_version",
        "flags lost in a long run",
        "duplicates/orphans.rs",
        "const SLACK_MS: u64 = 10 * 60 * 1000;",
        "const SLACK_MS: u64 = 10 * 1000;",
    ),
    (
        "the end of a batch moved by saving it again",
        "lib|saving_a_batch_again",
        "the end moved",
        "tidy/journal.rs",
        "if batch.synced {",
        "if false {",
    ),
    (
        "a batch kept without its end",
        "lib|a_kept_batch_records",
        "no end was recorded",
        "tidy/work.rs",
        "batch.ended_ms = crate::util::now_ms();",
        "batch.ended_ms = 0;",
    ),
    (
        "the last followed batch lost with a roll back",
        "lib|flags_followed_before_a_roll_back",
        "the roll back lost the flag",
        "duplicates/store.rs",
        "data.followed = data.followed.or(noted);",
        "",
    ),
    (
        "several rename batches followed as one",
        "lib|a_flag_follows_its_file_through_several_batches",
        "the flag landed on another file",
        "duplicates/store.rs",
        "let n = steps.iter().map(|s| d.take_along(s)).sum();",
        "let all = Renames {\n"
        "                batch: steps.last().and_then(|s| s.batch),\n"
        "                moves: steps.iter().flat_map(|s| s.moves.clone()).collect(),\n"
        "            };\n"
        "            let n = d.take_along(&all);",
    ),
    (
        "a rename batch followed twice",
        "lib|a_flag_follows_its_file_also_when_two",
        "followed twice",
        "duplicates/store.rs",
        "if step.batch.is_some_and(|id| Some(id) <= self.followed) {",
        "if false {",
    ),
    (
        "flags moved in memory though they were not saved",
        "lib|a_rename_that_cannot_be_saved",
        "memory moved ahead of the file",
        "duplicates/store.rs",
        "            let n = steps.iter().map(|s| d.take_along(s)).sum();\n"
        "            d.dismissed.extend(dismissed);\n            Ok(n)\n        })\n",
        "            let n = steps.iter().map(|s| d.take_along(s)).sum();\n"
        "            d.dismissed.extend(dismissed);\n            Ok(n)\n        })\n"
        "        .inspect_err(|_| {\n"
        "            let mut now = self.lock();\n"
        "            for s in steps {\n                now.take_along(s);\n            }\n"
        "        })\n",
    ),
    (
        "a rename batch forgotten after a failed save",
        "lib|earlier_renames_are_followed_once",
        "a batch whose save failed was forgotten",
        "duplicates/mod.rs",
        "earlier.settled = false;",
        "",
    ),
    (
        "a rename chain cut because its middle name is gone",
        "lib|a_name_a_file_only_passed_through",
        "assertion `left == right` failed",
        "tidy/work.rs",
        "(is_file(to) || leaves(to))",
        "is_file(to)",
    ),
    (
        "a flag carried by a rename that was only planned",
        "lib|a_name_a_file_only_passed_through",
        "a never left its name",
        "tidy/work.rs",
        " && (!is_file(from) || arrives(from))",
        "",
    ),
    (
        "a flag moved off a file that is still there",
        "lib|a_file_that_never_left_its_name",
        "a rename that was only planned moved the flag",
        "duplicates/orphans.rs",
        "if look(path).is_some() {",
        "if t.reused {",
    ),
    (
        "a copy being written swept as a leftover",
        "lib|a_copy_this_server_is_writing",
        "a running copy was swept",
        "tidy/files.rs",
        " || from_this_run(name) {",
        " {",
    ),
    (
        "a list being saved swept as a leftover",
        "lib|a_copy_this_server_is_writing",
        "a running save was swept",
        "tidy/files.rs",
        "ours && !name.to_str().is_some_and(from_this_run);",
        "ours;",
    ),
    (
        "an ignore file cut short that is left empty",
        "lib|an_ignore_file_cut_short",
        "the library has to be read again",
        "trash/bin.rs",
        "if found.is_some() && (body.is_empty() || !cut_short) {",
        "if found.is_some() {",
    ),
    (
        "a request started on a nearly full disk",
        "lidarr|requests_wait_while",
        "a download was started on a nearly full disk",
        "lidarr/mod.rs",
        "            if self.room.look().await.is_err() {\n                break;\n            }\n",
        "",
    ),
    (
        "a waiting request never searched again",
        "lidarr|a_request_still_waiting_after_a_day",
        "searched again",
        "lidarr/mod.rs",
        "        self.search_the_most_overdue(client, &entries, &seen)\n            .await?;\n",
        "",
    ),
    (
        "a restart that forgets the last search",
        "lidarr|a_restart_does_not_shorten",
        "searched within five minutes",
        "lidarr/mod.rs",
        "                store.entries.iter().map(|e| e.searched_ms),",
        "                std::iter::empty::<Option<u64>>(),",
    ),
    (
        "the daily week counted from the request",
        "lidarr|a_request_that_waited_to_be_set_up",
        "no daily search after setup",
        "lidarr/again.rs",
        "let began = setup_ms.unwrap_or(at_ms);",
        "let began = setup_ms.and(Some(at_ms)).unwrap_or(at_ms);",
    ),
    (
        "a search repeated on a nearly full disk",
        "lidarr|nothing_is_searched_again",
        "searched again on a nearly full disk",
        "lidarr/mod.rs",
        "        if self.room.look().await.is_err() {\n            return Ok(());\n        }\n",
        "",
    ),
    (
        "requests started as soon as the reserve is free again",
        "lidarr|requests_wait_while",
        "too close to the reserve",
        "lidarr/room.rs",
        "if *paused { !d.is_roomy() } else { d.is_low() }",
        "d.is_low()",
    ),
    (
        "a waiting request searched more than once",
        "lidarr|requests_wait_while",
        "searched more than once",
        "lidarr/mod.rs",
        "            x.setup = true;\n            x.setup_ms",
        "            x.setup_ms",
    ),
    (
        "a request given up right after a restart",
        "lidarr|a_restart_gives_lidarr",
        "given up right after a start",
        "lidarr/room.rs",
        "held_ms: AtomicU64::new(now_ms())",
        "held_ms: AtomicU64::new(0)",
    ),
    (
        "all waiting requests started together",
        "lidarr|after_a_full_disk",
        "in line",
        "lidarr/mod.rs",
        ".filter(|e| waits(e) && first.is_none_or(|id| id == e.id))",
        ".filter(|e| waits(e))",
    ),
    (
        "a request without a source that holds up the others",
        "lidarr|a_request_without_a_source",
        "not one after another",
        "lidarr/turn.rs",
        "            self.limits.no_source\n",
        "            Duration::MAX\n",
    ),
    (
        "a download that stands still and holds up the others",
        "lidarr|a_download_that_stands_still",
        "not one after another",
        "lidarr/turn.rs",
        "            self.limits.no_progress\n",
        "            Duration::MAX\n",
    ),
    (
        "a download passed over though it moves",
        "lidarr|a_download_that_stands_still",
        "not one after another",
        "lidarr/turn.rs",
        "            c.moved_ms = now;\n",
        "",
    ),
    (
        "an album that cannot be set up holds up the others",
        "lidarr|an_album_lidarr_cannot_set_up",
        "not one after another",
        "lidarr/mod.rs",
        "                turn::to_the_end(&mut store.entries, &e.id, now_ms());\n",
        "",
    ),
    (
        "the line forgotten at a restart",
        "lidarr|the_line_goes_on",
        "not one after another",
        "lidarr/store.rs",
        "    #[serde(default, skip_serializing_if = \"Option::is_none\")]\n    pub turn_ms",
        "    #[serde(skip)]\n    pub turn_ms",
    ),
    (
        "a daily search sent beside the line",
        "lidarr|a_search_that_is_due",
        "not one after another",
        "lidarr/mod.rs",
        " || self.first_in_line().is_some() {",
        " {",
    ),
    (
        "a daily search promised during the line",
        "lidarr|a_search_that_is_due",
        "a search is promised",
        "lidarr/mod.rs",
        ".filter(|_| paused.is_empty() && first.is_none());",
        ".filter(|_| paused.is_empty());",
    ),
    (
        "an unlisted album given up when its turn comes",
        "lidarr|an_unlisted_album_gets_its_time",
        "requested",
        "lidarr/mod.rs",
        "self.room.held_ms().max(self.turn.began_ms(&e.id));",
        "self.turn.began_ms(\"\");",
    ),
    (
        "a request in the line that claims a search",
        "lidarr|searching_again_by_hand",
        "claims a search",
        "lidarr/unstick.rs",
        "if self.inner.first_in_line().is_none_or(|first| first == id) {",
        "if !id.is_empty() {",
    ),
    (
        "a link downloaded on a nearly full disk",
        "lidarr|requests_wait_while",
        "/api/lidarr/link",
        "lidarr/unstick.rs",
        "LinkRequest) -> Result<(), LidarrError> {\n        self.inner.room.look().await?;\n",
        "LinkRequest) -> Result<(), LidarrError> {\n",
    ),
    (
        "a request accepted though it was not saved",
        "lidarr|a_request_that_cannot_be_saved",
        "an unsaved request was accepted",
        "lidarr/store.rs",
        "            && let Err(e) = self.save()\n        {\n            self.entries = before;\n            return Err(e);\n        }\n",
        "        {\n            let _ = self.save();\n        }\n",
    ),
    (
        "an import folder swept of files Tonearm did not write",
        "lib|only_tonearms_own_unfinished_downloads",
        "assertion `left == right` failed",
        "lidarr/unstick.rs",
        "(earlier && valid_mbid(id))",
        "(earlier && !id.is_empty())",
    ),
    (
        "the pasted-address cap applied to redirects",
        "lib|a_long_signed_redirect_is_followed",
        "the address is not valid",
        "net/http.rs",
        "const MAX_TARGET_LEN: usize = 4096;",
        "const MAX_TARGET_LEN: usize = 2048;",
    ),
    (
        "a cover search that waits for its source after Stop",
        "lib|covers::tests::stop_gives_up",
        "the search in progress is given up",
        "covers/bulk.rs",
        "let found = cancel.unless(self.find(&a.id, &q, floor, |_, _| {})).await;",
        "let found = Some(self.find(&a.id, &q, floor, |_, _| {}).await);",
    ),
    (
        "a cover search stopped without saying so",
        "lib|covers::tests::stop_gives_up",
        "Stop is shown as soon as it is asked",
        "covers/bulk.rs",
        "self.publish(|s| s.bulk.stopping = s.bulk.running);",
        "",
    ),
    (
        "a tag lookup that waits for its source after Stop",
        "tidy::work::tests::jobs::stop_gives_up",
        "the lookup in progress is given up",
        "tidy/mod.rs",
        "if this.cancel.unless(this.look_up(g)).await.is_none() {",
        "if Some(this.look_up(g).await).is_none() {",
    ),
    (
        "a tag lookup stopped without saying so",
        "tidy::work::tests::jobs::stop_gives_up",
        "Stop is shown as soon as it is asked",
        "tidy/mod.rs",
        "job.stopping = job.running;",
        "",
    ),
    (
        "a tag lookup given up that leaves its album as being searched",
        "tidy::work::tests::jobs::stop_gives_up",
        "no half result is kept",
        "tidy/mod.rs",
        "lock(&this.found).remove(&g.id);\n                    break;",
        "break;",
    ),
    (
        "a stop signal that never interrupts the work",
        "lib|stop::tests::work_is_given_up",
        "work is given up when Stop is asked",
        "stop.rs",
        "_ = asked.wait_for(|asked| *asked) => None,",
        "_ = std::future::pending::<()>() => None,",
    ),
    (
        "a feed dropped from the websocket table",
        "web_server|a_new_client_gets_every_feed_in_order",
        "assertion `left == right` failed",
        "web/ws.rs",
        "        Some(Feed::new(app.headphones.subscribe(), |state| {\n"
        "            ServerMsg::Headphones(*state)\n"
        "        })),\n",
        "",
    ),
    (
        "two first messages of a new client swapped",
        "web_server|a_new_client_gets_every_feed_in_order",
        "assertion `left == right` failed",
        "web/ws.rs",
        "        Some(Feed::new(app.room.subscribe(), |room| {\n"
        "            ServerMsg::Room(room.clone())\n"
        "        })),\n"
        "        Some(Feed::new(app.headphones.subscribe(), |state| {\n"
        "            ServerMsg::Headphones(*state)\n"
        "        })),\n",
        "        Some(Feed::new(app.headphones.subscribe(), |state| {\n"
        "            ServerMsg::Headphones(*state)\n"
        "        })),\n"
        "        Some(Feed::new(app.room.subscribe(), |room| {\n"
        "            ServerMsg::Room(room.clone())\n"
        "        })),\n",
    ),
    (
        "a feed that stops after its first message",
        "web_server|a_feed_change_after_the_start_reaches_the_client",
        "Elapsed",
        "web/ws.rs",
        "let later = changes(rx, later).chain(stream::iter([None])).boxed();",
        "let later = stream::pending().boxed();",
    ),
    (
        "a lidarr route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/lidarr_api.rs",
        '.route("/api/lidarr/why", gated(get(why)))',
        '.route("/api/lidarr/why", get(why))',
    ),
    (
        "a covers route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/covers_api.rs",
        '.route("/api/covers/bulk", gated(post(bulk)))',
        '.route("/api/covers/bulk", post(bulk))',
    ),
    (
        "a radio import route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/server.rs",
        "super::radio_api::GATE\n"
        "                .layer(&state, post(super::radio_api::preview))",
        "post(super::radio_api::preview)",
    ),
    (
        "a radio search route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/server.rs",
        "super::guard::origin_layer(&state, get(super::radio_api::search))",
        "get(super::radio_api::search)",
    ),
    (
        "a tidy route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/tidy_api.rs",
        '.route("/api/tidy/stop", gated(post(stop)))',
        '.route("/api/tidy/stop", post(stop))',
    ),
    (
        "a duplicates route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/duplicates_api.rs",
        '.route("/api/duplicates/dismiss", gated(post(dismiss)))',
        '.route("/api/duplicates/dismiss", post(dismiss))',
    ),
    (
        "a trash route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/trash_api.rs",
        '.route("/api/trash/stop", gated(post(stop)))',
        '.route("/api/trash/stop", post(stop))',
    ),
    (
        "a host route without its gate",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/host_api.rs",
        '.route("/api/host/refresh", gated(post(refresh)))',
        '.route("/api/host/refresh", post(refresh))',
    ),
    (
        "a gate that lets another site in",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/guard.rs",
        "        check_origin(app, peer, headers)?;\n"
        "        if is_admin",
        "        let _ = peer;\n"
        "        if is_admin",
    ),
    (
        "a gate put on an open read too",
        "gate::every_route_answers",
        "the gate answers differently",
        "web/covers_api.rs",
        "get(keys).merge(gated(post(set_keys)))",
        "gated(get(keys).post(set_keys))",
    ),
    (
        "a gate that answers a wrong method",
        "gate::every_route_of",
        "no list of methods",
        "web/guard.rs",
        "route.route_layer(from_fn_with_state((app.clone(), self), paired))",
        "route.layer(from_fn_with_state((app.clone(), self), paired))",
    ),
    (
        "a route with no line in the gate table",
        "gate::every_route_of",
        "list in tests/guards/gate.rs",
        "web/ratings_api.rs",
        '.route("/api/ratings/export", get(export))',
        '.route("/api/ratings/export", get(export))\n'
        '        .route("/api/ratings/extra", get(export))',
    ),
    (
        "an album in Lidarr matched by its name",
        "monitoring|of_two_albums",
        "release id",
        "lidarr/monitoring.rs",
        "if a.has_release(&what.release) {",
        "if fold(&a.title) == fold(&what.title) {",
    ),
    (
        "a removal that matches two Lidarr albums and stops both",
        "monitoring|a_removal_that_matches_two",
        "it is not known which one left",
        "lidarr/monitoring.rs",
        "if g.whole_album && found.len() != 1 {",
        "if g.whole_album && found.is_empty() {",
    ),
    (
        "an album that was off turned on by a restore",
        "monitoring|restore_leaves",
        "an album that was off is changed",
        "lidarr/monitoring.rs",
        "if album.monitored || ours {",
        "if album.monitored || ours || g.whole_album {",
    ),
    (
        "a waiting Lidarr change not saved",
        "monitoring|a_waiting_stop",
        "the waiting change is not saved",
        "lidarr/monitoring.rs",
        "if *data != before\n",
        "if *data != before && before.next > 99\n",
    ),
    (
        "a copy that stays not looked for",
        "monitoring|lidarr_keeps",
        "same name",
        "lidarr/monitoring.rs",
        "Ok(!self.exists(others, false).await?.is_empty())",
        "Ok(self.exists(others, false).await?.len() > 99)",
    ),
    (
        "an empty mount point read as removed files",
        "monitoring|nothing_is_told",
        "an empty folder says nothing",
        "lidarr/monitoring.rs",
        "if trash_too && there.is_empty() && !trash() {",
        "if trash_too && there.len() > 99 && !trash() {",
    ),
    (
        "Lidarr stopped after one song was set aside",
        "monitoring|setting_aside_every",
        "one song stays in Lidarr's copy",
        "lidarr/monitoring.rs",
        "let Some(mut files) = files else { continue };",
        "let Some(mut files) = files else { continue };\n            files.retain(|f| g.what.paths.contains(f));",
    ),
    (
        "Lidarr on again after one of two songs",
        "monitoring|setting_aside_every",
        "one of two songs is back",
        "lidarr/monitoring.rs",
        "if before > 0 && s.paths.is_empty() &&",
        "if before > s.paths.len() &&",
    ),
    (
        "a removal held by a slow Lidarr",
        "monitoring|a_slow_lidarr",
        "held for",
        "lidarr/monitoring.rs",
        "tokio::time::timeout(wait, self.inner.tell_all())",
        "tokio::time::timeout(wait * 9, self.inner.tell_all())",
    ),
    (
        "an open request left behind by a removal",
        "monitoring|a_removed_album_closes",
        "the request stays open",
        "lidarr/monitoring.rs",
        "                self.dismiss(&id)?;\n",
        "                drop(id);\n",
    ),
    (
        "a finished request announced as open",
        "monitoring|a_removed_album_closes",
        "only an open request is announced",
        "lidarr/monitoring.rs",
        ".any(|e| !e.rescanned)",
        ".any(|e| !e.title.is_empty())",
    ),
    (
        "a stop sent though the album is requested again",
        "monitoring|a_newer_request",
        "wanted again",
        "lidarr/monitoring.rs",
        "&& e.at_ms > stop.since_ms\n",
        "&& e.at_ms > stop.since_ms + 9_000_000\n",
    ),
    (
        "a lost answer that leaves Lidarr off",
        "monitoring|a_stop_whose_answer",
        "restored, but Lidarr stays off",
        "lidarr/monitoring.rs",
        "                    s.state = State::Starting;\n                    s.failed = false;\n",
        "                    s.state = State::Stopped;\n                    s.failed = false;\n",
    ),
    (
        "a row that hides that Lidarr is not told",
        "monitoring|the_album_goes_while",
        "the row says",
        "lidarr/monitoring.rs",
        "                g.failed = true;\n",
        "                g.failed = false;\n",
    ),
    (
        "an album gone from Lidarr asked for ever",
        "monitoring|an_album_that_left",
        "an album that is gone",
        "lidarr/monitoring.rs",
        "if client.get_if_there::<Album>(&path).await?.is_some() {",
        "if client.get_if_there::<Album>(&path).await.is_ok() {",
    ),
    (
        "a removal of an older version not undone in Lidarr",
        "monitoring|an_album_removed_by_an_older",
        "the older entry is forgotten",
        "trash/mod.rs",
        "            self.cfg.lidarr.monitor_again(album);\n",
        "            tracing::debug!(album);\n",
    ),
]


def run(name):
    target, _, name = name.rpartition("|")
    lib = target == "lib" or name.startswith("tidy::")
    where = ["--lib"] if lib else ["--test", target or "guards"]
    out = subprocess.run(
        ["cargo", "test", "--locked", "-p", "tonearm", *where, name,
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
