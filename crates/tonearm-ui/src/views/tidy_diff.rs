//! An album unfolded in Tags & names: the sources to choose from, then Before | After.

use leptos::prelude::*;
use tonearm_proto::tidy::{AlbumFix, Change, FixCandidate, TagRow, plural};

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
                            f.candidates
                                .get(chosen.get())
                                .map(|c| comparison(f, c, &rows, all).into_any())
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
}
