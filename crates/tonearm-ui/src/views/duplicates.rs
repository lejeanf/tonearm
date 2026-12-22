use std::collections::HashMap;
use std::time::Duration;

use crate::ui::Seg;
use crate::ui::{LOADING, failed, fetch_into, loading};
use leptos::ev::MouseEvent;
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::Command;
use tonearm_proto::duplicates::{
    DupCopy, DupGroup, DupList, DupOverview, fmt_bytes, songs_with_copies,
};
use tonearm_proto::library::LibItem;
use tonearm_proto::tidy::{WorkStatus, plural};

use super::bin_table::{Ask, Columns, Confirm, Job, Picked, Row, Table, bump, send, wait_for};
use super::seek::{Wave, WaveSeek};
use crate::http;
use crate::live::{Live, fmt_ms};
use crate::route::Route;
use crate::ui::Ic;
use crate::ws::Conn;

const PAGE: usize = 100;
const POLL: Duration = Duration::from_millis(1500);

fn folder(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(d, _)| d)
}

fn quality(c: &DupCopy) -> String {
    if c.lossless || c.kbps == 0 {
        c.format.clone()
    } else {
        format!("{} {} kbps", c.format, c.kbps)
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Sort {
    Artist,
    Album,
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

fn listed(groups: &[DupGroup], sort: Sort, shown: usize) -> Vec<String> {
    ordered(groups.to_vec(), sort)
        .into_iter()
        .take(shown)
        .map(|g| g.id)
        .collect()
}

type Keeps = HashMap<String, usize>;

fn forms(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

fn kept(g: &DupGroup, keeps: &Keeps) -> usize {
    keeps
        .get(&g.id)
        .copied()
        .filter(|i| g.copies.get(*i).is_some_and(|c| !c.flagged))
        .unwrap_or(g.keep)
}

#[derive(Default)]
struct Plan {
    songs: usize,
    suggested: usize,
    flag: Vec<String>,
    spare: Vec<String>,
    spare_bytes: u64,
}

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

fn standing(o: &DupOverview) -> String {
    if o.writable {
        wait_for(&o.job)
    } else {
        o.why.clone()
    }
}

fn way_out(trash_bytes: u64) -> Option<String> {
    (trash_bytes > 0).then(|| format!("Empty the trash (frees {})", fmt_bytes(trash_bytes)))
}

fn album(g: &DupGroup) -> &str {
    g.copies.get(g.keep).map_or("", |c| c.album.as_str())
}

fn only_album(o: &mut DupOverview, album: u32) {
    o.groups
        .retain(|g| g.copies.iter().any(|c| c.album_id == album));
    o.spares = 0;
    o.spare_bytes = 0;
}

#[component]
pub fn Duplicates(of: Option<u32>) -> impl IntoView {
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
            if let (Some(album), Ok(o)) = (of, &mut r) {
                only_album(o, album);
            }
            let again = !matches!(&r, Ok(o) if o.ready && !o.checking);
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
    let stands = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => standing(o),
            _ => String::new(),
        })
    });
    let job = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => o.job.clone(),
            _ => WorkStatus::default(),
        })
    });
    let retry = Signal::derive(move || data.with(|d| matches!(d, Some(Ok(o)) if o.retry)));
    view! {
        <Seg label="Show" options=&["To review", "Flagged"] value=tab/>
        {move || {
            data.with(|d| match d {
                Some(Ok(o)) if !o.writable => Some(view! { <p class="muted">{o.why.clone()}</p> }.into_any()),
                Some(Ok(_)) => {
                    Some(
                        view! {
                            <p class="muted">
                                "Flagged copies are hidden from the library. Exact copies move to the trash, where you can restore them. Nothing is deleted until you empty the trash."
                            </p>
                        }
                            .into_any(),
                    )
                }
                _ => None,
            })
        }}
        <Job job=job retry=retry rev=rev to_trash=true/>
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
            0 => view! { <Review data=data ask=ask rev=rev writable=writable stands=stands sort=sort picked=picked keeps=keeps/> }.into_any(),
            _ => view! { <Flagged rev=rev writable=writable/> }.into_any(),
        }}
        <Confirm ask=ask rev=rev/>
    }
}

#[derive(Clone, PartialEq)]
enum Top {
    Loading,
    Failed(String),
    Reading,
    Ready {
        songs: usize,
        checking: Option<String>,
        spares: usize,
        spare_size: String,
    },
}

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
fn Blocked(why: Signal<String>, #[prop(optional, into)] frees: Signal<u64>) -> impl IntoView {
    move || {
        let why = why.get();
        (!why.is_empty()).then(|| {
            view! {
                <p class="blocked" role="status">
                    {why}
                    {way_out(frees.get())
                        .map(|text| view! { " " <a class="link" href=Route::Trash.href()>{text}</a> })}
                </p>
            }
        })
    }
}

#[component]
fn Review(
    data: RwSignal<Option<Result<DupOverview, String>>>,
    ask: RwSignal<Option<Ask>>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
    stands: Memo<String>,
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
    let no_room = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => o.aside_blocked.clone(),
            _ => String::new(),
        })
    });
    let frees = Signal::derive(move || {
        data.with(|d| match d {
            Some(Ok(o)) => o.trash_bytes,
            _ => 0,
        })
    });
    let going = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => picked.with(|p| {
                keeps.with(|k| {
                    let plan = plan(&o.groups, p, k);
                    (plan.flag.len(), plan.spare.len())
                })
            }),
            _ => (0, 0),
        })
    });
    let stuck =
        Memo::new(move |_| no_room.with(|w| !w.is_empty()) && going.with(|(_, spare)| *spare > 0));
    let can_fix = move || writable.get() && !(stuck.get() && going.get().0 == 0);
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
        let spare = if stuck.get_untracked() {
            Vec::new()
        } else {
            spare
        };
        let mut does = Vec::new();
        if stuck.get_untracked() {
            does.push(format!(
                "{} left in the list, because the disk is full",
                forms(going.get_untracked().1, "exact copy is", "exact copies are"),
            ));
        }
        if !spare.is_empty() {
            does.push(format!(
                "{} moved to the trash ({})",
                forms(spare.len(), "exact copy is", "exact copies are"),
                fmt_bytes(bytes),
            ));
        }
        if !flag.is_empty() {
            does.push(format!(
                "{} flagged and hidden from the library",
                forms(flag.len(), "other copy is", "other copies are"),
            ));
        }
        if flag.is_empty() && spare.is_empty() {
            return;
        }
        ask.set(Some(Ask {
            text: format!(
                "Fix {}? {}. {} Nothing is deleted: Flagged and the trash let you undo it.",
                plural(u32::try_from(songs).unwrap_or(u32::MAX), "song"),
                does.join("; "),
                match suggested {
                    0 => "The copy chosen in each row is kept.".to_owned(),
                    n if n == songs => "The suggested copy is kept.".to_owned(),
                    n => format!(
                        "The copy chosen in each row is kept; for {} that is the suggested one.",
                        plural(u32::try_from(n).unwrap_or(u32::MAX), "song"),
                    ),
                },
            ),
            button: "Fix",
            url: "/api/duplicates/fix",
            body: Some(json!({ "flag": flag, "aside": spare })),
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
        Top::Loading => loading("Looking for duplicates\u{2026}"),
        Top::Failed(e) => failed(e),
        Top::Reading => loading("Reading the library\u{2026}"),
        Top::Ready {
            songs,
            checking,
            spares,
            spare_size,
        } => {
            let set_aside = Ask {
                text: format!(
                    "Move {} ({}) to the trash? They leave the library; you can restore them from the trash, or delete them for good by emptying it.",
                    forms(spares, "exact copy", "exact copies"),
                    spare_size.clone(),
                ),
                button: "Move to trash",
                url: "/api/duplicates/set-aside",
                body: None,
            };
            view! {
                <div class="dup-top">
                    <h2 class="big-h">{songs_with_copies(u32::try_from(songs).unwrap_or(u32::MAX))}</h2>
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
                                disabled=move || !writable.get() || no_room.with(|w| !w.is_empty())
                                on:click=move |_| ask.set(Some(set_aside.clone()))
                            >
                                {format!("Set aside {} ({spare_size})", forms(spares, "exact copy", "exact copies"))}
                            </button>
                            <Show when=move || !stuck.get()>
                                <Blocked why=no_room.into() frees=frees/>
                            </Show>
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
                                            <button class="btn" type="button" disabled=move || !can_fix() on:click=fix>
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
                            <Show when=move || picked.with(|p| !p.0.is_empty())>
                                <Blocked why=stands.into()/>
                                <Show when=move || stuck.get()>
                                    <Blocked why=no_room.into() frees=frees/>
                                </Show>
                            </Show>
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
                    view! { <GroupRow g open picked keeps place tick advance rev writable stands/> }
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

#[component]
fn GroupRow(
    g: DupGroup,
    open: RwSignal<Option<String>>,
    picked: RwSignal<Picked>,
    keeps: RwSignal<Keeps>,
    place: Signal<Option<(usize, usize)>>,
    tick: Callback<(String, bool)>,
    advance: Callback<String>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
    stands: Memo<String>,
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
        forms(live, "copy", "copies"),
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
                        forms(spare.len(), "exact copy", "exact copies"),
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
                    .then(|| view! { <Compare g=song.get_value() chosen keeps place advance rev writable stands/> })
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

#[component]
fn Compare(
    g: DupGroup,
    chosen: Memo<usize>,
    keeps: RwSignal<Keeps>,
    place: Signal<Option<(usize, usize)>>,
    advance: Callback<String>,
    rev: RwSignal<u32>,
    writable: Signal<bool>,
    stands: Memo<String>,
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
            <Blocked why=stands.into()/>
        </div>
    }
}

#[component]
fn Flagged(rev: RwSignal<u32>, writable: Signal<bool>) -> impl IntoView {
    let list = RwSignal::new(None::<Result<DupList, String>>);
    let picked = RwSignal::new(Picked::default());
    Effect::new(move |_| {
        rev.get();
        fetch_into(list, "/api/duplicates/flagged");
    });
    let state = Memo::new(move |_| {
        list.with(|d| {
            d.as_ref().map(|r| {
                r.as_ref()
                    .map(|l| l.items.is_empty())
                    .map_err(String::clone)
            })
        })
    });
    let head = Memo::new(move |_| {
        list.with(|d| match d {
            Some(Ok(l)) => format!(
                "{} \u{b7} {}",
                forms(l.items.len(), "copy", "copies"),
                fmt_bytes(l.bytes)
            ),
            _ => String::new(),
        })
    });
    let rows = Memo::new(move |_| {
        list.with(|d| match d {
            Some(Ok(l)) => l
                .items
                .iter()
                .map(|i| Row {
                    key: i.path.clone(),
                    title: i.title.clone(),
                    artist: i.artist.clone(),
                    under: i.path.clone(),
                    bytes: i.bytes,
                    since_ms: i.since_ms,
                })
                .collect(),
            _ => Vec::new(),
        })
    });
    let act = Callback::new(move |paths: Vec<String>| {
        send(
            "/api/duplicates/unflag",
            Some(json!({ "paths": paths })),
            move || bump(rev),
        );
    });
    let cols = Columns {
        what: "Song \u{b7} file",
        size: "Size \u{b7} flagged",
        label: "Copies flagged",
        every: "Select every copy listed",
        verb: "Unflag",
    };
    move || match state.get() {
        None => loading(LOADING),
        Some(Err(e)) => failed(e),
        Some(Ok(true)) => view! { <p class="muted">"No copy is flagged."</p> }.into_any(),
        Some(Ok(false)) => view! {
            <h2 class="big-h">{move || head.get()}</h2>
            <Table rows=rows picked=picked cols=cols writable=writable act=act/>
        }
        .into_any(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    fn song(id: &str, artist: &str, album: &str, copies: &[(&str, bool, bool)]) -> DupGroup {
        let copies: Vec<Value> = copies
            .iter()
            .map(|(path, spare, flagged)| {
                json!({
                    "path": path, "album": album, "album_id": path.len(), "format": "FLAC", "lossless": true, "kbps": 0,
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
    fn a_button_that_cannot_work_says_why_and_what_frees_space() {
        let mut o = DupOverview {
            writable: true,
            ..DupOverview::default()
        };
        assert_eq!(standing(&o), "");
        o.job.running = true;
        o.job.what = "Fixing".into();
        assert!(standing(&o).contains("Fixing"), "{}", standing(&o));
        o.writable = false;
        o.why = "read-only".into();
        assert_eq!(standing(&o), "read-only");
        assert_eq!(way_out(0), None, "an empty trash frees nothing");
        assert!(way_out(3 << 30).is_some_and(|t| t.contains("GB")));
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
        o.groups[2].copies[1].album_id = 77;
        o.groups[0].copies[0].album_id = 77;
        only_album(&mut o, 77);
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
