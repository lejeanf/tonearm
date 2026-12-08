//! Saved in `localStorage` for the inline script of `index.html`: the JSON shape is shared.

use serde_json::{Value, json};

pub const STORAGE_KEY: &str = "ta:np";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NowPlaying {
    pub title: String,
    pub artist: String,
}

impl NowPlaying {
    pub fn idle() -> Self {
        Self {
            title: "Nothing playing".into(),
            artist: "Pick something to start".into(),
        }
    }

    pub fn to_json(&self) -> String {
        json!({ "title": self.title, "artist": self.artist }).to_string()
    }

    /// A corrupt entry just means an empty skeleton.
    pub fn from_json(raw: &str) -> Option<Self> {
        let v: Value = serde_json::from_str(raw).ok()?;
        Some(Self {
            title: v.get("title")?.as_str()?.to_owned(),
            artist: v.get("artist")?.as_str()?.to_owned(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips() {
        let np = NowPlaying {
            title: "Blue \"in\" Green".into(),
            artist: "Miles Davis".into(),
        };
        assert_eq!(NowPlaying::from_json(&np.to_json()), Some(np));
    }

    #[test]
    fn corrupt_entries_are_ignored() {
        assert_eq!(NowPlaying::from_json("not json"), None);
        assert_eq!(NowPlaying::from_json(r#"{"title":"x"}"#), None);
        assert_eq!(NowPlaying::from_json(r#"{"title":1,"artist":"y"}"#), None);
    }
}
