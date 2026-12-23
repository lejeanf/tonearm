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

#[cfg(test)]
mod tests {
    use super::*;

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
