//! "You might like", the related half: artists linked to the library's artists on
//! MusicBrainz, the way an artist web is walked. From each seed (a library artist Lidarr knows
//! by MusicBrainz id):
//! - its members, and the other bands those members play in ("Shares a member with Can
//!   (Holger Czukay)");
//! - for a person, the bands they play in;
//! - side projects (sub-groups), collaborations, and the musicians who played with it.
//!
//! A candidate scores, for each library artist it is linked to, the weight of the strongest
//! link (one point; half for a member or a supporting musician, so one band's line-up does
//! not fill the list), plus a twentieth of every link's weight: an artist reached from several
//! of yours comes first. Every MusicBrainz
//! request goes through the shared fetcher (one request a second); an artist's links are kept
//! in the state directory for [`LINKS_TTL_MS`], so a walk asks only about what is new or old;
//! at most [`MAX_CALLS`] requests a walk.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tonearm_proto::lidarr::valid_mbid;

use super::discover::Discover;
use super::{clip, lock, now_ms};
use crate::net::Request;

const LINKS_FILE: &str = "musicbrainz-artist-links.json";
/// How long an artist's links are trusted.
const LINKS_TTL_MS: u64 = 30 * 24 * 3600 * 1000;
/// Artists whose links are kept at most.
const LINKS_KEPT: usize = 3000;
/// MusicBrainz requests in one walk at most (about three minutes at one a second).
const MAX_CALLS: usize = 180;
/// Members of a band whose other bands are looked up.
const MEMBERS_PER_SEED: usize = 8;
/// Reasons kept per candidate.
const REASONS: usize = 2;
/// Consecutive failures after which a walk gives up.
const GIVE_UP: usize = 3;
const MB_PACE: Duration = Duration::from_secs(1);
const MB_MAX_BODY: usize = 1024 * 1024;
const MB_TIMEOUT: Duration = Duration::from_secs(20);
const MB_RETRY_AFTER: Duration = Duration::from_secs(3);

/// One link of an artist to another, as MusicBrainz states it.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Link {
    /// MusicBrainz's relationship type: "member of band", "collaboration", ...
    pub kind: String,
    /// `true`: this artist -> the other ("X is a member of band Y" is forward from X).
    pub forward: bool,
    pub id: String,
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub comment: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Links {
    at_ms: u64,
    links: Vec<Link>,
}

/// The links of the artists looked up, by lowercase MusicBrainz id.
#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct LinkStore {
    artists: HashMap<String, Links>,
}

/// A related artist and why.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(super) struct Related {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub score: f64,
    pub reasons: Vec<String>,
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

/// What a seed's own link makes of the other artist: the reason, its weight, and whether
/// the other artist is a member whose other bands are worth a look.
fn judge(link: &Link, seed: &str) -> Option<(String, f64, bool)> {
    Some(match (link.kind.as_str(), link.forward) {
        ("member of band", false) => (format!("Member of {seed}"), 0.5, true),
        ("member of band", true) => (format!("{seed} is a member"), 1.0, false),
        ("subgroup", true) => (format!("Offshoot of {seed}"), 1.0, false),
        ("subgroup", false) => (format!("{seed} came out of it"), 1.0, false),
        ("collaboration", _) => (format!("Collaboration with {seed}"), 1.0, false),
        (
            "supporting musician"
            | "instrumental supporting musician"
            | "vocal supporting musician",
            _,
        ) => (format!("Played with {seed}"), 0.5, false),
        _ => return None,
    })
}

/// Adds up the links walked: candidate id -> (the strongest link from each seed, the
/// candidate).
#[derive(Default)]
pub(super) struct Tally {
    found: HashMap<String, (HashMap<String, f64>, Related)>,
}

impl Tally {
    pub fn add(&mut self, seed_id: &str, link: &Link, reason: String, weight: f64) {
        let (seeds, r) = self.found.entry(link.id.clone()).or_insert_with(|| {
            (
                HashMap::new(),
                Related {
                    id: link.id.clone(),
                    name: link.name.clone(),
                    comment: link.comment.clone(),
                    ..Related::default()
                },
            )
        });
        let best = seeds.entry(seed_id.to_owned()).or_insert(0.0);
        *best = best.max(weight);
        r.score += weight / 20.0;
        if r.reasons.len() < REASONS && !r.reasons.contains(&reason) {
            r.reasons.push(reason);
        }
    }

    /// The candidates, best first, the seeds themselves left out.
    pub fn ranked(self, seeds: &HashSet<String>) -> Vec<Related> {
        let mut out: Vec<Related> = self
            .found
            .into_iter()
            .filter(|(id, _)| !seeds.contains(id))
            .map(|(_, (linked, mut r))| {
                r.score += linked.values().sum::<f64>();
                r
            })
            .collect();
        out.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.name.cmp(&b.name))
        });
        out
    }
}

/// Counts what a walk asked; stops it when it asked enough or MusicBrainz keeps failing.
#[derive(Default)]
struct Budget {
    calls: usize,
    failures: usize,
}

impl Budget {
    fn spent(&self) -> bool {
        self.calls >= MAX_CALLS || self.failures >= GIVE_UP
    }
}

/// Walks the links of `seeds` (id, name); `None` when MusicBrainz answered nothing at all.
pub(super) async fn walk(d: &Discover, seeds: &[(String, String)]) -> Option<Vec<Related>> {
    let mut store = d.link_store();
    let mut budget = Budget::default();
    let mut answered = false;
    let mut tally = Tally::default();
    let seed_ids: HashSet<String> = seeds.iter().map(|(i, _)| i.to_ascii_lowercase()).collect();
    'seeds: for (seed_id, seed_name) in seeds {
        let seed_id = seed_id.to_ascii_lowercase();
        let Some(links) = links_of(d, &mut store, &seed_id, &mut budget).await else {
            if budget.spent() {
                break;
            }
            continue;
        };
        answered = true;
        let mut members: Vec<Link> = Vec::new();
        for link in &links {
            if let Some((reason, weight, member)) = judge(link, seed_name) {
                tally.add(&seed_id, link, reason, weight);
                if member && members.len() < MEMBERS_PER_SEED {
                    members.push(link.clone());
                }
            }
        }
        for m in members {
            let Some(theirs) = links_of(d, &mut store, &m.id, &mut budget).await else {
                if budget.spent() {
                    break 'seeds;
                }
                continue;
            };
            for band in theirs
                .iter()
                .filter(|l| l.kind == "member of band" && l.forward && l.id != seed_id)
            {
                let reason = format!("Shares a member with {seed_name} ({})", m.name);
                tally.add(&seed_id, band, reason, 1.0);
            }
        }
    }
    d.keep_link_store(store);
    answered.then(|| tally.ranked(&seed_ids))
}

/// The links of one artist: kept ones while fresh, else asked of MusicBrainz.
async fn links_of(
    d: &Discover,
    store: &mut LinkStore,
    id: &str,
    budget: &mut Budget,
) -> Option<Vec<Link>> {
    let now = now_ms();
    if let Some(l) = store
        .artists
        .get(id)
        .filter(|l| now.saturating_sub(l.at_ms) < LINKS_TTL_MS)
    {
        return Some(l.links.clone());
    }
    if budget.spent() {
        return None;
    }
    budget.calls += 1;
    let url = format!("{}/ws/2/artist/{id}?inc=artist-rels&fmt=json", d.mb_url);
    let req = Request {
        pace: Some(MB_PACE),
        ..Request::json(&url, MB_MAX_BODY, MB_TIMEOUT)
    };
    let fetched = match d.mb.get(&req).await {
        // MusicBrainz answers 503 when its rate limit is hit: once more, after a pause.
        Err(e) if e.contains(" 503 ") || e.contains(" 429 ") => {
            tokio::time::sleep(MB_RETRY_AFTER).await;
            d.mb.get(&req).await
        }
        other => other,
    };
    let value = match fetched.and_then(|f| {
        serde_json::from_slice::<Value>(&f.body).map_err(|_| "not valid JSON".to_owned())
    }) {
        Ok(v) => v,
        Err(why) => {
            tracing::warn!(%why, "MusicBrainz: an artist's links were not read");
            budget.failures += 1;
            return None;
        }
    };
    budget.failures = 0;
    let links = parse_links(&value);
    store.artists.insert(
        id.to_owned(),
        Links {
            at_ms: now,
            links: links.clone(),
        },
    );
    Some(links)
}

impl Discover {
    fn link_store(&self) -> LinkStore {
        self.state_dir
            .as_ref()
            .and_then(|s| std::fs::read(s.join(LINKS_FILE)).ok())
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    fn keep_link_store(&self, mut store: LinkStore) {
        if store.artists.len() > LINKS_KEPT {
            let mut ages: Vec<(u64, String)> = store
                .artists
                .iter()
                .map(|(k, v)| (v.at_ms, k.clone()))
                .collect();
            ages.sort();
            let extra = ages.len() - LINKS_KEPT;
            for (_, k) in ages.into_iter().take(extra) {
                store.artists.remove(&k);
            }
        }
        let Some(dir) = &self.state_dir else { return };
        let _one_writer = lock(&self.links_file);
        if let Ok(b) = serde_json::to_vec(&store) {
            let tmp = dir.join(format!("{LINKS_FILE}.tmp"));
            if std::fs::write(&tmp, b).is_ok() {
                let _ = std::fs::rename(&tmp, dir.join(LINKS_FILE));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const CAN: &str = "13501c7d-d181-45ba-af52-5f101d8516a0";
    const HOLGER: &str = "a48cce8c-8632-4e6f-b46f-40139be33ba0";
    const BISON: &str = "11111111-aaaa-4bbb-8ccc-000000000001";

    fn rel(kind: &str, dir: &str, id: &str, name: &str) -> Value {
        json!({"type": kind, "direction": dir, "target-type": "artist",
               "artist": {"id": id, "name": name, "disambiguation": ""}})
    }

    #[test]
    fn links_are_read_once_each_and_only_to_artists() {
        let v = json!({"relations": [
            rel("member of band", "backward", HOLGER, "Holger Czukay"),
            rel("member of band", "backward", HOLGER, "Holger Czukay"),
            {"type": "wikipedia", "target-type": "url", "url": {"resource": "x"}},
            rel("member of band", "backward", "not-an-id", "Nobody"),
        ]});
        let links = parse_links(&v);
        assert_eq!(links.len(), 1);
        assert_eq!(links[0].id, HOLGER);
        assert!(!links[0].forward);
    }

    #[test]
    fn a_shared_member_is_said_and_more_links_rank_first() {
        let mut t = Tally::default();
        let bison = Link {
            kind: "member of band".into(),
            forward: true,
            id: BISON.into(),
            name: "Bison".into(),
            comment: String::new(),
        };
        let member = Link {
            id: HOLGER.into(),
            name: "Holger Czukay".into(),
            forward: false,
            ..bison.clone()
        };
        let (why, weight, look_further) = judge(&member, "Can").unwrap();
        assert!(look_further);
        t.add(CAN, &member, why, weight);
        t.add(
            CAN,
            &bison,
            "Shares a member with Can (Holger Czukay)".into(),
            1.0,
        );
        t.add("other", &bison, "Shares a member with Neu! (X)".into(), 1.0);
        let ranked = t.ranked(&HashSet::from([CAN.to_owned()]));
        assert_eq!(ranked[0].name, "Bison");
        assert_eq!(
            ranked[0].reasons,
            vec![
                "Shares a member with Can (Holger Czukay)".to_owned(),
                "Shares a member with Neu! (X)".to_owned()
            ]
        );
        assert_eq!(ranked[1].reasons, vec!["Member of Can".to_owned()]);
        let married = Link {
            kind: "married".into(),
            ..member
        };
        assert!(judge(&married, "Can").is_none());
    }
}
