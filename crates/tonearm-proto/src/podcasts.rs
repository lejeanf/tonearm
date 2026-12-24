use serde::{Deserialize, Serialize};

pub const MAX_SEARCH_LEN: usize = 200;
pub const MAX_SHOWS: usize = 500;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Show {
    pub feed_id: u64,
    pub title: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    pub feed_url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub image: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub episode_count: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub newest_ms: u64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subscribed: bool,
}

fn is_zero<T: Default + PartialEq>(v: &T) -> bool {
    *v == T::default()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodcastSearch {
    pub key_set: bool,
    pub subscriptions: Vec<Show>,
    pub web: Vec<Show>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PodcastList {
    pub key_set: bool,
    pub shows: Vec<Show>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KeysStatus {
    pub key: bool,
    pub secret: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeysRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub secret: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FeedRef {
    pub feed_id: u64,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EpisodeState {
    #[default]
    Remote,
    Downloading,
    Downloaded,
    Failed,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Episode {
    pub id: String,
    pub title: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub published_ms: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub duration_s: u32,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub bytes: u64,
    pub state: EpisodeState,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub percent: u8,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub position_ms: u32,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub played: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub listened_ms: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LibraryEpisode {
    pub feed_id: u64,
    pub show: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub author: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub language: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub categories: Vec<String>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub explicit: bool,
    pub episode: Episode,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Library {
    pub episodes: Vec<LibraryEpisode>,
}

pub const MAX_LIBRARY_EPISODES: usize = 3000;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ShowEpisodes {
    pub show: Show,
    pub episodes: Vec<Episode>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EpisodeRef {
    pub feed_id: u64,
    pub id: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlayEpisode {
    pub feed_id: u64,
    pub id: String,
    #[serde(default)]
    pub from_start: bool,
}

pub const PODCASTS_DIR: &str = "Podcasts";

pub fn is_podcast_uri(uri: &str) -> bool {
    uri.split('/').next() == Some(PODCASTS_DIR) && uri.len() > PODCASTS_DIR.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_under_the_podcasts_folder_are_podcasts() {
        assert!(is_podcast_uri("Podcasts/Show/a.mp3"));
        assert!(!is_podcast_uri("Podcasts"));
        assert!(!is_podcast_uri("Podcastsx/a.mp3"));
        assert!(!is_podcast_uri("Band/Podcasts/a.mp3"));
        assert!(!is_podcast_uri("https://x.example.com/Podcasts/a"));
    }

    #[test]
    fn an_episode_leaves_out_what_is_empty() {
        let e = Episode {
            id: "ab".into(),
            title: "T".into(),
            ..Episode::default()
        };
        assert_eq!(
            serde_json::to_string(&e).unwrap(),
            r#"{"id":"ab","title":"T","state":"remote"}"#
        );
        assert!(serde_json::from_str::<EpisodeRef>(r#"{"feed_id":1,"id":"a","x":1}"#).is_err());
    }

    #[test]
    fn a_show_leaves_out_what_is_empty() {
        let show = Show {
            feed_id: 7,
            title: "T".into(),
            feed_url: "https://f.example.com/rss".into(),
            ..Show::default()
        };
        let json = serde_json::to_string(&show).unwrap();
        assert_eq!(
            json,
            r#"{"feed_id":7,"title":"T","feed_url":"https://f.example.com/rss"}"#
        );
        assert_eq!(serde_json::from_str::<Show>(&json).unwrap(), show);
    }

    #[test]
    fn requests_refuse_unknown_fields() {
        assert!(serde_json::from_str::<KeysRequest>(r#"{"key":"k","x":1}"#).is_err());
        assert!(serde_json::from_str::<FeedRef>(r#"{"feed_id":1,"x":1}"#).is_err());
    }
}
