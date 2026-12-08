//! Tags and names: albums with missing tags and what would fill them, the dry run of the
//! naming convention, and the log of changes. Every change is asked for twice.

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::{Value, json};
use tonearm_proto::tidy::{
    AlbumFix, Blocked, BulkAction, BulkLookup, Issue, LidarrNaming, Lookup, NamePlan, Overview,
    Rename, TidyAlbum, Work,
};

use crate::http;
use crate::ui::{Sheet, store};

const PAGE: usize = 100;
const POLL: Duration = Duration::from_millis(1500);

fn lookup_words(l: Lookup) -> &'static str {
    match l {
        Lookup::Not => "",
        Lookup::Searching => "searching…",
        Lookup::Confident => "confident match",
        Lookup::Choose => "choose a match",
        Lookup::Nothing => "no match",
    }
}

/// A change waiting for its confirmation.
#[derive(Clone)]
struct Ask {
    text: String,
    button: &'static str,
    url: String,
    body: Option<Value>,
}

#[derive(Clone, Copy)]
struct Writes {
    work: RwSignal<Option<Work>>,
    ask: RwSignal<Option<Ask>>,
    /// Bumped to read the work state again.
    poll: RwSignal<u32>,
    /// Bumped when the library changed: the lists are read again.
    rev: RwSignal<u32>,
}

impl Writes {
    /// Whether a change can be asked for now.
    fn open(self) -> bool {
        self.work
            .with(|w| w.as_ref().is_some_and(|w| w.writable && !w.status.running))
    }

    fn button(self, class: &'static str, text: String, ask: Ask) -> impl IntoView {
        view! {
            <button
                class=class
                type="button"
                disabled=move || !self.open()
                on:click=move |_| self.ask.set(Some(ask.clone()))
            >
                {text}
            </button>
        }
    }
}

fn bump(s: RwSignal<u32>) {
    s.try_update(|t| *t = t.wrapping_add(1));
}

#[component]
pub fn Tidy() -> impl IntoView {
    let tab = RwSignal::new(0usize);
    let filter = RwSignal::new(None::<Issue>);
    let w = Writes {
        work: RwSignal::new(None),
        ask: RwSignal::new(None),
        poll: RwSignal::new(0),
        rev: RwSignal::new(0),
    };
    Effect::new(move |_| {
        w.poll.get();
        spawn_local(async move {
            let Ok(new) = http::get::<Work>("/api/tidy/work").await else {
                return;
            };
            let was = w
                .work
                .try_with_untracked(|o| o.as_ref().is_some_and(|o| o.status.running));
            let running = new.status.running;
            w.work.try_set(Some(new));
            if running {
                set_timeout(move || bump(w.poll), POLL);
            } else if was == Some(true) {
                bump(w.rev);
            }
        });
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
            {seg(0, "Tags")}
            {seg(1, "File names")}
            {seg(2, "Changes")}
        </div>
        {move || {
            w.work
                .get()
                .map(|now| {
                    let words = if now.writable {
                        "Nothing is written until you confirm it. No file is ever deleted.".to_owned()
                    } else {
                        now.why
                    };
                    view! {
                        <p class="muted">{words}</p>
                        {now
                            .status
                            .running
                            .then(|| {
                                view! {
                                    <p role="status">
                                        {format!(
                                            "{}: {} of {}",
                                            now.status.what,
                                            now.status.done,
                                            now.status.total,
                                        )}
                                    </p>
                                }
                            })}
                        {now
                            .status
                            .failed
                            .into_iter()
                            .map(|f| view! { <p class="err-msg path" role="alert">{f}</p> })
                            .collect_view()}
                    }
                })
        }}
        {move || {
            w.rev.get();
            match tab.get() {
                0 => view! { <Tags w=w filter=filter/> }.into_any(),
                1 => view! { <Names w=w/> }.into_any(),
                _ => view! { <Changes w=w/> }.into_any(),
            }
        }}
        <Confirm w=w/>
    }
}

#[component]
fn Confirm(w: Writes) -> impl IntoView {
    let st = store();
    let open = RwSignal::new(false);
    Effect::new(move |_| open.set(w.ask.with(Option::is_some)));
    Effect::new(move |_| {
        if !open.get() && w.ask.with_untracked(Option::is_some) {
            w.ask.set(None);
        }
    });
    let go = move || {
        let Some(a) = w.ask.get_untracked() else {
            return;
        };
        w.ask.set(None);
        spawn_local(async move {
            let r = match &a.body {
                Some(body) => http::post(&a.url, body).await,
                None => http::post_empty(&a.url).await,
            };
            match r {
                Ok(_) if a.url == "/api/tidy/lidarr/apply" => bump(w.poll),
                Ok(_) => {
                    // A change that is over before the next look still reloads the lists.
                    w.work.try_update(|o| {
                        if let Some(o) = o {
                            o.status.running = true;
                        }
                    });
                    bump(w.poll);
                }
                Err(e) => st.flash(&e.text),
            }
        });
    };
    view! {
        <Sheet open=open title="Please confirm">
            {move || {
                w.ask
                    .get()
                    .map(|a| {
                        view! {
                            <p>{a.text}</p>
                            <div class="btns">
                                <button class="btn ghost" type="button" on:click=move |_| w.ask.set(None)>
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

#[component]
fn Changes(w: Writes) -> impl IntoView {
    view! {
        {move || {
            let batches = w.work.with(|o| o.as_ref().map(|o| o.batches.clone()).unwrap_or_default());
            if batches.is_empty() {
                return view! { <p class="muted">"No change yet."</p> }.into_any();
            }
            view! {
                <ul class="list changes">
                    {batches
                        .into_iter()
                        .map(|b| {
                            let state = if b.undone {
                                " · undone"
                            } else if b.unfinished {
                                " · not finished"
                            } else {
                                ""
                            };
                            let undo = Ask {
                                text: format!("Undo \u{201c}{}\u{201d}?", b.label),
                                button: "Undo",
                                url: format!("/api/tidy/batch/{}/undo", b.id),
                                body: None,
                            };
                            view! {
                                <li class="path split">
                                    <span>
                                        {b.label}
                                        <small class="muted">
                                            {format!("{} file{}{state}", b.files, if b.files == 1 { "" } else { "s" })}
                                        </small>
                                    </span>
                                    {(!b.undone).then(|| w.button("btn ghost sm", "Undo".into(), undo))}
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            }
                .into_any()
        }}
    }
}

#[component]
fn Tags(w: Writes, filter: RwSignal<Option<Issue>>) -> impl IntoView {
    let st = store();
    let data = RwSignal::new(None::<Result<Overview, String>>);
    let shown = RwSignal::new(PAGE);
    let sel = RwSignal::new(None::<String>);
    let tick = RwSignal::new(0u32);
    Effect::new(move |_| {
        tick.get();
        spawn_local(async move {
            let r = http::get::<Overview>("/api/tidy")
                .await
                .map_err(String::from);
            let running = matches!(&r, Ok(o) if o.job.running);
            data.try_set(Some(r));
            if running {
                set_timeout(
                    move || {
                        tick.try_update(|t| *t = t.wrapping_add(1));
                    },
                    POLL,
                );
            }
        });
    });
    let send = move |action: BulkAction| {
        spawn_local(async move {
            if let Err(e) = http::post("/api/tidy/lookup", &BulkLookup { action }).await {
                st.flash(&e.text);
            }
            tick.try_update(|t| *t = t.wrapping_add(1));
        });
    };
    view! {
        {move || match data.get() {
            None => view! { <p class="muted" role="status">"Reading the tags…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
            Some(Ok(o)) => {
                let f = filter.get();
                let list: Vec<TidyAlbum> = o
                    .albums
                    .iter()
                    .filter(|a| f.is_none_or(|i| a.issues.contains(&i)))
                    .cloned()
                    .collect();
                let more = list.len().saturating_sub(shown.get());
                let job = o.job.clone();
                let confident = o.albums.iter().filter(|a| a.lookup == Lookup::Confident).count();
                let chip = move |i: Option<Issue>, text: String| {
                    view! {
                        <button
                            class="chip"
                            type="button"
                            aria-pressed=(filter.get() == i).to_string()
                            on:click=move |_| {
                                shown.set(PAGE);
                                filter.set(i);
                            }
                        >
                            {text}
                        </button>
                    }
                };
                view! {
                    <h2 class="big-h">
                        {format!("{} of {} albums to fix", o.albums.len(), o.scanned)}
                    </h2>
                    <div class="chips" role="group" aria-label="Filter by problem">
                        {chip(None, format!("All · {}", o.albums.len()))}
                        {o
                            .counts
                            .iter()
                            .map(|c| chip(Some(c.issue), format!("{} · {}", c.issue.words(), c.albums)))
                            .collect_view()}
                    </div>
                    {o
                        .online
                        .then(|| {
                            if job.running {
                                view! {
                                    <div class="job" role="status">
                                        <p class="rt">{format!("Looked up {} of {}", job.done, job.total)}</p>
                                        <p class="muted">{job.current.clone()}</p>
                                        <button class="btn ghost" type="button" on:click=move |_| send(BulkAction::Cancel)>
                                            "Stop"
                                        </button>
                                    </div>
                                }
                                    .into_any()
                            } else {
                                view! {
                                    <button class="btn" type="button" on:click=move |_| send(BulkAction::Start)>
                                        "Look up all on MusicBrainz"
                                    </button>
                                }
                                    .into_any()
                            }
                        })}
                    {(confident > 0 && !job.running)
                        .then(|| {
                            let ask = Ask {
                                text: format!(
                                    "Write the suggested tags into the files of {confident} albums? Each batch can be undone.",
                                ),
                                button: "Write tags",
                                url: "/api/tidy/apply-confident".into(),
                                body: None,
                            };
                            w.button("btn", format!("Fix all confident ones ({confident})"), ask)
                        })}
                    {(f == Some(Issue::Spelling))
                        .then(|| {
                            view! {
                                <h3 class="gh">"Spellings"</h3>
                                <ul class="list">
                                    {o
                                        .spellings
                                        .iter()
                                        .flat_map(|g| {
                                            let others = g.names.len().saturating_sub(1);
                                            g.names
                                                .iter()
                                                .map(|n| {
                                                    let ask = Ask {
                                                        text: format!(
                                                            "Write \u{201c}{}\u{201d} over {others} other spelling(s)?",
                                                            n.name,
                                                        ),
                                                        button: "Write tags",
                                                        url: "/api/tidy/spelling".into(),
                                                        body: Some(json!({ "name": n.name })),
                                                    };
                                                    view! {
                                                        <li class="path split">
                                                            <span>
                                                                {n.name.clone()}
                                                                <small class="muted">
                                                                    {n.tracks} {if n.tracks == 1 { " track" } else { " tracks" }}
                                                                </small>
                                                            </span>
                                                            {w.button("btn ghost sm", "Use".into(), ask)}
                                                        </li>
                                                    }
                                                })
                                                .collect::<Vec<_>>()
                                        })
                                        .collect_view()}
                                </ul>
                                <h3 class="gh">"Albums"</h3>
                            }
                        })}
                    <ul class="list tidy">
                        {list
                            .into_iter()
                            .take(shown.get())
                            .map(|a| {
                                let id = a.id.clone();
                                let title = if a.title.is_empty() { a.folder.clone() } else { a.title.clone() };
                                let what = a.issues.iter().map(|i| i.words()).collect::<Vec<_>>().join(" · ");
                                view! {
                                    <li>
                                        <button class="row" type="button" on:click=move |_| sel.set(Some(id.clone()))>
                                            <span class="rt">
                                                {title}
                                                {(!a.artist.is_empty())
                                                    .then(|| view! { <span class="muted">" · " {a.artist.clone()}</span> })}
                                                <small>{what}</small>
                                            </span>
                                            <span class="val">{lookup_words(a.lookup)}</span>
                                        </button>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                    {(more > 0)
                        .then(|| {
                            view! {
                                <button class="btn ghost" type="button" on:click=move |_| shown.update(|n| *n += PAGE)>
                                    {format!("Show more ({more})")}
                                </button>
                            }
                        })}
                }
                    .into_any()
            }
        }}
        <Fix w=w sel=sel online=Signal::derive(move || matches!(data.get(), Some(Ok(o)) if o.online)) changed=tick/>
    }
}

/// The sheet of one album: its problems and the candidates.
#[component]
fn Fix(
    w: Writes,
    sel: RwSignal<Option<String>>,
    online: Signal<bool>,
    changed: RwSignal<u32>,
) -> impl IntoView {
    let st = store();
    let open = RwSignal::new(false);
    let fix = RwSignal::new(None::<Result<AlbumFix, String>>);
    let tick = RwSignal::new(0u32);
    Effect::new(move |_| {
        tick.get();
        let Some(id) = sel.get() else {
            return;
        };
        open.set(true);
        spawn_local(async move {
            let url = format!("/api/tidy/album/{}", http::seg(&id));
            let r = http::get::<AlbumFix>(&url).await.map_err(String::from);
            if sel.try_get_untracked().flatten() != Some(id) {
                return;
            }
            if matches!(&r, Ok(f) if f.album.lookup == Lookup::Searching) {
                set_timeout(
                    move || {
                        tick.try_update(|t| *t = t.wrapping_add(1));
                    },
                    POLL,
                );
            }
            fix.try_set(Some(r));
        });
    });
    Effect::new(move |_| {
        if !open.get() && sel.with_untracked(Option::is_some) {
            sel.set(None);
            fix.set(None);
            changed.update(|t| *t = t.wrapping_add(1));
        }
    });
    Effect::new(move |_| {
        if w.work
            .with(|o| o.as_ref().is_some_and(|o| o.status.running))
        {
            open.set(false);
        }
    });
    let search = move || {
        let Some(id) = sel.get_untracked() else {
            return;
        };
        spawn_local(async move {
            let url = format!("/api/tidy/album/{}/search", http::seg(&id));
            if let Err(e) = http::post_empty(&url).await {
                st.flash(&e.text);
            }
            tick.try_update(|t| *t = t.wrapping_add(1));
        });
    };
    view! {
        <Sheet open=open title="Suggested tags">
            {move || match fix.get() {
                None => view! { <p class="muted" role="status">"Loading…"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(f)) => {
                    let searching = f.album.lookup == Lookup::Searching;
                    let version = f.version.clone();
                    let apply = format!("/api/tidy/album/{}/apply", http::seg(&f.album.id));
                    view! {
                        <p class="path">{f.album.folder.clone()} " · " {f.album.tracks} " tracks"</p>
                        <p class="muted">
                            {f.album.issues.iter().map(|i| i.words()).collect::<Vec<_>>().join(" · ")}
                        </p>
                        {online
                            .get()
                            .then(|| {
                                view! {
                                    <button class="btn" type="button" disabled=searching on:click=move |_| search()>
                                        {if searching { "Asking MusicBrainz…" } else { "Look up on MusicBrainz" }}
                                    </button>
                                }
                            })}
                        {f.note.clone().map(|n| view! { <p class="err-msg" role="alert">{n}</p> })}
                        {(f.candidates.is_empty() && !searching)
                            .then(|| view! { <p class="muted">"No suggestion yet."</p> })}
                        {f
                            .candidates
                            .into_iter()
                            .enumerate()
                            .map(|(i, c)| {
                                let write = (!c.changes.is_empty())
                                    .then(|| {
                                        let ask = Ask {
                                            text: format!(
                                                "Write {} tag changes from {} into the files?",
                                                c.changes.len(),
                                                c.source,
                                            ),
                                            button: "Write tags",
                                            url: apply.clone(),
                                            body: Some(json!({ "version": version, "candidate": i })),
                                        };
                                        w.button("btn", "Write these tags".into(), ask)
                                    });
                                view! {
                                    <h3 class="gh">
                                        {c.source.clone()} {c.confident.then_some(" · confident")}
                                    </h3>
                                    <p class="path muted">{c.label.clone()}</p>
                                    {write}
                                    {c
                                        .changes
                                        .is_empty()
                                        .then(|| view! { <p class="muted">"Nothing to add from this one."</p> })}
                                    <ul class="list">
                                        {c
                                            .changes
                                            .into_iter()
                                            .map(|ch| {
                                                let old = if ch.old.is_empty() { "empty".to_owned() } else { ch.old };
                                                let file = ch.file.rsplit('/').next().unwrap_or_default().to_owned();
                                                view! {
                                                    <li class="path">
                                                        <small class="muted">{file} " · " {ch.field}</small>
                                                        <span class="muted">{old} " → "</span>
                                                        {ch.new}
                                                    </li>
                                                }
                                            })
                                            .collect_view()}
                                    </ul>
                                }
                            })
                            .collect_view()}
                    }
                        .into_any()
                }
            }}
        </Sheet>
    }
}

#[component]
fn Names(w: Writes) -> impl IntoView {
    let plan = RwSignal::new(None::<Result<NamePlan, String>>);
    let renames = RwSignal::new(Vec::<Rename>::new());
    let blocked = RwSignal::new(Vec::<Blocked>::new());
    let offset = RwSignal::new(0usize);
    let lidarr = RwSignal::new(None::<LidarrNaming>);
    Effect::new(move |_| {
        let at = offset.get();
        spawn_local(async move {
            let r = http::get::<NamePlan>(&format!("/api/tidy/names/{at}")).await;
            if let Ok(p) = &r {
                renames.try_update(|v| v.extend(p.items.iter().cloned()));
                blocked.try_update(|v| v.extend(p.blocked_items.iter().cloned()));
            }
            plan.try_set(Some(r.map_err(String::from)));
        });
    });
    Effect::new(move |_| {
        w.poll.get();
        spawn_local(async move {
            if let Ok(l) = http::get::<LidarrNaming>("/api/tidy/lidarr").await {
                lidarr.try_set(Some(l));
            }
        });
    });
    view! {
        {move || match plan.get() {
            None => view! { <p class="muted" role="status">"Working out the new names…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
            Some(Ok(p)) => {
                let more = renames.with(Vec::len) < p.renames as usize || p.blocked_items.len() == 200;
                view! {
                    <h2 class="big-h">{format!("{} files to rename", p.renames)}</h2>
                    <p class="muted">
                        {format!(
                            "Into {} folders · {} other files move along · {} already right · {} left alone",
                            p.folders,
                            p.others,
                            p.ok,
                            p.blocked,
                        )}
                    </p>
                    <p class="path muted">
                        "Album Artist / Year - Album / 01 - Title (discs: 1-01 · compilations: 01 - Artist - Title)"
                    </p>
                    {(p.renames > 0)
                        .then(|| {
                            let ask = Ask {
                                text: format!(
                                    "Rename {} files into {} folders? Playlists, ratings and play counts follow, and each batch can be undone.",
                                    p.renames,
                                    p.folders,
                                ),
                                button: "Rename",
                                url: "/api/tidy/rename".into(),
                                body: Some(json!({ "album": null })),
                            };
                            w.button("btn", "Rename all".into(), ask)
                        })}
                    {(p.blocked > 0)
                        .then(|| {
                            view! {
                                <p class="muted">
                                    "Fix the tags first: files with missing tags are left alone (listed at the end)."
                                </p>
                            }
                        })}
                    <ul class="list names">
                        {move || {
                            let mut last = String::new();
                            renames
                                .get()
                                .into_iter()
                                .map(|r| {
                                    let head = (r.album != last)
                                        .then(|| {
                                            last.clone_from(&r.album);
                                            let folder = r.to.rsplit_once('/').map_or("", |p| p.0).to_owned();
                                            let ask = Ask {
                                                text: format!("Rename the files of this album into {folder}?"),
                                                button: "Rename",
                                                url: "/api/tidy/rename".into(),
                                                body: Some(json!({ "album": r.album })),
                                            };
                                            view! {
                                                <li class="path split">
                                                    <strong>{folder}</strong>
                                                    {w.button("btn ghost sm", "Rename".into(), ask)}
                                                </li>
                                            }
                                        });
                                    view! {
                                        {head}
                                        <li class="path">
                                            <small class="muted">{r.from}</small>
                                            "→ " {r.to}
                                        </li>
                                    }
                                })
                                .collect_view()
                        }}
                    </ul>
                    {(p.blocked > 0)
                        .then(|| {
                            view! {
                                <h3 class="gh">"Left alone until fixed"</h3>
                                <ul class="list blocked">
                                    {blocked
                                        .get()
                                        .into_iter()
                                        .map(|b| {
                                            view! {
                                                <li class="path">
                                                    {b.folder}
                                                    <small class="muted">{format!("{} files · {}", b.files, b.reason)}</small>
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                            }
                        })}
                    {more
                        .then(|| {
                            view! {
                                <button class="btn ghost" type="button" on:click=move |_| offset.update(|n| *n += 200)>
                                    "Show more"
                                </button>
                            }
                        })}
                }
                    .into_any()
            }
        }}
        {move || {
            lidarr
                .get()
                .filter(|l| l.set_up)
                .map(|l| {
                    let apply = (l.error.is_none() && !l.matches)
                        .then(|| {
                            let ask = Ask {
                                text: "Change Lidarr's naming to the values shown? Its other settings stay as they are."
                                    .into(),
                                button: "Apply to Lidarr",
                                url: "/api/tidy/lidarr/apply".into(),
                                body: None,
                            };
                            view! {
                                <button class="btn" type="button" on:click=move |_| w.ask.set(Some(ask.clone()))>
                                    "Apply to Lidarr"
                                </button>
                            }
                        });
                    view! {
                        <h3 class="gh">"Lidarr's naming"</h3>
                        {l.error.map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
                        {l.matches.then(|| view! { <p class="muted">"Lidarr names files the same way."</p> })}
                        <ul class="list lidarr">
                            {l
                                .settings
                                .into_iter()
                                .map(|s| {
                                    let same = s.current == s.wanted;
                                    view! {
                                        <li class="path">
                                            <small class="muted">{s.name}</small>
                                            {s.current}
                                            {(!same).then(|| view! { <span class="to">"→ " {s.wanted}</span> })}
                                        </li>
                                    }
                                })
                                .collect_view()}
                        </ul>
                        {(!l.write_tags.is_empty())
                            .then(|| {
                                view! {
                                    <p class="muted">
                                        "Lidarr's \u{201c}write audio tags\u{201d} is " {l.write_tags}
                                        " and stays that way."
                                    </p>
                                }
                            })}
                        {apply}
                    }
                })
        }}
    }
}
