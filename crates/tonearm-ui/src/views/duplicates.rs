//! The Duplicates page (Music › Duplicates).

use std::collections::HashMap;
use std::time::Duration;

use leptos::ev::MouseEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use tonearm_proto::Command;
use tonearm_proto::duplicates::{DupCopy, DupDone, DupGroup, DupList, DupOverview, fmt_bytes};
use tonearm_proto::library::{AlbumTracks, LibItem};
use tonearm_proto::tidy::{WorkStatus, grouped};

use super::seek::{Wave, WaveSeek};
use crate::http;
use crate::live::{Live, fmt_ms};
use crate::route::Route;
use crate::ui::{Ic, Sheet, Store, store};
use crate::ws::Conn;

const PAGE: usize = 100;
const POLL: Duration = Duration::from_millis(1500);

fn bump(s: RwSignal<u32>) {
    s.try_update(|t| *t = t.wrapping_add(1));
}

fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The folder of a path, for a row's second line.
fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

/// "FLAC", "MP3 320 kbps": what a copy is, in a table cell.
fn quality(c: &DupCopy) -> String {
    if c.lossless || c.kbps == 0 {
        c.format.clone()
    } else {
        format!("{} {} kbps", c.format, c.kbps)
    }
}

/// When a copy was flagged or set aside: "Today 14:03", "3 Dec 09:12".
fn when(ms: u64) -> String {
    if ms == 0 {
        return String::new();
    }
    let now = crate::auto::now_ms();
    crate::auto::when_text(
        ms,
        now,
        crate::auto::browser_offset(ms),
        crate::auto::browser_offset(now),
    )
}

/// The rows ticked in a table: paths in Flagged and Set aside, song ids in To review.
#[derive(Clone, Default)]
struct Picked(Vec<String>);

impl Picked {
    fn has(&self, path: &str) -> bool {
        self.0.iter().any(|p| p == path)
    }

    fn toggle(&mut self, path: &str) {
        match self.0.iter().position(|p| p == path) {
            Some(i) => {
                self.0.swap_remove(i);
            }
            None => self.0.push(path.to_owned()),
        }
    }

    /// A click on the row `id` of the rows `ids`, top to bottom. With `range` (Shift) every row
    /// from the last one clicked to this one is ticked, and what was ticked elsewhere stays;
    /// otherwise the row is ticked or unticked. Either way it is the last one clicked.
    fn click(&mut self, ids: &[String], last: &mut Option<String>, id: &str, range: bool) {
        let at = |id: &str| ids.iter().position(|i| i == id);
        let from = last.as_deref().filter(|_| range).and_then(at);
        match (from, at(id)) {
            (Some(a), Some(b)) => {
                for i in &ids[a.min(b)..=a.max(b)] {
                    if !self.has(i) {
                        self.0.push(i.clone());
                    }
                }
            }
            _ => self.toggle(id),
        }
        *last = Some(id.to_owned());
    }

    /// Drops what is not among `ids`: a ticked row that left the screen is no longer ticked.
    fn only(&mut self, ids: &[String]) {
        self.0.retain(|p| ids.contains(p));
    }
}

/// The order of To review, which Compare follows.
#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Artist,
    Album,
    /// As the server sends them: the most certain first.
    Certain,
}

impl Sort {
    const ALL: [(Self, &'static str, &'static str); 3] = [
        (Self::Artist, "artist", "Artist"),
        (Self::Album, "album", "Album"),
        (Self::Certain, "certain", "Most certain first"),
    ];

    fn value(self) -> &'static str {
        Self::ALL.iter().find(|s| s.0 == self).map_or("", |s| s.1)
    }

    fn from_value(v: &str) -> Self {
        Self::ALL
            .iter()
            .find(|s| s.1 == v)
            .map_or(Self::Artist, |s| s.0)
    }
}

/// The songs in the order chosen; an album is the kept copy's.
fn ordered(mut groups: Vec<DupGroup>, sort: Sort) -> Vec<DupGroup> {
    let low = |t: &str| t.to_ascii_lowercase();
    match sort {
        Sort::Artist => {
            groups.sort_by_cached_key(|g| (low(&g.artist), low(album(g)), low(&g.title)));
        }
        Sort::Album => {
            groups.sort_by_cached_key(|g| (low(album(g)), low(&g.artist), low(&g.title)));
        }
        Sort::Certain => {}
    }
    groups
}

/// The ids of the songs on screen: the first `shown` in the order chosen. What the box at the
/// top of the table ticks, so that Fix never takes a song that was not shown.
fn listed(groups: &[DupGroup], sort: Sort, shown: usize) -> Vec<String> {
    ordered(groups.to_vec(), sort)
        .into_iter()
        .take(shown)
        .map(|g| g.id)
        .collect()
}

/// The copy to keep of each song where the suggested one was changed, by song id.
type Keeps = HashMap<String, usize>;

/// The copy of `g` that is kept: the one chosen in its row, else the suggested one.
fn kept(g: &DupGroup, keeps: &Keeps) -> usize {
    keeps
        .get(&g.id)
        .copied()
        .filter(|i| g.copies.get(*i).is_some_and(|c| !c.flagged))
        .unwrap_or(g.keep)
}

/// What Fix does with the ticked songs.
#[derive(Default)]
struct Plan {
    /// The songs with something to do: a ticked song whose copies are all decided adds none.
    songs: usize,
    /// Those of them where a copy is flagged and the kept one is the suggested one.
    suggested: usize,
    flag: Vec<String>,
    spare: Vec<String>,
    spare_bytes: u64,
}

/// Exact copies are set aside; where the copies differ, those that are not kept are flagged.
/// A song whose kept copy was changed to one the server would set aside has every other copy
/// flagged and none set aside: the kept copy never moves.
fn plan(groups: &[DupGroup], picked: &Picked, keeps: &Keeps) -> Plan {
    let mut plan = Plan::default();
    for g in groups.iter().filter(|g| picked.has(&g.id)) {
        let keep = kept(g, keeps);
        let keeps_a_spare = g.copies.get(keep).is_some_and(|c| c.spare);
        let (flags, spares) = (plan.flag.len(), plan.spare.len());
        for (i, c) in g.copies.iter().enumerate().filter(|(_, c)| !c.flagged) {
            if i == keep {
                continue;
            }
            if c.spare && !keeps_a_spare {
                plan.spare_bytes += c.bytes;
                plan.spare.push(c.path.clone());
            } else {
                plan.flag.push(c.path.clone());
            }
        }
        if plan.flag.len() > flags || plan.spare.len() > spares {
            plan.songs += 1;
        }
        if plan.flag.len() > flags && keep == g.keep {
            plan.suggested += 1;
        }
    }
    plan
}

/// The album of the copy that is kept.
fn album(g: &DupGroup) -> &str {
    g.copies.get(g.keep).map_or("", |c| c.album.as_str())
}

#[derive(Clone)]
struct Ask {
    text: String,
    button: &'static str,
    url: &'static str,
    body: Option<Value>,
    /// A second write, sent when the first one went through.
    next: Option<(&'static str, Value)>,
}

/// One write. Says what failed, and is `true` when the server took the request.
async fn write(st: Store, url: &'static str, body: &Option<Value>) -> bool {
    let r = match body {
        Some(b) => http::post(url, b).await,
        None => http::post_empty(url).await,
    };
    match r {
        Ok(text) => {
            if let Ok(d) = serde_json::from_str::<DupDone>(&text)
                && let Some(first) = d.failed.first()
            {
                st.flash(&format!(
                    "{} not done: {first}",
                    plural(d.failed.len(), "file", "files")
                ));
            }
            true
        }
        Err(e) => {
            st.flash(&e.text);
            false
        }
    }
}

/// Sends a write; `then` runs after it.
fn send(url: &'static str, body: Option<Value>, then: impl FnOnce() + 'static) {
    let st = store();
    spawn_local(async move {
        write(st, url, &body).await;
        then();
    });
}

/// Keeps the songs with a copy among these files, an album's, flagged or not, as the album
/// check counts them. The button that sets aside
/// every exact copy of the library goes: here, Fix N does it for the songs ticked.
fn only_album(o: &mut DupOverview, files: &[String]) {
    o.groups
        .retain(|g| g.copies.iter().any(|c| files.contains(&c.path)));
    o.spares = 0;
    o.spare_bytes = 0;
}

#[component]
pub fn Duplicates(of: Option<u32>) -> impl IntoView {
    let files = StoredValue::new(None::<Vec<String>>);
    let tab = RwSignal::new(0usize);
    let rev = RwSignal::new(0u32);
    let data = RwSignal::new(None::<Result<DupOverview, String>>);
    let ask = RwSignal::new(None::<Ask>);
    let keeps = RwSignal::new(Keeps::new());
    let sort = RwSignal::new(Sort::Artist);
    let picked = RwSignal::new(Picked::default());
    expect_context::<Conn>().on_fixes_changed(move || bump(rev));
    Effect::new(move |_| {
        rev.get();
        spawn_local(async move {
            let mut r = http::get::<DupOverview>("/api/duplicates")
                .await
                .map_err(|e| e.text);
            if let Some(album) = of
                && r.is_ok()
            {
                if files.try_with_value(Option::is_none) == Some(true) {
                    match http::get::<AlbumTracks>(&format!("/api/library/album/{album}")).await {
                        Ok(t) => {
                            files
                                .try_set_value(Some(t.tracks.into_iter().map(|t| t.uri).collect()));
                        }
                        Err(e) => r = Err(e.text),
                    }
                }
                if let (Ok(o), Some(Some(files))) = (&mut r, files.try_get_value()) {
                    only_album(o, &files);
                }
            }
            let again = matches!(&r, Ok(o) if o.checking || !o.ready || o.job.running);
            if let Ok(o) = &r {
                picked.try_update(|p| p.0.retain(|id| o.groups.iter().any(|g| &g.id == id)));
                keeps.try_update(|k| k.retain(|id, _| o.groups.iter().any(|g| &g.id == id)));
            }
            if data.try_set(Some(r)).is_none() && again {
                set_timeout(move || bump(rev), POLL);
            }
        });
    });
    let writable = Signal::derive(move || {
        data.with(|d| matches!(d, Some(Ok(o)) if o.writable && !o.job.running))
    });
    let job = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => o.job.clone(),
            _ => WorkStatus::default(),
        })
    });
    let seg = move |i: usize, text: &'static str| {
        view! {
            <button type="button" aria-pressed=move || (tab.get() == i).to_string() on:click=move |_| tab.set(i)>
                {text}
            </button>
        }
    };
    view! {
        <div class="seg" role="group" aria-label="Show" style:--n="3" style:--i=move || tab.get().to_string()>
            {seg(0, "To review")}
            {seg(1, "Flagged")}
            {seg(2, "Set aside")}
        </div>
        {move || {
            data.with(|d| match d {
                Some(Ok(o)) if !o.writable => Some(view! { <p class="muted">{o.why.clone()}</p> }.into_any()),
                Some(Ok(_)) => {
                    Some(
                        view! {
                            <p class="muted">
                                "Flagged copies are hidden from the library. Exact copies are moved to a hidden folder and can be put back. Nothing is deleted until you empty it."
                            </p>
                        }
                            .into_any(),
                    )
                }
                _ => None,
            })
        }}
        <Job job=job rev=rev/>
        {move || {
            (of.is_some() && tab.get() == 0)
                .then(|| {
                    view! {
                        <p class="muted">
                            "Only the songs of this album. "
                            <a class="link" href=Route::Duplicates.href()>"Show all"</a>
                        </p>
                    }
                })
        }}
        {move || match tab.get() {
            0 => view! { <Review data=data ask=ask rev=rev writable=writable sort=sort picked=picked keeps=keeps/> }.into_any(),
            1 => view! { <Listed url="/api/duplicates/flagged" rev=rev ask=ask writable=writable/> }.into_any(),
            _ => view! { <Listed url="/api/duplicates/aside" rev=rev ask=ask writable=writable/> }.into_any(),
        }}
        <Confirm ask=ask rev=rev/>
    }
}

/// What stands above the rows of To review. The rows are apart (`row_key`), so that a new
/// overview changes this and leaves an unfolded row as it is.
#[derive(Clone, PartialEq)]
enum Top {
    Loading,
    Failed(String),
    Reading,
    Ready {
        songs: usize,
        /// "Comparing the audio: 12 of 40 files", while it does.
        checking: Option<String>,
        spares: usize,
        spare_size: String,
    },
}

/// What a row shows of its song: while this stays the same across overviews, the row (an
/// unfolded Compare, its waveforms, the focus, a scrub under way) is kept, not built again.
fn row_key(g: &DupGroup) -> String {
    let mut key = format!("{}\u{1f}{}\u{1f}{}", g.id, g.keep, g.reasons.len());
    for c in &g.copies {
        key.push_str(&format!(
            "\u{1f}{}\u{1f}{}{}\u{1f}{}\u{1f}{}",
            c.path,
            u8::from(c.flagged),
            u8::from(c.spare),
            c.same,
            c.bytes,
        ));
    }
    key
}

#[component]
fn Review(
    data: RwSignal<Option<Result<DupOverview, String>>>,
    ask: RwSignal<Option<Ask>>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
    sort: RwSignal<Sort>,
    picked: RwSignal<Picked>,
    keeps: RwSignal<Keeps>,
) -> impl IntoView {
    let shown = RwSignal::new(PAGE);
    let open = RwSignal::new(None::<String>);
    let last = StoredValue::new(None::<String>);
    let on_screen = move || {
        data.with(|d| match d {
            Some(Ok(o)) => listed(&o.groups, sort.get(), shown.get()),
            _ => Vec::new(),
        })
    };
    let all_on = move || {
        let ids = on_screen();
        !ids.is_empty() && picked.with(|p| ids.iter().all(|id| p.has(id)))
    };
    let fix = move |_| {
        let Plan {
            songs,
            suggested,
            flag,
            spare,
            spare_bytes: bytes,
        } = data.with_untracked(|d| match d {
            Some(Ok(o)) => {
                picked.with_untracked(|p| keeps.with_untracked(|k| plan(&o.groups, p, k)))
            }
            _ => Plan::default(),
        });
        let mut does = Vec::new();
        if !spare.is_empty() {
            does.push(format!(
                "{} moved to the hidden .tonearm-removed folder ({})",
                plural(spare.len(), "exact copy is", "exact copies are"),
                fmt_bytes(bytes),
            ));
        }
        if !flag.is_empty() {
            does.push(format!(
                "{} flagged and hidden from the library",
                plural(flag.len(), "other copy is", "other copies are"),
            ));
        }
        let aside = ("/api/duplicates/set-aside", json!({ "paths": spare }));
        let (first, next) = match (flag.is_empty(), spare.is_empty()) {
            (true, true) => return,
            (true, false) => (aside, None),
            (false, true) => (("/api/duplicates/flag", json!({ "paths": flag })), None),
            (false, false) => (
                ("/api/duplicates/flag", json!({ "paths": flag })),
                Some(aside),
            ),
        };
        ask.set(Some(Ask {
            text: format!(
                "Fix {}? {}. {} Nothing is deleted: Flagged and Set aside let you undo it.",
                plural(songs, "song", "songs"),
                does.join("; "),
                match suggested {
                    0 => "The copy chosen in each row is kept.".to_owned(),
                    n if n == songs => "The suggested copy is kept.".to_owned(),
                    n => format!(
                        "The copy chosen in each row is kept; for {} that is the suggested one.",
                        plural(n, "song", "songs"),
                    ),
                },
            ),
            button: "Fix",
            url: first.0,
            body: Some(first.1),
            next,
        }));
    };
    let tick = Callback::new(move |(id, range): (String, bool)| {
        let ids = untrack(on_screen);
        picked.update(|p| last.update_value(|last| p.click(&ids, last, &id, range)));
    });
    let advance = Callback::new(move |id: String| {
        let queue = data.with_untracked(|d| match d {
            Some(Ok(o)) => ordered(o.groups.clone(), sort.get_untracked()),
            _ => Vec::new(),
        });
        let next = queue.iter().position(|g| g.id == id).and_then(|at| {
            queue
                .iter()
                .enumerate()
                .skip(at + 1)
                .find(|(_, g)| !g.all_same())
        });
        if let Some((at, _)) = next
            && at >= shown.get_untracked()
        {
            shown.set(at + 1);
        }
        open.set(next.map(|(_, g)| g.id.clone()));
        set_timeout(
            || {
                if let Ok(Some(row)) = document().query_selector(".ctbl.dup>li.open") {
                    row.scroll_into_view_with_bool(false);
                }
            },
            Duration::from_millis(250),
        );
    });
    let top = Memo::new(move |_| {
        data.with(|d| match d {
            None => Top::Loading,
            Some(Err(e)) => Top::Failed(e.clone()),
            Some(Ok(o)) if !o.ready => Top::Reading,
            Some(Ok(o)) => Top::Ready {
                songs: o.groups.len(),
                checking: o
                    .checking
                    .then(|| format!("Comparing the audio: {} of {} files", o.done, o.total)),
                spares: o.spares as usize,
                spare_size: fmt_bytes(o.spare_bytes),
            },
        })
    });
    let sorted = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) if o.ready => ordered(o.groups.clone(), sort.get()),
            _ => Vec::new(),
        })
    });
    let rows = Memo::new(move |_| {
        sorted.with(|all| all.iter().take(shown.get()).cloned().collect::<Vec<_>>())
    });
    let queue = Memo::new(move |_| {
        sorted.with(|all| {
            all.iter()
                .filter(|g| !g.all_same())
                .map(|g| g.id.clone())
                .collect::<Vec<_>>()
        })
    });
    let head = move || match top.get() {
        Top::Loading => {
            view! { <p class="muted" role="status">"Looking for duplicates\u{2026}"</p> }.into_any()
        }
        Top::Failed(e) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Top::Reading => {
            view! { <p class="muted" role="status">"Reading the library\u{2026}"</p> }.into_any()
        }
        Top::Ready {
            songs,
            checking,
            spares,
            spare_size,
        } => {
            let set_aside = Ask {
                text: format!(
                    "Move {} ({}) to the hidden .tonearm-removed folder? They leave the library; Set aside lets you put them back, or delete them for good.",
                    plural(spares, "exact copy", "exact copies"),
                    spare_size.clone(),
                ),
                button: "Set aside",
                url: "/api/duplicates/set-aside",
                body: None,
                next: None,
            };
            view! {
                <div class="dup-top">
                    <h2 class="big-h">{plural(songs, "song with copies", "songs with copies")}</h2>
                    {(songs > 0)
                        .then(|| {
                            view! {
                            <label class="dup-sort">
                                "Sort by "
                                <select
                                    class="inp"
                                    on:change=move |e| {
                                        sort.set(Sort::from_value(&event_target_value(&e)));
                                        let ids = untrack(on_screen);
                                        picked.update(|p| p.only(&ids));
                                    }
                                    prop:value=move || sort.get().value()
                                >
                                    {Sort::ALL.into_iter().map(|(_, value, text)| view! { <option value=value>{text}</option> }).collect_view()}
                                </select>
                            </label>
                            }
                        })}
                </div>
                {checking.map(|text| view! { <p role="status">{text}</p> })}
                {(spares > 0)
                    .then(|| {
                        view! {
                            <button
                                class="btn"
                                type="button"
                                disabled=move || !writable.get()
                                on:click=move |_| ask.set(Some(set_aside.clone()))
                            >
                                {format!("Set aside {} ({spare_size})", plural(spares, "exact copy", "exact copies"))}
                            </button>
                        }
                    })}
                {(songs == 0).then(|| view! { <p class="muted">"No duplicates found."</p> })}
                {(songs > 0)
                    .then(|| {
                        view! {
                            <div class="ctbl-head dup pin">
                                <input
                                    class="c-sel"
                                    type="checkbox"
                                    aria-label="Select every song listed"
                                    prop:checked=all_on
                                    on:change=move |_| {
                                        let ids = if untrack(all_on) { Vec::new() } else { untrack(on_screen) };
                                        picked.set(Picked(ids));
                                    }
                                />
                                {move || {
                                    let n = picked.with(|p| p.0.len());
                                    if n == 0 {
                                        return view! { <span class="grow">"Song"</span> }.into_any();
                                    }
                                    view! {
                                        <span class="grow c-pick" role="region" aria-label="Selection">
                                            <span>{format!("{n} selected")}</span>
                                            <button class="btn" type="button" disabled=move || !writable.get() on:click=fix>
                                                {format!("Fix {n}")}
                                            </button>
                                            <button class="btn ghost" type="button" on:click=move |_| picked.set(Picked::default())>
                                                "Clear"
                                            </button>
                                        </span>
                                    }
                                        .into_any()
                                }}
                                <span class="c-meta">"Kept"</span>
                                <span class="c-meta">"Goes"</span>
                                <span class="c-tog"></span>
                            </div>
                        }
                    })}
            }
                .into_any()
        }
    };
    view! {
        {head}
        <ul class="ctbl dup" aria-label="Songs with copies" hidden=move || rows.with(Vec::is_empty)>
            <For
                each=move || rows.get()
                key=row_key
                children=move |g: DupGroup| {
                    let id = g.id.clone();
                    let place = Signal::derive(move || {
                        queue.with(|q| q.iter().position(|x| *x == id).map(|at| (at + 1, q.len())))
                    });
                    view! { <GroupRow g open picked keeps place tick advance rev writable/> }
                }
            />
        </ul>
        {move || {
            let more = match top.get() {
                Top::Ready { songs, .. } => songs.saturating_sub(shown.get()),
                _ => 0,
            };
            (more > 0)
                .then(|| {
                    view! {
                        <button class="btn ghost" type="button" on:click=move |_| shown.update(|n| *n += PAGE)>
                            {format!("Show more ({more})")}
                        </button>
                    }
                })
        }}
    }
}

/// One song of To review: the copy that is kept, the copies that go, and when unfolded either
/// every exact copy with its path, or, where the copies differ, the copies to listen to and
/// choose from (`Compare`). The row unfolds; with Shift or Ctrl it is ticked instead.
#[component]
fn GroupRow(
    g: DupGroup,
    open: RwSignal<Option<String>>,
    picked: RwSignal<Picked>,
    keeps: RwSignal<Keeps>,
    /// "3 of 41 to compare": where this song is among those whose copies differ.
    place: Signal<Option<(usize, usize)>>,
    tick: Callback<(String, bool)>,
    advance: Callback<String>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
) -> impl IntoView {
    let id = StoredValue::new(g.id.clone());
    let song = StoredValue::new(g.clone());
    let pick_label = format!("Select {}", g.title);
    let is_open =
        Memo::new(move |_| open.with(|o| id.with_value(|k| o.as_deref() == Some(k.as_str()))));
    let toggle = move || {
        open.update(|o| {
            *o = if is_open.get_untracked() {
                None
            } else {
                Some(id.get_value())
            }
        })
    };
    let chosen = Memo::new(move |_| keeps.with(|k| song.with_value(|g| kept(g, k))));
    let live = g.copies.iter().filter(|c| !c.flagged).count();
    let what = [
        album(&g).to_owned(),
        plural(live, "copy", "copies"),
        g.reasons.first().cloned().unwrap_or_default(),
    ]
    .into_iter()
    .filter(|t| !t.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ");
    let cells = Memo::new(move |_| {
        let keep = chosen.get();
        song.with_value(|g| {
            let kept = g
                .copies
                .get(keep)
                .map(|c| (quality(c), folder(&c.path).to_owned()))
                .unwrap_or_default();
            let spare: Vec<&DupCopy> = g
                .copies
                .iter()
                .enumerate()
                .filter(|(i, c)| *i != keep && c.spare)
                .map(|(_, c)| c)
                .collect();
            let other = g
                .copies
                .iter()
                .enumerate()
                .find(|(i, c)| *i != keep && !c.flagged && !c.spare)
                .map(|(_, c)| c);
            let goes = match (spare.first(), other) {
                (Some(first), _) => (
                    format!(
                        "{} \u{b7} {}",
                        plural(spare.len(), "exact copy", "exact copies"),
                        fmt_bytes(spare.iter().map(|c| c.bytes).sum()),
                    ),
                    folder(&first.path).to_owned(),
                ),
                (None, Some(c)) => (
                    format!("compare: {}", quality(c)),
                    folder(&c.path).to_owned(),
                ),
                (None, None) => ("compare".to_owned(), String::new()),
            };
            (kept, goes)
        })
    });
    let copies = g
        .copies
        .iter()
        .enumerate()
        .map(|(i, c)| {
            let tag = if i == g.keep {
                "keep"
            } else if c.flagged {
                "flagged"
            } else if c.spare {
                "goes"
            } else {
                "compare"
            };
            (
                tag,
                c.path.clone(),
                format!("{} \u{b7} {}", quality(c), fmt_bytes(c.bytes)),
            )
        })
        .collect::<Vec<_>>();
    let compared = !g.all_same();
    let title = g.title.clone();
    let artist = g.artist.clone();
    let label = format!("Copies of {}", g.title);
    view! {
        <li class:open=move || is_open.get()>
            <div class="ctr">
                <input
                    class="c-sel"
                    type="checkbox"
                    aria-label=pick_label
                    prop:checked=move || picked.with(|p| id.with_value(|k| p.has(k)))
                    on:click=move |e: MouseEvent| tick.run((id.get_value(), e.shift_key()))
                />
                <button
                    class="c-main"
                    type="button"
                    on:click=move |e: MouseEvent| {
                        if e.shift_key() || e.ctrl_key() || e.meta_key() {
                            tick.run((id.get_value(), e.shift_key()));
                        } else {
                            toggle();
                        }
                    }
                >
                    <span>
                        {title}
                        {(!artist.is_empty()).then(|| view! { <span class="muted">" \u{b7} " {artist}</span> })}
                    </span>
                    <small>{what}</small>
                    <small class="c-found">
                        {move || cells.with(|(kept, goes)| format!("keeps {} \u{b7} {}", kept.0, goes.0))}
                    </small>
                </button>
                <span class="c-meta two">
                    <span>{move || cells.with(|c| c.0.0.clone())}</span>
                    <small>{move || cells.with(|c| c.0.1.clone())}</small>
                </span>
                <span class="c-meta two">
                    <span>{move || cells.with(|c| c.1.0.clone())}</span>
                    <small>{move || cells.with(|c| c.1.1.clone())}</small>
                </span>
                <button
                    class="c-tog"
                    type="button"
                    aria-label=label
                    aria-expanded=move || is_open.get().to_string()
                    on:click=move |_| toggle()
                >
                    <Ic n="chevron-right"/>
                </button>
            </div>
            {move || {
                (is_open.get() && compared)
                    .then(|| view! { <Compare g=song.get_value() chosen keeps place advance rev writable/> })
            }}
            {move || {
                (is_open.get() && !compared)
                    .then(|| {
                        view! {
                            <ul class="c-more copies">
                                {copies
                                    .clone()
                                    .into_iter()
                                    .map(|(tag, path, facts)| {
                                        view! {
                                            <li class=tag>
                                                <span class="c-tag">{tag}</span>
                                                <span class="path">{path}</span>
                                                <span class="muted">{facts}</span>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        }
                    })
            }}
        </li>
    }
}

/// The copies of one song that differ, inside its unfolded row: each plays in the room, its
/// waveform is the player's slider while it does, and one is chosen to keep. Deciding (or
/// Skip) unfolds the next song to compare.
#[component]
fn Compare(
    g: DupGroup,
    chosen: Memo<usize>,
    keeps: RwSignal<Keeps>,
    place: Signal<Option<(usize, usize)>>,
    advance: Callback<String>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let live = expect_context::<Live>();
    let dragging = RwSignal::new(None::<u32>);
    let playing = Memo::new(move |_| {
        live.player
            .with(|p| p.current.as_ref().map(|t| t.uri.clone()))
    });
    let id = StoredValue::new(g.id.clone());
    let paths = StoredValue::new(
        g.copies
            .iter()
            .filter(|c| !c.flagged)
            .map(|c| c.path.clone())
            .collect::<Vec<_>>(),
    );
    let done = move || {
        advance.run(id.get_value());
        bump(rev);
    };
    let name = format!("keep-{}", g.id);
    view! {
        <div class="c-more cmp">
            {move || {
                place.get().map(|(i, n)| {
                    view! {
                        <p class="dup-place">
                            <span class="muted">{format!("{i} of {n} to compare")}</span>
                            {(i < n)
                                .then(|| {
                                    view! {
                                        <button class="btn ghost sm" type="button" on:click=move |_| advance.run(id.get_value())>
                                            "Skip"
                                        </button>
                                    }
                                })}
                        </p>
                    }
                })
            }}
            <p class="muted">{g.reasons.join(" \u{b7} ")}</p>
            <p class="muted">{g.keep_why.clone()}</p>
            <ul class="list dup">
                {g
                    .copies
                    .iter()
                    .cloned()
                    .enumerate()
                    .filter(|(_, c)| !c.flagged)
                    .map(|(i, c)| {
                        let uri = c.path.clone();
                        let (mine, dur) = (c.path.clone(), c.ms);
                        let on = Memo::new(move |_| playing.with(|u| u.as_deref() == Some(mine.as_str())));
                        let play = move |_| {
                            let same_song = playing
                                .with_untracked(|u| {
                                    u.as_ref().is_some_and(|u| paths.with_value(|g| g.contains(u)))
                                });
                            let at = live.elapsed_ms.get_untracked();
                            let resume = (same_song && at > 0)
                                .then(|| {
                                    Callback::new(move |failed: Option<String>| {
                                        if failed.is_none() {
                                            conn.command(Command::Seek { ms: at }, None);
                                        }
                                    })
                                });
                            conn.command(
                                Command::LibraryPlay {
                                    item: LibItem::Track { uri: uri.clone() },
                                    shuffle: false,
                                    from: None,
                                },
                                resume,
                            );
                        };
                        let mut facts = vec![c.format.clone(), fmt_ms(c.ms)];
                        if c.bytes > 0 {
                            facts.push(fmt_bytes(c.bytes));
                        }
                        if c.same > 0 {
                            facts.push("same audio".to_owned());
                        }
                        let seek = WaveSeek {
                            on: on.into(),
                            dur,
                            dragging,
                            live,
                            conn,
                        };
                        view! {
                            <li class="copy" class:on=move || on.get()>
                                <label class="pick">
                                    <input
                                        type="radio"
                                        name=name.clone()
                                        prop:checked=move || chosen.get() == i
                                        on:change=move |_| keeps.update(|k| {
                                            k.insert(id.get_value(), i);
                                        })
                                    />
                                    <span class="rt">
                                        {c.album.clone()}
                                        <small>{facts.join(" \u{b7} ")}</small>
                                        <small class="muted path">{c.path.clone()}</small>
                                    </span>
                                </label>
                                <button class="btn ghost sm" type="button" aria-label=format!("Play the copy in {}", c.album) on:click=play>
                                    <Ic n="play"/>
                                </button>
                                <Wave uri=c.path.clone() seek/>
                                {move || {
                                    on.get()
                                        .then(|| {
                                            view! {
                                                <span class="p-time">
                                                    <span>
                                                        {move || fmt_ms(dragging.get().unwrap_or_else(|| live.elapsed_ms.get()))}
                                                    </span>
                                                    <span>{fmt_ms(dur)}</span>
                                                </span>
                                            }
                                        })
                                }}
                            </li>
                        }
                    })
                    .collect_view()}
            </ul>
            <p class="muted">"Play plays the copy now in the room, from where the other copy was; click or drag on its wave to hear another passage. The copy you keep stays; the others are flagged and hidden from the library."</p>
            <div class="btns">
                <button
                    class="btn ghost"
                    type="button"
                    disabled=move || !writable.get()
                    on:click=move |_| send("/api/duplicates/dismiss", Some(json!({ "id": id.get_value() })), done)
                >
                    "Not duplicates"
                </button>
                <button
                    class="btn"
                    type="button"
                    disabled=move || !writable.get()
                    on:click=move |_| {
                        let kept = g.copies.get(chosen.get_untracked()).map(|c| c.path.clone());
                        let others: Vec<String> = paths
                            .with_value(|p| p.iter().filter(|p| Some(*p) != kept.as_ref()).cloned().collect());
                        send("/api/duplicates/flag", Some(json!({ "paths": others })), done);
                    }
                >
                    "Keep this one, flag the others"
                </button>
            </div>
        </div>
    }
}

/// The running set-aside or put-back and its Stop button, then what it came to and what it
/// could not do. The markup of Tags & names' card (`tidy.rs`), which it must stay alike.
#[component]
fn Job(job: Memo<WorkStatus>, rev: RwSignal<u32>) -> impl IntoView {
    let st = store();
    let running = Memo::new(move |_| job.with(|s| s.running));
    let asked = RwSignal::new(false);
    Effect::new(move |was: Option<bool>| {
        let now = running.get();
        if was == Some(true) && !now {
            asked.set(false);
            bump(rev);
        }
        now
    });
    let stopping = move || asked.get() || job.with(|s| s.stopping);
    let stop = move |_| {
        asked.set(true);
        spawn_local(async move {
            if let Err(e) = http::post_empty("/api/duplicates/stop").await {
                st.flash(&e.text);
            }
        });
    };
    view! {
        <Show
            when=move || running.get()
            fallback=move || {
                move || {
                    let summary = job.with(|s| s.summary.clone());
                    (!summary.is_empty()).then(|| view! { <p class="job-end" role="status">{summary}</p> })
                }
            }
        >
            <section class="run-card" aria-label="Progress">
                <p class="job-head">
                    {move || {
                        job.with(|s| {
                            if s.stoppable {
                                format!("{} {} of {}\u{2026}", s.what, grouped(s.done), grouped(s.total))
                            } else {
                                format!("{}\u{2026}", s.what)
                            }
                        })
                    }}
                </p>
                <Show when=move || job.with(|s| s.stoppable)>
                    <button class="btn ghost" type="button" disabled=stopping on:click=stop>
                        "Stop"
                    </button>
                </Show>
                <progress
                    aria-label="Progress"
                    max=move || job.with(|s| s.total.max(1).to_string())
                    value=move || job.with(|s| s.stoppable.then(|| s.done.to_string()))
                ></progress>
                <p class="job-sub">
                    {move || {
                        if stopping() {
                            return "Stopping after this file\u{2026}".to_owned();
                        }
                        job.with(|s| {
                            let failed = (s.errors > 0).then(|| format!("{} failed", grouped(s.errors)));
                            [Some(s.current.clone()).filter(|c| !c.is_empty()), failed]
                                .into_iter()
                                .flatten()
                                .collect::<Vec<_>>()
                                .join(" \u{b7} ")
                        })
                    }}
                </p>
            </section>
        </Show>
        <Show when=move || !running.get() && job.with(|s| !s.failed.is_empty())>
            <ul class="job-errs" aria-label="Problems" tabindex="0">
                {move || {
                    job.with(|s| s.failed.clone())
                        .into_iter()
                        .map(|f| view! { <li class="err-msg path">{f}</li> })
                        .collect_view()
                }}
            </ul>
        </Show>
    }
}

/// The flagged copies (Unflag) or those set aside (Put back, Delete for good).
#[component]
fn Listed(
    url: &'static str,
    rev: RwSignal<u32>,
    ask: RwSignal<Option<Ask>>,
    writable: Signal<bool>,
) -> impl IntoView {
    let aside = url.ends_with("aside");
    let list = RwSignal::new(None::<Result<DupList, String>>);
    let selected = RwSignal::new(Picked::default());
    let last = StoredValue::new(None::<String>);
    Effect::new(move |_| {
        rev.get();
        spawn_local(async move {
            let r = http::get::<DupList>(url).await.map_err(|e| e.text);
            if let Ok(l) = &r {
                selected.try_update(|s| s.0.retain(|p| l.items.iter().any(|i| &i.path == p)));
            }
            list.try_set(Some(r));
        });
    });
    let (verb, action) = if aside {
        ("Put back", "/api/duplicates/put-back")
    } else {
        ("Unflag", "/api/duplicates/unflag")
    };
    move || match list.get() {
        None => view! { <p class="muted" role="status">"Loading…"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Some(Ok(l)) if l.items.is_empty() => {
            let words = if aside {
                "Nothing is set aside."
            } else {
                "No copy is flagged."
            };
            view! { <p class="muted">{words}</p> }.into_any()
        }
        Some(Ok(l)) => {
            let n = l.items.len();
            let empty = Ask {
                text: format!(
                    "Delete {} ({}) for good? This cannot be undone.",
                    plural(n, "file set aside", "files set aside"),
                    fmt_bytes(l.bytes),
                ),
                button: "Delete for good",
                url: "/api/duplicates/empty",
                body: None,
                next: None,
            };
            view! {
                <h2 class="big-h">{format!("{} \u{b7} {}", plural(n, "copy", "copies"), fmt_bytes(l.bytes))}</h2>
                {aside
                    .then(|| {
                        view! {
                            <button
                                class="btn"
                                type="button"
                                disabled=move || !writable.get()
                                on:click=move |_| ask.set(Some(empty.clone()))
                            >
                                "Delete for good"
                            </button>
                        }
                    })}
                {
                    let all_on = move || selected.with(|s| s.0.len() == n);
                    let chosen = move || selected.with(|s| s.0.len());
                    let chosen_bytes = move || {
                        selected.with(|s| {
                            list.with_untracked(|l| match l {
                                Some(Ok(l)) => l.items.iter().filter(|i| s.has(&i.path)).map(|i| i.bytes).sum::<u64>(),
                                _ => 0,
                            })
                        })
                    };
                    view! {
                        <div class="ctbl-head pin">
                            <input
                                class="c-sel"
                                type="checkbox"
                                aria-label="Select every copy listed"
                                prop:checked=all_on
                                on:change=move |_| {
                                    let on = all_on();
                                    selected
                                        .update(|s| {
                                            s.0.clear();
                                            if !on {
                                                list.with_untracked(|l| {
                                                    if let Some(Ok(l)) = l {
                                                        s.0.extend(l.items.iter().map(|i| i.path.clone()));
                                                    }
                                                });
                                            }
                                        });
                                }
                            />
                            {move || {
                                let n = chosen();
                                if n == 0 {
                                    let text = if aside { "Song \u{b7} where it was" } else { "Song \u{b7} file" };
                                    return view! { <span class="grow">{text}</span> }.into_any();
                                }
                                view! {
                                    <span class="grow c-pick" role="region" aria-label="Selection">
                                        <span>{format!("{n} selected \u{b7} {}", fmt_bytes(chosen_bytes()))}</span>
                                        <button
                                            class="btn"
                                            type="button"
                                            disabled=move || !writable.get()
                                            on:click=move |_| {
                                                let paths = selected.get_untracked().0;
                                                selected.set(Default::default());
                                                send(action, Some(json!({ "paths": paths })), move || bump(rev));
                                            }
                                        >
                                            {format!("{verb} {n}")}
                                        </button>
                                        <button class="btn ghost" type="button" on:click=move |_| selected.set(Default::default())>
                                            "Clear"
                                        </button>
                                    </span>
                                }
                                    .into_any()
                            }}
                            <span>{if aside { "Size \u{b7} set aside" } else { "Size \u{b7} flagged" }}</span>
                        </div>
                        <ul class="ctbl lst" aria-label=if aside { "Copies set aside" } else { "Copies flagged" }>
                            {let rows: std::rc::Rc<[String]> = l.items.iter().map(|i| i.path.clone()).collect();
                            l
                                .items
                                .into_iter()
                                .map(|i| {
                                    let path = i.path.clone();
                                    let key = i.path.clone();
                                    let key2 = i.path.clone();
                                    let rows = rows.clone();
                                    let meta = [fmt_bytes(i.bytes), when(i.since_ms)]
                                        .into_iter()
                                        .filter(|t| !t.is_empty())
                                        .collect::<Vec<_>>()
                                        .join(" \u{b7} ");
                                    view! {
                                        <li>
                                            <div class="ctr">
                                                <input
                                                    class="c-sel"
                                                    type="checkbox"
                                                    aria-label=format!("Select {}", i.path)
                                                    prop:checked=move || selected.with(|s| s.has(&key))
                                                    on:click=move |e: MouseEvent| {
                                                        selected
                                                            .update(|s| {
                                                                last.update_value(|last| s.click(&rows, last, &key2, e.shift_key()))
                                                            })
                                                    }
                                                />
                                                <span class="c-main">
                                                    <span>
                                                        {i.title.clone()}
                                                        {(!i.artist.is_empty())
                                                            .then(|| view! { <span class="muted">" \u{b7} " {i.artist.clone()}</span> })}
                                                    </span>
                                                    <small>{i.path.clone()}</small>
                                                    <small class="c-found">{meta.clone()}</small>
                                                </span>
                                                <span class="c-meta">{meta}</span>
                                                <span class="c-act">
                                                    <button
                                                        class="btn ghost"
                                                        type="button"
                                                        disabled=move || !writable.get()
                                                        on:click=move |_| {
                                                            send(action, Some(json!({ "paths": [path.clone()] })), move || bump(rev));
                                                        }
                                                    >
                                                        {verb}
                                                    </button>
                                                </span>
                                            </div>
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                    }
                }
            }
                .into_any()
        }
    }
}

#[component]
fn Confirm(ask: RwSignal<Option<Ask>>, rev: RwSignal<u32>) -> impl IntoView {
    let open = RwSignal::new(false);
    Effect::new(move |_| open.set(ask.with(Option::is_some)));
    Effect::new(move |_| {
        if !open.get() && ask.with_untracked(Option::is_some) {
            ask.set(None);
        }
    });
    let go = move || {
        let Some(a) = ask.get_untracked() else { return };
        ask.set(None);
        let st = store();
        spawn_local(async move {
            if write(st, a.url, &a.body).await
                && let Some((url, body)) = a.next
            {
                write(st, url, &Some(body)).await;
            }
            bump(rev);
        });
    };
    view! {
        <Sheet open=open title="Please confirm">
            {move || {
                ask.get()
                    .map(|a| {
                        view! {
                            <p>{a.text}</p>
                            <div class="btns">
                                <button class="btn ghost" type="button" on:click=move |_| ask.set(None)>
                                    "Cancel"
                                </button>
                                <button class="btn" type="button" on:click=move |_| go()>
                                    {a.button}
                                </button>
                            </div>
                        }
                    })
            }}
        </Sheet>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn song(id: &str, artist: &str, album: &str, copies: &[(&str, bool, bool)]) -> DupGroup {
        let copies: Vec<Value> = copies
            .iter()
            .map(|(path, spare, flagged)| {
                json!({
                    "path": path, "album": album, "format": "FLAC", "lossless": true, "kbps": 0,
                    "ms": 1000, "bytes": 10, "flagged": flagged, "same": 0, "spare": spare,
                })
            })
            .collect();
        serde_json::from_value(json!({
            "id": id, "artist": artist, "title": id, "confidence": "high", "reasons": [],
            "copies": copies, "keep": 0, "keep_why": "", "wasted": 0,
        }))
        .expect("a group")
    }

    fn songs() -> Vec<DupGroup> {
        vec![
            song(
                "c",
                "Zed",
                "Alpha",
                &[("z/1", false, false), ("z/2", false, false)],
            ),
            song(
                "a",
                "Abe",
                "Gamma",
                &[("a/1", false, false), ("a/2", true, false)],
            ),
            song(
                "b",
                "Abe",
                "Beta",
                &[("b/1", false, false), ("b/2", false, true)],
            ),
        ]
    }

    #[test]
    fn the_box_at_the_top_takes_only_the_songs_on_screen_in_the_order_chosen() {
        let all = songs();
        assert_eq!(listed(&all, Sort::Artist, 2), ["b", "a"]);
        assert_eq!(listed(&all, Sort::Album, 2), ["c", "b"]);
        assert_eq!(listed(&all, Sort::Certain, 2), ["c", "a"]);
        assert_eq!(listed(&all, Sort::Certain, 100).len(), 3);

        let mut ticked = Picked(listed(&all, Sort::Artist, 2));
        ticked.only(&listed(&all, Sort::Album, 2));
        assert_eq!(
            ticked.0,
            ["b"],
            "a song that a new order takes off screen is unticked"
        );
    }

    #[test]
    fn fix_sets_exact_copies_aside_flags_the_others_and_never_the_kept_copy() {
        let all = songs();
        let all_ticked = Picked(vec!["a".into(), "b".into(), "c".into()]);
        let p = plan(&all, &all_ticked, &Keeps::new());
        assert_eq!(p.spare, ["a/2"]);
        assert_eq!(p.spare_bytes, 10);
        assert_eq!(p.flag, ["z/2"]);
        assert_eq!(
            p.songs, 2,
            "the song whose other copy is flagged already has nothing to do"
        );
        assert_eq!(p.suggested, 1);
        assert_eq!(
            plan(&all, &Picked(vec!["a".into()]), &Keeps::new()).flag,
            Vec::<String>::new()
        );

        let other = Keeps::from([("c".to_owned(), 1)]);
        let p = plan(&all, &all_ticked, &other);
        assert_eq!(
            p.flag,
            ["z/1"],
            "the copy chosen in the row is kept, not the suggested one"
        );
        assert_eq!(p.suggested, 0);

        let the_spare = Keeps::from([("a".to_owned(), 1)]);
        let p = plan(&all, &all_ticked, &the_spare);
        assert!(p.spare.is_empty(), "a kept copy is never set aside");
        assert_eq!(p.flag, ["z/2", "a/1"]);

        let gone = Keeps::from([("b".to_owned(), 1), ("c".to_owned(), 9)]);
        assert_eq!(
            kept(&all[2], &gone),
            0,
            "a flagged copy cannot be the kept one"
        );
        assert_eq!(kept(&all[0], &gone), 0);
    }

    #[test]
    fn shift_ticks_from_the_last_row_clicked_and_leaves_other_ticks_alone() {
        let ids: Vec<String> = "a b c d e f g".split(' ').map(str::to_owned).collect();
        let (mut p, mut last) = (Picked::default(), None);
        p.click(&ids, &mut last, "a", false);
        p.click(&ids, &mut last, "c", true);
        assert_eq!(p.0, ["a", "b", "c"]);
        p.click(&ids, &mut last, "e", false);
        p.click(&ids, &mut last, "g", true);
        assert_eq!(
            p.0,
            ["a", "b", "c", "e", "f", "g"],
            "d stays out: a gap between two runs"
        );
        p.click(&ids, &mut last, "b", false);
        assert!(!p.has("b") && p.has("a") && p.has("c"));
        p.click(&ids, &mut last, "a", true);
        assert!(p.has("b"), "upwards too");
        let mut q = Picked::default();
        q.click(&ids, &mut None, "d", true);
        assert_eq!(
            q.0,
            ["d"],
            "Shift with nothing clicked before is a plain click"
        );
    }

    #[test]
    fn a_sort_survives_the_select() {
        for (sort, value, _) in Sort::ALL {
            assert!(Sort::from_value(value) == sort && sort.value() == value);
        }
        assert!(Sort::from_value("") == Sort::Artist);
    }

    #[test]
    fn for_one_album_only_its_songs_stay_and_nothing_is_set_aside_for_the_whole_library() {
        let mut o = DupOverview {
            groups: songs(),
            spares: 3,
            spare_bytes: 30,
            ..DupOverview::default()
        };
        only_album(
            &mut o,
            &["z/2".to_owned(), "b/2".to_owned(), "elsewhere".to_owned()],
        );
        let ids: Vec<&str> = o.groups.iter().map(|g| g.id.as_str()).collect();
        assert_eq!(
            ids,
            ["c", "b"],
            "b/2 is a flagged copy: its song still counts"
        );
        assert_eq!((o.spares, o.spare_bytes), (0, 0));
    }

    #[test]
    fn a_row_is_kept_while_its_song_is_the_same_and_built_again_when_a_copy_changes() {
        let all = songs();
        assert_eq!(row_key(&all[0]), row_key(&songs()[0]));
        assert_ne!(row_key(&all[0]), row_key(&all[1]));
        let mut flagged = all[0].clone();
        flagged.copies[1].flagged = true;
        assert_ne!(row_key(&all[0]), row_key(&flagged));
        let mut other_keep = all[0].clone();
        other_keep.keep = 1;
        assert_ne!(row_key(&all[0]), row_key(&other_keep));
    }
}
