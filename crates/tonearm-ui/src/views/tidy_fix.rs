use std::collections::BTreeMap;

use crate::ui::{LOADING, failed, loading};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::tidy::{
    AlbumFix, ApplyConfident, ApplyFix, Blocked, Lookup, NamePlan, Overview, Pick, Tags, TagsOf,
};

use super::tidy::{Writes, plural};
use super::tidy_case::{Case, SHARED, Shown, Start};
use super::tidy_queue::{POLL_MS, pause, queue, written};
use super::walk::{self, Steps, WalkKey, walk_keys};
use crate::http;
use crate::ui::store;

const TRACKS_SHOWN: usize = 12;

#[derive(Clone, Debug, PartialEq)]
pub(super) struct Stop {
    pub id: String,
    pub title: String,
    pub why: String,
}

impl From<Blocked> for Stop {
    fn from(b: Blocked) -> Self {
        let left = plural(b.files, "file");
        Self {
            id: b.id,
            title: b.folder,
            why: format!("{} \u{b7} {left} left alone", b.reason),
        }
    }
}

fn hopeless(why: &str) -> bool {
    why.starts_with("a CUE sheet") || why.starts_with("two files")
}

fn spelled(why: &str) -> bool {
    why.starts_with("artist spelled several ways")
}

async fn load(album: &str) -> Result<Case, String> {
    let url = format!("/api/tidy/album/{}", http::seg(album));
    let fix = loop {
        let fix = http::get::<AlbumFix>(&url).await.map_err(String::from)?;
        if fix.album.lookup != Lookup::Searching {
            break fix;
        }
        pause(POLL_MS).await;
    };
    let files = TagsOf {
        files: fix.files.clone(),
    };
    let tags = http::post_for::<_, Tags>("/api/tidy/tags", &files)
        .await
        .map_err(String::from)?;
    Ok(Case::new(&fix, tags.rows))
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Done {
    No,
    Queued,
    Written,
    Skipped,
    Failed,
}

fn colour(d: Done) -> &'static str {
    match d {
        Done::Queued | Done::Written => "written",
        Done::Skipped => "skipped",
        Done::Failed => "failed",
        Done::No => "",
    }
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
    leave: Callback<()>,
    artists: Callback<()>,
    stage: RwSignal<Stage>,
    stops: RwSignal<Vec<Stop>>,
    steps: Steps<Done>,
    refused: RwSignal<BTreeMap<usize, String>>,
    certain: RwSignal<usize>,
    online: RwSignal<bool>,
}

fn after(now: Done, how: Done) -> Done {
    if matches!(now, Done::Written | Done::Queued) {
        now
    } else {
        how
    }
}

impl Walk {
    fn new(w: Writes, leave: Callback<()>, artists: Callback<()>) -> Self {
        Self {
            w,
            leave,
            artists,
            stage: RwSignal::new(Stage::Loading),
            stops: RwSignal::new(Vec::new()),
            steps: Steps::new(Vec::new()),
            refused: RwSignal::new(BTreeMap::new()),
            certain: RwSignal::new(0),
            online: RwSignal::new(false),
        }
    }

    fn leave(self) {
        self.leave.run(());
    }

    fn take(self, stops: Vec<Stop>, at: usize) {
        self.steps.done.try_set(vec![Done::No; stops.len()]);
        self.stops.try_set(stops);
        self.steps.at.try_set(at);
        self.stage.try_set(Stage::Walk);
    }

    async fn plan(self) {
        match http::get::<NamePlan>("/api/tidy/names").await {
            Ok(plan) => self.take(plan.blocked_items.into_iter().map(Stop::from).collect(), 0),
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
        self.steps.writing.set(true);
        self.steps.problem.set(None);
        spawn_local(async move {
            let body = json!(picks);
            match written(self.w, "/api/tidy/apply-confident", &body).await {
                Ok(()) => {
                    self.certain.try_set(n);
                    self.plan().await;
                }
                Err(e) => {
                    self.steps.problem.try_set(Some(e));
                }
            }
            self.steps.writing.try_set(false);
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
            {move || walk.steps.problem.get().map(failed)}
            <div class="btns fx-acts">
                {move || {
                    if walk.steps.writing.get() {
                        view! { <p class="grow" role="status">"Writing\u{2026}"</p> }.into_any()
                    } else {
                        view! {
                            <button class="btn" type="button" on:click=move |_| walk.write_certain(picks.get_value())>
                                "Write tags"
                            </button>
                        }
                            .into_any()
                    }
                }}
                <button class="btn ghost" type="button" on:click=move |_| walk.leave()>"Cancel"</button>
            </div>
        </div>
    }
}

fn tally(done: &[Done]) -> String {
    let count = |what: Done| done.iter().filter(|d| **d == what).count();
    let mut out = vec![
        format!("{} written", count(Done::Written)),
        format!("{} skipped", count(Done::Skipped)),
        format!("{} left", count(Done::No)),
    ];
    for (n, words) in [
        (count(Done::Queued), "being written"),
        (count(Done::Failed), "not written"),
    ] {
        if n > 0 {
            out.insert(1, format!("{n} {words}"));
        }
    }
    out.join(" \u{b7} ")
}

fn refused(walk: Walk) -> impl IntoView {
    move || {
        let list = walk.refused.get();
        let at = walk.steps.at.get();
        let rows = list
            .into_iter()
            .filter(|(i, _)| *i != at)
            .filter(|(i, _)| walk.steps.done.with(|d| d.get(*i) == Some(&Done::Failed)))
            .map(|(i, why)| {
                let title = walk
                    .stops
                    .with(|s| s.get(i).map(|s| s.title.clone()))
                    .unwrap_or_default();
                let label = format!("Go back to {title}");
                view! {
                    <li>
                        <span>{format!("{title} was not written: {why}")}</span>
                        <button class="link" type="button" aria-label=label on:click=move |_| walk.steps.go(i)>
                            "Go back"
                        </button>
                    </li>
                }
            })
            .collect_view();
        (!rows.is_empty())
            .then(|| view! { <div role="alert"><ul class="fx-refused">{rows}</ul></div> })
    }
}

fn end(walk: Walk) -> impl IntoView {
    view! {
        {walk::end(move || walk.steps.done.with(|d| tally(d)), None, move || walk.leave())}
        {refused(walk)}
    }
}

fn head(walk: Walk, i: usize, stop: &Stop) -> impl IntoView + use<> {
    let total = walk.stops.with_untracked(Vec::len);
    let certain = walk.certain.get_untracked();
    let note = (certain > 0).then(|| {
        let first = plural(certain, "certain folder");
        let was = if certain == 1 { "was" } else { "were" };
        let need = if total == 1 { "needs" } else { "need" };
        format!("{first} {was} written first. {total} {need} you.")
    });
    let waiting = move || {
        let n = walk.steps.count(Done::Queued);
        (n > 0).then(|| format!("Writing {} \u{b7} ", plural(n, "album")))
    };
    view! {
        <div class="sect-h">
            <h2>{stop.title.clone()}<small class="fx-why">{stop.why.clone()}</small></h2>
            <span class="fx-count" role="status">{waiting}{format!("{} of {total}", i + 1)}</span>
        </div>
        {walk.steps.bar(i, colour)}
        {note.map(|n| view! { <p class="c-note">{n}</p> })}
    }
}

#[derive(Clone)]
struct Form {
    case: Case,
    choice: Option<usize>,
    start: Start,
    shared: Vec<RwSignal<String>>,
    tracks: Vec<Vec<RwSignal<String>>>,
}

impl Form {
    fn new(case: Case, choice: Option<usize>) -> Self {
        let start = case.start(choice);
        let typed = |s: &Shown| RwSignal::new(s.value.clone());
        Self {
            shared: start.shared.iter().map(typed).collect(),
            tracks: start
                .tracks
                .iter()
                .map(|t| t.iter().map(typed).collect())
                .collect(),
            case,
            choice,
            start,
        }
    }

    fn edits(&self) -> Vec<tonearm_proto::tidy::Change> {
        let shared: Vec<String> = self.shared.iter().map(|s| s.get()).collect();
        let tracks: Vec<Vec<String>> = self
            .tracks
            .iter()
            .map(|t| t.iter().map(|s| s.get()).collect())
            .collect();
        self.case.edits(self.choice, &shared, &tracks)
    }
}

fn rewritten(
    shown: &Shown,
    typed: RwSignal<String>,
    kept_when_empty: bool,
) -> impl Fn() -> bool + Clone + Send + Sync + use<> {
    let (now, value, differs) = (shown.now.clone(), shown.value.clone(), shown.differs);
    move || {
        let typed = typed.get();
        match typed.trim() {
            "" => !(kept_when_empty || differs || now.is_empty() || value != now),
            typed => typed != now,
        }
    }
}

fn input(
    typed: RwSignal<String>,
    class: &'static str,
    label: String,
    hint: String,
    changed: impl Fn() -> bool + Clone + Send + Sync + 'static,
) -> impl IntoView {
    let marked = changed.clone();
    view! {
        <span class=format!("fx-in {class}") class:changed=changed>
            <input
                class="inp"
                type="text"
                autocomplete="off"
                aria-label=label
                placeholder=hint
                prop:value=move || typed.get()
                on:input=move |e| typed.set(event_target_value(&e))
            />
            {move || marked().then(|| view! { <b aria-hidden="true">"After"</b> })}
        </span>
    }
}

fn before(
    text: impl Fn() -> String + Send + Sync + 'static,
    changed: impl Fn() -> bool + Send + Sync + 'static,
) -> impl IntoView {
    view! {
        <small class="fx-was" class:same=move || !changed()>
            <b>"Before"</b>
            <span>{text}</span>
        </small>
    }
}

fn stays(shown: &Shown, empty: &str) -> String {
    match (shown.now.as_str(), shown.value != shown.now) {
        ("", _) | (_, false) => empty.to_owned(),
        (now, true) => format!("stays {now}"),
    }
}

fn fields(form: &Form) -> impl IntoView + use<> {
    let shared = SHARED
        .iter()
        .zip(&form.start.shared)
        .zip(&form.shared)
        .map(|((name, shown), typed)| {
            let hint = if shown.differs {
                "differs, see the tracks".to_owned()
            } else {
                stays(shown, "empty")
            };
            let changed = rewritten(shown, *typed, false);
            let was = match shown.was.as_str() {
                "" => "empty".to_owned(),
                now => now.to_owned(),
            };
            view! {
                <label class="fx-row">
                    <span class="fx-name">{*name}</span>
                    {before(move || was.clone(), changed.clone())}
                    {input(*typed, "fx-new", (*name).to_owned(), hint, changed)}
                </label>
            }
        })
        .collect_view();
    view! {
        <div class="fx-form">
            <p class="fx-row fx-head" aria-hidden="true">
                <span class="fx-was">"Before"</span>
                <span class="fx-new">"After"</span>
            </p>
            {shared}
        </div>
    }
}

fn track_list(form: &Form) -> impl IntoView + use<> {
    let all = RwSignal::new(false);
    let artists = form.start.shared.get(2).is_some_and(|s| s.differs);
    let n = form.tracks.len();
    let form = StoredValue::new(form.clone());
    let row = move |j: usize| {
        form.with_value(|f| {
            let (shown, typed) = (&f.start.tracks[j], &f.tracks[j]);
            let file = f.case.rows[j].file.rsplit('/').next().unwrap_or_default();
            let or = |k: usize, none: String| match shown[k].was.as_str() {
                "" => none,
                now => now.to_owned(),
            };
            let changed = |k: usize| rewritten(&shown[k], typed[k], k == 1);
            let (number, title, artist) = (changed(0), changed(1), changed(2));
            let was_number = or(0, "no number".to_owned());
            let mut rest = or(1, format!("no title, {file}"));
            if artists {
                rest = format!("{rest} \u{b7} {}", or(2, "no artist".to_owned()));
            }
            let renumbered = number.clone();
            let was = move || match renumbered() {
                true => format!("{was_number} \u{b7} {rest}"),
                false => rest.clone(),
            };
            let any = [number.clone(), title.clone()];
            let new_artist = artist.clone();
            let any = move || any.iter().any(|c| c()) || (artists && new_artist());
            let at = j + 1;
            let hint = |k: usize, empty: &str| stays(&shown[k], empty);
            view! {
                <li class="fx-row">
                    {input(typed[0], "te-no", format!("Number of track {at}"), "#".to_owned(), number)}
                    {before(was, any)}
                    {input(typed[1], "fx-new", format!("Title of track {at}"), hint(1, "Title"), title)}
                    {artists.then(|| input(typed[2], "te-artist", format!("Artist of track {at}"), hint(2, "Artist"), artist))}
                </li>
            }
        })
    };
    view! {
        <ol class="fx-tracks" aria-label="Tracks">
            {move || {
                let take = if all.get() || n <= TRACKS_SHOWN + 1 { n } else { TRACKS_SHOWN };
                (0..take).map(row).collect_view()
            }}
        </ol>
        {(n > TRACKS_SHOWN + 1)
            .then(|| {
                view! {
                    <button class="more" type="button" aria-expanded=move || all.get().to_string() on:click=move |_| all.update(|a| *a = !*a)>
                        {move || if all.get() { "Show fewer tracks".to_owned() } else { format!("Show all {n} tracks") }}
                    </button>
                }
            })}
    }
}

fn step(walk: Walk, i: usize, stop: Stop, state: Done) -> impl IntoView {
    let st = store();
    let id = StoredValue::new(stop.id.clone());
    let title = StoredValue::new(stop.title.clone());
    let unsolvable = hopeless(&stop.why);
    let artists = spelled(&stop.why);
    let sent = matches!(state, Done::Written | Done::Queued);
    let editable = !unsolvable && !artists && !sent;
    let form = RwSignal::new(None::<Result<Form, String>>);
    let looking = RwSignal::new(false);
    let owner = StoredValue::new(Owner::current().unwrap_or_default());
    let build = move |case: Case, choice: Option<usize>| {
        owner.try_with_value(|o| o.with(|| Form::new(case, choice)))
    };
    let show = move |found: Result<Case, String>| {
        let found = found.map(|case| {
            let first = case.best();
            build(case, first)
        });
        form.try_set(found.transpose());
    };
    if editable {
        spawn_local(async move { show(load(&id.get_value()).await) });
    }
    let pending = Memo::new(move |_| {
        form.with(|f| match f {
            Some(Ok(f)) => {
                let edits = f.edits();
                f.case.writes(f.choice, &edits)
            }
            _ => Default::default(),
        })
    });
    let ready = Memo::new(move |_| pending.get().files > 0 && walk.w.writable());
    let write = move || {
        if !ready.get_untracked() {
            return;
        }
        let Some(Ok(f)) = form.get_untracked() else {
            return;
        };
        let (candidate, edits) = f.case.send(f.choice, untrack(|| f.edits()));
        let body = ApplyFix {
            version: f.case.version.clone(),
            candidate,
            edits,
        };
        walk.refused.update(|r| {
            r.remove(&i);
        });
        walk.steps.mark(|_| Done::Queued);
        let url = format!("/api/tidy/album/{}/apply", http::seg(&f.case.album));
        let title = title.get_value();
        queue(walk.w, url, json!(body), move |done| {
            let how = if done.is_ok() {
                Done::Written
            } else {
                Done::Failed
            };
            let there = walk.steps.done.try_update(|d| {
                if let Some(slot) = d.get_mut(i) {
                    *slot = how;
                }
            });
            if let Err(why) = done {
                if there.is_none() {
                    st.flash(&format!("{title} was not written: {why}"));
                }
                walk.refused.try_update(|r| r.insert(i, why));
            }
        });
    };
    let skip = move || walk.steps.mark(|now| after(now, Done::Skipped));
    let back = move || walk.steps.back();
    let look_up = move || {
        if !editable || !walk.online.get_untracked() || looking.get_untracked() {
            return;
        }
        looking.set(true);
        walk.steps.problem.set(None);
        spawn_local(async move {
            let id = id.get_value();
            let url = format!("/api/tidy/album/{}/search", http::seg(&id));
            match http::post_empty(&url).await {
                Ok(_) => show(load(&id).await),
                Err(e) => {
                    walk.steps.problem.try_set(Some(e.text));
                }
            }
            looking.try_set(false);
        });
    };
    walk_keys(move |key, typing| {
        match key {
            WalkKey::Leave => walk.leave(),
            WalkKey::Write => write(),
            _ if typing => return false,
            WalkKey::Skip => skip(),
            WalkKey::Back => back(),
            WalkKey::Other(key) => match key.as_str() {
                "l" | "L" => look_up(),
                "e" | "E" => {
                    let first = document().query_selector(".fx-form input").ok().flatten();
                    if let Some(input) = first {
                        use wasm_bindgen::JsCast;
                        let _ = input.unchecked_into::<web_sys::HtmlElement>().focus();
                    }
                }
                _ => return false,
            },
        }
        true
    });

    let pick = move |choice: Option<usize>| {
        let case = form.with_untracked(|f| match f {
            Some(Ok(f)) => Some(f.case.clone()),
            _ => None,
        });
        if let Some(new) = case.and_then(|case| build(case, choice)) {
            form.set(Some(Ok(new)));
        }
    };
    let from = move |f: &Form| {
        let choices = f.case.choices.len();
        let options = f
            .case
            .choices
            .iter()
            .enumerate()
            .map(|(k, c)| {
                view! {
                    <option value=k.to_string() selected=f.choice == Some(k)>
                        {c.name.clone()}
                    </option>
                }
            })
            .collect_view();
        let none = f.choice.is_none();
        let nothing = match f.case.lookup {
            Lookup::Nothing => {
                "MusicBrainz knows no album like this one. Type what is missing, or skip it."
            }
            _ => "No suggestion yet. Type what is missing, or look it up.",
        };
        view! {
            <div class="fx-from">
                {if choices > 0 {
                    view! {
                        <select
                            class="inp"
                            aria-label="Suggestion"
                            on:change=move |e| pick(event_target_value(&e).parse().ok())
                        >
                            {options}
                            <option value="" selected=none>"No suggestion, by hand"</option>
                        </select>
                    }
                        .into_any()
                } else {
                    view! { <p class="c-note">{nothing}</p> }.into_any()
                }}
                {move || {
                    (walk.online.get())
                        .then(|| {
                            if looking.get() {
                                view! { <span class="fx-look" role="status">"Looking up\u{2026}"</span> }.into_any()
                            } else {
                                view! {
                                    <button class="btn ghost" type="button" on:click=move |_| look_up()>
                                        "Look up"
                                    </button>
                                }
                                    .into_any()
                            }
                        })
                }}
            </div>
        }
    };
    let body = move || {
        form.with(|f| match f {
            None => loading(LOADING),
            Some(Err(e)) => failed(e.clone()),
            Some(Ok(f)) => view! {
                {f.case.note.clone().map(failed)}
                {f.case
                    .not_one
                    .then(|| {
                        view! {
                            <p class="c-note">
                                "This folder does not look like one album, so no album name is suggested."
                            </p>
                        }
                    })}
                {from(f)}
                {fields(f)}
                {track_list(f)}
            }
                .into_any(),
        })
    };
    let also = move || {
        let w = pending.get();
        let mut out = Vec::new();
        if w.discs {
            out.push("disc numbers");
        }
        if w.ids {
            out.push("MusicBrainz ids");
        }
        (!out.is_empty()).then(|| {
            view! { <p class="c-note">{format!("Also writes {}.", out.join(" and "))}</p> }
        })
    };
    let problem = move || {
        walk.refused
            .with(|r| r.get(&i).cloned())
            .map(|why| format!("Not written: {why}"))
            .or_else(|| walk.steps.problem.get())
            .map(failed)
    };

    view! {
        <div class="fixstep">
            {head(walk, i, &stop)}
            {problem}
            {if sent {
                let words = if state == Done::Written { "Written." } else { "Being written." };
                view! { <p class="ok-msg" role="status">{words}</p> }.into_any()
            } else if unsolvable {
                view! { <p class="c-note">"Tags cannot solve this one."</p> }.into_any()
            } else if artists {
                view! {
                    <p class="c-note">
                        <button class="link" type="button" on:click=move |_| walk.artists.run(())>
                            "Merge the spellings on the Artists tab"
                        </button>
                    </p>
                }
                    .into_any()
            } else {
                view! { {body}{also} }.into_any()
            }}
            {refused(walk)}
            <div class="btns fx-acts">
                {(i > 0)
                    .then(|| {
                        view! {
                            <button class="btn ghost" type="button" on:click=move |_| back()>
                                "Back"
                            </button>
                        }
                    })}
                <button class="btn ghost" type="button" on:click=move |_| skip()>
                    {if sent { "Next" } else { "Skip" }}
                </button>
                {move || {
                    (editable && ready.get())
                        .then(|| {
                            view! {
                                <button class="btn fx-go" type="button" on:click=move |_| write()>
                                    "Write and next"
                                </button>
                            }
                        })
                }}
            </div>
            <p class="fx-keys">
                <kbd>"Enter"</kbd>" write and next "<kbd>"S"</kbd>" or "<kbd>"\u{2192}"</kbd>" skip "
                <kbd>"\u{2190}"</kbd>" back "<kbd>"L"</kbd>" look up "<kbd>"E"</kbd>" edit "
                <kbd>"Esc"</kbd>" leave"
            </p>
        </div>
    }
}

fn stages(walk: Walk) -> impl IntoView {
    walk.w.quiet.set(true);
    on_cleanup(move || {
        walk.w.quiet.try_set(false);
    });
    let now = Memo::new(move |_| {
        let i = walk.steps.at.get();
        let state = walk.steps.done.with(|d| d.get(i).copied());
        (i, state)
    });
    move || match walk.stage.get() {
        Stage::Loading => loading("Reading the tags\u{2026}"),
        Stage::Failed(e) => view! {
            {failed(e)}
            <button class="btn ghost" type="button" on:click=move |_| walk.leave()>"Back"</button>
        }
        .into_any(),
        Stage::Confirm(picks) => confirm(walk, picks).into_any(),
        Stage::Walk => {
            let (i, state) = now.get();
            match (walk.stops.with_untracked(|s| s.get(i).cloned()), state) {
                (Some(stop), Some(state)) => step(walk, i, stop, state).into_any(),
                _ => end(walk).into_any(),
            }
        }
    }
}

#[component]
pub(super) fn FixAll(w: Writes, tab: RwSignal<usize>) -> impl IntoView {
    let leave = Callback::new(move |()| {
        w.walking.try_set(false);
    });
    let walk = Walk::new(w, leave, Callback::new(move |()| tab.set(1)));
    walk.start();
    view! { <section aria-label="Fix all tags">{stages(walk)}</section> }
}

#[component]
pub(super) fn FixEach(
    w: Writes,
    tab: RwSignal<usize>,
    stops: Vec<Stop>,
    at: usize,
    online: bool,
    leave: Callback<()>,
) -> impl IntoView {
    let walk = Walk::new(w, leave, Callback::new(move |()| tab.set(1)));
    walk.online.set(online);
    walk.take(stops, at);
    view! {
        <section aria-label="Needs you">
            <button class="link fx-leave" type="button" on:click=move |_| walk.leave()>
                "\u{2039} All albums"
            </button>
            {stages(walk)}
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_end_counts_each_outcome() {
        use Done::{Failed, No, Queued, Skipped, Written};
        assert_eq!(
            tally(&[Written, Skipped, No, Written]),
            "2 written \u{b7} 1 skipped \u{b7} 1 left"
        );
        assert_eq!(
            tally(&[Written, Failed, Queued]),
            "1 written \u{b7} 1 not written \u{b7} 1 being written \u{b7} 0 skipped \u{b7} 0 left"
        );
    }

    #[test]
    fn an_album_being_written_is_not_marked_skipped_when_passed_again() {
        assert_eq!(after(Done::Queued, Done::Skipped), Done::Queued);
        assert_eq!(after(Done::Written, Done::Skipped), Done::Written);
        assert_eq!(after(Done::Failed, Done::Skipped), Done::Skipped);
    }
}
