//! What an album page may write: the editor's changes, checked against the library's tags.

use tonearm_proto::tidy::{Change, TagRow};

use super::TidyError;
use crate::library::model::DbSong;

const MAX_EDITS: usize = 5000;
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
    }
}

fn refuse(why: impl Into<String>) -> TidyError {
    TidyError::Refused(why.into())
}

/// Before anything is looked up: there is something to write, and not too much.
pub fn bounded(changes: &[Change]) -> Result<(), TidyError> {
    if changes.is_empty() || changes.len() > MAX_EDITS {
        return Err(refuse("there is nothing to write, or too much at once"));
    }
    Ok(())
}

/// Each change, trimmed, if its field can be edited, the file is in the library with the value
/// the change replaces, and the new value is text of a sane length (a number for the numbers).
/// An empty new value removes the tag, except for the title.
pub fn checked(
    changes: Vec<Change>,
    row: impl Fn(&str) -> Option<TagRow>,
) -> Result<Vec<Change>, TidyError> {
    let mut out = Vec::with_capacity(changes.len());
    for mut c in changes {
        let row = row(&c.file).ok_or_else(|| refuse("that file is not in the library any more"))?;
        let now = row
            .value(&c.field)
            .ok_or_else(|| refuse("that tag cannot be edited"))?;
        if now != c.old {
            return Err(refuse(
                "the tags changed since you looked: open the editor again",
            ));
        }
        c.new = c.new.trim().to_owned();
        if c.new.chars().count() > MAX_CHARS || c.new.chars().any(char::is_control) {
            return Err(refuse(format!("{}: too long, or not text", c.field)));
        }
        if matches!(c.field.as_str(), "Track" | "Disc" | "Year")
            && !c.new.is_empty()
            && !c.new.parse::<u16>().is_ok_and(|n| n > 0)
        {
            return Err(refuse(format!("{}: a number is needed", c.field)));
        }
        if c.field == "Title" && c.new.is_empty() {
            return Err(refuse("a title cannot be empty"));
        }
        out.push(c);
    }
    Ok(out)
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
        let new: Vec<_> = ok.iter().map(|c| c.new.as_str()).collect();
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
    fn a_file_that_is_not_in_the_library_is_refused() {
        let mut c = change("Title", "Old title", "X");
        c.file = "B/b.flac".into();
        assert_eq!(refused(c), "that file is not in the library any more");
    }

    #[test]
    fn nothing_to_write_and_too_much_are_refused_before_a_lookup() {
        assert!(bounded(&[]).is_err());
        let many = vec![change("Title", "a", "b"); MAX_EDITS + 1];
        assert!(bounded(&many).is_err());
        assert!(bounded(&many[..MAX_EDITS]).is_ok());
    }
}
