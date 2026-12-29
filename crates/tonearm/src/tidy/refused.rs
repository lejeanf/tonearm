use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tonearm_proto::tidy::Refused;

use super::analyze::Group;
use crate::fileerror::FileError;
use crate::util::{count, lock};

const FILE: &str = "tidy-refused.json";

#[derive(Default, Serialize, Deserialize)]
struct Stored {
    version: String,
    files: BTreeMap<String, String>,
}

#[derive(Default)]
pub struct List {
    file: Option<PathBuf>,
    files: Mutex<BTreeMap<String, String>>,
}

impl List {
    pub fn load(state: Option<&Path>) -> Self {
        let file = state.map(|d| d.join(FILE));
        let stored: Stored = file
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        let files = match stored.version == env!("CARGO_PKG_VERSION") {
            true => stored.files,
            false => BTreeMap::new(),
        };
        Self {
            file,
            files: Mutex::new(files),
        }
    }

    pub fn note(&self, uri: &str, why: &FileError) {
        if why.for_good() {
            lock(&self.files).insert(uri.to_owned(), why.to_string());
        }
    }

    pub fn written(&self, uri: &str) {
        lock(&self.files).remove(uri);
    }

    pub fn save(&self) {
        let Some(file) = &self.file else {
            return;
        };
        let stored = Stored {
            version: env!("CARGO_PKG_VERSION").to_owned(),
            files: lock(&self.files).clone(),
        };
        if let Err(e) = crate::fsutil::save_json(file, &stored, 0o640) {
            tracing::warn!(error = %e, "cannot keep the list of files that were not written");
        }
    }

    pub fn of(&self, g: &Group) -> Option<Refused> {
        let files = lock(&self.files);
        let whys: Vec<&String> = g.songs.iter().filter_map(|s| files.get(&s.uri)).collect();
        Some(Refused {
            why: (*whys.first()?).clone(),
            files: count(whys.len()),
        })
    }
}
