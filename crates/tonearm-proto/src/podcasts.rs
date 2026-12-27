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

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiscoverKind {
    #[default]
    Trending,
    Recent,
}

impl DiscoverKind {
    pub const ALL: [Self; 2] = [Self::Trending, Self::Recent];

    pub const fn key(self) -> &'static str {
        match self {
            Self::Trending => "trending",
            Self::Recent => "recent",
        }
    }

    pub fn from_key(key: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.key() == key)
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Trending => "Trending",
            Self::Recent => "New shows",
        }
    }
}

pub const DISCOVER_LANGUAGES: [(&str, &str); 12] = [
    ("en", "English"),
    ("fr", "French"),
    ("de", "German"),
    ("es", "Spanish"),
    ("it", "Italian"),
    ("pt", "Portuguese"),
    ("nl", "Dutch"),
    ("sv", "Swedish"),
    ("ja", "Japanese"),
    ("zh", "Chinese"),
    ("ru", "Russian"),
    ("pl", "Polish"),
];

pub fn is_discover_language(code: &str) -> bool {
    DISCOVER_LANGUAGES.iter().any(|(c, _)| *c == code)
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Discovery {
    pub key_set: bool,
    pub shows: Vec<Show>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiscoverCategories {
    pub key_set: bool,
    pub names: Vec<String>,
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

pub const STREAM_PATH: &str = "/podcast-audio/";

pub fn is_podcast_file(uri: &str) -> bool {
    uri.split('/').next() == Some(PODCASTS_DIR) && uri.len() > PODCASTS_DIR.len()
}

pub fn stream_ref(uri: &str) -> Option<(u64, String)> {
    let rest = uri.strip_prefix("http://")?;
    let (host, path) = rest.split_once('/')?;
    let host = host.rsplit_once(':').map_or(host, |(h, _)| h);
    if !matches!(host, "127.0.0.1" | "[::1]" | "localhost") {
        return None;
    }
    let path = path.split('?').next()?;
    let (feed, id) = path
        .strip_prefix(STREAM_PATH.trim_start_matches('/'))?
        .split_once('/')?;
    let feed: u64 = feed.parse().ok().filter(|f| *f > 0)?;
    (!id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric()))
        .then(|| (feed, id.to_owned()))
}

pub fn is_podcast_uri(uri: &str) -> bool {
    is_podcast_file(uri) || stream_ref(uri).is_some()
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
    fn a_stream_of_this_server_is_a_podcast_but_another_address_is_not() {
        let own = "http://127.0.0.1:8080/podcast-audio/21/0123456789abcdef?k=abc";
        assert_eq!(stream_ref(own), Some((21, "0123456789abcdef".to_owned())));
        assert!(is_podcast_uri(own));
        assert!(is_podcast_uri("http://[::1]:80/podcast-audio/1/ab"));
        assert!(!is_podcast_file(own));
        for other in [
            "http://radio.example.com/podcast-audio/21/ab",
            "https://127.0.0.1/podcast-audio/21/ab",
            "http://127.0.0.1/podcast-audio/0/ab",
            "http://127.0.0.1/podcast-audio/x/ab",
            "http://127.0.0.1/podcast-audio/1/",
            "http://127.0.0.1/podcast-audio/1/a/b",
            "http://127.0.0.1/other/1/ab",
            "http://127.0.0.1",
        ] {
            assert_eq!(stream_ref(other), None, "{other}");
            assert!(!is_podcast_uri(other), "{other}");
        }
    }

    #[test]
    fn discover_kinds_round_trip_through_their_keys() {
        for k in DiscoverKind::ALL {
            assert_eq!(DiscoverKind::from_key(k.key()), Some(k));
        }
        assert_eq!(DiscoverKind::from_key("popular"), None);
        assert_eq!(DiscoverKind::default(), DiscoverKind::Trending);
    }

    #[test]
    fn only_listed_languages_are_asked_for() {
        assert!(is_discover_language("fr"));
        assert!(!is_discover_language(""));
        assert!(!is_discover_language("en,fr"));
        assert!(!is_discover_language("EN"));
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
