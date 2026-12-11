//! An album unfolded in Tags & names: the sources to choose from, then Before | After.

use std::collections::{BTreeMap, BTreeSet};

use leptos::prelude::*;
use tonearm_proto::tidy::{AlbumFix, Change, FixCandidate, Issue, TagRow, plural};

/// Tracks shown before "Show all".
const FIRST: usize = 20;

/// Fields that are one line for the whole album when every file agrees, in this order.
const SHARED: [&str; 6] = ["Album", "Album artist", "Year", "Genre", "Disc", "Artist"];
const ALL: [&str; 8] = [
    "Title",
    "Artist",
    "Album artist",
    "Album",
    "Genre",
    "Track",
    "Disc",
    "Year",
];

#[derive(Debug, Clone, PartialEq, Eq)]
struct Value {
    before: String,
    after: String,
}

impl Value {
    fn changed(&self) -> bool {
        self.before != self.after
    }
}

#[derive(Debug, Clone)]
struct Line {
    file: String,
    values: [Value; ALL.len()],
}

impl Line {
    fn get(&self, field: &str) -> &Value {
        let at = ALL.iter().position(|f| *f == field).unwrap_or(0);
        &self.values[at]
    }
}

/// One line per file, in the order the album plays after the write.
fn lines(rows: &[TagRow], changes: &[Change]) -> Vec<Line> {
    let mut out: Vec<Line> = rows
        .iter()
        .map(|row| {
            let values = ALL.map(|field| {
                let before = row.value(field).unwrap_or_default();
                let after = changes
                    .iter()
                    .find(|c| c.file == row.file && c.field == field)
                    .map_or_else(|| before.clone(), |c| c.new.clone());
                Value { before, after }
            });
            Line {
                file: row.file.clone(),
                values,
            }
        })
        .collect();
    let number = |l: &Line, field: &str| l.get(field).after.parse::<u32>().ok();
    out.sort_by_cached_key(|l| {
        let track = number(l, "Track");
        (
            track.is_none(),
            number(l, "Disc").unwrap_or(0),
            track,
            l.file.clone(),
        )
    });
    out
}

/// The fields every line agrees on, before and after.
fn shared(lines: &[Line]) -> Vec<(&'static str, Value)> {
    let Some(first) = lines.first() else {
        return Vec::new();
    };
    SHARED
        .into_iter()
        .filter(|field| lines.iter().all(|l| l.get(field) == first.get(field)))
        .map(|field| (field, first.get(field).clone()))
        .filter(|(field, v)| *field != "Disc" || !(v.before.is_empty() && v.after.is_empty()))
        .collect()
}

/// Names of the folders above a mixed pile, and what stands before " - " in one.
fn folder_names(folder: &str) -> Vec<String> {
    folder
        .split('/')
        .flat_map(|part| [Some(part), part.split_once(" - ").map(|p| p.0)])
        .flatten()
        .map(|part| part.trim().to_lowercase())
        .collect()
}

/// The lines of a source as a mixed folder shows them: the folder's name is not an artist.
fn proposed(f: &AlbumFix, c: &FixCandidate, rows: &[TagRow]) -> Vec<Line> {
    let folders = folder_names(&f.album.folder);
    let kept: Vec<Change> = c
        .changes
        .iter()
        .filter(|change| {
            c.release.is_some()
                || change.field != "Artist"
                || !folders.contains(&change.new.trim().to_lowercase())
        })
        .cloned()
        .collect();
    lines(rows, &kept)
}

/// Why a folder is not one album.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mixed {
    artists: usize,
    /// The most repeated track number, and how many files have it.
    number: (u32, usize),
}

/// Judged on the file names (the current values without them), so that changing the source
/// does not change the answer.
pub fn mixed(f: &AlbumFix, rows: &[TagRow]) -> Option<Mixed> {
    let issues = &f.album.issues;
    if !issues.contains(&Issue::Album) && !issues.contains(&Issue::Placeholder) {
        return None;
    }
    let base = match f.candidates.iter().find(|c| c.release.is_none()) {
        Some(c) => proposed(f, c, rows),
        None => lines(rows, &[]),
    };
    let artists: BTreeSet<&str> = base
        .iter()
        .map(|l| l.get("Artist").after.as_str())
        .filter(|a| !a.is_empty())
        .collect();
    let mut numbers: BTreeMap<(u32, u32), usize> = BTreeMap::new();
    for l in &base {
        if let Ok(track) = l.get("Track").after.parse() {
            let disc = l.get("Disc").after.parse().unwrap_or(0);
            *numbers.entry((disc, track)).or_default() += 1;
        }
    }
    let ((_, track), files) = numbers.into_iter().max_by_key(|n| n.1)?;
    (artists.len() >= 3 && files >= 2).then_some(Mixed {
        artists: artists.len(),
        number: (track, files),
    })
}

/// The files of each proposed artist, the largest group first and the nameless one last.
fn groups(f: &AlbumFix, c: &FixCandidate, rows: &[TagRow]) -> Vec<(String, Vec<Line>)> {
    let mut by: BTreeMap<String, Vec<Line>> = BTreeMap::new();
    for l in proposed(f, c, rows) {
        by.entry(l.get("Artist").after.clone()).or_default().push(l);
    }
    let mut out: Vec<(String, Vec<Line>)> = by.into_iter().collect();
    for (_, lines) in &mut out {
        lines.sort_by(|a, b| a.file.cmp(&b.file));
    }
    out.sort_by_key(|(name, lines)| (name.is_empty(), std::cmp::Reverse(lines.len())));
    out
}

/// What may be written in a mixed folder: titles and artists of the ticked groups.
pub fn mixed_changes(
    f: &AlbumFix,
    c: &FixCandidate,
    rows: &[TagRow],
    unticked: &BTreeSet<String>,
) -> Vec<Change> {
    let mut out = Vec::new();
    for (name, lines) in groups(f, c, rows) {
        if unticked.contains(&name) {
            continue;
        }
        for l in &lines {
            for field in ["Title", "Artist"] {
                let v = l.get(field);
                if v.changed() {
                    out.push(Change {
                        file: l.file.clone(),
                        field: field.to_owned(),
                        old: v.before.clone(),
                        new: v.after.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Artists shown, and files of each, before "Show all".
const FIRST_GROUPS: usize = 3;

fn mixed_view(
    f: &AlbumFix,
    c: &FixCandidate,
    rows: &[TagRow],
    why: &Mixed,
    unticked: RwSignal<BTreeSet<String>>,
    all: RwSignal<bool>,
) -> impl IntoView + use<> {
    let groups = StoredValue::new(groups(f, c, rows));
    let more = groups.with_value(|g| g.len().saturating_sub(FIRST_GROUPS));
    let cut = more > 0 || groups.with_value(|g| g.iter().any(|g| g.1.len() > FIRST_GROUPS));
    let side = |l: &Line, after: bool| {
        let of = |field: &str| {
            let v = l.get(field);
            let text = if after { &v.after } else { &v.before };
            (text.clone(), after && v.changed())
        };
        let (title, title_changed) = of("Title");
        let (artist, artist_changed) = of("Artist");
        view! {
            <td>
                {value(&title, title_changed, "no title")}
                <small>{value(&artist, artist_changed, "no artist")}</small>
            </td>
        }
    };
    let body = move || {
        let (take_groups, take) = if all.get() {
            (usize::MAX, usize::MAX)
        } else {
            (FIRST_GROUPS, FIRST_GROUPS)
        };
        groups.with_value(|g| {
            g.iter()
                .take(take_groups)
                .map(|(name, lines)| {
                    let shown = if name.is_empty() { "No artist" } else { name };
                    let head = format!("{shown} · {}", plural(count(lines.len()), "file"));
                    let key = StoredValue::new(name.clone());
                    let rows = lines
                        .iter()
                        .take(take)
                        .map(|l| {
                            let file = l.file.rsplit('/').next().unwrap_or_default().to_owned();
                            view! { <tr title=file>{side(l, false)}{side(l, true)}</tr> }
                        })
                        .collect_view();
                    view! {
                        <tr class="grp">
                            <th scope="rowgroup" colspan="2">
                                <label>
                                    <input
                                        type="checkbox"
                                        prop:checked=move || {
                                            !unticked.with(|u| key.with_value(|k| u.contains(k)))
                                        }
                                        on:change=move |e| {
                                            let on = event_target_checked(&e);
                                            unticked
                                                .update(|u| {
                                                    if on {
                                                        key.with_value(|k| u.remove(k));
                                                    } else {
                                                        u.insert(key.get_value());
                                                    }
                                                });
                                        }
                                    />
                                    <span>{head}</span>
                                </label>
                            </th>
                        </tr>
                        {rows}
                    }
                })
                .collect_view()
        })
    };
    let (track, files) = why.number;
    let warning = format!(
        "This folder is not one album: {}, {}, number {track} on {}.",
        plural(f.album.tracks, "file"),
        plural(count(why.artists), "artist"),
        plural(count(files), "file"),
    );
    view! {
        <div class="notone" role="note">
            <p>{warning}</p>
            <p>"Album, album artist, year, genre and track numbers are left alone. Only titles and artists can be written, for the artists you tick."</p>
        </div>
        <table class="diff d-tracks">
            <thead>
                <tr><th scope="col">"Before"</th><th scope="col">"After"</th></tr>
            </thead>
            <tbody>{body}</tbody>
        </table>
        <p class="c-note">
            <span>
                {move || {
                    (!all.get() && more > 0)
                        .then(|| plural(count(more), "more artist"))
                }}
            </span>
            {cut
                .then(|| {
                    view! {
                        <button
                            class="link"
                            type="button"
                            aria-expanded=move || all.get().to_string()
                            on:click=move |_| all.update(|v| *v = !*v)
                        >
                            {move || if all.get() { "Show fewer" } else { "Show all" }}
                        </button>
                    }
                })}
        </p>
    }
}

/// A release or the file names, in one line.
fn source(c: &FixCandidate) -> String {
    let Some(r) = &c.release else {
        return "From file and folder names".to_owned();
    };
    [
        r.artist.clone(),
        r.title.clone(),
        r.year.map(|y| y.to_string()).unwrap_or_default(),
        r.format.clone(),
        r.country.clone(),
        plural(r.tracks, "track"),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" · ")
}

fn is_id(c: &Change) -> bool {
    c.field.starts_with("MusicBrainz")
}

fn count(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A value; `none` is read and shown in italics when there is none.
fn value(text: &str, changed: bool, none: &'static str) -> impl IntoView + use<> {
    view! {
        <span class:changed=changed>
            {if text.is_empty() {
                if none.is_empty() {
                    view! { <span aria-hidden="true">"—"</span><span class="sr">"empty"</span> }.into_any()
                } else {
                    view! { <i>{none}</i> }.into_any()
                }
            } else {
                text.to_owned().into_any()
            }}
            {changed.then(|| view! { <span class="sr">" changed"</span> })}
        </span>
    }
}

/// One side of a track's row: number, title and what is not the same on every file.
fn track(l: &Line, side: bool, common: &[&str], discs: bool) -> impl IntoView + use<> {
    let pick = |field: &str| {
        let v = l.get(field);
        let text = if side { &v.after } else { &v.before };
        (text.clone(), side && v.changed())
    };
    let (no, no_changed) = pick("Track");
    let (disc, disc_changed) = pick("Disc");
    let number = match (discs && !disc.is_empty(), no.is_empty()) {
        (true, false) => format!("{disc}.{no}"),
        (_, false) => no,
        (_, true) => String::new(),
    };
    let (title, title_changed) = pick("Title");
    let more = ["Artist", "Album artist", "Album", "Year", "Genre"]
        .into_iter()
        .filter(|f| !common.contains(f))
        .map(|field| {
            let (text, changed) = pick(field);
            let none = if field == "Artist" { "no artist" } else { "" };
            let name = (field != "Artist").then(|| format!("{field}: "));
            view! { <small>{name}{value(&text, changed, none)}</small> }
        })
        .collect_view();
    view! {
        <span class="d-no">{value(&number, no_changed || (discs && disc_changed), "")}</span>
        <span class="d-ti">{value(&title, title_changed, "no title")}{more}</span>
    }
}

fn shared_table(head: String, fields: &[(&'static str, Value)]) -> impl IntoView + use<> {
    let rows = fields
        .iter()
        .map(|(field, v)| {
            view! {
                <tr>
                    <th scope="row">{*field}</th>
                    <td>{value(&v.before, false, "")}</td>
                    <td>{value(&v.after, v.changed(), "")}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <table class="diff d-all">
            <thead>
                <tr><th scope="col">{head}</th><th scope="col">"Before"</th><th scope="col">"After"</th></tr>
            </thead>
            <tbody>{rows}</tbody>
        </table>
    }
}

fn comparison(
    f: &AlbumFix,
    c: &FixCandidate,
    rows: &[TagRow],
    all: RwSignal<bool>,
) -> impl IntoView + use<> {
    let lines = StoredValue::new(lines(rows, &c.changes));
    let listed = lines.with_value(Vec::len);
    let unchanged = (f.album.tracks as usize).saturating_sub(listed);
    let fields = lines.with_value(|l| shared(l));
    let common: Vec<&'static str> = fields.iter().map(|f| f.0).collect();
    let discs = !common.contains(&"Disc");
    let head = if unchanged > 0 {
        format!("Same on the {}", plural(count(listed), "listed track"))
    } else {
        format!("All {}", plural(count(listed), "track"))
    };
    let common = StoredValue::new(common);
    let body = move || {
        let take = if all.get() { usize::MAX } else { FIRST };
        lines.with_value(|l| {
            l.iter()
                .take(take)
                .map(|l| {
                    let name = l.file.rsplit('/').next().unwrap_or_default().to_owned();
                    common.with_value(|common| {
                        view! {
                            <tr title=name>
                                <td>{track(l, false, common, discs)}</td>
                                <td>{track(l, true, common, discs)}</td>
                            </tr>
                        }
                    })
                })
                .collect_view()
        })
    };
    let ids = {
        let mut files: Vec<&str> = c
            .changes
            .iter()
            .filter(|c| is_id(c))
            .map(|c| c.file.as_str())
            .collect();
        files.sort_unstable();
        files.dedup();
        files.len()
    };
    let changes = c.changes.iter().filter(|c| !is_id(c)).count();
    let mut foot = vec![f.album.folder.clone(), plural(count(changes), "change")];
    if ids > 0 {
        foot.push(format!(
            "MusicBrainz ids added to {}",
            plural(count(ids), "track")
        ));
    }
    if unchanged > 0 {
        foot.push(format!(
            "{} with nothing to change",
            plural(count(unchanged), "file")
        ));
    }
    view! {
        {(!fields.is_empty()).then(|| shared_table(head, &fields))}
        <table class="diff d-tracks">
            <thead>
                <tr><th scope="col">"Track · Before"</th><th scope="col">"Track · After"</th></tr>
            </thead>
            <tbody>{body}</tbody>
        </table>
        <p class="c-note">
            <span>{foot.join(" · ")}</span>
            {(listed > FIRST)
                .then(|| {
                    view! {
                        <button
                            class="link"
                            type="button"
                            aria-expanded=move || all.get().to_string()
                            on:click=move |_| all.update(|v| *v = !*v)
                        >
                            {move || if all.get() { "Show fewer".to_owned() } else { format!("Show all {listed}") }}
                        </button>
                    }
                })}
        </p>
    }
}

/// What a folded row unfolds to. `tags` are the current tags of every file a source changes.
pub fn detail(
    f: AlbumFix,
    tags: RwSignal<Option<Result<Vec<TagRow>, String>>>,
    chosen: RwSignal<usize>,
    unticked: RwSignal<BTreeSet<String>>,
    online: bool,
    search: impl Fn() + Copy + Send + 'static,
) -> AnyView {
    let searching = f.album.lookup == tonearm_proto::tidy::Lookup::Searching;
    let group = format!("source-{}", f.album.id);
    if chosen.get_untracked() >= f.candidates.len() {
        chosen.set(0);
    }
    let none = f.candidates.is_empty();
    let nothing = !none && f.candidates.iter().all(|c| c.changes.is_empty());
    let sources = f
        .candidates
        .iter()
        .enumerate()
        .map(|(i, c)| {
            view! {
                <label>
                    <input
                        type="radio"
                        name=group.clone()
                        prop:checked=move || chosen.get() == i
                        on:change=move |_| chosen.set(i)
                    />
                    <span>{source(c)}</span>
                </label>
            }
        })
        .collect_view();
    let note = f.note.clone();
    let all = RwSignal::new(false);
    let fix = StoredValue::new(f);
    view! {
        <div class="sources">
            <fieldset>
                <legend class="sr">"Values from"</legend>
                {sources}
            </fieldset>
            {online
                .then(|| {
                    view! {
                        <button class="link" type="button" disabled=searching on:click=move |_| search()>
                            {if searching { "Asking MusicBrainz…" } else { "Look up on MusicBrainz" }}
                        </button>
                    }
                })}
        </div>
        {note.map(|n| view! { <p class="err-msg" role="alert">{n}</p> })}
        {(none && !searching).then(|| view! { <p class="c-note">"No suggestion yet."</p> })}
        {nothing.then(|| view! { <p class="c-note">"Nothing to add from these."</p> })}
        {(!none && !nothing)
            .then_some({
                move || match tags.get() {
                    None => view! { <p class="c-note" role="status">"Loading…"</p> }.into_any(),
                    Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                    Some(Ok(rows)) => fix
                        .with_value(|f| {
                            let c = f.candidates.get(chosen.get())?;
                            Some(match mixed(f, &rows) {
                                Some(why) => mixed_view(f, c, &rows, &why, unticked, all).into_any(),
                                None => comparison(f, c, &rows, all).into_any(),
                            })
                        })
                        .unwrap_or_else(|| ().into_any()),
                }
            })}
    }
    .into_any()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(file: &str, track: u16, artist: &str) -> TagRow {
        TagRow {
            file: file.into(),
            title: String::new(),
            artist: artist.into(),
            album_artist: String::new(),
            album: "Unknown Album".into(),
            genre: "Folk".into(),
            track,
            disc: 0,
            year: None,
        }
    }

    #[test]
    fn tracks_sort_by_number_and_only_agreed_fields_are_shared() {
        let rows = [
            row("a/c.flac", 0, "One"),
            row("a/ten.flac", 10, "One"),
            row("a/two.flac", 2, "Two"),
        ];
        let change = |file: &str| Change {
            file: file.into(),
            field: "Album".into(),
            old: "Unknown Album".into(),
            new: "Low Tide".into(),
        };
        let changes = [
            change("a/c.flac"),
            change("a/ten.flac"),
            change("a/two.flac"),
        ];
        let l = lines(&rows, &changes);
        let order: Vec<&str> = l.iter().map(|l| l.file.as_str()).collect();
        assert_eq!(order, ["a/two.flac", "a/ten.flac", "a/c.flac"]);
        let s = shared(&l);
        let names: Vec<&str> = s.iter().map(|f| f.0).collect();
        assert_eq!(names, ["Album", "Album artist", "Year", "Genre"]);
        assert_eq!(s[0].1.after, "Low Tide");
    }

    #[test]
    fn a_pile_of_artists_is_not_one_album_and_only_titles_and_artists_are_written() {
        let rows = [
            row("m/a.mp3", 0, ""),
            row("m/b.mp3", 0, ""),
            row("m/c.mp3", 0, ""),
        ];
        let change = |file: &str, field: &str, new: &str| Change {
            file: file.into(),
            field: field.into(),
            old: String::new(),
            new: new.into(),
        };
        let mut changes = Vec::new();
        for (file, artist) in [("m/a.mp3", "One"), ("m/b.mp3", "Two"), ("m/c.mp3", "Three")] {
            changes.push(change(file, "Artist", artist));
            changes.push(change(file, "Track", "1"));
        }
        let f = AlbumFix {
            album: tonearm_proto::tidy::TidyAlbum {
                id: "m".into(),
                artist: String::new(),
                title: "Unknown Album".into(),
                folder: "Pile/Unknown Album".into(),
                tracks: 3,
                issues: vec![Issue::Placeholder],
                lookup: tonearm_proto::tidy::Lookup::Not,
                sure: None,
            },
            version: String::new(),
            candidates: vec![FixCandidate {
                source: String::new(),
                label: String::new(),
                release: None,
                confident: false,
                changes,
            }],
            note: None,
        };
        let why = mixed(&f, &rows).unwrap();
        assert_eq!((why.artists, why.number), (3, (1, 3)));
        let skip = BTreeSet::from(["Two".to_owned()]);
        let written = mixed_changes(&f, &f.candidates[0], &rows, &skip);
        assert_eq!(written.len(), 2);
        assert!(
            written
                .iter()
                .all(|c| c.field == "Artist" && c.new != "Two")
        );
        let mut own = f.clone();
        own.album.folder = "One/Two - Three".into();
        assert_eq!(mixed(&own, &rows), None);
    }
}
