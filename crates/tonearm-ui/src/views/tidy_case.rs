use std::collections::{BTreeMap, BTreeSet};

use tonearm_proto::tidy::{AlbumFix, Change, FixCandidate, Lookup, TagRow};

use super::tidy_diff::{mixed, mixed_changes, source};

pub(super) const SHARED: [&str; 5] = ["Album", "Album artist", "Artist", "Year", "Genre"];
pub(super) const TRACK: [&str; 3] = ["Track", "Title", "Artist"];

type Final = BTreeMap<(String, String), String>;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Choice {
    pub index: u32,
    pub name: String,
    release: bool,
    changes: Vec<Change>,
    whole: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Case {
    pub album: String,
    pub version: String,
    pub choices: Vec<Choice>,
    pub rows: Vec<TagRow>,
    pub not_one: bool,
    pub lookup: Lookup,
    pub note: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Shown {
    pub now: String,
    pub was: String,
    pub differs: bool,
    pub value: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub(super) struct Start {
    pub shared: Vec<Shown>,
    pub tracks: Vec<Vec<Shown>>,
}

fn old(row: &TagRow, field: &str) -> String {
    row.value(field).unwrap_or_default()
}

fn is_id(field: &str) -> bool {
    field.starts_with("MusicBrainz")
}

fn one(values: impl Iterator<Item = String>) -> Option<String> {
    let mut all = values.collect::<BTreeSet<_>>().into_iter();
    all.next().filter(|_| all.next().is_none())
}

impl Case {
    pub fn new(fix: &AlbumFix, mut rows: Vec<TagRow>) -> Self {
        let not_one = mixed(fix, &rows).is_some();
        let numbers: BTreeMap<&str, u32> = fix
            .candidates
            .iter()
            .rev()
            .flat_map(|c| &c.changes)
            .filter(|c| c.field == "Track")
            .filter_map(|c| Some((c.file.as_str(), c.new.parse().ok()?)))
            .collect();
        rows.sort_by_cached_key(|r| {
            let track = match r.track {
                0 => numbers.get(r.file.as_str()).copied().unwrap_or(u32::MAX),
                n => n.into(),
            };
            (r.disc, track, r.file.clone())
        });
        let choice = |(i, c): (usize, &FixCandidate)| {
            let changes = if not_one {
                mixed_changes(fix, c, &rows, &BTreeSet::new())
            } else {
                c.changes.clone()
            };
            (!changes.is_empty()).then(|| Choice {
                index: u32::try_from(i).unwrap_or(u32::MAX),
                name: source(c),
                release: c.release.is_some(),
                whole: changes == c.changes,
                changes,
            })
        };
        let choices = fix.candidates.iter().enumerate().filter_map(choice);
        Self {
            album: fix.album.id.clone(),
            version: fix.version.clone(),
            choices: choices.collect(),
            rows,
            not_one,
            lookup: fix.album.lookup,
            note: fix.note.clone(),
        }
    }

    pub fn best(&self) -> Option<usize> {
        let release = self.choices.iter().position(|c| c.release);
        release.or((!self.choices.is_empty()).then_some(0))
    }

    fn suggested(&self, choice: Option<usize>) -> &[Change] {
        choice
            .and_then(|i| self.choices.get(i))
            .map(|c| c.changes.as_slice())
            .unwrap_or_default()
    }

    fn after(&self, choice: Option<usize>) -> Final {
        self.suggested(choice)
            .iter()
            .map(|c| ((c.file.clone(), c.field.clone()), c.new.clone()))
            .collect()
    }

    pub fn start(&self, choice: Option<usize>) -> Start {
        let after = self.after(choice);
        let value = |row: &TagRow, field: &str| {
            after
                .get(&(row.file.clone(), field.to_owned()))
                .cloned()
                .unwrap_or_else(|| old(row, field))
        };
        let shared = SHARED.iter().map(|field| {
            let now = one(self.rows.iter().map(|r| old(r, field)));
            let new = one(self.rows.iter().map(|r| value(r, field)));
            let now = now.unwrap_or_else(|| "several values".to_owned());
            Shown {
                was: now.clone(),
                now,
                differs: new.is_none(),
                value: new.unwrap_or_default(),
            }
        });
        let track = |row: &TagRow| {
            let shown = |field: &&str| Shown {
                now: old(row, field),
                was: row.shown(field),
                differs: false,
                value: value(row, field),
            };
            TRACK.iter().map(shown).collect()
        };
        Start {
            shared: shared.collect(),
            tracks: self.rows.iter().map(track).collect(),
        }
    }

    pub fn edits(
        &self,
        choice: Option<usize>,
        shared: &[String],
        tracks: &[Vec<String>],
    ) -> Vec<Change> {
        let start = self.start(choice);
        let suggested: BTreeSet<&str> = self
            .suggested(choice)
            .iter()
            .map(|c| c.field.as_str())
            .collect();
        let mut out: BTreeMap<(usize, &str), String> = BTreeMap::new();
        for ((field, shown), typed) in SHARED.iter().zip(&start.shared).zip(shared) {
            let typed = typed.trim();
            if typed == shown.value {
                continue;
            }
            let kept = typed.is_empty() && suggested.contains(field);
            for (i, row) in self.rows.iter().enumerate() {
                let new = if kept {
                    old(row, field)
                } else {
                    typed.to_owned()
                };
                out.insert((i, field), new);
            }
        }
        for (i, (row, typed)) in self.rows.iter().zip(tracks).enumerate() {
            for ((field, shown), typed) in TRACK.iter().zip(&start.tracks[i]).zip(typed) {
                let typed = typed.trim();
                if typed == shown.value {
                    continue;
                }
                let kept = typed.is_empty() && (shown.value != shown.now || *field == "Title");
                let new = if kept {
                    old(row, field)
                } else {
                    typed.to_owned()
                };
                out.insert((i, field), new);
            }
        }
        out.into_iter()
            .map(|((i, field), new)| Change {
                file: self.rows[i].file.clone(),
                field: field.to_owned(),
                old: old(&self.rows[i], field),
                new,
            })
            .collect()
    }

    pub fn send(
        &self,
        choice: Option<usize>,
        mut edits: Vec<Change>,
    ) -> (Option<u32>, Vec<Change>) {
        let picked = choice.and_then(|i| self.choices.get(i));
        let Some(picked) = picked.filter(|c| !c.whole) else {
            return (picked.map(|c| c.index), edits);
        };
        let have: BTreeSet<(String, String)> = edits
            .iter()
            .map(|c| (c.file.clone(), c.field.clone()))
            .collect();
        edits.extend(
            picked
                .changes
                .iter()
                .filter(|c| !have.contains(&(c.file.clone(), c.field.clone())))
                .cloned(),
        );
        (None, edits)
    }

    pub fn writes(&self, choice: Option<usize>, edits: &[Change]) -> Writes {
        let mut last: BTreeMap<(&str, &str), (&str, &str)> = BTreeMap::new();
        for c in self.suggested(choice).iter().chain(edits) {
            last.insert((&c.file, &c.field), (&c.old, &c.new));
        }
        last.retain(|_, (old, new)| old != new);
        let files: BTreeSet<&str> = last.keys().map(|k| k.0).collect();
        let discs = last.keys().any(|k| k.1 == "Disc");
        Writes {
            files: files.len(),
            ids: last.keys().any(|k| is_id(k.1)),
            discs,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Writes {
    pub files: usize,
    pub ids: bool,
    pub discs: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::tidy::{ReleaseInfo, TidyAlbum};

    fn row(n: u32, artist: &str) -> TagRow {
        TagRow {
            file: format!("Vale/Ferry/{n}.flac"),
            title: format!("Tr {n}"),
            artist: artist.to_owned(),
            album_artist: "Vale".to_owned(),
            album: "Ferry".to_owned(),
            genre: String::new(),
            track: 0,
            disc: 0,
            year: None,
            track_text: String::new(),
        }
    }

    fn change(n: u32, field: &str, old: &str, new: &str) -> Change {
        Change {
            file: format!("Vale/Ferry/{n}.flac"),
            field: field.to_owned(),
            old: old.to_owned(),
            new: new.to_owned(),
        }
    }

    fn candidate(release: bool, changes: Vec<Change>) -> FixCandidate {
        FixCandidate {
            source: "MusicBrainz search".to_owned(),
            label: String::new(),
            release: release.then(ReleaseInfo::default),
            confident: false,
            changes,
        }
    }

    fn case() -> Case {
        let ids = |n| change(n, "MusicBrainz artist id", "", "x");
        let named = |n| {
            [
                change(n, "Title", &format!("Tr {n}"), &format!("Song {n}")),
                change(n, "Track", "", &n.to_string()),
                change(n, "Year", "", "2003"),
            ]
        };
        let fix = AlbumFix {
            album: TidyAlbum {
                id: "a".to_owned(),
                artist: "Vale".to_owned(),
                title: "Ferry".to_owned(),
                folder: "Vale/Ferry".to_owned(),
                tracks: 2,
                issues: Vec::new(),
                lookup: Lookup::Choose,
                sure: None,
                refused: None,
            },
            version: "v".to_owned(),
            files: Vec::new(),
            candidates: vec![
                candidate(false, vec![ids(2), ids(10)]),
                candidate(true, [named(2), named(10)].concat()),
            ],
            note: None,
        };
        Case::new(&fix, vec![row(10, "Vale"), row(2, "Vale")])
    }

    fn values(shown: &[Shown]) -> Vec<String> {
        shown.iter().map(|s| s.value.clone()).collect()
    }

    #[test]
    fn a_release_is_shown_before_a_suggestion_of_ids_and_tracks_are_in_its_order() {
        let case = case();
        assert_eq!(case.best(), Some(1));
        let titles: Vec<String> = case
            .start(Some(1))
            .tracks
            .iter()
            .map(|t| t[1].value.clone())
            .collect();
        assert_eq!(titles, ["Song 2", "Song 10"], "by suggested number");
    }

    #[test]
    fn a_vinyl_side_is_what_stood_there_before() {
        let mut case = case();
        case.rows[0].track_text = "A1".to_owned();
        let start = case.start(None);
        let number = &start.tracks[0][0];
        assert_eq!((number.was.as_str(), number.value.as_str()), ("A1", ""));
        let shared = values(&start.shared);
        let mut tracks: Vec<Vec<String>> = start.tracks.iter().map(|t| values(t)).collect();
        assert_eq!(case.edits(None, &shared, &tracks), []);
        tracks[0][0] = "1".to_owned();
        assert_eq!(
            case.edits(None, &shared, &tracks),
            [change(2, "Track", "", "1")]
        );
    }

    #[test]
    fn untouched_fields_send_no_edit() {
        let case = case();
        let start = case.start(Some(1));
        let tracks: Vec<Vec<String>> = start.tracks.iter().map(|t| values(t)).collect();
        assert!(
            case.edits(Some(1), &values(&start.shared), &tracks)
                .is_empty()
        );
        assert_eq!(case.send(Some(1), Vec::new()), (Some(1), Vec::new()));
        let w = case.writes(Some(0), &[]);
        assert_eq!((w.files, w.ids, w.discs), (2, true, false));
    }

    #[test]
    fn a_typed_value_reaches_every_file_and_an_emptied_one_is_left_as_it_was() {
        let case = case();
        let start = case.start(Some(1));
        let mut shared = values(&start.shared);
        let mut tracks: Vec<Vec<String>> = start.tracks.iter().map(|t| values(t)).collect();
        shared[4] = "Folk".to_owned();
        tracks[0][1] = " ".to_owned();
        let edits = case.edits(Some(1), &shared, &tracks);
        assert_eq!(
            edits,
            [
                change(2, "Genre", "", "Folk"),
                change(2, "Title", "Tr 2", "Tr 2"),
                change(10, "Genre", "", "Folk"),
            ]
        );
        assert_eq!(case.writes(Some(1), &edits).files, 2);
    }

    #[test]
    fn a_folder_that_is_not_one_album_sends_only_the_changes_it_shows() {
        let mut case = case();
        case.choices[1].whole = false;
        case.choices[1].changes.truncate(1);
        let (candidate, edits) = case.send(Some(1), vec![change(10, "Year", "", "1999")]);
        assert_eq!(candidate, None, "never applied whole");
        assert_eq!(edits.len(), 2);
    }
}
