use std::collections::BTreeMap;

use super::store::Entry;
use crate::tidy::journal::Batch;

const SLACK_MS: u64 = 10 * 60 * 1000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Look {
    pub bytes: u64,
    pub changed_ms: u64,
}

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub moved: Vec<(String, String)>,
    pub unsure: Vec<String>,
    pub stale: Vec<String>,
}

struct Trail<'a> {
    now: &'a str,
    touched_ms: u64,
    ended_ms: u64,
    edited: bool,
    taken: bool,
    reused: bool,
}

fn trail<'a>(path: &'a str, since_ms: u64, renames: &'a [Batch]) -> Trail<'a> {
    let mut t = Trail {
        now: path,
        touched_ms: 0,
        ended_ms: 0,
        edited: false,
        taken: false,
        reused: false,
    };
    for batch in renames.iter().filter(|b| !b.undone && b.id > since_ms) {
        let tracks = || batch.moves.iter().filter(|m| m.track);
        let from = t.now;
        let to = tracks()
            .find(|m| m.from == from)
            .map_or(from, |m| m.to.as_str());
        let edited = batch.tags.iter().any(|e| e.uri == from || e.uri == to);
        t.taken |= tracks().any(|m| m.to == to && m.from != from);
        t.reused |= tracks().any(|m| m.to == path && m.from != path);
        t.edited |= edited;
        if edited || to != from {
            t.touched_ms = batch.id;
            t.ended_ms = batch.ended_ms.max(batch.id);
        }
        t.now = to;
    }
    t
}

pub fn search(
    flagged: &BTreeMap<String, Entry>,
    renames: &[Batch],
    look: impl Fn(&str) -> Option<Look>,
) -> Found {
    let mut found = Found::default();
    for (path, entry) in flagged {
        let t = trail(path, entry.since_ms, renames);
        if look(path).is_some() {
            if t.reused {
                found.stale.push(path.clone());
                found.unsure.push(path.clone());
            }
            continue;
        }
        if t.now == path {
            continue;
        }
        let ours = look(t.now).is_some_and(|l| {
            (l.bytes == entry.bytes || t.edited)
                && l.changed_ms.saturating_add(SLACK_MS) >= t.touched_ms
                && l.changed_ms <= t.ended_ms.saturating_add(SLACK_MS)
        });
        if ours && !t.taken && !flagged.contains_key(t.now) {
            found.moved.push((path.clone(), t.now.to_owned()));
            continue;
        }
        found.unsure.push(path.clone());
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidy::journal::{Move, TagEdit};

    fn flags(paths: &[&str]) -> BTreeMap<String, Entry> {
        paths
            .iter()
            .map(|p| {
                let entry = Entry {
                    since_ms: 100,
                    bytes: 7,
                    ..Entry::default()
                };
                ((*p).to_owned(), entry)
            })
            .collect()
    }

    fn batch(id: u64, moves: &[(&str, &str)], edited: &[&str]) -> Batch {
        Batch {
            id,
            moves: moves
                .iter()
                .map(|(from, to)| Move {
                    from: (*from).to_owned(),
                    to: (*to).to_owned(),
                    track: true,
                    stickers: Vec::new(),
                })
                .collect(),
            tags: edited
                .iter()
                .map(|uri| TagEdit {
                    uri: (*uri).to_owned(),
                    before: Vec::new(),
                    after: Vec::new(),
                })
                .collect(),
            ..Batch::default()
        }
    }

    fn sizes<'a>(there: &'a [(&'a str, u64)]) -> impl Fn(&str) -> Option<Look> + 'a {
        |p| {
            there.iter().find(|t| t.0 == p).map(|t| Look {
                bytes: t.1,
                changed_ms: 250,
            })
        }
    }

    #[test]
    fn a_flag_never_lands_on_another_file_that_was_renamed_to_the_same_name() {
        let renames = [
            batch(200, &[("p", "b")], &[]),
            batch(300, &[("q", "b")], &[]),
        ];
        let found = search(&flags(&["p"]), &renames, sizes(&[("b", 7)]));
        assert_eq!(found.moved, [], "the flag landed on another file");
        assert_eq!(found.unsure, ["p"]);
        let edited = [
            batch(200, &[("p", "b")], &["p"]),
            batch(300, &[("q", "b")], &[]),
        ];
        let found = search(&flags(&["p"]), &edited, sizes(&[("b", 8)]));
        assert_eq!(found.moved, [], "the flag landed on another file");
    }

    #[test]
    fn a_file_put_there_outside_the_log_gets_no_flag() {
        let renames = [batch(1_000_000, &[("p", "b")], &[])];
        let at = |changed_ms| {
            move |p: &str| {
                (p == "b").then_some(Look {
                    bytes: 7,
                    changed_ms,
                })
            }
        };
        let near = search(&flags(&["p"]), &renames, at(1_000_000 + SLACK_MS));
        assert_eq!(near.moved.len(), 1);
        for changed in [1_000_001 + SLACK_MS, 1_000_000 - SLACK_MS - 1] {
            let found = search(&flags(&["p"]), &renames, at(changed));
            assert_eq!(found.moved, [], "a file from elsewhere got the flag");
            assert_eq!(found.unsure, ["p"]);
        }
    }

    #[test]
    fn a_file_renamed_late_in_a_long_batch_keeps_its_flag() {
        const MINUTE: u64 = 60 * 1000;
        let start = 1000 * MINUTE;
        let mut long = batch(start, &[("p", "b")], &[]);
        long.ended_ms = start + 20 * MINUTE;
        let renames = [long];
        let changed_at = |minute| {
            search(&flags(&["p"]), &renames, |p| {
                (p == "b").then_some(Look {
                    bytes: 7,
                    changed_ms: start + minute * MINUTE,
                })
            })
        };
        assert_eq!(
            changed_at(15).moved,
            [("p".to_owned(), "b".to_owned())],
            "a file renamed at minute 15 lost its flag"
        );
        let after = changed_at(31);
        assert_eq!(after.moved, [], "changed after the end of the batch");
        assert_eq!(after.unsure, ["p"]);
    }

    const MIN: u64 = 60 * 1000;
    const RUN: u64 = 1_700_000_000_000;

    fn logged(dir: &std::path::Path, batches: &[Batch], written_ms: u64) -> Vec<Batch> {
        let journal = crate::tidy::journal::Journal::new(dir, &Default::default());
        for b in batches {
            journal.save(b).unwrap();
        }
        let at = std::time::UNIX_EPOCH + std::time::Duration::from_millis(written_ms);
        for b in batches {
            let file = dir.join("tidy-journal").join(format!("{}.json", b.id));
            let file = std::fs::File::options().write(true).open(file).unwrap();
            file.set_modified(at).unwrap();
        }
        journal.after(0)
    }

    fn moving(id: u64, run: u64, files: std::ops::Range<u64>) -> Batch {
        let names: Vec<_> = files
            .map(|n| (format!("old/{n}"), format!("new/{n}")))
            .collect();
        let pairs: Vec<_> = names
            .iter()
            .map(|(from, to)| (from.as_str(), to.as_str()))
            .collect();
        Batch {
            run,
            ..batch(id, &pairs, &[])
        }
    }

    #[test]
    fn a_long_run_by_an_older_version_gives_every_flag_back() {
        let dir = crate::testing::TempDir::new("orphans-run");
        let batches: Vec<Batch> = (0..40)
            .map(|n| moving(RUN + n * MIN, RUN, n * 50..(n + 1) * 50))
            .collect();
        let renames = logged(&dir, &batches, RUN + 45 * MIN);
        let names: Vec<String> = (0..2000).map(|n| format!("old/{n}")).collect();
        let names: Vec<&str> = names.iter().map(String::as_str).collect();
        let found = search(&flags(&names), &renames, |p| {
            let n: u64 = p.strip_prefix("new/")?.parse().ok()?;
            Some(Look {
                bytes: 7,
                changed_ms: RUN + n * MIN / 50,
            })
        });
        assert_eq!(found.unsure, [""; 0], "flags lost in a long run");
        assert_eq!(found.moved.len(), 2000);
    }

    #[test]
    fn an_old_batch_saved_again_later_gives_no_flag_to_a_replaced_file() {
        let dir = crate::testing::TempDir::new("orphans-again");
        let renames = logged(&dir, &[moving(RUN, 0, 0..2000)], RUN + 180 * MIN);
        for minute in [120, 40] {
            let found = search(&flags(&["old/7"]), &renames, |p| {
                (p == "new/7").then_some(Look {
                    bytes: 7,
                    changed_ms: RUN + minute * MIN,
                })
            });
            assert_eq!(found.moved, [], "a file put there later got the flag");
            assert_eq!(found.unsure, ["old/7"]);
        }
    }

    #[test]
    fn a_flag_is_taken_off_a_file_that_came_under_its_name() {
        let came = [batch(200, &[("q", "p")], &[])];
        let found = search(&flags(&["p"]), &came, sizes(&[("p", 7)]));
        assert_eq!(found.stale, ["p"]);
        assert_eq!(found.unsure, ["p"], "Activity says so");
        let traded = [batch(200, &[("p", "b"), ("q", "p")], &[])];
        let found = search(&flags(&["p"]), &traded, sizes(&[("p", 7), ("b", 7)]));
        assert_eq!((found.moved, found.stale), (vec![], vec!["p".to_owned()]));
    }

    #[test]
    fn a_file_that_never_left_its_name_keeps_its_flag() {
        let planned = [
            batch(200, &[("p", "b")], &[]),
            batch(300, &[("b", "c")], &[]),
        ];
        let found = search(&flags(&["p"]), &planned, sizes(&[("p", 7), ("c", 7)]));
        assert_eq!(
            found,
            Found::default(),
            "a rename that was only planned moved the flag"
        );
    }

    #[test]
    fn a_flag_is_found_through_every_rename_since_it_was_set() {
        let renames = [
            batch(50, &[("a", "never")], &[]),
            batch(200, &[("a", "b")], &[]),
            batch(300, &[("b", "c")], &[]),
        ];
        let found = search(
            &flags(&["a", "there"]),
            &renames,
            sizes(&[("c", 7), ("there", 9)]),
        );
        assert_eq!(found.moved, [("a".to_owned(), "c".to_owned())]);
        assert!(found.unsure.is_empty());
    }

    #[test]
    fn another_size_counts_only_when_the_log_explains_it() {
        let renames = [batch(200, &[("a", "b"), ("x", "y")], &["x"])];
        let found = search(&flags(&["a", "x"]), &renames, sizes(&[("b", 8), ("y", 8)]));
        assert_eq!(found.moved, [("x".to_owned(), "y".to_owned())]);
        assert_eq!(found.unsure, ["a"], "another file may have taken its place");
    }

    #[test]
    fn an_undone_rename_a_lost_file_and_a_taken_name_move_no_flag() {
        let mut undone = batch(200, &[("a", "b")], &[]);
        undone.undone = true;
        let there = [("b", 7)];
        assert_eq!(
            search(&flags(&["a"]), &[undone], sizes(&there)),
            Found::default()
        );
        let renames = [batch(200, &[("a", "b")], &[])];
        assert_eq!(search(&flags(&["a"]), &renames, sizes(&[])).unsure, ["a"]);
        let found = search(&flags(&["a", "b"]), &renames, sizes(&there));
        assert_eq!(found.moved, []);
        assert_eq!(found.unsure, ["a", "b"]);
        assert_eq!(found.stale, ["b"], "b is not the file that was flagged");
    }
}
