use std::collections::HashMap;

use tonearm_proto::library::fold;

use crate::library::model::Index;
use crate::lidarr::mb::Link;
use crate::lidarr::related::{Bond, MEMBER, judge, outsized};

const LEAST_SIMILAR: f64 = 0.4;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Tie {
    pub weight: f64,
    pub(crate) bond: Bond,
}

impl Tie {
    pub fn text(self, seed: &str) -> String {
        self.bond.text(seed)
    }
}

#[derive(Debug, Default)]
pub struct Ties(HashMap<String, HashMap<String, Tie>>);

pub(super) struct Names(HashMap<String, Vec<String>>);

impl Names {
    pub fn of(index: &Index) -> Self {
        let mut all: HashMap<String, Vec<String>> = HashMap::new();
        for a in index.artists.iter().filter(|a| !a.mb.is_empty()) {
            let id = a.mb.to_ascii_lowercase();
            all.entry(id).or_default().push(fold(&a.name));
        }
        Self(all)
    }

    fn get(&self, id: &str) -> &[String] {
        self.0.get(id).map_or(&[], Vec::as_slice)
    }
}

impl Ties {
    pub fn of(&self, seed: &str) -> impl Iterator<Item = (&str, Tie)> {
        let own = self.0.get(&fold(seed)).into_iter().flatten();
        own.map(|(name, tie)| (name.as_str(), *tie))
    }

    pub fn len(&self) -> usize {
        self.0.values().map(HashMap::len).sum()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    fn add(&mut self, seed: &str, other: &str, bond: Bond, weight: f64) {
        if seed == other {
            return;
        }
        let own = self.0.entry(seed.to_owned()).or_default();
        let known = own.get(other).map_or(0.0, |t| t.weight);
        if weight > known {
            own.insert(other.to_owned(), Tie { weight, bond });
        }
    }

    pub(super) fn link(&mut self, names: &Names, all: &[(String, Vec<Link>)]) {
        let mut bands_of: HashMap<&str, Vec<&str>> = HashMap::new();
        for (id, links) in all.iter().filter(|(_, links)| !outsized(links)) {
            for seed in names.get(id) {
                for l in links {
                    if l.kind == MEMBER {
                        let (who, band) = if l.forward {
                            (id.as_str(), names.get(&l.id))
                        } else {
                            (l.id.as_str(), std::slice::from_ref(seed))
                        };
                        let bands = bands_of.entry(who).or_default();
                        bands.extend(band.iter().map(String::as_str));
                    }
                    for other in names.get(&l.id) {
                        if let Some((bond, weight)) = judge(&l.kind, l.forward) {
                            self.add(seed, other, bond, weight);
                        }
                        if let Some((bond, weight)) = judge(&l.kind, !l.forward) {
                            self.add(other, seed, bond, weight);
                        }
                    }
                }
            }
        }
        for bands in bands_of.values() {
            for a in bands {
                for b in bands {
                    self.add(a, b, Bond::Shares, 1.0);
                }
            }
        }
    }

    pub(super) fn similar<'a>(
        &mut self,
        names: &Names,
        id: &str,
        all: impl Iterator<Item = &'a (String, f64)> + Clone,
    ) {
        let most = all.clone().map(|(_, s)| *s).fold(0.0, f64::max);
        for (other, score) in all {
            let weight = LEAST_SIMILAR + (1.0 - LEAST_SIMILAR) * score / most;
            for a in names.get(id) {
                for b in names.get(other) {
                    self.add(a, b, Bond::Similar, weight);
                    self.add(b, a, Bond::Similar, weight);
                }
            }
        }
    }

    pub(super) fn similar_by_name(&mut self, names: &Names, held: &[(String, Vec<String>)]) {
        for (id, seeds) in held {
            for other in names.get(id) {
                for seed in seeds.iter().map(|s| fold(s)) {
                    self.add(&seed, other, Bond::Similar, LEAST_SIMILAR);
                    self.add(other, &seed, Bond::Similar, LEAST_SIMILAR);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::model::DbSong;

    fn index(artists: &[(&str, &str)]) -> Index {
        let song = |(name, id): &(&str, &str)| DbSong {
            uri: format!("{name}/1.flac"),
            artist: (*name).to_owned(),
            album: "A".to_owned(),
            mb_artist: (*id).to_owned(),
            ..DbSong::default()
        };
        Index::build(artists.iter().map(song).collect(), 1, 1)
    }

    fn link(kind: &str, forward: bool, id: &str) -> Link {
        Link {
            kind: kind.into(),
            forward,
            id: id.into(),
            name: String::new(),
            comment: String::new(),
        }
    }

    fn said(ties: &Ties, seed: &str) -> Vec<String> {
        let mut all: Vec<String> = ties
            .of(seed)
            .map(|(name, t)| format!("{name}: {}", t.text(seed)))
            .collect();
        all.sort();
        all
    }

    #[test]
    fn two_bands_that_name_the_same_person_share_a_member() {
        let names = Names::of(&index(&[("Neu!", "n"), ("Harmonia", "h"), ("Can", "c")]));
        let mut ties = Ties::default();
        ties.link(
            &names,
            &[
                ("n".into(), vec![link(MEMBER, false, "rother")]),
                ("h".into(), vec![link(MEMBER, false, "rother")]),
                ("c".into(), vec![link(MEMBER, false, "czukay")]),
            ],
        );
        assert_eq!(said(&ties, "Neu!"), ["harmonia: Shares a member with Neu!"]);
        assert_eq!(
            said(&ties, "HARMONIA"),
            ["neu!: Shares a member with HARMONIA"]
        );
        assert!(said(&ties, "Can").is_empty());
    }

    #[test]
    fn a_link_reads_right_from_both_ends() {
        let names = Names::of(&index(&[("Can", "c"), ("Holger Czukay", "h")]));
        let mut ties = Ties::default();
        ties.link(&names, &[("c".into(), vec![link(MEMBER, false, "h")])]);
        assert_eq!(said(&ties, "Can"), ["holger czukay: Member of Can"]);
        assert_eq!(
            said(&ties, "Holger Czukay"),
            ["can: Holger Czukay is a member"]
        );
    }

    #[test]
    fn an_orchestra_ties_nobody_together() {
        let names = Names::of(&index(&[("Orchestra", "o"), ("Band", "b")]));
        let many = (0..30).map(|n| link(MEMBER, false, &format!("p{n}")));
        let mut ties = Ties::default();
        ties.link(
            &names,
            &[
                ("o".into(), many.collect()),
                ("b".into(), vec![link(MEMBER, false, "p1")]),
            ],
        );
        assert!(ties.is_empty(), "{ties:?}");
    }

    #[test]
    fn the_most_similar_artist_weighs_most_and_strangers_are_left_out() {
        let names = Names::of(&index(&[("A", "a"), ("B", "b"), ("C", "c")]));
        let mut ties = Ties::default();
        let all = [("x".into(), 100.0), ("b".into(), 100.0), ("c".into(), 25.0)];
        ties.similar(&names, "a", all.iter());
        let weight = |n: &str| ties.of("A").find(|(o, _)| *o == n).unwrap().1.weight;
        assert_eq!(weight("b"), 1.0);
        assert!((weight("c") - 0.55).abs() < 1e-9);
        assert_eq!(ties.len(), 4, "both ways, and nobody outside the library");
    }
}
