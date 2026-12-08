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
//! of yours comes first. MusicBrainz is read through [`super::mb`] (paced, cached); a walk
//! makes at most [`MAX_CALLS`] requests.

use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::discover::Discover;
use super::mb::{Budget, Link};

/// MusicBrainz requests in one walk at most (about three minutes at one a second).
const MAX_CALLS: usize = 180;
/// Members of a band whose other bands are looked up.
const MEMBERS_PER_SEED: usize = 8;
/// Reasons kept per candidate.
const REASONS: usize = 2;

/// A related artist and why.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(super) struct Related {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub score: f64,
    pub reasons: Vec<String>,
}

/// What a seed's own link makes of the other artist: the reason, its weight, and whether
/// the other artist is a member whose other bands are worth a look.
fn judge(link: &Link, seed: &str) -> Option<(String, f64, bool)> {
    Some(match (link.kind.as_str(), link.forward) {
        ("member of band", false) => (format!("Member of {seed}"), 0.5, true),
        ("member of band", true) => (format!("{seed} is a member"), 1.0, false),
        ("is person", true) => (format!("Alias of {seed}"), 1.0, false),
        ("is person", false) => (format!("{seed} is an alias"), 1.0, false),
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

/// Walks the links of `seeds` (id, name); `None` when MusicBrainz answered nothing at all.
pub(super) async fn walk(d: &Discover, seeds: &[(String, String)]) -> Option<Vec<Related>> {
    let mut budget = Budget::new(MAX_CALLS);
    let mut answered = false;
    let mut tally = Tally::default();
    let seed_ids: HashSet<String> = seeds.iter().map(|(i, _)| i.to_ascii_lowercase()).collect();
    'seeds: for (seed_id, seed_name) in seeds {
        let seed_id = seed_id.to_ascii_lowercase();
        let Some(links) = d.links(&seed_id, &mut budget).await else {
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
            let Some(theirs) = d.links(&m.id, &mut budget).await else {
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
    d.keep_cache(&mut budget);
    answered.then(|| tally.ranked(&seed_ids))
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAN: &str = "13501c7d-d181-45ba-af52-5f101d8516a0";
    const HOLGER: &str = "a48cce8c-8632-4e6f-b46f-40139be33ba0";
    const BISON: &str = "11111111-aaaa-4bbb-8ccc-000000000001";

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
