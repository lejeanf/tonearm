use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const FEATURES: usize = 23;
pub const FILE_NAME: &str = "song-sounds.json";
const VERSION: u32 = 1;
const MARK: &str = ": Analysis (Version ";
const PLACES: [&str; 2] = ["/usr/local/bin", "/usr/bin"];
const PROGRAM: &str = "blissify";
const LARGEST: f32 = 2.0;

pub type Features = [f32; FEATURES];

#[derive(Debug, Default, Clone, PartialEq, Serialize, Deserialize)]
pub struct Sounds {
    version: u32,
    songs: HashMap<String, Features>,
}

pub fn blissify() -> Option<PathBuf> {
    let there = |dir: &PathBuf| dir.join(PROGRAM).is_file();
    let found = PLACES.iter().map(PathBuf::from).find(there);
    found.map(|dir| dir.join(PROGRAM))
}

fn numbers(line: &str) -> Option<Features> {
    let from = line.rfind("/* [")? + 4;
    let to = from + line[from..].find(']')?;
    let mut all = line[from..to].split(',').map(|n| n.trim().parse::<f32>());
    let mut out = [0.0; FEATURES];
    for slot in &mut out {
        let n = all.next()?.ok()?;
        if !n.is_finite() || n.abs() > LARGEST {
            return None;
        }
        *slot = (n * 10_000.0).round() / 10_000.0;
    }
    all.next().is_none().then_some(out)
}

impl Sounds {
    pub fn listed(text: &str, music_root: &Path) -> Self {
        let root = music_root.to_string_lossy();
        let root = format!("{}/", root.trim_end_matches('/'));
        let mut songs = HashMap::new();
        for line in text.lines() {
            let Some((path, rest)) = line.rsplit_once(MARK) else {
                continue;
            };
            if let (Some(uri), Some(n)) = (path.strip_prefix(&root), numbers(rest)) {
                songs.insert(uri.to_owned(), n);
            }
        }
        Self {
            version: VERSION,
            songs,
        }
    }

    pub fn read(state_dir: &Path) -> Self {
        let found: Self = crate::fsutil::load_json(&state_dir.join(FILE_NAME));
        if found.version == VERSION {
            found
        } else {
            Self::default()
        }
    }

    pub fn get(&self, uri: &str) -> Option<&Features> {
        self.songs.get(uri)
    }

    pub fn len(&self) -> usize {
        self.songs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.songs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(path: &str, first: &str) -> String {
        let rest = ["0.5"; FEATURES - 1].join(", ");
        format!(
            "{path}: Analysis (Version 2) {{ Tempo: {first}, Zcr: 0.5 }} /* [{first}, {rest}] */"
        )
    }

    #[test]
    fn a_listing_is_read_by_path_inside_the_music_folder() {
        let odd = "/music/A: B/01 [x], /* y */.flac";
        let text = [
            line("/music/A/1.flac", "0.12345678"),
            line(odd, "-1"),
            line("/elsewhere/2.flac", "0"),
            line("/music/A/3.flac", "NaN"),
            line("/music/A/4.flac", "90"),
            "/music/A/5.flac: Analysis (Version 2) { } /* [0.1, 0.2] */".to_owned(),
            "[00:00:01] ####".to_owned(),
        ]
        .join("\n");
        let got = Sounds::listed(&text, Path::new("/music/"));
        assert_eq!(got.len(), 2, "{got:?}");
        assert_eq!(got.get("A/1.flac").unwrap()[0], 0.1235);
        assert_eq!(got.get("A: B/01 [x], /* y */.flac").unwrap()[0], -1.0);
    }
}
