use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::podcasts::{EpisodeState, LibraryEpisode};

const DAY_MS: u64 = 86_400_000;
const SHORT_S: u32 = 15 * 60;
const LONG_S: u32 = 45 * 60;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Length {
    #[default]
    Any,
    Short,
    Medium,
    Long,
}

impl Length {
    pub const ALL: [Length; 4] = [Length::Any, Length::Short, Length::Medium, Length::Long];

    pub fn label(self) -> &'static str {
        match self {
            Length::Any => "Any length",
            Length::Short => "Under 15 min",
            Length::Medium => "15 to 45 min",
            Length::Long => "Over 45 min",
        }
    }

    fn of(duration_s: u32) -> Option<Length> {
        match duration_s {
            0 => None,
            d if d < SHORT_S => Some(Length::Short),
            d if d <= LONG_S => Some(Length::Medium),
            _ => Some(Length::Long),
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Recent {
    #[default]
    Any,
    Week,
    Month,
    Year,
}

impl Recent {
    pub const ALL: [Recent; 4] = [Recent::Any, Recent::Week, Recent::Month, Recent::Year];

    pub fn label(self) -> &'static str {
        match self {
            Recent::Any => "Any time",
            Recent::Week => "Past week",
            Recent::Month => "Past month",
            Recent::Year => "Past year",
        }
    }

    fn days(self) -> Option<u64> {
        match self {
            Recent::Any => None,
            Recent::Week => Some(7),
            Recent::Month => Some(30),
            Recent::Year => Some(365),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Filters {
    pub category: String,
    pub language: String,
    pub length: Length,
    pub recent: Recent,
    pub hide_explicit: bool,
    pub downloaded: bool,
    pub unplayed: bool,
}

impl Filters {
    pub fn keeps(&self, item: &LibraryEpisode, now_ms: u64) -> bool {
        let e = &item.episode;
        if !self.category.is_empty() && !item.categories.contains(&self.category) {
            return false;
        }
        if !self.language.is_empty() && !same_language(&item.language, &self.language) {
            return false;
        }
        if self.length != Length::Any && Length::of(e.duration_s) != Some(self.length) {
            return false;
        }
        if let Some(days) = self.recent.days() {
            let since = now_ms.saturating_sub(days * DAY_MS);
            if e.published_ms < since {
                return false;
            }
        }
        if self.hide_explicit && item.explicit {
            return false;
        }
        if self.downloaded && e.state != EpisodeState::Downloaded {
            return false;
        }
        if self.unplayed && e.played {
            return false;
        }
        true
    }
}

fn base_language(tag: &str) -> String {
    tag.split(['-', '_'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase()
}

fn same_language(a: &str, b: &str) -> bool {
    base_language(a) == base_language(b)
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Grouping {
    #[default]
    Continue,
    New,
    Topic,
    Length,
    Host,
    Because,
}

impl Grouping {
    pub const ALL: [Grouping; 6] = [
        Grouping::Continue,
        Grouping::New,
        Grouping::Topic,
        Grouping::Length,
        Grouping::Host,
        Grouping::Because,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Grouping::Continue => "Continue listening",
            Grouping::New => "New since you last listened",
            Grouping::Topic => "By topic",
            Grouping::Length => "By length",
            Grouping::Host => "By network or host",
            Grouping::Because => "Because you listen to…",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Group {
    pub title: String,
    pub items: Vec<LibraryEpisode>,
}

pub fn choices(all: &[LibraryEpisode]) -> (Vec<String>, Vec<String>) {
    let mut categories = BTreeSet::new();
    let mut languages = BTreeSet::new();
    for item in all {
        categories.extend(item.categories.iter().cloned());
        let lang = base_language(&item.language);
        if !lang.is_empty() {
            languages.insert(lang);
        }
    }
    (
        categories.into_iter().collect(),
        languages.into_iter().collect(),
    )
}

fn newest_first(items: &mut [LibraryEpisode]) {
    items.sort_by(|a, b| {
        b.episode
            .published_ms
            .cmp(&a.episode.published_ms)
            .then(a.feed_id.cmp(&b.feed_id))
            .then(a.episode.id.cmp(&b.episode.id))
    });
}

fn collect(titled: BTreeMap<String, Vec<LibraryEpisode>>) -> Vec<Group> {
    titled
        .into_iter()
        .map(|(title, mut items)| {
            newest_first(&mut items);
            Group { title, items }
        })
        .collect()
}

fn last_listened(all: &[LibraryEpisode]) -> BTreeMap<u64, u64> {
    let mut last: BTreeMap<u64, u64> = BTreeMap::new();
    for item in all {
        if item.episode.listened_ms > 0 {
            let at = last.entry(item.feed_id).or_default();
            *at = (*at).max(item.episode.listened_ms);
        }
    }
    last
}

pub fn groups(grouping: Grouping, shown: &[LibraryEpisode], all: &[LibraryEpisode]) -> Vec<Group> {
    match grouping {
        Grouping::Continue => {
            let mut items: Vec<LibraryEpisode> = shown
                .iter()
                .filter(|i| !i.episode.played && i.episode.position_ms > 0)
                .cloned()
                .collect();
            items.sort_by(|a, b| {
                b.episode
                    .listened_ms
                    .cmp(&a.episode.listened_ms)
                    .then(b.episode.published_ms.cmp(&a.episode.published_ms))
            });
            single(Grouping::Continue.label(), items)
        }
        Grouping::New => {
            let last = last_listened(all);
            let mut items: Vec<LibraryEpisode> = shown
                .iter()
                .filter(|i| {
                    !i.episode.played
                        && last
                            .get(&i.feed_id)
                            .is_some_and(|at| i.episode.published_ms > *at)
                })
                .cloned()
                .collect();
            newest_first(&mut items);
            single(Grouping::New.label(), items)
        }
        Grouping::Topic => {
            let mut titled: BTreeMap<String, Vec<LibraryEpisode>> = BTreeMap::new();
            for i in shown {
                let topic = i
                    .categories
                    .first()
                    .cloned()
                    .unwrap_or_else(|| "Other".to_owned());
                titled.entry(topic).or_default().push(i.clone());
            }
            collect(titled)
        }
        Grouping::Length => {
            let mut buckets: Vec<(Option<Length>, &str)> = vec![
                (Some(Length::Short), Length::Short.label()),
                (Some(Length::Medium), Length::Medium.label()),
                (Some(Length::Long), Length::Long.label()),
                (None, "Length unknown"),
            ];
            buckets
                .drain(..)
                .filter_map(|(len, title)| {
                    let mut items: Vec<LibraryEpisode> = shown
                        .iter()
                        .filter(|i| Length::of(i.episode.duration_s) == len)
                        .cloned()
                        .collect();
                    newest_first(&mut items);
                    (!items.is_empty()).then(|| Group {
                        title: title.to_owned(),
                        items,
                    })
                })
                .collect()
        }
        Grouping::Host => {
            let mut titled: BTreeMap<String, Vec<LibraryEpisode>> = BTreeMap::new();
            for i in shown {
                let host = if i.author.is_empty() {
                    i.show.clone()
                } else {
                    i.author.clone()
                };
                titled.entry(host).or_default().push(i.clone());
            }
            collect(titled)
        }
        Grouping::Because => {
            let Some(anchor) = all
                .iter()
                .filter(|i| i.episode.listened_ms > 0)
                .max_by_key(|i| (i.episode.listened_ms, i.feed_id))
            else {
                return Vec::new();
            };
            let mut items: Vec<LibraryEpisode> = shown
                .iter()
                .filter(|i| {
                    i.feed_id != anchor.feed_id
                        && !i.episode.played
                        && i.categories.iter().any(|c| anchor.categories.contains(c))
                })
                .cloned()
                .collect();
            newest_first(&mut items);
            single(&format!("Because you listen to {}", anchor.show), items)
        }
    }
}

fn single(title: &str, items: Vec<LibraryEpisode>) -> Vec<Group> {
    if items.is_empty() {
        Vec::new()
    } else {
        vec![Group {
            title: title.to_owned(),
            items,
        }]
    }
}

macro_rules! keyed {
    ($ty:ident { $($variant:ident => $key:literal),+ $(,)? }) => {
        impl $ty {
            pub fn key(self) -> &'static str {
                match self {
                    $($ty::$variant => $key),+
                }
            }

            pub fn from_key(key: &str) -> Option<Self> {
                match key {
                    $($key => Some($ty::$variant),)+
                    _ => None,
                }
            }
        }
    };
}

keyed!(Length { Any => "any", Short => "short", Medium => "medium", Long => "long" });
keyed!(Recent { Any => "any", Week => "week", Month => "month", Year => "year" });
keyed!(Grouping {
    Continue => "continue",
    New => "new",
    Topic => "topic",
    Length => "length",
    Host => "host",
    Because => "because",
});

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BrowseView {
    pub groups: Vec<Group>,
    pub categories: Vec<String>,
    pub languages: Vec<String>,
    pub total: usize,
}

pub fn browse(
    filters: &Filters,
    grouping: Grouping,
    all: &[LibraryEpisode],
    now_ms: u64,
) -> BrowseView {
    let shown: Vec<LibraryEpisode> = all
        .iter()
        .filter(|i| filters.keeps(i, now_ms))
        .cloned()
        .collect();
    let (categories, languages) = choices(all);
    BrowseView {
        groups: groups(grouping, &shown, all),
        categories,
        languages,
        total: all.len(),
    }
}

#[cfg(test)]
mod tests {
    use crate::podcasts::Episode;

    use super::*;

    const NOW: u64 = 1_800_000_000_000;

    fn item(feed: u64, show: &str, id: &str) -> LibraryEpisode {
        LibraryEpisode {
            feed_id: feed,
            show: show.to_owned(),
            episode: Episode {
                id: id.to_owned(),
                title: id.to_owned(),
                published_ms: NOW - DAY_MS,
                duration_s: 1200,
                ..Episode::default()
            },
            ..LibraryEpisode::default()
        }
    }

    fn ids(items: &[LibraryEpisode]) -> Vec<&str> {
        items.iter().map(|i| i.episode.id.as_str()).collect()
    }

    #[test]
    fn each_filter_keeps_only_what_it_names() {
        let mut music = item(1, "A", "music");
        music.categories = vec!["Music".into()];
        music.language = "en-US".into();
        let mut french = item(2, "B", "french");
        french.language = "fr".into();
        french.explicit = true;
        let all = [music.clone(), french.clone()];
        let keep = |f: &Filters| -> Vec<&str> {
            all.iter()
                .filter(|i| f.keeps(i, NOW))
                .map(|i| i.episode.id.as_str())
                .collect()
        };
        assert_eq!(keep(&Filters::default()), ["music", "french"]);
        let by_category = Filters {
            category: "Music".into(),
            ..Filters::default()
        };
        assert_eq!(keep(&by_category), ["music"]);
        let by_language = Filters {
            language: "en".into(),
            ..Filters::default()
        };
        assert_eq!(keep(&by_language), ["music"]);
        let no_explicit = Filters {
            hide_explicit: true,
            ..Filters::default()
        };
        assert_eq!(keep(&no_explicit), ["music"]);
    }

    #[test]
    fn length_and_age_filters_use_their_bounds() {
        let mut short = item(1, "A", "short");
        short.episode.duration_s = 899;
        let mut edge = item(1, "A", "edge");
        edge.episode.duration_s = 900;
        let mut top = item(1, "A", "top");
        top.episode.duration_s = 2700;
        let mut long = item(1, "A", "long");
        long.episode.duration_s = 2701;
        let mut unknown = item(1, "A", "unknown");
        unknown.episode.duration_s = 0;
        let all = [short, edge, top, long, unknown];
        let with = |length| -> Vec<&str> {
            let f = Filters {
                length,
                ..Filters::default()
            };
            all.iter()
                .filter(|i| f.keeps(i, NOW))
                .map(|i| i.episode.id.as_str())
                .collect()
        };
        assert_eq!(with(Length::Short), ["short"]);
        assert_eq!(with(Length::Medium), ["edge", "top"]);
        assert_eq!(with(Length::Long), ["long"]);
        assert_eq!(with(Length::Any).len(), 5);

        let mut old = item(1, "A", "old");
        old.episode.published_ms = NOW - 8 * DAY_MS;
        let mut undated = item(1, "A", "undated");
        undated.episode.published_ms = 0;
        let fresh = item(1, "A", "fresh");
        let week = Filters {
            recent: Recent::Week,
            ..Filters::default()
        };
        assert!(week.keeps(&fresh, NOW));
        assert!(!week.keeps(&old, NOW));
        assert!(!week.keeps(&undated, NOW));
        let month = Filters {
            recent: Recent::Month,
            ..Filters::default()
        };
        assert!(month.keeps(&old, NOW));
    }

    #[test]
    fn downloaded_and_unplayed_filters_combine() {
        let mut got = item(1, "A", "got");
        got.episode.state = EpisodeState::Downloaded;
        let mut done = item(1, "A", "done");
        done.episode.state = EpisodeState::Downloaded;
        done.episode.played = true;
        let remote = item(1, "A", "remote");
        let f = Filters {
            downloaded: true,
            unplayed: true,
            ..Filters::default()
        };
        assert!(f.keeps(&got, NOW));
        assert!(!f.keeps(&done, NOW));
        assert!(!f.keeps(&remote, NOW));
    }

    #[test]
    fn continue_listening_lists_started_unfinished_episodes_latest_first() {
        let mut a = item(1, "A", "a");
        a.episode.position_ms = 5000;
        a.episode.listened_ms = 100;
        let mut b = item(2, "B", "b");
        b.episode.position_ms = 9000;
        b.episode.listened_ms = 200;
        let mut finished = item(1, "A", "finished");
        finished.episode.position_ms = 9000;
        finished.episode.played = true;
        let untouched = item(1, "A", "untouched");
        let all = vec![a, b, finished, untouched];
        let out = groups(Grouping::Continue, &all, &all);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "Continue listening");
        assert_eq!(ids(&out[0].items), ["b", "a"]);
        assert!(groups(Grouping::Continue, &all[2..], &all).is_empty());
    }

    #[test]
    fn new_lists_unplayed_episodes_published_after_the_last_listen_of_that_show() {
        let mut heard = item(1, "A", "heard");
        heard.episode.published_ms = 1000;
        heard.episode.listened_ms = 5000;
        heard.episode.played = true;
        let mut newer = item(1, "A", "newer");
        newer.episode.published_ms = 6000;
        let mut older = item(1, "A", "older");
        older.episode.published_ms = 4000;
        let mut stranger = item(2, "B", "stranger");
        stranger.episode.published_ms = 9000;
        let all = vec![heard, newer, older, stranger];
        let out = groups(Grouping::New, &all, &all);
        assert_eq!(out.len(), 1);
        assert_eq!(ids(&out[0].items), ["newer"]);
    }

    #[test]
    fn topic_host_and_length_groups_name_their_members() {
        let mut a = item(1, "Alpha", "a");
        a.categories = vec!["News".into(), "Music".into()];
        a.author = "Net".into();
        a.episode.duration_s = 600;
        let mut b = item(2, "Beta", "b");
        b.episode.duration_s = 5000;
        let mut c = item(3, "Gamma", "c");
        c.categories = vec!["News".into()];
        c.author = "Net".into();
        c.episode.duration_s = 0;
        let all = vec![a, b, c];
        let topics = groups(Grouping::Topic, &all, &all);
        assert_eq!(
            topics.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
            ["News", "Other"]
        );
        assert_eq!(ids(&topics[0].items), ["a", "c"]);
        let hosts = groups(Grouping::Host, &all, &all);
        assert_eq!(
            hosts.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
            ["Beta", "Net"]
        );
        let lengths = groups(Grouping::Length, &all, &all);
        assert_eq!(
            lengths.iter().map(|g| g.title.as_str()).collect::<Vec<_>>(),
            ["Under 15 min", "Over 45 min", "Length unknown"]
        );
    }

    #[test]
    fn because_you_listen_follows_the_latest_show_through_shared_categories() {
        let mut heard = item(1, "Studio", "heard");
        heard.categories = vec!["Music".into()];
        heard.episode.listened_ms = 10;
        heard.episode.played = true;
        let mut older_heard = item(9, "Old", "old");
        older_heard.categories = vec!["Sport".into()];
        older_heard.episode.listened_ms = 5;
        let mut kin = item(2, "Kin", "kin");
        kin.categories = vec!["Music".into(), "Arts".into()];
        let mut other = item(3, "Other", "other");
        other.categories = vec!["Sport".into()];
        let mut own = item(1, "Studio", "own");
        own.categories = vec!["Music".into()];
        let all = vec![heard, older_heard, kin, other, own];
        let out = groups(Grouping::Because, &all, &all);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].title, "Because you listen to Studio");
        assert_eq!(ids(&out[0].items), ["kin"]);
        let quiet = vec![item(1, "A", "x")];
        assert!(groups(Grouping::Because, &quiet, &quiet).is_empty());
    }

    #[test]
    fn choices_list_each_category_and_language_once() {
        let mut a = item(1, "A", "a");
        a.categories = vec!["Music".into(), "Arts".into()];
        a.language = "en-US".into();
        let mut b = item(2, "B", "b");
        b.categories = vec!["Music".into()];
        b.language = "EN".into();
        let (categories, languages) = choices(&[a, b]);
        assert_eq!(categories, ["Arts", "Music"]);
        assert_eq!(languages, ["en"]);
    }

    #[test]
    fn keys_round_trip_and_a_view_counts_what_filters_hide() {
        for l in Length::ALL {
            assert_eq!(Length::from_key(l.key()), Some(l));
        }
        for r in Recent::ALL {
            assert_eq!(Recent::from_key(r.key()), Some(r));
        }
        for g in Grouping::ALL {
            assert_eq!(Grouping::from_key(g.key()), Some(g));
        }
        assert_eq!(Grouping::from_key("sideways"), None);
        let mut started = item(1, "A", "a");
        started.episode.position_ms = 1;
        started.categories = vec!["Music".into()];
        let hidden = Filters {
            category: "News".into(),
            ..Filters::default()
        };
        let view = browse(&hidden, Grouping::Continue, &[started.clone()], NOW);
        assert!(view.groups.is_empty());
        assert_eq!((view.total, view.categories), (1, vec!["Music".to_owned()]));
        let view = browse(&Filters::default(), Grouping::Continue, &[started], NOW);
        assert_eq!(view.groups.len(), 1);
    }
}
