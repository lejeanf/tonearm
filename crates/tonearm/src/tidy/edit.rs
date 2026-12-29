use std::collections::{BTreeMap, BTreeSet};

use tonearm_proto::tidy::{Change, MAX_EDITS, TagRow};

use super::TidyError;
use crate::library::model::DbSong;

const MAX_CHARS: usize = 300;

pub fn row_of(s: &DbSong) -> TagRow {
    TagRow {
        file: s.uri.clone(),
        title: s.title.clone(),
        artist: s.artist.clone(),
        album_artist: s.album_artist.clone(),
        album: s.album.clone(),
        genre: s.genre.clone(),
        track: s.track,
        disc: s.disc,
        year: s.year,
        track_text: String::new(),
    }
}

fn refuse(why: impl Into<String>) -> TidyError {
    TidyError::Refused(why.into())
}

pub fn value(field: &str, given: &str) -> Result<String, TidyError> {
    let new = crate::text::visible(given).trim().to_owned();
    if new.chars().count() > MAX_CHARS || new.chars().any(crate::text::is_line_break) {
        return Err(refuse(format!("{field}: too long, or not text")));
    }
    if matches!(field, "Track" | "Disc" | "Year")
        && !new.is_empty()
        && !new.parse::<u16>().is_ok_and(|n| n > 0)
    {
        return Err(refuse(format!("{field}: a number is needed")));
    }
    Ok(new)
}

pub const SETTABLE: [&str; 5] = ["Album artist", "Artist", "Album", "Year", "Genre"];

pub fn over(
    suggested: Vec<Change>,
    edits: &[Change],
    row: impl Fn(&str) -> Option<TagRow>,
) -> Result<Vec<Change>, TidyError> {
    if edits.len() > MAX_EDITS {
        return Err(refuse("there is too much to write at once"));
    }
    let typed: BTreeSet<(&str, &str)> = edits
        .iter()
        .map(|c| (c.file.as_str(), c.field.as_str()))
        .collect();
    let mut out: Vec<Change> = suggested
        .into_iter()
        .filter(|c| !typed.contains(&(c.file.as_str(), c.field.as_str())))
        .collect();
    let changed: Vec<Change> = edits.iter().filter(|c| c.old != c.new).cloned().collect();
    if !changed.is_empty() {
        let checked = checked(changed, row)?;
        if !checked.left.is_empty() {
            return Err(refuse("the album changed since you looked: open it again"));
        }
        out.extend(checked.changes.into_iter().filter(|c| c.old != c.new));
    }
    if out.is_empty() {
        return Err(refuse("there is nothing to write"));
    }
    Ok(out)
}

pub fn fits(c: &Change) -> bool {
    value(&c.field, &c.new).is_ok_and(|v| v == c.new)
}

pub fn bounded(changes: &[Change]) -> Result<(), TidyError> {
    if changes.is_empty() || changes.len() > MAX_EDITS {
        return Err(refuse("there is nothing to write, or too much at once"));
    }
    Ok(())
}

#[derive(Debug)]
pub struct Checked {
    pub changes: Vec<Change>,
    pub left: BTreeMap<String, &'static str>,
}

const GONE: &str = "it is not in the library any more";
const STALE: &str = "its tags changed since you looked";

pub fn checked(
    changes: Vec<Change>,
    row: impl Fn(&str) -> Option<TagRow>,
) -> Result<Checked, TidyError> {
    let mut out = Vec::with_capacity(changes.len());
    let mut left = BTreeMap::new();
    for mut c in changes {
        if left.contains_key(&c.file) {
            continue;
        }
        let Some(row) = row(&c.file) else {
            left.insert(c.file, GONE);
            continue;
        };
        let now = row
            .value(&c.field)
            .ok_or_else(|| refuse("that tag cannot be edited"))?;
        if now != c.old {
            left.insert(c.file, STALE);
            continue;
        }
        c.new = value(&c.field, &c.new)?;
        if c.field == "Title" && c.new.is_empty() {
            return Err(refuse("a title cannot be empty"));
        }
        out.push(c);
    }
    out.retain(|c| !left.contains_key(&c.file));
    if out.is_empty() {
        return Err(refuse(if left.values().any(|why| *why == GONE) {
            "that file is not in the library any more"
        } else {
            "the tags changed since you looked: open the editor again"
        }));
    }
    Ok(Checked { changes: out, left })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(file: &str) -> Option<TagRow> {
        (file == "A/a.flac").then(|| TagRow {
            file: file.into(),
            title: "Old title".into(),
            artist: "Artist".into(),
            album_artist: String::new(),
            album: "Album".into(),
            genre: "Folk".into(),
            track: 3,
            disc: 0,
            year: Some(1999),
            track_text: String::new(),
        })
    }

    fn change(field: &str, old: &str, new: &str) -> Change {
        Change {
            file: "A/a.flac".into(),
            field: field.into(),
            old: old.into(),
            new: new.into(),
        }
    }

    fn refused(c: Change) -> String {
        match checked(vec![c], row) {
            Err(TidyError::Refused(why)) => why,
            other => panic!("expected a refusal, got {other:?}"),
        }
    }

    #[test]
    fn what_is_typed_is_trimmed_and_may_clear_a_tag() {
        let ok = checked(
            vec![
                change("Title", "Old title", "  New  "),
                change("Genre", "Folk", ""),
                change("Year", "1999", "2001"),
                change("Disc", "", "2"),
            ],
            row,
        )
        .expect("fine");
        let new: Vec<_> = ok.changes.iter().map(|c| c.new.as_str()).collect();
        assert_eq!(new, ["New", "", "2001", "2"]);
    }

    #[test]
    fn an_unknown_field_is_refused() {
        assert_eq!(
            refused(change("Composer", "", "X")),
            "that tag cannot be edited"
        );
        assert_eq!(
            refused(change("MusicBrainz track id", "", "X")),
            "that tag cannot be edited"
        );
    }

    #[test]
    fn a_stale_old_value_is_refused() {
        assert!(refused(change("Title", "Another title", "X")).starts_with("the tags changed"));
        assert!(refused(change("Track", "4", "5")).starts_with("the tags changed"));
    }

    #[test]
    fn numbers_must_be_numbers_above_zero() {
        for (field, old) in [("Track", "3"), ("Year", "1999"), ("Disc", "")] {
            for bad in ["x", "0", "-1", "1.5", "65536", "1e3"] {
                assert_eq!(
                    refused(change(field, old, bad)),
                    format!("{field}: a number is needed"),
                    "{field} {bad}"
                );
            }
        }
    }

    #[test]
    fn a_title_cannot_be_emptied() {
        assert_eq!(
            refused(change("Title", "Old title", "  ")),
            "a title cannot be empty"
        );
    }

    #[test]
    fn control_characters_and_long_values_are_refused() {
        assert!(refused(change("Title", "Old title", "a\nb")).ends_with("not text"));
        assert!(refused(change("Title", "Old title", "a\u{0}b")).ends_with("not text"));
        assert!(refused(change("Album", "Album", &"x".repeat(301))).ends_with("not text"));
        assert!(checked(vec![change("Album", "Album", &"é".repeat(300))], row).is_ok());
    }

    #[test]
    fn marks_that_cannot_be_seen_are_taken_out_of_what_is_typed() {
        for (typed, written) in [
            ("New\u{200b} \u{202e}title\u{feff}", "New title"),
            ("\u{200e} New \u{200b}", "New"),
            ("a\u{200d}b", "ab"),
            ("می\u{200c}خواهم", "می\u{200c}خواهم"),
            ("👨\u{200d}👩\u{200d}👧", "👨\u{200d}👩\u{200d}👧"),
        ] {
            let ok = checked(vec![change("Title", "Old title", typed)], row).expect("fine");
            assert_eq!(ok.changes[0].new, written, "{typed:?}");
        }
        assert_eq!(
            refused(change("Title", "Old title", "\u{200b}\u{feff}")),
            "a title cannot be empty"
        );
        assert!(refused(change("Title", "Old title", "a\u{2028}b")).ends_with("not text"));
        assert!(refused(change("Title", "Old title", "a\u{2029}b")).ends_with("not text"));
        let long = format!("{}\u{200b}", "x".repeat(300));
        assert!(checked(vec![change("Album", "Album", &long)], row).is_ok());
    }

    #[test]
    fn a_file_that_is_not_in_the_library_is_refused() {
        let mut c = change("Title", "Old title", "X");
        c.file = "B/b.flac".into();
        assert_eq!(refused(c), "that file is not in the library any more");
    }

    #[test]
    fn a_file_that_left_the_library_or_changed_is_left_out_with_all_its_changes() {
        let mut gone = change("Title", "Old title", "X");
        gone.file = "B/b.flac".into();
        let mut other = change("Title", "Old", "New");
        other.file = "C/c.flac".into();
        let rows = |f: &str| match f {
            "C/c.flac" => row("A/a.flac").map(|r| TagRow {
                title: "Old".into(),
                ..r
            }),
            f => row(f),
        };
        let ok = checked(
            vec![
                change("Genre", "Folk", "Rock"),
                gone,
                change("Title", "Another title", "X"),
                other.clone(),
            ],
            rows,
        )
        .expect("the other file is written");
        assert_eq!(ok.changes, [other]);
        assert_eq!(
            ok.left.into_iter().collect::<Vec<_>>(),
            [
                ("A/a.flac".to_owned(), "its tags changed since you looked"),
                ("B/b.flac".to_owned(), "it is not in the library any more"),
            ]
        );
    }

    #[test]
    fn nothing_to_write_and_too_much_are_refused_before_a_lookup() {
        assert!(bounded(&[]).is_err());
        let many = vec![change("Title", "a", "b"); MAX_EDITS + 1];
        assert!(bounded(&many).is_err());
        assert!(bounded(&many[..MAX_EDITS]).is_ok());
    }
}
