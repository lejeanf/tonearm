use std::collections::BTreeSet;

use leptos::ev;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use tonearm_proto::tidy::{
    AlbumFix, ApplyConfident, Blocked, Change, EditTags, FixCandidate, Lookup, MAX_EDITS, NamePlan,
    Overview, Pick, TagRow, Tags, TagsOf, Work,
};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::{Element, HtmlElement, KeyboardEvent};

use super::tidy::{Writes, bump, plural};
use super::tidy_diff::{mixed, mixed_changes};
use crate::http;

const FIELDS: [&str; 4] = ["Album", "Album artist", "Year", "Genre"];
const PER_FILE: [(&str, &str); 4] = [
    ("Title", "Title"),
    ("Artist", "Artist"),
    ("Track", "Track no."),
    ("Disc", "Disc no."),
];
const POLL_MS: i32 = 300;

#[derive(Clone, Debug, PartialEq)]
struct Field {
    name: &'static str,
    now: String,
    write: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Summary {
    name: &'static str,
    now: String,
    write: String,
}

#[derive(Clone, Debug, PartialEq)]
struct Case {
    album: String,
    version: String,
    candidate: Option<u32>,
    mixed: bool,
    rows: Vec<TagRow>,
    fields: Vec<Field>,
    per_file: Vec<Change>,
    summaries: Vec<Summary>,
}

#[derive(Debug, PartialEq)]
enum Outcome {
    Nothing,
    Apply(u32),
    Edit(Vec<Change>),
}

fn distinct(values: impl Iterator<Item = String>) -> Vec<String> {
    values.collect::<BTreeSet<_>>().into_iter().collect()
}

fn said_of(values: &[String]) -> String {
    match values {
        [] => "\u{2014}".to_owned(),
        [one] if one.is_empty() => "\u{2014}".to_owned(),
        [one] => one.clone(),
        many => format!("{} values", many.len()),
    }
}

fn commonest<'a>(values: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut counted: Vec<(&str, usize)> = Vec::new();
    for v in values {
        match counted.iter_mut().find(|c| c.0 == v) {
            Some(c) => c.1 += 1,
            None => counted.push((v, 1)),
        }
    }
    counted
        .into_iter()
        .max_by_key(|c| c.1)
        .map(|c| c.0.to_owned())
}

fn is_id(c: &Change) -> bool {
    c.field.starts_with("MusicBrainz")
}

fn chosen(candidates: &[FixCandidate]) -> Option<usize> {
    candidates
        .iter()
        .position(|c| c.changes.iter().any(|c| !is_id(c)))
}

fn summary(name: &'static str, field: &str, list: &[&Change], source: &str) -> Summary {
    let empty = list.iter().filter(|c| c.old.is_empty()).count();
    let now = match empty {
        0 => said_of(&distinct(list.iter().map(|c| c.old.clone()))),
        n if n == list.len() => "\u{2014}".to_owned(),
        n => format!("{n} of {} empty", list.len()),
    };
    let numbers: Vec<u32> = list.iter().filter_map(|c| c.new.parse().ok()).collect();
    let range = numbers.iter().min().zip(numbers.iter().max());
    let what = match (list, range) {
        ([one], _) => one.new.clone(),
        (_, Some((low, high))) if matches!(field, "Track" | "Disc") && low != high => {
            format!("{low} to {high}")
        }
        (_, Some((low, _))) if matches!(field, "Track" | "Disc") => low.to_string(),
        _ => plural(u32::try_from(list.len()).unwrap_or(u32::MAX), "file"),
    };
    Summary {
        name,
        now,
        write: format!("{what} \u{b7} {source}"),
    }
}

fn case_of(fix: &AlbumFix, rows: Vec<TagRow>) -> Case {
    let index = chosen(&fix.candidates);
    let candidate = index.and_then(|i| fix.candidates.get(i));
    let mixed_why = candidate.and_then(|_| mixed(fix, &rows));
    let is_mixed = mixed_why.is_some();
    let fields = FIELDS
        .iter()
        .map(|name| {
            let now = distinct(rows.iter().map(|r| r.value(name).unwrap_or_default()));
            let suggested = candidate.filter(|_| !is_mixed).and_then(|c| {
                commonest(
                    c.changes
                        .iter()
                        .filter(|c| c.field == *name)
                        .map(|c| c.new.as_str()),
                )
            });
            let kept = match now.as_slice() {
                [one] => one.clone(),
                _ => String::new(),
            };
            Field {
                name,
                write: suggested.unwrap_or(kept),
                now: said_of(&now),
            }
        })
        .collect();
    let per_file: Vec<Change> = match candidate {
        None => Vec::new(),
        Some(c) if is_mixed => mixed_changes(fix, c, &rows, &BTreeSet::new()),
        Some(c) => c
            .changes
            .iter()
            .filter(|c| !is_id(c) && !FIELDS.contains(&c.field.as_str()))
            .cloned()
            .collect(),
    };
    let source = candidate.map(|c| c.source.as_str()).unwrap_or_default();
    let summaries = PER_FILE
        .iter()
        .filter_map(|(field, name)| {
            let list: Vec<&Change> = per_file.iter().filter(|c| c.field == *field).collect();
            (!list.is_empty()).then(|| summary(name, field, &list, source))
        })
        .collect();
    Case {
        album: fix.album.id.clone(),
        version: fix.version.clone(),
        candidate: index.and_then(|i| u32::try_from(i).ok()),
        mixed: is_mixed,
        rows,
        fields,
        per_file,
        summaries,
    }
}

fn outcome(case: &Case, typed: &[String]) -> Outcome {
    let untouched = case
        .fields
        .iter()
        .zip(typed)
        .all(|(f, t)| f.write == t.trim());
    let mut edits = Vec::new();
    for (field, value) in case.fields.iter().zip(typed) {
        let value = value.trim();
        if value.is_empty() {
            continue;
        }
        for row in &case.rows {
            let old = row.value(field.name).unwrap_or_default();
            if old != value {
                edits.push(Change {
                    file: row.file.clone(),
                    field: field.name.to_owned(),
                    old,
                    new: value.to_owned(),
                });
            }
        }
    }
    edits.extend(case.per_file.iter().cloned());
    if edits.is_empty() {
        return Outcome::Nothing;
    }
    match case.candidate {
        Some(i) if untouched && !case.mixed => Outcome::Apply(i),
        _ => {
            edits.truncate(MAX_EDITS);
            Outcome::Edit(edits)
        }
    }
}

fn hopeless(reason: &str) -> bool {
    reason.starts_with("a CUE sheet") || reason.starts_with("two files")
}

fn spelled(reason: &str) -> bool {
    reason == "artist spelled several ways"
}

async fn pause() {
    let wait = js_sys::Promise::new(&mut |done, _| {
        let _ = window().set_timeout_with_callback_and_timeout_and_arguments_0(&done, POLL_MS);
    });
    let _ = JsFuture::from(wait).await;
}

async fn written(w: Writes, url: &str, body: &Value) -> Result<(), String> {
    w.asked.try_set(true);
    if let Err(e) = http::post(url, body).await {
        w.asked.try_set(false);
        return Err(e.text);
    }
    loop {
        pause().await;
        let work = http::get::<Work>("/api/tidy/work").await;
        let work = match work {
            Ok(work) if work.status.running => continue,
            work => work,
        };
        w.asked.try_set(false);
        bump(w.poll);
        return match work {
            Ok(work) => work.status.failed.into_iter().next().map_or(Ok(()), Err),
            Err(e) => Err(e.text),
        };
    }
}

async fn load(album: &str) -> Result<Case, String> {
    let url = format!("/api/tidy/album/{}", http::seg(album));
    let fix = loop {
        let fix = http::get::<AlbumFix>(&url).await.map_err(String::from)?;
        if fix.album.lookup != Lookup::Searching {
            break fix;
        }
        pause().await;
    };
    let files = TagsOf {
        files: fix.files.clone(),
    };
    let tags = http::post_for::<_, Tags>("/api/tidy/tags", &files)
        .await
        .map_err(String::from)?;
    Ok(case_of(&fix, tags.rows))
}

#[derive(Clone, Copy, PartialEq)]
enum Done {
    No,
    Written,
    Skipped,
}

#[derive(Clone, PartialEq)]
enum Stage {
    Loading,
    Confirm(ApplyConfident),
    Walk,
    Failed(String),
}

#[derive(Clone, Copy)]
struct Walk {
    w: Writes,
    tab: RwSignal<usize>,
    stage: RwSignal<Stage>,
    cases: RwSignal<Vec<Blocked>>,
    done: RwSignal<Vec<Done>>,
    at: RwSignal<usize>,
    certain: RwSignal<usize>,
    online: RwSignal<bool>,
    writing: RwSignal<bool>,
    problem: RwSignal<Option<String>>,
}

impl Walk {
    fn leave(self) {
        self.w.walking.try_set(false);
    }

    fn go(self, to: usize) {
        self.problem.try_set(None);
        self.at.try_set(to);
    }

    fn mark(self, how: Done) {
        let i = self.at.get_untracked();
        self.done.try_update(|d| {
            if let Some(slot) = d.get_mut(i)
                && *slot != Done::Written
            {
                *slot = how;
            }
        });
        self.go(i + 1);
    }

    fn back(self) {
        let i = self.at.get_untracked();
        if i > 0 {
            self.go(i - 1);
        }
    }

    async fn plan(self) {
        match http::get::<NamePlan>("/api/tidy/names").await {
            Ok(plan) => {
                self.done.try_set(vec![Done::No; plan.blocked_items.len()]);
                self.cases.try_set(plan.blocked_items);
                self.stage.try_set(Stage::Walk);
            }
            Err(e) => {
                self.stage.try_set(Stage::Failed(e.text));
            }
        }
    }

    fn start(self) {
        spawn_local(async move {
            let overview = http::get::<Overview>("/api/tidy").await;
            let overview = match overview {
                Ok(o) => o,
                Err(e) => {
                    self.stage.try_set(Stage::Failed(e.text));
                    return;
                }
            };
            self.online.try_set(overview.online);
            let albums: Vec<Pick> = overview
                .albums
                .iter()
                .filter_map(|a| {
                    a.sure.as_ref().map(|s| Pick {
                        id: a.id.clone(),
                        version: s.version,
                    })
                })
                .collect();
            if albums.is_empty() {
                self.plan().await;
            } else {
                self.stage
                    .try_set(Stage::Confirm(ApplyConfident { albums }));
            }
        });
    }

    fn write_certain(self, picks: ApplyConfident) {
        let n = picks.albums.len();
        self.writing.set(true);
        self.problem.set(None);
        spawn_local(async move {
            let body = json!(picks);
            match written(self.w, "/api/tidy/apply-confident", &body).await {
                Ok(()) => {
                    self.certain.try_set(n);
                    self.plan().await;
                }
                Err(e) => {
                    self.problem.try_set(Some(e));
                }
            }
            self.writing.try_set(false);
        });
    }
}

fn confirm(walk: Walk, picks: ApplyConfident) -> impl IntoView {
    let n = u32::try_from(picks.albums.len()).unwrap_or(u32::MAX);
    let picks = StoredValue::new(picks);
    view! {
        <div class="fixstep">
            <p>
                {format!(
                    "Write the certain fixes of {} first, then go through the rest one folder at a time? It can be undone.",
                    plural(n, "album"),
                )}
            </p>
            {move || walk.problem.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
            <div class="btns fx-acts">
                <button
                    class="btn"
                    type="button"
                    disabled=move || walk.writing.get() || !walk.w.open()
                    on:click=move |_| walk.write_certain(picks.get_value())
                >
                    {move || if walk.writing.get() { "Writing\u{2026}" } else { "Write tags" }}
                </button>
                <button class="btn ghost" type="button" on:click=move |_| walk.leave()>"Cancel"</button>
            </div>
        </div>
    }
}

fn end(walk: Walk) -> impl IntoView {
    let count = move |what: Done| walk.done.with(|d| d.iter().filter(|x| **x == what).count());
    view! {
        <div class="fixstep">
            <p role="status">
                {move || {
                    format!(
                        "{} written \u{b7} {} skipped \u{b7} {} left",
                        count(Done::Written),
                        count(Done::Skipped),
                        count(Done::No),
                    )
                }}
            </p>
            <div class="btns fx-acts">
                <button class="btn" type="button" on:click=move |_| walk.leave()>"Done"</button>
            </div>
        </div>
    }
}

fn head(walk: Walk, i: usize, b: &Blocked) -> impl IntoView + use<> {
    let total = walk.cases.with_untracked(Vec::len);
    let certain = walk.certain.get_untracked();
    let note = (certain > 0).then(|| {
        let first = plural(u32::try_from(certain).unwrap_or(u32::MAX), "certain folder");
        let was = if certain == 1 { "was" } else { "were" };
        let need = if total == 1 { "needs" } else { "need" };
        format!("{first} {was} written first. {total} {need} you.")
    });
    let sub = format!("{} \u{b7} {} left alone", b.reason, plural(b.files, "file"));
    view! {
        <div class="sect-h">
            <h2>{b.folder.clone()}<small class="fx-why">{sub}</small></h2>
            <span class="fx-count">{format!("{} of {total}", i + 1)}</span>
        </div>
        <div class="fx-bar" aria-hidden="true">
            {move || {
                walk.done
                    .get()
                    .into_iter()
                    .enumerate()
                    .map(|(j, d)| {
                        let class = match d {
                            _ if j == i => "now",
                            Done::Written => "written",
                            Done::Skipped => "skipped",
                            Done::No => "",
                        };
                        view! { <i class=class></i> }
                    })
                    .collect_view()
            }}
        </div>
        {note.map(|n| view! { <p class="c-note">{n}</p> })}
    }
}

fn step(walk: Walk, i: usize, blocked: Blocked) -> impl IntoView {
    let id = StoredValue::new(blocked.id.clone());
    let unsolvable = hopeless(&blocked.reason);
    let artists = spelled(&blocked.reason);
    let tags = !unsolvable && !artists;
    let was_written = walk
        .done
        .with_untracked(|d| d.get(i) == Some(&Done::Written));
    let editable = tags && !was_written;
    let case = RwSignal::new(None::<Result<Case, String>>);
    let typed = [(); FIELDS.len()].map(|()| RwSignal::new(String::new()));
    let looking = RwSignal::new(false);
    let show = move |found: Result<Case, String>| {
        if let Ok(c) = &found {
            for (input, field) in typed.iter().zip(&c.fields) {
                input.try_set(field.write.clone());
            }
        }
        case.try_set(Some(found));
    };
    if editable {
        spawn_local(async move { show(load(&id.get_value()).await) });
    }
    let values = move || typed.map(|s| s.get()).to_vec();
    let pending = Memo::new(move |_| {
        let values = values();
        case.with(|c| match c {
            Some(Ok(c)) => outcome(c, &values),
            _ => Outcome::Nothing,
        }) != Outcome::Nothing
    });
    let ready = move || pending.get() && !walk.writing.get() && walk.w.open();
    let write = move || {
        if !untrack(ready) {
            return;
        }
        let Some(Ok(c)) = case.get_untracked() else {
            return;
        };
        let values = untrack(values);
        let (url, body) = match outcome(&c, &values) {
            Outcome::Nothing => return,
            Outcome::Apply(candidate) => (
                format!("/api/tidy/album/{}/apply", http::seg(&c.album)),
                json!({ "version": c.version, "candidate": candidate }),
            ),
            Outcome::Edit(changes) => ("/api/tidy/edit".to_owned(), json!(EditTags { changes })),
        };
        walk.writing.set(true);
        walk.problem.set(None);
        spawn_local(async move {
            let done = written(walk.w, &url, &body).await;
            walk.writing.try_set(false);
            match done {
                Ok(()) => walk.mark(Done::Written),
                Err(e) => {
                    walk.problem.try_set(Some(e));
                }
            }
        });
    };
    let skip = move || {
        if !walk.writing.get_untracked() {
            walk.mark(Done::Skipped);
        }
    };
    let back = move || {
        if !walk.writing.get_untracked() {
            walk.back();
        }
    };
    let can_look_up = move || editable && walk.online.get();
    let look_up = move || {
        if !untrack(can_look_up) || looking.get_untracked() || walk.writing.get_untracked() {
            return;
        }
        looking.set(true);
        walk.problem.set(None);
        spawn_local(async move {
            let id = id.get_value();
            let url = format!("/api/tidy/album/{}/search", http::seg(&id));
            match http::post_empty(&url).await {
                Ok(_) => show(load(&id).await),
                Err(e) => {
                    walk.problem.try_set(Some(e.text));
                }
            }
            looking.try_set(false);
        });
    };
    let first = NodeRef::<leptos::html::Input>::new();
    let keys = window_event_listener(ev::keydown, move |e: KeyboardEvent| {
        if e.ctrl_key() || e.alt_key() || e.meta_key() || e.is_composing() || e.repeat() {
            return;
        }
        let target = e.target().and_then(|t| t.dyn_into::<Element>().ok());
        let within = |what: &str| {
            target
                .as_ref()
                .is_some_and(|el| el.closest(what).ok().flatten().is_some())
        };
        if within("dialog") {
            return;
        }
        let typing = within("input,textarea,select");
        let key = e.key();
        match key.as_str() {
            "Escape" if typing => {
                if let Some(Ok(el)) = target.map(Element::dyn_into::<HtmlElement>) {
                    let _ = el.blur();
                }
            }
            "Escape" => walk.leave(),
            "Enter" if !within("button,a,summary") => write(),
            _ if typing => return,
            "ArrowRight" | "s" | "S" => skip(),
            "ArrowLeft" => back(),
            "l" | "L" => look_up(),
            "e" | "E" => {
                if let Some(input) = first.get_untracked() {
                    let _ = input.focus();
                }
            }
            _ => return,
        }
        e.prevent_default();
    });
    on_cleanup(move || keys.remove());

    let table = move || match case.get() {
        None => view! { <p class="c-note" role="status">"Loading\u{2026}"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Some(Ok(c)) => {
            let fields = c
                .fields
                .iter()
                .zip(typed)
                .enumerate()
                .map(|(n, (f, input))| {
                    let node = if n == 0 { first } else { NodeRef::new() };
                    view! {
                        <tr>
                            <th scope="row">{f.name}</th>
                            <td>{f.now.clone()}</td>
                            <td>
                                <input
                                    class="inp"
                                    node_ref=node
                                    aria-label=f.name
                                    prop:value=move || input.get()
                                    disabled=move || walk.writing.get()
                                    on:input=move |e| input.set(event_target_value(&e))
                                />
                            </td>
                        </tr>
                    }
                })
                .collect_view();
            let summaries = c
                .summaries
                .iter()
                .map(|s| {
                    view! {
                        <tr>
                            <th scope="row">{s.name}</th>
                            <td>{s.now.clone()}</td>
                            <td>{s.write.clone()}</td>
                        </tr>
                    }
                })
                .collect_view();
            view! {
                {c.mixed
                    .then(|| {
                        view! {
                            <p class="c-note">
                                "This folder does not look like one album, so no album name is suggested."
                            </p>
                        }
                    })}
                <table class="fx-tags" aria-label="Tags">
                    <thead>
                        <tr><th scope="col">"Tag"</th><th scope="col">"Now"</th><th scope="col">"Write"</th></tr>
                    </thead>
                    <tbody>{fields}{summaries}</tbody>
                </table>
            }
            .into_any()
        }
    };

    view! {
        <div class="fixstep">
            {head(walk, i, &blocked)}
            {if was_written {
                view! { <p class="ok-msg" role="status">"Written."</p> }.into_any()
            } else if unsolvable {
                view! { <p class="c-note">"Tags cannot solve this one."</p> }.into_any()
            } else if artists {
                view! {
                    <p class="c-note">
                        <button class="link" type="button" on:click=move |_| walk.tab.set(1)>
                            "Merge the spellings on the Artists tab"
                        </button>
                    </p>
                }
                    .into_any()
            } else {
                table.into_any()
            }}
            {move || walk.problem.get().map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
            <div class="btns wrap fx-acts">
                {editable
                    .then(|| {
                        view! {
                            <button class="btn" type="button" disabled=move || !ready() on:click=move |_| write()>
                                {move || if walk.writing.get() { "Writing\u{2026}" } else { "Write and next" }}
                            </button>
                        }
                    })}
                <button class="btn ghost" type="button" disabled=move || walk.writing.get() on:click=move |_| skip()>
                    {if was_written { "Next" } else { "Skip" }}
                </button>
                {move || {
                    can_look_up()
                        .then(|| {
                            view! {
                                <button
                                    class="btn ghost"
                                    type="button"
                                    disabled=move || looking.get() || walk.writing.get()
                                    on:click=move |_| look_up()
                                >
                                    {move || if looking.get() { "Looking up\u{2026}" } else { "Look up" }}
                                </button>
                            }
                        })
                }}
                <button
                    class="btn ghost fx-back"
                    type="button"
                    disabled=move || walk.writing.get() || walk.at.get() == 0
                    on:click=move |_| back()
                >
                    "Back"
                </button>
            </div>
            <p class="fx-keys">
                <kbd>"Enter"</kbd>" write and next "<kbd>"S"</kbd>" or "<kbd>"\u{2192}"</kbd>" skip "
                <kbd>"\u{2190}"</kbd>" back "<kbd>"L"</kbd>" look up "<kbd>"E"</kbd>" edit "
                <kbd>"Esc"</kbd>" leave"
            </p>
        </div>
    }
}

#[component]
pub(super) fn FixAll(w: Writes, tab: RwSignal<usize>) -> impl IntoView {
    let walk = Walk {
        w,
        tab,
        stage: RwSignal::new(Stage::Loading),
        cases: RwSignal::new(Vec::new()),
        done: RwSignal::new(Vec::new()),
        at: RwSignal::new(0),
        certain: RwSignal::new(0),
        online: RwSignal::new(false),
        writing: RwSignal::new(false),
        problem: RwSignal::new(None),
    };
    walk.start();
    view! {
        <section aria-label="Fix all tags">
            {move || match walk.stage.get() {
                Stage::Loading => view! { <p class="muted" role="status">"Reading the tags\u{2026}"</p> }.into_any(),
                Stage::Failed(e) => {
                    view! {
                        <p class="err-msg" role="alert">{e}</p>
                        <button class="btn ghost" type="button" on:click=move |_| walk.leave()>"Back"</button>
                    }
                        .into_any()
                }
                Stage::Confirm(picks) => confirm(walk, picks).into_any(),
                Stage::Walk => {
                    let i = walk.at.get();
                    match walk.cases.with(|c| c.get(i).cloned()) {
                        Some(b) => step(walk, i, b).into_any(),
                        None => end(walk).into_any(),
                    }
                }
            }}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(file: &str, album: &str, genre: &str) -> TagRow {
        TagRow {
            file: file.into(),
            title: "T".into(),
            artist: "A".into(),
            album_artist: "A".into(),
            album: album.into(),
            genre: genre.into(),
            track: 0,
            disc: 0,
            year: None,
        }
    }

    fn change(file: &str, field: &str, old: &str, new: &str) -> Change {
        Change {
            file: file.into(),
            field: field.into(),
            old: old.into(),
            new: new.into(),
        }
    }

    fn case(candidate: Option<u32>, per_file: Vec<Change>) -> Case {
        Case {
            album: "id".into(),
            version: "v".into(),
            candidate,
            mixed: false,
            rows: vec![row("a/1", "", "Folk"), row("a/2", "Old", "Folk")],
            fields: vec![
                Field {
                    name: "Album",
                    now: "2 values".into(),
                    write: "New".into(),
                },
                Field {
                    name: "Genre",
                    now: "Folk".into(),
                    write: "Folk".into(),
                },
            ],
            per_file,
            summaries: Vec::new(),
        }
    }

    fn typed(album: &str, genre: &str) -> [String; 2] {
        [album.to_owned(), genre.to_owned()]
    }

    #[test]
    fn an_untouched_suggestion_is_applied_as_it_came() {
        let c = case(Some(1), vec![change("a/1", "Track", "", "1")]);
        assert_eq!(outcome(&c, &typed("New", "Folk")), Outcome::Apply(1));
    }

    #[test]
    fn an_edited_value_goes_to_every_file_that_differs() {
        let c = case(Some(1), vec![change("a/1", "Track", "", "1")]);
        assert_eq!(
            outcome(&c, &typed(" Mine ", "Folk")),
            Outcome::Edit(vec![
                change("a/1", "Album", "", "Mine"),
                change("a/2", "Album", "Old", "Mine"),
                change("a/1", "Track", "", "1"),
            ]),
            "a typed value reaches every file that differs"
        );
    }

    #[test]
    fn an_empty_input_leaves_the_tag_alone() {
        let c = case(None, Vec::new());
        assert_eq!(
            outcome(&c, &typed("", "")),
            Outcome::Nothing,
            "an empty input leaves the tag alone"
        );
    }

    #[test]
    fn a_mixed_folder_is_never_applied_whole() {
        let mut c = case(Some(0), vec![change("a/1", "Title", "x", "y")]);
        c.mixed = true;
        c.fields[0].write = String::new();
        assert_eq!(
            outcome(&c, &typed("", "Folk")),
            Outcome::Edit(vec![change("a/1", "Title", "x", "y")]),
            "a mixed folder is never applied whole"
        );
    }

    #[test]
    fn per_file_changes_read_as_one_line() {
        let list = [
            change("a", "Track", "", "1"),
            change("b", "Track", "", "12"),
        ];
        let s = summary(
            "Track no.",
            "Track",
            &list.iter().collect::<Vec<_>>(),
            "File and folder names",
        );
        assert_eq!(s.now, "\u{2014}");
        assert_eq!(s.write, "1 to 12 \u{b7} File and folder names");
    }
}
