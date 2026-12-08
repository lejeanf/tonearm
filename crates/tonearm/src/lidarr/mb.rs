//! MusicBrainz reads for Requests and Discover: paced through the shared fetcher, cached in
//! `musicbrainz-cache.json`, bounded by a [`Budget`]. See docs/ARCHITECTURE.md.

use std::collections::HashMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tonearm_proto::library::fold;
use tonearm_proto::lidarr::{LabelHit, valid_mbid};

use super::discover::Discover;
use super::{clip, lock, now_ms};
use crate::net::Request;
use crate::net::fetch::encode;

const CACHE_FILE: &str = "musicbrainz-cache.json";
/// How long what was read is trusted.
const KEEP_MS: u64 = 30 * 24 * 3600 * 1000;
/// Entries kept of each kind.
const KEPT: usize = 3000;
const PACE: Duration = Duration::from_secs(1);
const MAX_BODY: usize = 2 * 1024 * 1024;
const TIMEOUT: Duration = Duration::from_secs(20);
const RETRY_AFTER: Duration = Duration::from_secs(3);
/// Consecutive failures after which a piece of work gives up.
const GIVE_UP: usize = 3;
/// Releases read per browse (MusicBrainz's maximum).
const BROWSE: usize = 100;
/// Labels found by name, at most.
const LABELS_FOUND: usize = 5;
/// A search for one word this long or shorter is also tried split in two at every place
/// ("otherpeople" finds "Other People").
const SPLIT_UP_TO: usize = 24;

/// One link of an artist to another, as MusicBrainz states it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Link {
    /// MusicBrainz's relationship type: "member of band", "is person", "collaboration", ...
    pub kind: String,
    /// `true`: this artist -> the other ("X is a member of band Y" is forward from X).
    pub forward: bool,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
}

/// A label an artist released on, and how many of the artist's releases it holds.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct LabelUse {
    pub id: String,
    pub name: String,
    pub releases: u32,
}

/// An artist of a label's releases.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct LabelArtist {
    pub id: String,
    pub name: String,
    pub releases: u32,
}

/// An album or EP of a label (a MusicBrainz release group) and its main artist.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct LabelGroup {
    pub id: String,
    pub title: String,
    /// "Album" or "EP".
    pub kind: String,
    /// `YYYY`, `YYYY-MM` or `YYYY-MM-DD`; may be empty.
    pub date: String,
    pub artist: String,
    pub artist_id: String,
}

/// A label: its name, how many releases MusicBrainz lists for it, and, from the `pages`
/// browses of [`BROWSE`] releases read, its artists (most releases first) and its albums and
/// EPs (newest first).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Label {
    pub name: String,
    pub releases: u32,
    pub artists: Vec<LabelArtist>,
    #[serde(default)]
    pub groups: Vec<LabelGroup>,
    /// Browses read; 0 in a cache written before groups were kept.
    #[serde(default)]
    pub pages: u8,
}

impl Label {
    fn has(&self, pages: u8) -> bool {
        self.pages >= pages
            || (self.pages > 0 && u32::from(self.pages) * BROWSE as u32 >= self.releases)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Timed<T> {
    at_ms: u64,
    v: T,
}

/// What was read from MusicBrainz, by lowercase id.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct Cache {
    #[serde(default)]
    links: HashMap<String, Timed<Vec<Link>>>,
    #[serde(default)]
    labels_of: HashMap<String, Timed<Vec<LabelUse>>>,
    #[serde(default)]
    labels: HashMap<String, Timed<Label>>,
}

/// How many requests a piece of work may still make.
#[derive(Debug)]
pub(super) struct Budget {
    calls: usize,
    max: usize,
    failures: usize,
    /// Fetched something the cache file does not have yet.
    dirty: bool,
}

impl Budget {
    pub fn new(max: usize) -> Self {
        Self {
            calls: 0,
            max,
            failures: 0,
            dirty: false,
        }
    }

    pub fn spent(&self) -> bool {
        self.calls >= self.max || self.failures >= GIVE_UP
    }
}

fn fresh<T: Clone>(m: &HashMap<String, Timed<T>>, id: &str) -> Option<T> {
    m.get(id)
        .filter(|t| now_ms().saturating_sub(t.at_ms) < KEEP_MS)
        .map(|t| t.v.clone())
}

fn prune<T>(m: &mut HashMap<String, Timed<T>>) {
    if m.len() <= KEPT {
        return;
    }
    let mut ages: Vec<(u64, String)> = m.iter().map(|(k, v)| (v.at_ms, k.clone())).collect();
    ages.sort();
    let extra = ages.len() - KEPT;
    for (_, k) in ages.into_iter().take(extra) {
        m.remove(&k);
    }
}

/// MusicBrainz's special-purpose entries ("[unknown]", "[no label]") and Various Artists are
/// not an artist or a label anyone means.
fn special(id: &str, name: &str) -> bool {
    const VARIOUS_ARTISTS: &str = "89ad4ac3-39f7-470e-963a-56509c546377";
    name.trim_start().starts_with('[') || id.eq_ignore_ascii_case(VARIOUS_ARTISTS)
}

/// Lowercase letters and digits only: "Other People" and "otherpeople" are the same.
pub(super) fn compact(s: &str) -> String {
    fold(s).chars().filter(|c| c.is_alphanumeric()).collect()
}

impl Discover {
    fn with_cache<R>(&self, f: impl FnOnce(&mut Cache) -> R) -> R {
        let mut c = lock(&self.mb_cache);
        let cache = c.get_or_insert_with(|| {
            self.state_dir
                .as_ref()
                .and_then(|s| std::fs::read(s.join(CACHE_FILE)).ok())
                .and_then(|b| serde_json::from_slice(&b).ok())
                .unwrap_or_default()
        });
        f(cache)
    }

    /// Writes the cache file when `budget` fetched something.
    pub(super) fn keep_cache(&self, budget: &mut Budget) {
        if !budget.dirty {
            return;
        }
        budget.dirty = false;
        let Some(dir) = &self.state_dir else { return };
        let bytes = self.with_cache(|c| {
            prune(&mut c.links);
            prune(&mut c.labels_of);
            prune(&mut c.labels);
            serde_json::to_vec(c).ok()
        });
        let Some(bytes) = bytes else { return };
        let _one_writer = lock(&self.cache_file);
        let tmp = dir.join(format!("{CACHE_FILE}.tmp"));
        if std::fs::write(&tmp, bytes).is_ok() {
            let _ = std::fs::rename(&tmp, dir.join(CACHE_FILE));
        }
    }

    /// One MusicBrainz web service call (`path` after `/ws/2/`).
    async fn ask(&self, path: &str, budget: &mut Budget) -> Option<Value> {
        if budget.spent() {
            return None;
        }
        budget.calls += 1;
        let url = format!("{}/ws/2/{path}", self.mb_url);
        let req = Request {
            pace: Some(PACE),
            trusted: self.mb_mirror,
            ..Request::json(&url, MAX_BODY, TIMEOUT)
        };
        let fetched = match self.mb.get(&req).await {
            // MusicBrainz answers 503 when its rate limit is hit: once more, after a pause.
            Err(e) if e.contains(" 503 ") || e.contains(" 429 ") => {
                tokio::time::sleep(RETRY_AFTER).await;
                self.mb.get(&req).await
            }
            other => other,
        };
        match fetched.and_then(|f| {
            serde_json::from_slice::<Value>(&f.body).map_err(|_| "not valid JSON".to_owned())
        }) {
            Ok(v) => {
                budget.failures = 0;
                Some(v)
            }
            Err(why) => {
                tracing::warn!(%why, "MusicBrainz: not read");
                budget.failures += 1;
                None
            }
        }
    }

    /// The links of an artist to other artists.
    pub(super) async fn links(&self, id: &str, budget: &mut Budget) -> Option<Vec<Link>> {
        let id = id.to_ascii_lowercase();
        if let Some(v) = self.with_cache(|c| fresh(&c.links, &id)) {
            return Some(v);
        }
        let v = self
            .ask(&format!("artist/{id}?inc=artist-rels&fmt=json"), budget)
            .await?;
        let links = parse_links(&v);
        self.with_cache(|c| {
            c.links.insert(
                id,
                Timed {
                    at_ms: now_ms(),
                    v: links.clone(),
                },
            );
        });
        budget.dirty = true;
        Some(links)
    }

    /// A label and the artists of its releases.
    /// A label from at least `pages` browses of its releases (fewer when it has no more).
    pub(super) async fn label(&self, id: &str, pages: u8, budget: &mut Budget) -> Option<Label> {
        let id = id.to_ascii_lowercase();
        if let Some(v) = self.with_cache(|c| fresh(&c.labels, &id))
            && v.has(pages)
        {
            return Some(v);
        }
        let mut read: Vec<Value> = Vec::new();
        for page in 0..pages.max(1) {
            let total = read
                .first()
                .and_then(|v| v.get("release-count"))
                .and_then(Value::as_u64);
            let offset = usize::from(page) * BROWSE;
            if total.is_some_and(|t| offset as u64 >= t) {
                break;
            }
            let path = format!(
                "release?label={id}&inc=artist-credits+labels+release-groups&limit={BROWSE}&offset={offset}&fmt=json"
            );
            match self.ask(&path, budget).await {
                Some(v) => read.push(v),
                None if read.is_empty() => return None,
                None => break,
            }
        }
        let label = parse_label(&read, &id);
        self.with_cache(|c| {
            c.labels.insert(
                id,
                Timed {
                    at_ms: now_ms(),
                    v: label.clone(),
                },
            );
        });
        budget.dirty = true;
        Some(label)
    }

    /// The labels of an artist's releases, most releases first.
    pub(super) async fn labels_of(&self, id: &str, budget: &mut Budget) -> Option<Vec<LabelUse>> {
        let id = id.to_ascii_lowercase();
        if let Some(v) = self.with_cache(|c| fresh(&c.labels_of, &id)) {
            return Some(v);
        }
        let v = self
            .ask(
                &format!("release?artist={id}&inc=labels&limit={BROWSE}&fmt=json"),
                budget,
            )
            .await?;
        let labels = parse_labels_of(&v);
        self.with_cache(|c| {
            c.labels_of.insert(
                id,
                Timed {
                    at_ms: now_ms(),
                    v: labels.clone(),
                },
            );
        });
        budget.dirty = true;
        Some(labels)
    }

    /// Labels whose name is `q`, ignoring case, spaces and punctuation, or close to it.
    /// Kept for [`SEARCH_FRESH_MS`]; when MusicBrainz does not answer, the last answer for
    /// the same words, however old.
    pub(super) async fn search_labels(
        &self,
        q: &str,
        budget: &mut Budget,
    ) -> Option<Vec<LabelHit>> {
        let query = label_query(q)?;
        let key = compact(q);
        let now = now_ms();
        if let Some(mut hits) = lock(&self.label_searches).fresh(&key, now) {
            self.counted(&mut hits);
            return Some(hits);
        }
        let asked = self
            .ask(
                &format!("label/?query={}&limit=25&fmt=json", encode(&query)),
                budget,
            )
            .await;
        let mut hits = {
            let mut searches = lock(&self.label_searches);
            match asked {
                Some(v) => {
                    let hits = rank_labels(&v, q);
                    searches.put(key, now, hits.clone());
                    hits
                }
                None => searches.last(&key)?,
            }
        };
        self.counted(&mut hits);
        Some(hits)
    }

    /// Gives the hits the artist and release counts of the labels already cached.
    fn counted(&self, hits: &mut [LabelHit]) {
        self.with_cache(|c| {
            for h in hits.iter_mut() {
                if let Some(l) = fresh(&c.labels, &h.id).filter(|l| l.pages > 0) {
                    h.artists = Some(u32::try_from(l.artists.len()).unwrap_or(u32::MAX));
                    h.releases = Some(l.releases);
                }
            }
        });
    }
}

/// How long a label search is answered from memory.
const SEARCH_FRESH_MS: u64 = 3600 * 1000;
/// Label searches remembered.
const SEARCHES_KEPT: usize = 200;

/// Label searches by their compacted words: when, and what was found.
#[derive(Debug, Default)]
pub(super) struct LabelSearches(HashMap<String, (u64, Vec<LabelHit>)>);

impl LabelSearches {
    fn fresh(&self, key: &str, now: u64) -> Option<Vec<LabelHit>> {
        self.0
            .get(key)
            .filter(|(at, _)| now.saturating_sub(*at) < SEARCH_FRESH_MS)
            .map(|(_, h)| h.clone())
    }

    fn last(&self, key: &str) -> Option<Vec<LabelHit>> {
        self.0.get(key).map(|(_, h)| h.clone())
    }

    fn put(&mut self, key: String, now: u64, hits: Vec<LabelHit>) {
        self.0.insert(key, (now, hits));
        if self.0.len() > SEARCHES_KEPT
            && let Some(oldest) = self
                .0
                .iter()
                .min_by_key(|(_, (at, _))| *at)
                .map(|(k, _)| k.clone())
        {
            self.0.remove(&oldest);
        }
    }
}

/// What MusicBrainz's answer for one artist says about its links to other artists.
pub(super) fn parse_links(v: &Value) -> Vec<Link> {
    let mut out: Vec<Link> = Vec::new();
    for r in v
        .get("relations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if r.get("target-type").and_then(Value::as_str) != Some("artist") {
            continue;
        }
        let (Some(kind), Some(a)) = (r.get("type").and_then(Value::as_str), r.get("artist")) else {
            continue;
        };
        let (Some(id), Some(name)) = (
            a.get("id").and_then(Value::as_str),
            a.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !valid_mbid(id) || name.trim().is_empty() {
            continue;
        }
        let link = Link {
            kind: clip(kind, 60),
            forward: r.get("direction").and_then(Value::as_str) != Some("backward"),
            id: id.to_ascii_lowercase(),
            name: clip(name, 120),
            comment: clip(
                a.get("disambiguation")
                    .and_then(Value::as_str)
                    .unwrap_or_default(),
                120,
            ),
        };
        // A member who left and came back is listed once per period.
        if !out
            .iter()
            .any(|l| l.id == link.id && l.kind == link.kind && l.forward == link.forward)
        {
            out.push(link);
        }
    }
    out
}

fn releases(v: &Value) -> impl Iterator<Item = &Value> {
    v.get("releases")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

/// The labels of a browse of an artist's releases, most releases first.
fn parse_labels_of(v: &Value) -> Vec<LabelUse> {
    let mut by_id: HashMap<String, LabelUse> = HashMap::new();
    for r in releases(v) {
        let mut seen: Vec<&str> = Vec::new();
        for li in r
            .get("label-info")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(l) = li.get("label") else { continue };
            let (Some(id), Some(name)) = (
                l.get("id").and_then(Value::as_str),
                l.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !valid_mbid(id) || special(id, name) || seen.contains(&id) {
                continue;
            }
            seen.push(id);
            by_id
                .entry(id.to_ascii_lowercase())
                .or_insert_with(|| LabelUse {
                    id: id.to_ascii_lowercase(),
                    name: clip(name, 120),
                    releases: 0,
                })
                .releases += 1;
        }
    }
    let mut out: Vec<LabelUse> = by_id.into_values().collect();
    out.sort_by(|a, b| {
        b.releases
            .cmp(&a.releases)
            .then_with(|| a.name.cmp(&b.name))
    });
    out
}

/// A browse of a label's releases: its name, its release count and its artists.
/// Albums and EPs kept per label.
const GROUPS: usize = 300;

/// The album or EP a release belongs to, with its first ordinary credited artist.
fn group_of(r: &Value) -> Option<LabelGroup> {
    let g = r.get("release-group")?;
    let id = g
        .get("id")
        .and_then(Value::as_str)
        .filter(|i| valid_mbid(i))?;
    let kind = match g.get("primary-type").and_then(Value::as_str)? {
        k if k.eq_ignore_ascii_case("album") => "Album",
        k if k.eq_ignore_ascii_case("ep") => "EP",
        _ => return None,
    };
    let (artist_id, artist) = r
        .get("artist-credit")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|ac| ac.get("artist"))
        .filter_map(|a| Some((a.get("id")?.as_str()?, a.get("name")?.as_str()?)))
        .find(|(i, n)| valid_mbid(i) && !special(i, n))?;
    let date = g
        .get("first-release-date")
        .and_then(Value::as_str)
        .filter(|d| !d.is_empty())
        .or_else(|| r.get("date").and_then(Value::as_str))
        .unwrap_or_default();
    Some(LabelGroup {
        id: id.to_ascii_lowercase(),
        title: clip(
            g.get("title")
                .or_else(|| r.get("title"))
                .and_then(Value::as_str)
                .unwrap_or_default(),
            160,
        ),
        kind: kind.to_owned(),
        date: date.chars().take(10).collect(),
        artist: clip(artist, 120),
        artist_id: artist_id.to_ascii_lowercase(),
    })
}

/// A label from browses of its releases.
fn parse_label(pages: &[Value], id: &str) -> Label {
    let mut name = String::new();
    let mut by_id: HashMap<String, LabelArtist> = HashMap::new();
    let mut groups: HashMap<String, LabelGroup> = HashMap::new();
    for r in pages.iter().flat_map(releases) {
        if let Some(g) = group_of(r) {
            groups.entry(g.id.clone()).or_insert(g);
        }
        if name.is_empty() {
            name = r
                .get("label-info")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|li| li.get("label"))
                .find(|l| {
                    l.get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|i| i.eq_ignore_ascii_case(id))
                })
                .and_then(|l| l.get("name").and_then(Value::as_str))
                .map(|n| clip(n, 120))
                .unwrap_or_default();
        }
        let mut seen: Vec<&str> = Vec::new();
        for ac in r
            .get("artist-credit")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(a) = ac.get("artist") else { continue };
            let (Some(aid), Some(n)) = (
                a.get("id").and_then(Value::as_str),
                a.get("name").and_then(Value::as_str),
            ) else {
                continue;
            };
            if !valid_mbid(aid) || special(aid, n) || seen.contains(&aid) {
                continue;
            }
            seen.push(aid);
            by_id
                .entry(aid.to_ascii_lowercase())
                .or_insert_with(|| LabelArtist {
                    id: aid.to_ascii_lowercase(),
                    name: clip(n, 120),
                    releases: 0,
                })
                .releases += 1;
        }
    }
    let mut artists: Vec<LabelArtist> = by_id.into_values().collect();
    artists.sort_by(|a, b| {
        b.releases
            .cmp(&a.releases)
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut groups: Vec<LabelGroup> = groups.into_values().collect();
    groups.sort_by(|a, b| b.date.cmp(&a.date).then_with(|| a.title.cmp(&b.title)));
    groups.truncate(GROUPS);
    Label {
        name,
        groups,
        pages: u8::try_from(pages.len()).unwrap_or(u8::MAX),
        releases: pages
            .first()
            .and_then(|v| v.get("release-count"))
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or(0),
        artists,
    }
}

/// The search for labels named `q`: the words as typed, and, for one word, every way of
/// splitting it in two, in one query ("otherpeople" also asks for "other people").
pub(super) fn label_query(q: &str) -> Option<String> {
    let words: Vec<String> = fold(q)
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_owned)
        .collect();
    let text = words.join(" ");
    if text.chars().count() < 2 || text.len() > 100 {
        return None;
    }
    let mut phrases = vec![text.clone()];
    let chars: Vec<char> = text.chars().collect();
    if words.len() == 1 && chars.len() >= 4 && chars.len() <= SPLIT_UP_TO {
        for i in 2..=chars.len() - 2 {
            let (a, b) = chars.split_at(i);
            phrases.push(format!(
                "{} {}",
                a.iter().collect::<String>(),
                b.iter().collect::<String>()
            ));
        }
    }
    Some(
        phrases
            .iter()
            .flat_map(|p| [format!("label:\"{p}\""), format!("alias:\"{p}\"")])
            .collect::<Vec<_>>()
            .join(" OR "),
    )
}

/// The labels of a search answer worth showing for `q`: a name equal to it (ignoring case,
/// spaces and punctuation) first, then names that contain it, then MusicBrainz's best scores.
pub(super) fn rank_labels(v: &Value, q: &str) -> Vec<LabelHit> {
    let want = compact(q);
    let mut found: Vec<(u8, i64, LabelHit)> = Vec::new();
    for l in v
        .get("labels")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let (Some(id), Some(name)) = (
            l.get("id").and_then(Value::as_str),
            l.get("name").and_then(Value::as_str),
        ) else {
            continue;
        };
        if !valid_mbid(id) || special(id, name) {
            continue;
        }
        let have = compact(name);
        let score = l.get("score").and_then(Value::as_i64).unwrap_or(0);
        let rank = if have == want {
            0
        } else if !want.is_empty() && have.contains(&want) {
            1
        } else if score >= 90 {
            2
        } else {
            continue;
        };
        let note = [
            l.get("type").and_then(Value::as_str).unwrap_or_default(),
            l.get("country").and_then(Value::as_str).unwrap_or_default(),
            l.get("disambiguation")
                .and_then(Value::as_str)
                .unwrap_or_default(),
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ");
        found.push((
            rank,
            -score,
            LabelHit {
                id: id.to_ascii_lowercase(),
                name: clip(name, 120),
                note: clip(&note, 160),
                artists: None,
                releases: None,
            },
        ));
    }
    found.sort_by_key(|f| (f.0, f.1));
    found.into_iter().map(|f| f.2).take(LABELS_FOUND).collect()
}

/// The projects of an artist among its links: its aliases, the bands it plays in and the
/// collaborations it is part of (and, for an alias, the person behind it), with what each is.
pub(super) fn projects(links: &[Link]) -> Vec<(Link, &'static str)> {
    let mut out: Vec<(Link, &'static str)> = Vec::new();
    for (kind, forward, what) in [
        ("is person", true, "Alias"),
        ("is person", false, "Same person"),
        ("member of band", true, "Band"),
        ("collaboration", true, "Project"),
    ] {
        for l in links
            .iter()
            .filter(|l| l.kind == kind && l.forward == forward)
        {
            if !out.iter().any(|(o, _)| o.id == l.id) {
                out.push((l.clone(), what));
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const A: &str = "11111111-aaaa-4bbb-8ccc-000000000001";
    const B: &str = "11111111-aaaa-4bbb-8ccc-000000000002";
    const L1: &str = "22222222-aaaa-4bbb-8ccc-000000000001";
    const L2: &str = "22222222-aaaa-4bbb-8ccc-000000000002";

    #[test]
    fn a_label_search_is_kept_an_hour_and_its_last_answer_stays_for_bad_days() {
        let hit = |name: &str| LabelHit {
            id: L1.into(),
            name: name.into(),
            note: String::new(),
            artists: None,
            releases: None,
        };
        let mut s = LabelSearches::default();
        s.put("othertapes".into(), 1000, vec![hit("Other Tapes")]);
        assert_eq!(
            s.fresh("othertapes", 1000 + SEARCH_FRESH_MS - 1).unwrap()[0].name,
            "Other Tapes"
        );
        assert!(s.fresh("othertapes", 1000 + SEARCH_FRESH_MS).is_none());
        assert_eq!(s.last("othertapes").unwrap()[0].name, "Other Tapes");
        assert!(s.last("never").is_none());
        for n in 0..SEARCHES_KEPT {
            s.put(format!("q{n}"), 2000 + n as u64, Vec::new());
        }
        assert!(s.last("othertapes").is_none(), "the oldest goes first");
        assert_eq!(s.0.len(), SEARCHES_KEPT);
    }

    #[test]
    fn an_artists_labels_are_counted_once_per_release() {
        let v = json!({"releases": [
            {"label-info": [{"label": {"id": L1, "name": "Sunday Tapes"}}, {"label": {"id": L1, "name": "Sunday Tapes"}}]},
            {"label-info": [{"label": {"id": L1, "name": "Sunday Tapes"}}, {"label": {"id": L2, "name": "Other"}}]},
            {"label-info": [{"label": {"id": "157afde4-4bf5-4039-8ad2-5a15acc85176", "name": "[no label]"}}]}
        ]});
        let got = parse_labels_of(&v);
        assert_eq!(got.len(), 2);
        assert_eq!((got[0].name.as_str(), got[0].releases), ("Sunday Tapes", 2));
    }

    #[test]
    fn a_one_word_label_search_also_asks_for_it_split_in_two() {
        let q = label_query("Sunday Tapes").unwrap();
        assert_eq!(q, "label:\"sunday tapes\" OR alias:\"sunday tapes\"");
        let q = label_query("sundaytapes").unwrap();
        assert!(q.contains("label:\"sundaytapes\""));
        assert!(q.contains("label:\"sunday tapes\""));
        assert!(q.contains("label:\"su ndaytapes\""));
        assert!(!q.contains("label:\"s undaytapes\""));
        // Lucene's own syntax never reaches the query.
        let q = label_query("a\" OR label:* (x)").unwrap();
        assert!(!q.contains('*') && !q.contains('('));
        assert!(label_query(" ! ").is_none());
    }

    #[test]
    fn labels_named_like_the_search_come_first_whatever_the_spaces() {
        let v = json!({"labels": [
            {"id": L2, "name": "Sunday Tapes Records", "score": 100, "type": "Imprint"},
            {"id": L1, "name": "Sunday Tapes", "score": 80, "type": "Original Production", "country": "US"},
            {"id": "22222222-aaaa-4bbb-8ccc-000000000003", "name": "Monday Things", "score": 40},
            {"id": "22222222-aaaa-4bbb-8ccc-000000000004", "name": "[no label]", "score": 100}
        ]});
        let hits = rank_labels(&v, "sundaytapes");
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        assert_eq!(names, ["Sunday Tapes", "Sunday Tapes Records"]);
        assert_eq!(hits[0].note, "Original Production \u{b7} US");
    }

    #[test]
    fn a_label_lists_its_artists_by_releases_without_various_artists() {
        let rel = |artists: &[(&str, &str)]| {
            json!({"label-info": [{"label": {"id": L1, "name": "Sunday Tapes"}}],
                   "artist-credit": artists.iter().map(|(i, n)| json!({"artist": {"id": i, "name": n}})).collect::<Vec<_>>()})
        };
        let v = json!({"release-count": 3, "releases": [
            rel(&[(A, "Ann Example")]),
            rel(&[(A, "Ann Example"), (B, "Bee Band")]),
            rel(&[("89ad4ac3-39f7-470e-963a-56509c546377", "Various Artists")]),
        ]});
        let l = parse_label(&[v], L1);
        assert_eq!(l.name, "Sunday Tapes");
        assert_eq!(l.releases, 3);
        let got: Vec<(&str, u32)> = l
            .artists
            .iter()
            .map(|a| (a.name.as_str(), a.releases))
            .collect();
        assert_eq!(got, [("Ann Example", 2), ("Bee Band", 1)]);
    }

    #[test]
    fn projects_are_aliases_bands_and_collaborations() {
        let rel = |kind: &str, dir: &str, id: &str, name: &str| {
            json!({"type": kind, "direction": dir, "target-type": "artist",
                   "artist": {"id": id, "name": name}})
        };
        let v = json!({"relations": [
            rel("member of band", "forward", A, "Bee Band"),
            rel("is person", "forward", B, "Ann Alias"),
            rel("instrumental supporting musician", "forward", L1, "Someone Else"),
            rel("collaboration", "forward", L2, "Ann & Bo"),
        ]});
        let got: Vec<(String, &str)> = projects(&parse_links(&v))
            .into_iter()
            .map(|(l, w)| (l.name, w))
            .collect();
        assert_eq!(
            got,
            [
                ("Ann Alias".to_owned(), "Alias"),
                ("Bee Band".to_owned(), "Band"),
                ("Ann & Bo".to_owned(), "Project")
            ]
        );
    }
}
