use crate::ui::{LOADING, failed, loading};
use std::collections::{BTreeMap, BTreeSet};

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::tidy::{BatchDetail as Detail, BatchInfo, Change, FieldSummary};

use super::confirm::Ask;
use super::settings::day_name;
use super::tidy::{Writes, plural, state, state_of};
use super::tidy_diff::value;
use super::tidy_names::files_table;
use crate::http;
use crate::ui::Ic;

const ORDER: [&str; 9] = [
    "Folder",
    "Album",
    "Album artist",
    "Artist",
    "Year",
    "Genre",
    "Track",
    "Disc",
    "Title",
];

fn rank(field: &str) -> usize {
    ORDER
        .iter()
        .position(|f| *f == field)
        .unwrap_or(ORDER.len())
}

fn merged(batches: &[BatchInfo]) -> Vec<FieldSummary> {
    let mut out: Vec<FieldSummary> = Vec::new();
    for s in batches.iter().flat_map(|b| &b.summary) {
        let Some(held) = out.iter_mut().find(|h| h.field == s.field) else {
            out.push(s.clone());
            continue;
        };
        held.files = held.files.saturating_add(s.files);
        if held.old != s.old {
            held.old.clear();
        }
        if held.new != s.new {
            held.new.clear();
        }
    }
    out.sort_by_key(|s| rank(&s.field));
    out
}

fn phrase(s: &FieldSummary) -> String {
    let (old, new) = (s.old.as_str(), s.new.as_str());
    let pair = !old.is_empty() && !new.is_empty();
    match s.field.as_str() {
        "Title" if pair && s.files == 1 => format!("Title {old} \u{2192} {new}"),
        "Title" => plural(s.files, "title"),
        "Track" if pair && s.files == 1 => format!("Track no. {old} \u{2192} {new}"),
        "Track" => format!("Track no. on {}", s.files),
        "Folder" if pair && old == new => plural(s.files, "file name"),
        "Folder" if !pair => format!("{} moved", plural(s.files, "file")),
        field if old.is_empty() && new.is_empty() => format!("{field} on {}", s.files),
        field if new.is_empty() => format!("{field} {old} \u{2192} \u{2014}"),
        field if old.is_empty() => format!("{field} \u{2192} {new}"),
        field => format!("{field} {old} \u{2192} {new}"),
    }
}

fn summary_line(batches: &[BatchInfo]) -> String {
    let (ids, fields): (Vec<FieldSummary>, Vec<FieldSummary>) = merged(batches)
        .into_iter()
        .partition(|s| s.field.starts_with("MusicBrainz"));
    let ids = ids
        .iter()
        .map(|s| s.files)
        .max()
        .map(|n| format!("MusicBrainz ids on {n}"));
    fields
        .iter()
        .map(phrase)
        .chain(ids)
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

#[derive(Debug, Default, PartialEq)]
struct Split {
    files: usize,
    shared: Vec<(String, String, String)>,
    rows: Vec<(String, Vec<Change>)>,
}

fn split(changes: &[Change]) -> Split {
    let files: BTreeSet<&str> = changes.iter().map(|c| c.file.as_str()).collect();
    let mut counts: BTreeMap<(&str, &str, &str), usize> = BTreeMap::new();
    for c in changes {
        *counts.entry((&c.field, &c.old, &c.new)).or_default() += 1;
    }
    let everywhere = |c: &Change| {
        counts.get(&(c.field.as_str(), c.old.as_str(), c.new.as_str())) == Some(&files.len())
    };
    let mut shared: Vec<(String, String, String)> = counts
        .iter()
        .filter(|(_, n)| **n == files.len())
        .map(|((field, old, new), _)| ((*field).to_owned(), (*old).to_owned(), (*new).to_owned()))
        .collect();
    shared.sort_by_key(|s| rank(&s.0));
    let mut per_file: BTreeMap<&str, Vec<Change>> = BTreeMap::new();
    for c in changes.iter().filter(|c| !everywhere(c)) {
        per_file.entry(&c.file).or_default().push(c.clone());
    }
    let mut rows: Vec<(String, Vec<Change>)> = per_file
        .into_iter()
        .map(|(file, mut list)| {
            list.sort_by_key(|c| (c.field != "Track", c.field != "Title", rank(&c.field)));
            (file.to_owned(), list)
        })
        .collect();
    rows.sort_by_key(|(file, list)| {
        let track = list.iter().find(|c| c.field == "Track");
        let number = track.and_then(|c| c.new.parse::<u32>().ok());
        (number.unwrap_or(u32::MAX), file.clone())
    });
    Split {
        files: files.len(),
        shared,
        rows,
    }
}

fn side(list: &[Change], after: bool) -> impl IntoView + use<> {
    list.iter()
        .map(|c| {
            let text = if after { &c.new } else { &c.old };
            let name = match c.field.as_str() {
                "Title" => String::new(),
                "Track" => "Track ".to_owned(),
                field => format!("{field} "),
            };
            view! { <span class="d-part">{name}{value(text, after, "")}</span> }
        })
        .collect_view()
}

fn tag_tables(changes: &[Change]) -> impl IntoView + use<> {
    let Split {
        files,
        shared,
        rows,
    } = split(changes);
    let head = match files {
        1 => "1 file".to_owned(),
        n => format!("All {n} files"),
    };
    let every = (!shared.is_empty()).then(|| {
        view! {
            <table class="diff d-all">
                <thead>
                    <tr><th scope="col">{head}</th><th scope="col">"Before"</th><th scope="col">"After"</th></tr>
                </thead>
                <tbody>
                    {shared
                        .into_iter()
                        .map(|(field, old, new)| {
                            view! {
                                <tr>
                                    <th scope="row">{field}</th>
                                    <td>{value(&old, false, "")}</td>
                                    <td>{value(&new, true, "")}</td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        }
    });
    let each = (!rows.is_empty()).then(|| {
        view! {
            <table class="diff d-tracks d-log">
                <thead>
                    <tr><th scope="col">"Before"</th><th scope="col">"After"</th></tr>
                </thead>
                {rows
                    .into_iter()
                    .map(|(file, list)| {
                        let name = file.rsplit('/').next().unwrap_or_default().to_owned();
                        view! {
                            <tbody>
                                <tr class="d-file">
                                    <th scope="rowgroup" colspan="2">{name}</th>
                                </tr>
                                <tr>
                                    <td>{side(&list, false)}</td>
                                    <td>{side(&list, true)}</td>
                                </tr>
                            </tbody>
                        }
                    })
                    .collect_view()}
            </table>
        }
    });
    view! { {every} {each} }
}

#[component]
pub(super) fn BatchDetail(id: u64) -> impl IntoView {
    let loaded = RwSignal::new(None::<Result<Detail, String>>);
    spawn_local(async move {
        let url = format!("/api/tidy/batch/{id}");
        let found = http::get::<Detail>(&url).await.map_err(String::from);
        loaded.try_set(Some(found));
    });
    view! {
        {move || match loaded.get() {
            None => loading(LOADING),
            Some(Err(e)) => failed(e),
            Some(Ok(d)) => {
                view! {
                    {tag_tables(&d.changes)}
                    {(!d.moves.is_empty()).then(|| files_table(d.moves))}
                }
                    .into_any()
            }
        }}
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Open {
    Run(u64),
    Batch(u64),
}

#[derive(Clone, Copy)]
struct Opened(RwSignal<Vec<Open>>);

impl Opened {
    fn has(self, what: Open) -> bool {
        self.0.with(|o| o.contains(&what))
    }

    fn toggle(self, what: Open) {
        self.0.update(|o| match o.iter().position(|x| *x == what) {
            Some(i) => {
                o.remove(i);
            }
            None => o.push(what),
        });
    }

    fn button(self, what: Open, label: &str) -> impl IntoView + use<> {
        view! {
            <button
                class="c-tog"
                type="button"
                aria-label=format!("Details: {label}")
                aria-expanded=move || self.has(what).to_string()
                on:click=move |_| self.toggle(what)
            >
                <Ic n="chevron-right"/>
            </button>
        }
    }
}

#[component]
pub(super) fn Changes(w: Writes) -> impl IntoView {
    let opened = Opened(RwSignal::new(Vec::new()));
    view! {
        {move || {
            let batches = w.work.with(|o| o.as_ref().map(|o| o.batches.clone()).unwrap_or_default());
            if batches.is_empty() {
                return view! { <p class="muted">"No change yet."</p> }.into_any();
            }
            let runs: Vec<Vec<BatchInfo>> = batches
                .chunk_by(|a, b| a.run != 0 && a.run == b.run)
                .map(<[BatchInfo]>::to_vec)
                .collect();
            view! {
                <ul class="ctbl hist" aria-label="Changes">
                    {runs.into_iter().map(|r| change(w, opened, r)).collect_view()}
                </ul>
            }
                .into_any()
        }}
    }
}

struct Entry {
    what: Open,
    label: String,
    batches: Vec<BatchInfo>,
    url: String,
    state: &'static str,
}

fn row(w: Writes, opened: Opened, entry: Entry) -> impl IntoView + use<> {
    let Entry {
        what,
        label,
        batches,
        url,
        state,
    } = entry;
    let summary = summary_line(&batches);
    let files = plural(batches.iter().map(|b| b.files).sum::<u32>(), "file");
    let when = format!("{files} \u{b7} {}", day_name(batches[0].id));
    let undo = Ask {
        text: match summary.as_str() {
            "" => format!("Undo \u{201c}{label}\u{201d}?"),
            summary => format!("Undo \u{201c}{label}\u{201d}? {summary}"),
        },
        button: "Undo",
        url,
        body: None,
    };
    view! {
        <div class="ctr">
            <div class="c-main">
                <span>{label.clone()}</span>
                {(!summary.is_empty()).then(|| view! { <small class="c-sum">{summary}</small> })}
                <small class="c-narrow">{when.clone()}</small>
                {(state != "done").then(|| view! { <small class="c-state">{state}</small> })}
            </div>
            <span class="c-meta">{when}</span>
            <div class="c-act">
                {(state != "undone").then(|| w.button("btn ghost", "Undo".into(), undo))}
            </div>
            {opened.button(what, &label)}
        </div>
    }
}

fn unfolded(opened: Opened, id: u64) -> impl IntoView {
    view! {
        <Show when=move || opened.has(Open::Batch(id))>
            <div class="c-more">
                <BatchDetail id=id/>
            </div>
        </Show>
    }
}

fn change(w: Writes, opened: Opened, batches: Vec<BatchInfo>) -> impl IntoView {
    let (run, first) = (batches[0].run, batches[0].id);
    let whole = run != 0 && batches.len() > 1;
    let entry = Entry {
        what: match whole {
            true => Open::Run(run),
            false => Open::Batch(first),
        },
        label: match run {
            0 => batches[0].label.clone(),
            _ if batches.iter().all(|b| b.albums == 0) => batches[0].label.clone(),
            _ => format!(
                "Rename of {}",
                plural(batches.iter().map(|b| b.albums).sum::<u32>(), "album")
            ),
        },
        url: match run {
            0 => format!("/api/tidy/batch/{first}/undo"),
            _ => format!("/api/tidy/run/{run}/undo"),
        },
        state: state(&batches),
        batches: batches.clone(),
    };
    let what = entry.what;
    let parts = StoredValue::new(batches);
    view! {
        <li class:open=move || opened.has(what)>
            {row(w, opened, entry)}
            {if whole {
                view! {
                    <Show when=move || opened.has(what)>
                        <ul class="c-more" aria-label="Albums">
                            {parts
                                .get_value()
                                .into_iter()
                                .map(|b| {
                                    let id = b.id;
                                    let entry = Entry {
                                        what: Open::Batch(id),
                                        label: b.label.clone(),
                                        url: format!("/api/tidy/batch/{id}/undo"),
                                        state: state_of(&b),
                                        batches: vec![b],
                                    };
                                    view! {
                                        <li class:open=move || opened.has(Open::Batch(id))>
                                            {row(w, opened, entry)}
                                            {unfolded(opened, id)}
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    </Show>
                }
                    .into_any()
            } else {
                unfolded(opened, first).into_any()
            }}
        </li>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(entries: &[(&str, &str, &str, u32)]) -> BatchInfo {
        BatchInfo {
            id: 1,
            label: String::new(),
            files: 1,
            undone: false,
            unfinished: false,
            run: 0,
            albums: 0,
            summary: entries
                .iter()
                .map(|(field, old, new, files)| FieldSummary {
                    field: (*field).to_owned(),
                    old: (*old).to_owned(),
                    new: (*new).to_owned(),
                    files: *files,
                })
                .collect(),
        }
    }

    #[test]
    fn a_summary_reads_in_a_fixed_order() {
        let one = batch(&[
            ("Title", "", "", 2),
            ("MusicBrainz track id", "", "", 2),
            ("Track", "", "", 12),
            ("Year", "", "2014", 14),
            ("MusicBrainz album id", "", "x", 14),
            ("Album", "Unknown Album", "Low Tide", 14),
        ]);
        assert_eq!(
            summary_line(&[one]),
            "Album Unknown Album \u{2192} Low Tide \u{b7} Year \u{2192} 2014 \u{b7} Track no. on 12 \u{b7} 2 titles \u{b7} MusicBrainz ids on 14"
        );
    }

    #[test]
    fn one_changed_value_is_shown_both_ways() {
        for (entry, said) in [
            (
                ("Title", "Track 01", "Lantern", 1),
                "Title Track 01 \u{2192} Lantern",
            ),
            (("Track", "2", "3", 1), "Track no. 2 \u{2192} 3"),
            (("Genre", "Pop", "", 3), "Genre Pop \u{2192} \u{2014}"),
            (("Genre", "", "", 3), "Genre on 3"),
            (("Folder", "A/b", "A/c", 9), "Folder A/b \u{2192} A/c"),
            (("Folder", "A/b", "A/b", 9), "9 file names"),
            (("Folder", "", "", 9), "9 files moved"),
        ] {
            assert_eq!(summary_line(&[batch(&[entry])]), said);
        }
    }

    #[test]
    fn the_batches_of_a_run_add_up() {
        let a = batch(&[("Folder", "A/x", "A/y", 2)]);
        let b = batch(&[("Folder", "B/x", "B/y", 3)]);
        assert_eq!(summary_line(&[a.clone(), b]), "5 files moved");
        assert_eq!(summary_line(&[a.clone(), a]), "Folder A/x \u{2192} A/y");
        let x = batch(&[("Album", "X", "New", 2)]);
        let y = batch(&[("Album", "Y", "New", 3)]);
        assert_eq!(
            summary_line(&[x, y]),
            "Album \u{2192} New",
            "differing old values are not said"
        );
    }

    fn change(file: &str, field: &str, old: &str, new: &str) -> Change {
        Change {
            file: file.to_owned(),
            field: field.to_owned(),
            old: old.to_owned(),
            new: new.to_owned(),
        }
    }

    #[test]
    fn what_every_file_shares_is_said_once_and_rows_go_by_track() {
        let changes = [
            change("A/b.flac", "Album", "Old", "New"),
            change("A/a.flac", "Album", "Old", "New"),
            change("A/a.flac", "Title", "x", "Second"),
            change("A/a.flac", "Track", "9", "2"),
            change("A/b.flac", "Track", "8", "1"),
        ];
        let split = split(&changes);
        assert_eq!(split.files, 2);
        assert_eq!(
            split.shared,
            [("Album".to_owned(), "Old".to_owned(), "New".to_owned())],
            "only what every file shares is said once"
        );
        let rows: Vec<(&str, Vec<&str>)> = split
            .rows
            .iter()
            .map(|(file, list)| {
                (
                    file.as_str(),
                    list.iter().map(|c| c.field.as_str()).collect(),
                )
            })
            .collect();
        assert_eq!(
            rows,
            [
                ("A/b.flac", vec!["Track"]),
                ("A/a.flac", vec!["Track", "Title"])
            ],
            "rows go by track"
        );
    }
}
