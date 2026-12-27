use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use tonearm_proto::Queue;
use tonearm_proto::keep_playing::Quiet;

pub const FILE_NAME: &str = "autofill.json";
const SEEDS: usize = 20;
const OFFERED: usize = 200;
const ALBUMS: usize = 200;
const TOUCH_SAVED_EVERY_MS: u64 = 600_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Hold {
    ThisQueue,
    Automation,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kept {
    pub id: u32,
    pub uri: String,
    pub why: String,
    #[serde(default)]
    pub played: bool,
    #[serde(default)]
    pub liked: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub hold: Option<Hold>,
    pub songs: Vec<Kept>,
    pub offered: Vec<String>,
    pub recent: Vec<String>,
    pub refused: Vec<String>,
    pub skips: BTreeMap<String, u8>,
    pub albums: Vec<u32>,
    pub played: usize,
    pub touched_ms: u64,
    #[serde(skip)]
    pub quiet: Option<Quiet>,
}

fn push(list: &mut Vec<String>, uri: &str, most: usize) {
    list.retain(|u| u != uri);
    list.push(uri.to_owned());
    if list.len() > most {
        list.drain(..list.len() - most);
    }
}

impl Saved {
    pub fn same_as(&self, other: &Self) -> bool {
        self.hold == other.hold
            && self.songs == other.songs
            && self.offered == other.offered
            && self.recent == other.recent
            && self.refused == other.refused
            && self.skips == other.skips
            && self.albums == other.albums
            && self.played == other.played
            && self.touched_ms.abs_diff(other.touched_ms) < TOUCH_SAVED_EVERY_MS
    }

    pub fn new_queue(&mut self, hold: Option<Hold>) {
        self.hold = hold;
        self.recent.clear();
        self.refused.clear();
        self.skips.clear();
        self.played = 0;
    }

    pub fn heard_album(&mut self, id: u32) {
        self.albums.retain(|a| *a != id);
        self.albums.push(id);
        if self.albums.len() > ALBUMS {
            self.albums.drain(..self.albums.len() - ALBUMS);
        }
    }

    pub fn chose(&mut self, uri: &str) {
        push(&mut self.recent, uri, SEEDS);
    }

    pub fn offer(&mut self, uri: &str) {
        push(&mut self.offered, uri, OFFERED);
    }

    pub fn relink(&mut self, q: &Queue) {
        let same = |k: &Kept| q.tracks.iter().any(|t| t.id == k.id && t.uri == k.uri);
        let by_id = self.songs.iter().filter(|k| same(k)).count();
        let tail = self
            .songs
            .iter()
            .rev()
            .zip(q.tracks.iter().rev())
            .take_while(|(k, t)| k.uri == t.uri)
            .count();
        if tail <= by_id {
            self.songs
                .retain(|k| q.tracks.iter().any(|t| t.id == k.id && t.uri == k.uri));
            return;
        }
        self.songs.drain(..self.songs.len() - tail);
        for (k, t) in self
            .songs
            .iter_mut()
            .zip(&q.tracks[q.tracks.len() - tail..])
        {
            k.id = t.id;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::Track;

    fn queue(entries: &[(u32, &str)]) -> Queue {
        Queue {
            version: 1,
            tracks: entries
                .iter()
                .map(|&(id, uri)| Track {
                    id,
                    uri: uri.to_owned(),
                    title: String::new(),
                    artist: String::new(),
                    album: String::new(),
                    name: String::new(),
                    duration_ms: None,
                })
                .collect(),
        }
    }

    fn saved(entries: &[(u32, &str)]) -> Saved {
        Saved {
            songs: entries
                .iter()
                .map(|&(id, uri)| Kept {
                    id,
                    uri: uri.to_owned(),
                    why: String::new(),
                    played: false,
                    liked: false,
                })
                .collect(),
            ..Saved::default()
        }
    }

    fn ids(s: &Saved) -> Vec<u32> {
        s.songs.iter().map(|k| k.id).collect()
    }

    #[test]
    fn suggestions_are_found_again_by_path_and_order_under_new_ids() {
        let mut s = saved(&[(11, "x"), (12, "y"), (13, "z")]);
        s.relink(&queue(&[(1, "mine"), (2, "x"), (3, "y"), (4, "z")]));
        assert_eq!(ids(&s), [2, 3, 4]);
    }

    #[test]
    fn unchanged_ids_are_kept_and_a_song_of_yours_is_never_taken() {
        let mut s = saved(&[(2, "x"), (3, "y")]);
        s.relink(&queue(&[(1, "mine"), (2, "x"), (3, "y"), (9, "added")]));
        assert_eq!(ids(&s), [2, 3]);
        let mut s = saved(&[(11, "x"), (12, "y")]);
        s.relink(&queue(&[(1, "x"), (2, "y"), (3, "mine")]));
        assert_eq!(ids(&s), [0u32; 0], "your songs in another order");
        let mut s = saved(&[(1, "x")]);
        s.relink(&queue(&[(1, "mine"), (2, "other")]));
        assert_eq!(ids(&s), [0u32; 0], "an id that now names another song");
    }

    #[test]
    fn the_lists_keep_the_newest() {
        let mut s = Saved::default();
        for n in 0..300 {
            s.chose(&format!("c{n}"));
            s.offer(&format!("o{n}"));
        }
        s.chose("c290");
        assert_eq!((s.recent.len(), s.offered.len()), (20, 200));
        assert_eq!(s.recent.last().map(String::as_str), Some("c290"));
        assert_eq!(s.offered[0], "o100");
    }
}
