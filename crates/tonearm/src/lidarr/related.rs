use std::collections::{HashMap, HashSet};

use serde::{Deserialize, Serialize};

use super::discover::Discover;
use super::mb::{Budget, Link};

const MAX_CALLS: usize = 260;
const MEMBERS_PER_SEED: usize = 8;
const LABELS_PER_SEED: usize = 2;
const LABEL_MIN_RELEASES: u32 = 2;
const LABEL_MAX_RELEASES: u32 = 1000;
const MATES_PER_LABEL: usize = 12;
const PATHS_BONUS: f64 = 0.5;
const REASONS: usize = 2;
const CHECKED: usize = 40;
const MAX_MEMBERS: usize = 25;
pub(crate) const MEMBER: &str = "member of band";

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub(super) struct Related {
    pub id: String,
    pub name: String,
    pub comment: String,
    pub score: f64,
    pub reasons: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Path {
    Link,
    Label,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bond {
    Member,
    Band,
    Alias,
    Person,
    Offshoot,
    Origin,
    Worked,
    Played,
    Shares,
    Similar,
}

impl Bond {
    pub fn text(self, seed: &str) -> String {
        match self {
            Self::Member => format!("Member of {seed}"),
            Self::Band => format!("{seed} is a member"),
            Self::Alias => format!("Alias of {seed}"),
            Self::Person => format!("{seed} is an alias"),
            Self::Offshoot => format!("Offshoot of {seed}"),
            Self::Origin => format!("{seed} came out of it"),
            Self::Worked => format!("Collaboration with {seed}"),
            Self::Played => format!("Played with {seed}"),
            Self::Shares => format!("Shares a member with {seed}"),
            Self::Similar => format!("Similar to {seed}"),
        }
    }
}

pub(crate) fn judge(kind: &str, forward: bool) -> Option<(Bond, f64)> {
    Some(match (kind, forward) {
        (MEMBER, false) => (Bond::Member, 0.5),
        (MEMBER, true) => (Bond::Band, 1.0),
        ("is person", true) => (Bond::Alias, 1.0),
        ("is person", false) => (Bond::Person, 1.0),
        ("subgroup", true) => (Bond::Offshoot, 1.0),
        ("subgroup", false) => (Bond::Origin, 1.0),
        ("collaboration", _) => (Bond::Worked, 1.0),
        (
            "supporting musician"
            | "instrumental supporting musician"
            | "vocal supporting musician",
            _,
        ) => (Bond::Played, 0.5),
        _ => return None,
    })
}

struct Entry {
    seeds: HashMap<String, f64>,
    paths: HashSet<Path>,
    r: Related,
}

#[derive(Default)]
pub(super) struct Tally {
    found: HashMap<String, Entry>,
}

impl Tally {
    pub fn add(&mut self, seed_id: &str, link: &Link, reason: String, weight: f64, path: Path) {
        let e = self.found.entry(link.id.clone()).or_insert_with(|| Entry {
            seeds: HashMap::new(),
            paths: HashSet::new(),
            r: Related {
                id: link.id.clone(),
                name: link.name.clone(),
                comment: link.comment.clone(),
                ..Related::default()
            },
        });
        let best = e.seeds.entry(seed_id.to_owned()).or_insert(0.0);
        *best = best.max(weight);
        e.r.score += weight / 20.0;
        let new_kind = e.paths.insert(path);
        if !e.r.reasons.contains(&reason) {
            if e.r.reasons.len() < REASONS {
                e.r.reasons.push(reason);
            } else if new_kind {
                e.r.reasons[REASONS - 1] = reason;
            }
        }
    }

    pub fn ranked(self, seeds: &HashSet<String>) -> Vec<Related> {
        let mut out: Vec<Related> = self
            .found
            .into_iter()
            .filter(|(id, _)| !seeds.contains(id))
            .map(|(_, mut e)| {
                e.r.score += e.seeds.values().sum::<f64>();
                e.r.score += PATHS_BONUS * e.paths.len().saturating_sub(1) as f64;
                e.r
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
            if let Some((bond, weight)) = judge(&link.kind, link.forward) {
                tally.add(&seed_id, link, bond.text(seed_name), weight, Path::Link);
                if bond == Bond::Member && members.len() < MEMBERS_PER_SEED {
                    members.push(link.clone());
                }
            }
        }
        if !label_mates(d, &mut budget, &mut tally, &seed_id, seed_name).await {
            break;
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
                .filter(|l| l.kind == MEMBER && l.forward && l.id != seed_id)
            {
                let reason = format!("{} ({})", Bond::Shares.text(seed_name), m.name);
                tally.add(&seed_id, band, reason, 1.0, Path::Link);
            }
        }
    }
    let ranked = if answered {
        Some(drop_outsized(d, &mut budget, tally.ranked(&seed_ids)).await)
    } else {
        None
    };
    d.keep_cache(&mut budget);
    ranked
}

pub(crate) fn outsized(links: &[Link]) -> bool {
    links
        .iter()
        .filter(|l| (l.kind == MEMBER && !l.forward) || l.kind == "collaboration")
        .count()
        > MAX_MEMBERS
}

async fn drop_outsized(d: &Discover, budget: &mut Budget, ranked: Vec<Related>) -> Vec<Related> {
    let mut out = Vec::with_capacity(ranked.len());
    for (i, r) in ranked.into_iter().enumerate() {
        if i < CHECKED
            && let Some(links) = d.links(&r.id, budget).await
            && outsized(&links)
        {
            continue;
        }
        out.push(r);
    }
    out
}

async fn label_mates(
    d: &Discover,
    budget: &mut Budget,
    tally: &mut Tally,
    seed_id: &str,
    seed_name: &str,
) -> bool {
    let Some(uses) = d.labels_of(seed_id, budget).await else {
        return !budget.spent();
    };
    for u in uses
        .iter()
        .filter(|u| u.releases >= LABEL_MIN_RELEASES)
        .take(LABELS_PER_SEED)
    {
        let Some(label) = d.label(&u.id, 1, budget).await else {
            if budget.spent() {
                return false;
            }
            continue;
        };
        if label.releases > LABEL_MAX_RELEASES {
            continue;
        }
        let name = if label.name.is_empty() {
            &u.name
        } else {
            &label.name
        };
        for a in label
            .artists
            .iter()
            .filter(|a| a.id != seed_id)
            .take(MATES_PER_LABEL)
        {
            let mate = Link {
                kind: "label".into(),
                forward: true,
                id: a.id.clone(),
                name: a.name.clone(),
                comment: String::new(),
            };
            tally.add(
                seed_id,
                &mate,
                format!("On {name} with {seed_name}"),
                0.5,
                Path::Label,
            );
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAN: &str = "13501c7d-d181-45ba-af52-5f101d8516a0";
    const HOLGER: &str = "a48cce8c-8632-4e6f-b46f-40139be33ba0";
    const BISON: &str = "11111111-aaaa-4bbb-8ccc-000000000001";

    fn to(id: &str, name: &str) -> Link {
        Link {
            kind: "member of band".into(),
            forward: true,
            id: id.into(),
            name: name.into(),
            comment: String::new(),
        }
    }

    #[test]
    fn a_group_of_more_than_25_members_or_collaborators_is_outsized() {
        let member = |n: usize| Link {
            forward: false,
            ..to(&format!("{n}"), "Someone")
        };
        let mut links: Vec<Link> = (0..20).map(member).collect();
        links.extend((0..5).map(|n| Link {
            kind: "collaboration".into(),
            ..member(100 + n)
        }));
        assert!(!outsized(&links), "25 is still a group");
        links.push(member(99));
        assert!(outsized(&links));
        let bands: Vec<Link> = (0..30).map(|n| to(&format!("{n}"), "Band")).collect();
        assert!(!outsized(&bands));
    }

    #[test]
    fn a_shared_member_is_said_and_more_links_rank_first() {
        let mut t = Tally::default();
        let bison = to(BISON, "Bison");
        let member = Link {
            forward: false,
            ..to(HOLGER, "Holger Czukay")
        };
        let (bond, weight) = judge(&member.kind, member.forward).unwrap();
        assert_eq!(bond, Bond::Member);
        t.add(CAN, &member, bond.text("Can"), weight, Path::Link);
        let shared = "Shares a member with Can (Holger Czukay)";
        t.add(CAN, &bison, shared.into(), 1.0, Path::Link);
        let neu = "Shares a member with Neu! (X)";
        t.add("other", &bison, neu.into(), 1.0, Path::Link);
        let ranked = t.ranked(&HashSet::from([CAN.to_owned()]));
        assert_eq!(ranked[0].name, "Bison");
        assert_eq!(ranked[0].reasons, vec![shared.to_owned(), neu.to_owned()]);
        assert_eq!(ranked[1].reasons, vec!["Member of Can".to_owned()]);
        assert!(judge("married", false).is_none());
    }

    #[test]
    fn an_artist_reached_both_by_a_link_and_a_label_comes_first_and_says_both() {
        let mut t = Tally::default();
        let both = to("1", "Both Ways");
        let label_only = to("2", "Label Only");
        let link_only = to("3", "Link Only");
        t.add(CAN, &both, "Collaboration with Can".into(), 1.0, Path::Link);
        t.add(CAN, &both, "Played with Can".into(), 0.5, Path::Link);
        t.add("neu", &both, "On Brain with Neu!".into(), 0.5, Path::Label);
        t.add(
            CAN,
            &label_only,
            "On Spoon with Can".into(),
            0.5,
            Path::Label,
        );
        t.add(
            "neu",
            &label_only,
            "On Brain with Neu!".into(),
            0.5,
            Path::Label,
        );
        t.add(CAN, &link_only, "Offshoot of Can".into(), 1.0, Path::Link);
        let ranked = t.ranked(&HashSet::new());
        let names: Vec<&str> = ranked.iter().map(|r| r.name.as_str()).collect();
        assert_eq!(names, ["Both Ways", "Label Only", "Link Only"]);
        assert_eq!(
            ranked[0].reasons,
            vec![
                "Collaboration with Can".to_owned(),
                "On Brain with Neu!".to_owned()
            ]
        );
    }
}
