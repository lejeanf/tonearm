use std::collections::BTreeMap;

use super::store::Entry;
use crate::tidy::journal::Batch;

#[derive(Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub moved: Vec<(String, String)>,
    pub unsure: Vec<String>,
}

pub fn search(
    flagged: &BTreeMap<String, Entry>,
    renames: &[Batch],
    size: impl Fn(&str) -> Option<u64>,
) -> Found {
    let mut found = Found::default();
    for (path, entry) in flagged {
        if size(path).is_some() {
            continue;
        }
        let (mut now, mut edited) = (path.as_str(), false);
        for batch in renames
            .iter()
            .filter(|b| !b.undone && b.id > entry.since_ms)
        {
            let to = batch
                .moves
                .iter()
                .find(|m| m.track && m.from == now)
                .map_or(now, |m| m.to.as_str());
            edited |= batch.tags.iter().any(|t| t.uri == now || t.uri == to);
            now = to;
        }
        if now == path {
            continue;
        }
        let same = size(now).is_some_and(|n| n == entry.bytes || edited);
        if same && !flagged.contains_key(now) {
            found.moved.push((path.clone(), now.to_owned()));
        } else {
            found.unsure.push(path.clone());
        }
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

    fn sizes<'a>(there: &'a [(&'a str, u64)]) -> impl Fn(&str) -> Option<u64> + 'a {
        |p| there.iter().find(|t| t.0 == p).map(|t| t.1)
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
        assert_eq!(
            search(&flags(&["a", "b"]), &renames, sizes(&there)).unsure,
            ["a"]
        );
    }
}
