//! "Check this album": what the fixing pages would change in one album
//! (`GET /api/library/album/{id}/check`).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlbumProblemKind {
    Cover,
    Tags,
    Names,
    Duplicates,
}

/// One line under the album header, with its button.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumProblem {
    pub kind: AlbumProblemKind,
    /// Tracks of the Tags & names album (tags), files to rename (names) or songs with
    /// copies (duplicates); 1 for a cover.
    pub count: u32,
    /// Where the button leads: the Tags & names album id for tags and names, the album id
    /// for duplicates, nothing for a cover (the album page's own Find cover sheet).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    /// What is wrong, in the fixing page's words.
    pub words: String,
}

/// A check that could not run: which one, and why ("not scanned yet").
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unchecked {
    /// `Tags` stands for tags and names, which one scan finds.
    pub kind: AlbumProblemKind,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AlbumCheck {
    pub album: u32,
    /// Empty: nothing to fix (among what could be checked).
    pub problems: Vec<AlbumProblem>,
    /// A check that could not run, with why. Never a problem.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked: Vec<Unchecked>,
}
