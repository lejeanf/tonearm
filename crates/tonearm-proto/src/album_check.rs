use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AlbumProblemKind {
    Cover,
    Tags,
    Names,
    Duplicates,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumProblem {
    pub kind: AlbumProblemKind,
    pub count: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target: String,
    pub words: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Unchecked {
    pub kind: AlbumProblemKind,
    pub why: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AlbumCheck {
    pub album: u32,
    pub problems: Vec<AlbumProblem>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unchecked: Vec<Unchecked>,
}
