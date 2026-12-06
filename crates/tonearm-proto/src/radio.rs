//! Radio favourites: the station record, the commands that change the list, and the import
//! preview/commit bodies. Shared by the server (`tonearm::radio`) and the interface.

use serde::{Deserialize, Serialize};

/// What the confirmation sheet sends and what an import yields: everything a station stores,
/// without its id. Text fields are empty when unknown; `bitrate` is 0 when unknown.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StationDraft {
    pub name: String,
    /// Stream addresses (`http`/`https`), the preferred one first.
    pub streams: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub logo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub homepage: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub country: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub codec: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bitrate: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tags: Vec<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A saved favourite. The id is stable for the life of the entry (never reused).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Station {
    pub id: u32,
    #[serde(flatten)]
    pub station: StationDraft,
}

/// The whole favourites list, in order (`ServerMsg::Radios`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RadioList {
    pub stations: Vec<Station>,
}

/// One station found in an uploaded file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportItem {
    pub station: StationDraft,
    /// Already in the favourites (same stream address), or repeated earlier in the file.
    pub duplicate: bool,
}

/// An entry that could not be imported, and why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportProblem {
    pub label: String,
    pub reason: String,
}

/// `POST /api/radio/import/mympd`: what the file contains. Nothing is saved yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportPreview {
    /// `mympd`, `m3u` or `pls`.
    pub format: String,
    pub items: Vec<ImportItem>,
    pub problems: Vec<ImportProblem>,
}

/// `POST /api/radio/import/commit`: the stations the user ticked. Validated again on arrival.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImportCommit {
    pub stations: Vec<StationDraft>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImportResult {
    pub added: u32,
    /// Left out because the favourites already had them.
    pub skipped: u32,
    pub problems: Vec<ImportProblem>,
}
