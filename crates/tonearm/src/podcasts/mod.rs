pub mod directory;
pub mod store;

use std::path::Path;
use std::sync::{Arc, Mutex};

use tonearm_proto::podcasts::{
    KeysRequest, KeysStatus, MAX_SEARCH_LEN, PodcastList, PodcastSearch, Show,
};

use crate::net::Fetcher;
use crate::secrets::{Secret, Secrets, valid_key};
use crate::util::lock;

pub const KEY_NAME: &str = "podcast_index_key";
pub const SECRET_NAME: &str = "podcast_index_secret";

#[derive(Debug)]
pub enum PodcastError {
    NoKey,
    Invalid(String),
    Directory(String),
    NotFound,
    Store(store::StoreError),
}

impl std::fmt::Display for PodcastError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoKey => write!(
                f,
                "Add your Podcast Index key and secret in Settings to search for podcasts."
            ),
            Self::Invalid(why) => write!(f, "{why}"),
            Self::Directory(_) => write!(
                f,
                "The podcast directory did not answer. Check the key and secret in Settings, or try again in a moment."
            ),
            Self::NotFound => write!(f, "That podcast is not in the directory."),
            Self::Store(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for PodcastError {}

#[derive(Default, Clone)]
struct MemoryKeys {
    key: Option<String>,
    secret: Option<String>,
}

pub struct Podcasts {
    directory: directory::Directory,
    subs: store::Subscriptions,
    secrets: Option<Arc<Mutex<Secrets>>>,
    memory: Mutex<MemoryKeys>,
}

impl Podcasts {
    pub fn new(
        fetcher: Arc<Fetcher>,
        state_dir: Option<&Path>,
        secrets: Option<Arc<Mutex<Secrets>>>,
        base: Option<&str>,
    ) -> Self {
        Self {
            directory: match base {
                Some(b) => directory::Directory::with_base(fetcher, b),
                None => directory::Directory::new(fetcher),
            },
            subs: store::Subscriptions::open(state_dir),
            secrets,
            memory: Mutex::new(MemoryKeys::default()),
        }
    }

    fn credentials(&self) -> Option<(String, String)> {
        match &self.secrets {
            Some(s) => {
                let s = lock(s);
                let get = |n: &str| {
                    s.get(n)
                        .map(|v| v.expose().to_owned())
                        .filter(|v| !v.is_empty())
                };
                Some((get(KEY_NAME)?, get(SECRET_NAME)?))
            }
            None => {
                let m = lock(&self.memory).clone();
                Some((
                    m.key.filter(|v| !v.is_empty())?,
                    m.secret.filter(|v| !v.is_empty())?,
                ))
            }
        }
    }

    pub fn keys_status(&self) -> KeysStatus {
        match &self.secrets {
            Some(s) => {
                let s = lock(s);
                let has = |n: &str| s.get(n).is_some_and(|v| !v.expose().is_empty());
                KeysStatus {
                    key: has(KEY_NAME),
                    secret: has(SECRET_NAME),
                }
            }
            None => {
                let m = lock(&self.memory);
                KeysStatus {
                    key: m.key.is_some(),
                    secret: m.secret.is_some(),
                }
            }
        }
    }

    pub fn set_keys(&self, req: KeysRequest) -> Result<KeysStatus, PodcastError> {
        let fields: Vec<(&str, String)> = [(KEY_NAME, req.key), (SECRET_NAME, req.secret)]
            .into_iter()
            .filter_map(|(n, v)| Some((n, v?.trim().to_owned())))
            .collect();
        if !fields.iter().all(|(_, v)| valid_key(v)) {
            return Err(PodcastError::Invalid(
                "a key may only contain letters, digits and punctuation".into(),
            ));
        }
        match &self.secrets {
            Some(s) => {
                let mut s = lock(s);
                if let Some((name, _)) = fields.iter().find(|(n, _)| s.is_provisioned(n)) {
                    return Err(PodcastError::Invalid(format!(
                        "{name} is set as a systemd credential: change it there"
                    )));
                }
                s.apply(
                    fields
                        .into_iter()
                        .map(|(n, v)| (n, (!v.is_empty()).then(|| Secret::new(v))))
                        .collect(),
                )
                .map_err(|_| PodcastError::Invalid("the keys could not be saved".into()))?;
            }
            None => {
                let mut m = lock(&self.memory);
                for (name, value) in fields {
                    let v = (!value.is_empty()).then_some(value);
                    if name == KEY_NAME {
                        m.key = v;
                    } else {
                        m.secret = v;
                    }
                }
            }
        }
        Ok(self.keys_status())
    }

    pub fn list(&self) -> PodcastList {
        PodcastList {
            key_set: self.credentials().is_some(),
            shows: self.subs.list(),
        }
    }

    pub async fn search(&self, q: &str) -> Result<PodcastSearch, PodcastError> {
        let q: String = q
            .chars()
            .filter(|c| !c.is_control())
            .take(MAX_SEARCH_LEN)
            .collect();
        let q = q.trim();
        let subscriptions = {
            let needle = q.to_lowercase();
            self.subs
                .list()
                .into_iter()
                .filter(|s| {
                    needle.is_empty()
                        || s.title.to_lowercase().contains(&needle)
                        || s.author.to_lowercase().contains(&needle)
                })
                .collect()
        };
        let Some((key, secret)) = self.credentials() else {
            return Ok(PodcastSearch {
                key_set: false,
                subscriptions,
                web: Vec::new(),
            });
        };
        let mut web = if q.is_empty() {
            Vec::new()
        } else {
            self.directory
                .search(q, &key, &secret)
                .await
                .map_err(|why| {
                    tracing::debug!(%why, "podcast search failed");
                    PodcastError::Directory(why)
                })?
        };
        for show in &mut web {
            show.subscribed = self.subs.has(show.feed_id);
        }
        Ok(PodcastSearch {
            key_set: true,
            subscriptions,
            web,
        })
    }

    pub async fn subscribe(&self, feed_id: u64) -> Result<Show, PodcastError> {
        let (key, secret) = self.credentials().ok_or(PodcastError::NoKey)?;
        let show = self
            .directory
            .feed(feed_id, &key, &secret)
            .await
            .map_err(|why| {
                tracing::debug!(%why, "podcast lookup failed");
                PodcastError::Directory(why)
            })?
            .ok_or(PodcastError::NotFound)?;
        self.subs.add(show.clone()).map_err(PodcastError::Store)?;
        Ok(Show {
            subscribed: true,
            ..show
        })
    }

    pub fn unsubscribe(&self, feed_id: u64) -> Result<bool, PodcastError> {
        self.subs.remove(feed_id).map_err(PodcastError::Store)
    }
}
