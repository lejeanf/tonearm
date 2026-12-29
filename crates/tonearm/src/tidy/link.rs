use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tonearm_proto::library::fold;
use tonearm_proto::lidarr::valid_mbid;
use tonearm_proto::tidy::{Change, Job, Lookup, Namesake, Unlinked, UnlinkedArtists};

use super::analyze::{Group, same_words, spelling_key};
use super::suggest::{ALL, bad, json, list, releases, text};
use super::{Tidy, TidyError};
use crate::covers::sources::{lucene_escape, search_title};
use crate::library::model::fnv;
use crate::net::Fetcher;
use crate::net::fetch::encode;
use crate::stop::Stop;
use crate::util::{count, lock};

const FILE: &str = "tidy-artists.json";
const TITLES: usize = 12;
const OFFERED: usize = 6;
const SAVE_EVERY: usize = 10;
const MANY: [&str; 6] = [
    "various artists",
    "various",
    "va",
    "v.a.",
    "soundtrack",
    "original soundtrack",
];

pub struct Wanting<'a> {
    pub key: String,
    pub name: String,
    pub groups: Vec<&'a Group>,
}

impl Wanting<'_> {
    fn titles(&self) -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for g in &self.groups {
            let title = search_title(&self.name, &g.album);
            if !bad(&title) && out.iter().all(|t| !same_words(t, &title)) {
                out.push(title);
            }
        }
        out
    }

    fn print(&self) -> u32 {
        fnv(&self.titles().join("\u{1f}"))
    }
}

fn key_of(name: &str) -> String {
    match spelling_key(name) {
        key if key.is_empty() => fold(name.trim()),
        key => key,
    }
}

fn one_artist(g: &Group) -> Option<&str> {
    let name = g.filing_artist().trim();
    let of_each = |s: &crate::library::model::DbSong| match g.album_artist.is_empty() {
        true => s.artist.trim() == name,
        false => s.album_artist.trim().is_empty() || s.album_artist.trim() == name,
    };
    let many = MANY.contains(&fold(name).as_str());
    (!bad(name) && !many && !g.swapped && g.songs.iter().all(of_each)).then_some(name)
}

pub fn wanting(groups: &[Group]) -> Vec<Wanting<'_>> {
    let mut by: BTreeMap<String, Wanting> = BTreeMap::new();
    let mut linked = BTreeSet::new();
    for g in groups {
        let key = key_of(g.filing_artist());
        let has = g.songs.iter().any(|s| {
            !s.mb_album_artist.is_empty() || (g.album_artist.is_empty() && !s.mb_artist.is_empty())
        });
        if has {
            linked.insert(key);
            continue;
        }
        if let Some(name) = one_artist(g) {
            by.entry(key.clone())
                .or_insert_with(|| Wanting {
                    key,
                    name: name.to_owned(),
                    groups: Vec::new(),
                })
                .groups
                .push(g);
        }
    }
    by.retain(|key, _| !linked.contains(key));
    by.into_values().collect()
}

pub fn changes(g: &Group, name: &str, id: &str) -> Vec<Change> {
    let mut out = Vec::new();
    for s in &g.songs {
        let mut set = |field: &str, old: &str, new: &str| {
            out.push(Change {
                file: s.uri.clone(),
                field: field.to_owned(),
                old: old.to_owned(),
                new: new.to_owned(),
            });
        };
        if s.album_artist.trim().is_empty() {
            set("Album artist", &s.album_artist, name);
        }
        if s.mb_album_artist.is_empty() {
            set("MusicBrainz artist id", "", id);
        }
    }
    out
}

fn about(artist: &Value) -> String {
    let area = text(artist.get("area").unwrap_or(&Value::Null), "name");
    let since = text(artist.get("life-span").unwrap_or(&Value::Null), "begin");
    [
        text(artist, "disambiguation"),
        text(artist, "type"),
        area,
        since.get(..4).unwrap_or_default(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ")
}

fn owners(found: &Value, name: &str, titles: &[String]) -> Vec<Namesake> {
    let mut out: Vec<Namesake> = Vec::new();
    for r in list(found, "releases") {
        let [credit] = list(r, "artist-credit") else {
            continue;
        };
        let artist = credit.get("artist").unwrap_or(&Value::Null);
        let id = text(artist, "id");
        let called = [text(credit, "name"), text(artist, "name")];
        if !valid_mbid(id) || !called.iter().any(|n| same_words(n, name)) {
            continue;
        }
        let Some(title) = titles.iter().find(|t| same_words(t, text(r, "title"))) else {
            continue;
        };
        let i = out.iter().position(|n| n.id == id).unwrap_or_else(|| {
            out.push(Namesake {
                id: id.to_owned(),
                name: text(artist, "name").to_owned(),
                about: about(artist),
                albums: Vec::new(),
            });
            out.len() - 1
        });
        if !out[i].albums.contains(title) {
            out[i].albums.push(title.clone());
        }
    }
    out
}

fn whole(found: &Value, key: &str) -> bool {
    let told = found.get("count").and_then(Value::as_u64);
    told.is_some_and(|n| n <= list(found, key).len() as u64)
}

fn namesakes(found: &Value, name: &str) -> Vec<Namesake> {
    list(found, "artists")
        .iter()
        .filter(|a| valid_mbid(text(a, "id")) && same_words(text(a, "name"), name))
        .map(|a| Namesake {
            id: text(a, "id").to_owned(),
            name: text(a, "name").to_owned(),
            about: about(a),
            albums: Vec::new(),
        })
        .collect()
}

fn told_by_albums(name: &str, owners: &[Namesake]) -> bool {
    let [one] = owners else {
        return false;
    };
    let own = one.albums.iter().filter(|t| !same_words(t, name));
    own.count() >= 2
}

fn told_by_name(name: &str, owners: &[Namesake], called: &[Namesake]) -> bool {
    let [one] = owners else {
        return false;
    };
    let named_otherwise = one.albums.iter().any(|t| !same_words(t, name));
    named_otherwise && !called.is_empty() && called.iter().all(|n| n.id == one.id)
}

async fn look_up(
    http: &Fetcher,
    base: &str,
    name: &str,
    titles: &[String],
) -> Result<(Lookup, Vec<Namesake>), String> {
    let artist = lucene_escape(name);
    let mut found = Vec::new();
    if !titles.is_empty() {
        let any: Vec<String> = titles
            .iter()
            .take(TITLES)
            .map(|t| format!("release:\"{}\"", lucene_escape(t)))
            .collect();
        let query = format!("artist:\"{artist}\" AND ({})", any.join(" OR "));
        let told = releases(http, base, &query, ALL).await?;
        found = owners(&told, name, titles);
        if whole(&told, "releases") && told_by_albums(name, &found) {
            return Ok((Lookup::Confident, found));
        }
    }
    let url = format!(
        "{base}/ws/2/artist/?query={}&fmt=json&limit={ALL}",
        encode(&format!("artist:\"{artist}\""))
    );
    let told = json(http, &url).await?;
    let called = namesakes(&told, name);
    let sure = whole(&told, "artists") && told_by_name(name, &found, &called);
    for n in called {
        match found.iter_mut().find(|f| f.id == n.id) {
            Some(f) => f.about = n.about,
            None => found.push(n),
        }
    }
    found.sort_by_key(|n| std::cmp::Reverse(n.albums.len()));
    found.truncate(OFFERED);
    let state = match (sure, found.is_empty()) {
        (true, _) => Lookup::Confident,
        (_, true) => Lookup::Nothing,
        _ => Lookup::Choose,
    };
    Ok((state, found))
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct Answer {
    print: u32,
    state: Lookup,
    found: Vec<Namesake>,
}

#[derive(Default)]
pub struct Links {
    file: Option<PathBuf>,
    answers: Mutex<BTreeMap<String, Answer>>,
    job: Mutex<Job>,
    stop: Stop,
}

impl Links {
    pub fn load(state: Option<&Path>) -> Self {
        let file = state.map(|d| d.join(FILE));
        let answers = file
            .as_deref()
            .map(crate::fsutil::load_json)
            .unwrap_or_default();
        Self {
            file,
            answers: Mutex::new(answers),
            ..Self::default()
        }
    }

    async fn save(&self) {
        let Some(file) = self.file.clone() else {
            return;
        };
        let answers = lock(&self.answers).clone();
        let saved = crate::fsutil::off(move || {
            crate::fsutil::save_json(&file, &answers, 0o640)
                .map_err(crate::fileerror::FileError::from)
        });
        if let Err(e) = saved.await {
            tracing::warn!(error = %e, "cannot save the artists that were looked up");
        }
    }
}

impl Tidy {
    pub async fn artists(&self) -> Result<UnlinkedArtists, TidyError> {
        let s = self.scan().await?;
        let answers = lock(&self.links.answers).clone();
        let artists = wanting(&s.groups)
            .into_iter()
            .map(|a| {
                let print = a.print();
                let told = answers.get(&a.key).filter(|t| t.print == print);
                Unlinked {
                    albums: a.titles(),
                    tracks: count(a.groups.iter().map(|g| g.songs.len()).sum()),
                    lookup: told.map(|t| t.state).unwrap_or_default(),
                    found: told.map(|t| t.found.clone()).unwrap_or_default(),
                    key: a.key,
                    name: a.name,
                }
            })
            .collect();
        Ok(UnlinkedArtists {
            artists,
            job: lock(&self.links.job).clone(),
            online: self.cfg.online,
        })
    }

    pub async fn look_up_artists(self: &Arc<Self>) -> Result<(), TidyError> {
        if !self.cfg.online {
            return Err(TidyError::Busy("online lookups are switched off"));
        }
        let s = self.scan().await?;
        let answers = lock(&self.links.answers).clone();
        let todo: Vec<(String, String, Vec<String>, u32)> = wanting(&s.groups)
            .into_iter()
            .map(|a| (a.titles(), a.print(), a))
            .filter(|(_, print, a)| answers.get(&a.key).is_none_or(|t| t.print != *print))
            .map(|(titles, print, a)| (a.key, a.name, titles, print))
            .collect();
        {
            let mut job = lock(&self.links.job);
            if job.running {
                return Err(TidyError::Busy("the lookup is already running"));
            }
            self.links.stop.reset();
            *job = Job {
                running: true,
                total: count(todo.len()),
                ..Job::default()
            };
        }
        let this = self.clone();
        tokio::spawn(async move {
            for (n, (key, name, titles, print)) in todo.into_iter().enumerate() {
                if this.links.stop.asked() {
                    break;
                }
                lock(&this.links.job).current.clone_from(&name);
                let asked = look_up(&this.cfg.http, &this.cfg.musicbrainz, &name, &titles);
                let Some(told) = this.links.stop.unless(asked).await else {
                    break;
                };
                match told {
                    Ok((state, found)) => {
                        let answer = Answer {
                            print,
                            state,
                            found,
                        };
                        lock(&this.links.answers).insert(key, answer);
                    }
                    Err(e) => tracing::warn!(error = %e, "an artist could not be looked up"),
                }
                lock(&this.links.job).done = count(n + 1);
                if (n + 1).is_multiple_of(SAVE_EVERY) {
                    this.links.save().await;
                }
            }
            this.links.save().await;
            *lock(&this.links.job) = Job::default();
            this.bell.ring();
        });
        Ok(())
    }

    pub fn stop_artists(&self) {
        {
            let mut job = lock(&self.links.job);
            self.links.stop.ask();
            job.stopping = job.running;
        }
        self.bell.ring();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tidy::analyze::{analyze, tests::song};
    use serde_json::json;

    const ONE: &str = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";
    const TWO: &str = "1f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";

    fn told(of: &[(&str, &str)]) -> Value {
        let releases: Vec<Value> = of
            .iter()
            .map(|(id, title)| {
                json!({"title": title, "artist-credit": [
                    {"name": "Nova", "artist": {"id": id, "name": "Nova"}}
                ]})
            })
            .collect();
        json!({ "count": releases.len(), "releases": releases })
    }

    fn titles(of: &[&str]) -> Vec<String> {
        of.iter().map(|t| (*t).to_owned()).collect()
    }

    #[test]
    fn two_albums_of_one_artist_tell_who_it_is() {
        let have = titles(&["Night Ferry", "Blue Hour", "Nova"]);
        let sure = |of: &[(&str, &str)]| told_by_albums("Nova", &owners(&told(of), "Nova", &have));
        assert!(sure(&[(ONE, "Night Ferry"), (ONE, "Blue Hour")]));
        assert!(!sure(&[(ONE, "Night Ferry")]), "one album is not enough");
        assert!(
            !sure(&[(ONE, "Night Ferry"), (ONE, "Nova")]),
            "an album named like the artist tells nothing"
        );
        assert!(
            !sure(&[(ONE, "Night Ferry"), (ONE, "Blue Hour"), (TWO, "Blue Hour")]),
            "a namesake with one of the albums"
        );
        assert!(!sure(&[(ONE, "Other"), (ONE, "Another")]));
    }

    #[test]
    fn one_album_is_enough_only_when_nobody_else_has_the_name() {
        let have = titles(&["Night Ferry", "Nova"]);
        let of = |t: &str| owners(&told(&[(ONE, t)]), "Nova", &have);
        let called = |ids: &[&str]| {
            let artists: Vec<Value> = ids
                .iter()
                .map(|id| json!({"id": id, "name": "Nova"}))
                .collect();
            namesakes(&json!({ "artists": artists }), "Nova")
        };
        assert!(told_by_name("Nova", &of("Night Ferry"), &called(&[ONE])));
        assert!(!told_by_name(
            "Nova",
            &of("Night Ferry"),
            &called(&[ONE, TWO])
        ));
        assert!(!told_by_name("Nova", &of("Night Ferry"), &called(&[])));
        assert!(!told_by_name("Nova", &of("Nova"), &called(&[ONE])));
        assert!(!told_by_name("Nova", &[], &called(&[ONE])));
    }

    #[test]
    fn only_artists_without_any_id_are_wanting() {
        let mut linked = song("Tallow/A/1.flac", "Tallow", "A", 1, "x");
        linked.mb_album_artist = ONE.to_owned();
        let strip = |mut s: crate::library::model::DbSong| {
            s.mb_album_artist.clear();
            s.mb_artist.clear();
            s
        };
        let songs = vec![
            linked,
            strip(song("Tallow/B/1.flac", "Tallow", "B", 1, "x")),
            strip(song("Nova/C/1.flac", "Nova", "C", 1, "x")),
            strip(song("Nova/D/1.flac", "Nova", "D", 1, "x")),
            strip(song("Mix/E/1.flac", "Various Artists", "E", 1, "x")),
            strip(song("Signs/F/1.flac", "!!!", "F", 1, "x")),
        ];
        let groups = analyze(songs).0;
        let names: Vec<(String, usize)> = wanting(&groups)
            .into_iter()
            .map(|w| (w.name, w.groups.len()))
            .collect();
        assert_eq!(names, [("!!!".to_owned(), 1), ("Nova".to_owned(), 2)]);
    }
}
