//! The Albums and Artists tabs of Tags & names.

use std::collections::BTreeMap;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::tidy::{
    AlbumFix, ApplyConfident, BulkAction, BulkLookup, Change, Issue, Lookup, Overview, Pick,
    SpellingGroup, Sure, TidyAlbum,
};

use super::tidy::{Ask, POLL, Writes, plural};
use crate::http;
use crate::ui::{Ic, Store, store};

const PAGE: usize = 100;
/// Certain albums shown before "Show all".
const FIRST_SURE: usize = 3;

fn short(i: Issue) -> &'static str {
    match i {
        Issue::Title => "title",
        Issue::Artist => "artist",
        Issue::AlbumArtist => "album artist",
        Issue::Album => "album",
        Issue::Track => "track no.",
        Issue::Disc => "disc no.",
        Issue::Year => "year",
        Issue::Genre => "genre",
        Issue::MixedAlbumArtist => "album artists differ",
        Issue::MixedYear => "years differ",
        Issue::Placeholder => "placeholder name",
        Issue::TitlePattern => "number and artist in titles",
        Issue::Garbled => "garbled text",
        // Said elsewhere: the folded group and the Artists tab.
        Issue::MbId | Issue::Spelling => "",
    }
}

fn problems(a: &TidyAlbum) -> String {
    let mixed = a.issues.contains(&Issue::MixedAlbumArtist);
    let words: Vec<&str> = a
        .issues
        .iter()
        .filter(|i| !(mixed && **i == Issue::AlbumArtist))
        .map(|i| short(*i))
        .filter(|w| !w.is_empty())
        .collect();
    if words.is_empty() {
        "not linked to MusicBrainz".into()
    } else {
        words.join(", ")
    }
}

fn will_change(s: &Sure) -> String {
    let list = |v: &[String]| v.join(", ").to_lowercase();
    let mut out = Vec::new();
    if !s.replaces.is_empty() {
        out.push(format!("replaces {}", list(&s.replaces)));
    }
    if !s.adds.is_empty() {
        out.push(format!("adds {}", list(&s.adds)));
    }
    if out.is_empty() {
        "adds MusicBrainz ids".into()
    } else {
        out.join(" · ")
    }
}

fn title_of(a: &TidyAlbum) -> String {
    if a.title.is_empty() {
        a.folder.clone()
    } else {
        a.title.clone()
    }
}

/// An artist spelling alone is settled on the Artists tab.
fn listed(a: &TidyAlbum) -> bool {
    a.sure.is_some() || a.issues.iter().any(|i| *i != Issue::Spelling)
}

/// Nothing is wrong that anyone would see or hear.
fn unlinked_only(a: &TidyAlbum) -> bool {
    a.issues
        .iter()
        .all(|i| matches!(i, Issue::MbId | Issue::Spelling))
}

fn picks(albums: &[TidyAlbum]) -> ApplyConfident {
    ApplyConfident {
        albums: albums
            .iter()
            .filter_map(|a| {
                a.sure.as_ref().map(|s| Pick {
                    id: a.id.clone(),
                    version: s.version,
                })
            })
            .collect(),
    }
}

fn apply_ask(text: String, albums: &[TidyAlbum]) -> Ask {
    Ask {
        text,
        button: "Write tags",
        url: "/api/tidy/apply-confident".into(),
        body: serde_json::to_value(picks(albums)).ok(),
    }
}

#[derive(Clone, Copy)]
struct Scanned {
    data: RwSignal<Option<Result<Overview, String>>>,
    tick: RwSignal<u32>,
}

impl Scanned {
    /// The overview, read again after a write and while a lookup runs. The page stays up.
    fn new(w: Writes) -> Self {
        let s = Self {
            data: RwSignal::new(None),
            tick: RwSignal::new(0),
        };
        Effect::new(move |_| {
            s.tick.get();
            w.rev.get();
            spawn_local(async move {
                let r = http::get::<Overview>("/api/tidy")
                    .await
                    .map_err(String::from);
                let busy = matches!(&r, Ok(o) if o.job.running
                    || o.albums.iter().any(|a| a.lookup == Lookup::Searching));
                s.data.try_set(Some(r));
                if busy {
                    set_timeout(move || s.again(), POLL);
                }
            });
        });
        s
    }

    fn again(self) {
        self.tick.try_update(|t| *t = t.wrapping_add(1));
    }

    fn read<T: Default>(self, f: impl FnOnce(&Overview) -> T) -> T {
        self.data.with(|d| match d {
            Some(Ok(o)) => f(o),
            _ => T::default(),
        })
    }

    /// 0 loading, 1 failed, 2 read.
    fn state(self) -> Memo<u8> {
        Memo::new(move |_| {
            self.data.with(|d| match d {
                None => 0,
                Some(Err(_)) => 1,
                Some(Ok(_)) => 2,
            })
        })
    }

    fn waiting(self, state: u8) -> AnyView {
        if state == 0 {
            view! { <p class="muted" role="status">"Reading the tags…"</p> }.into_any()
        } else {
            let e = self.data.with_untracked(|d| match d {
                Some(Err(e)) => e.clone(),
                _ => String::new(),
            });
            view! { <p class="err-msg" role="alert">{e}</p> }.into_any()
        }
    }

    fn lookup(self, st: Store, action: BulkAction) {
        spawn_local(async move {
            if let Err(e) = http::post("/api/tidy/lookup", &BulkLookup { action }).await {
                st.flash(&e.text);
            }
            self.again();
        });
    }

    fn lookup_one(self, st: Store, id: String) {
        spawn_local(async move {
            let url = format!("/api/tidy/album/{}/search", http::seg(&id));
            if let Err(e) = http::post_empty(&url).await {
                st.flash(&e.text);
            }
            self.again();
        });
    }
}

#[derive(Clone, Copy)]
struct Row {
    w: Writes,
    s: Scanned,
    open: RwSignal<Option<String>>,
    writable: Memo<bool>,
    online: Memo<bool>,
}

impl Row {
    /// What a folded row offers.
    fn action(
        self,
        st: Store,
        a: &TidyAlbum,
        toggle: impl Fn() + Copy + Send + 'static,
    ) -> AnyView {
        let title = title_of(a);
        let plain = |text: &'static str| {
            view! {
                <button class="btn ghost" type="button" aria-label=format!("{text}: {title}") on:click=move |_| toggle()>
                    {text}
                </button>
            }
            .into_any()
        };
        if let Some(sure) = &a.sure {
            if !self.writable.get() {
                return plain("Preview");
            }
            let ask = apply_ask(
                format!(
                    "Write into the files of \u{201c}{title}\u{201d}: {}? It can be undone.",
                    will_change(sure)
                ),
                std::slice::from_ref(a),
            );
            let w = self.w;
            return view! {
                <button
                    class="btn ghost"
                    type="button"
                    aria-label=format!("Fix: {title}")
                    disabled=move || !w.open()
                    on:click=move |_| w.ask.set(Some(ask.clone()))
                >
                    "Fix"
                </button>
            }
            .into_any();
        }
        match a.lookup {
            Lookup::Choose => plain("Choose"),
            Lookup::Searching => view! {
                <button class="btn ghost" type="button" disabled=true>
                    "Searching…"
                </button>
            }
            .into_any(),
            Lookup::Not if self.online.get() => {
                let id = a.id.clone();
                let s = self.s;
                view! {
                    <button
                        class="btn ghost"
                        type="button"
                        aria-label=format!("Look up: {title}")
                        on:click=move |_| s.lookup_one(st, id.clone())
                    >
                        "Look up"
                    </button>
                }
                .into_any()
            }
            _ => plain("Review"),
        }
    }

    /// One album: a row that unfolds into its releases and what the chosen one would change.
    fn album(self, st: Store, a: TidyAlbum) -> impl IntoView {
        let id = StoredValue::new(a.id.clone());
        let open =
            Memo::new(move |_| id.with_value(|id| self.open.with(|o| o.as_ref() == Some(id))));
        let toggle = move || {
            let next = (!open.get_untracked()).then(|| id.get_value());
            self.open.set(next);
        };
        let fix = RwSignal::new(None::<Result<AlbumFix, String>>);
        let chosen = RwSignal::new(0usize);
        let tick = RwSignal::new(0u32);
        Effect::new(move |_| {
            tick.get();
            self.w.rev.get();
            if !open.get() {
                return;
            }
            spawn_local(async move {
                let url = format!("/api/tidy/album/{}", http::seg(&id.get_value()));
                let r = http::get::<AlbumFix>(&url).await.map_err(String::from);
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
        let search = move || {
            spawn_local(async move {
                let url = format!("/api/tidy/album/{}/search", http::seg(&id.get_value()));
                if let Err(e) = http::post_empty(&url).await {
                    st.flash(&e.text);
                }
                tick.try_update(|t| *t = t.wrapping_add(1));
            });
        };
        let title = title_of(&a);
        let words = a.sure.as_ref().map_or_else(|| problems(&a), will_change);
        let sub = if a.artist.is_empty() {
            words.clone()
        } else {
            format!("{} · {words}", a.artist)
        };
        let label = title.clone();
        let w = self.w;
        let writes = move || {
            fix.with(|f| {
                matches!(f, Some(Ok(f)) if f.candidates.get(chosen.get()).is_some_and(|c| !c.changes.is_empty()))
            })
        };
        let write = move || {
            let i = chosen.get_untracked();
            let Some(Ok(f)) = fix.get_untracked() else {
                return;
            };
            let Some(c) = f.candidates.get(i) else {
                return;
            };
            let from = if c.release.is_some() {
                "this release"
            } else {
                "the file and folder names"
            };
            w.ask.set(Some(Ask {
                text: format!(
                    "Write {} tag changes from {from} into the files? It can be undone.",
                    c.changes.len()
                ),
                button: "Write tags",
                url: format!("/api/tidy/album/{}/apply", http::seg(&f.album.id)),
                body: Some(json!({ "version": f.version, "candidate": i })),
            }));
        };
        let album = StoredValue::new(a.clone());
        let action = move || {
            if open.get() && self.writable.get() {
                let label = format!("Write: {}", album.with_value(title_of));
                view! {
                    <button
                        class="btn"
                        type="button"
                        aria-label=label
                        disabled=move || !w.open() || !writes()
                        on:click=move |_| write()
                    >
                        "Write"
                    </button>
                }
                .into_any()
            } else {
                album.with_value(|a| self.action(st, a, toggle))
            }
        };
        view! {
            <li class:open=move || open.get()>
                <div class="ctr">
                    <span class="c-meta">{a.artist.clone()}</span>
                    <button class="c-main" type="button" on:click=move |_| toggle()>
                        <span>{title}</span>
                        <small>{sub}</small>
                    </button>
                    <span class="c-meta c-num">{a.tracks}</span>
                    <span class="c-meta">{words}</span>
                    <div class="c-act">{action}</div>
                    <button
                        class="c-tog"
                        type="button"
                        aria-label=format!("Details: {label}")
                        aria-expanded=move || open.get().to_string()
                        on:click=move |_| toggle()
                    >
                        <Ic n="chevron-right"/>
                    </button>
                </div>
                <Show when=move || open.get()>
                    <div class="c-more">
                        {move || match fix.get() {
                            None => view! { <p role="status">"Loading…"</p> }.into_any(),
                            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                            Some(Ok(f)) => detail(f, chosen, self.online.get(), search),
                        }}
                    </div>
                </Show>
            </li>
        }
    }

    fn table(
        self,
        st: Store,
        label: &'static str,
        column: &'static str,
        rows: Signal<Vec<TidyAlbum>>,
    ) -> impl IntoView {
        view! {
            <div class="ctbl-head cols" aria-hidden="true">
                <span>"Artist"</span>
                <span>"Album"</span>
                <span>"Tracks"</span>
                <span>{column}</span>
                <span class="c-end"></span>
            </div>
            <ul class="ctbl cols" aria-label=label>
                <For
                    each=move || rows.get()
                    key=|a| (a.id.clone(), a.lookup as u8, a.sure.as_ref().map(|s| s.version))
                    children=move |a| self.album(st, a)
                />
            </ul>
        }
    }
}

/// The releases to choose from, one row each, under the album's own columns; what a release would
/// write has a column per field.
fn detail(
    f: AlbumFix,
    chosen: RwSignal<usize>,
    online: bool,
    search: impl Fn() + Copy + Send + 'static,
) -> AnyView {
    let searching = f.album.lookup == Lookup::Searching;
    let group = format!("release-{}", f.album.id);
    if chosen.get_untracked() >= f.candidates.len() {
        chosen.set(0);
    }
    let writes: Vec<Vec<(String, Cell)>> =
        f.candidates.iter().map(|c| by_field(&c.changes)).collect();
    let mut fields: Vec<String> = Vec::new();
    for (field, _) in writes.iter().flatten() {
        if !fields.contains(field) {
            fields.push(field.clone());
        }
    }
    fields.sort_by_key(|f| f == IDS);
    let none = f.candidates.is_empty();
    let nothing = !none && fields.is_empty();
    let year_has_column = fields.iter().any(|f| f == "Year");
    let columns = fields.len().max(1).to_string();
    let heads = fields
        .iter()
        .map(|f| view! { <th scope="col">{heading(f)}</th> })
        .collect_view();
    let rows = f
        .candidates
        .into_iter()
        .zip(writes)
        .enumerate()
        .map(|(i, (c, mut writes))| {
            let (names, artist, title, about, tracks) = match c.release {
                Some(r) => {
                    let year = r.year.filter(|_| !year_has_column).map(|y| y.to_string());
                    let about = [year.unwrap_or_default(), r.format, r.country]
                        .into_iter()
                        .filter(|s| !s.is_empty())
                        .collect::<Vec<_>>()
                        .join(" · ");
                    (false, r.artist, r.title, about, r.tracks.to_string())
                }
                None => (
                    true,
                    "From file and folder names".to_owned(),
                    String::new(),
                    String::new(),
                    String::new(),
                ),
            };
            let cells = fields
                .iter()
                .map(|field| {
                    let cell = writes
                        .iter()
                        .position(|w| &w.0 == field)
                        .map(|at| writes.swap_remove(at).1);
                    let Some(cell) = cell else {
                        return view! { <td class="none" data-f=heading(field)><span class="dim">"—"</span></td> }
                            .into_any();
                    };
                    let lines = StoredValue::new(cell.lines);
                    view! {
                        <td data-f=heading(field)>
                            <span>
                                {cell.value}
                                <small>{cell.was}</small>
                                {move || {
                                    (chosen.get() == i)
                                        .then(|| {
                                            lines
                                                .get_value()
                                                .into_iter()
                                                .map(|l| view! { <small>{l}</small> })
                                                .collect_view()
                                        })
                                }}
                            </span>
                        </td>
                    }
                    .into_any()
                })
                .collect_view();
            let group = group.clone();
            view! {
                <tr class:names=names>
                    <td>
                        <label>
                            <input type="radio" name=group prop:checked=move || chosen.get() == i on:change=move |_| chosen.set(i)/>
                            <span>{artist}</span>
                        </label>
                    </td>
                    <td>
                        <span>{title} <small>{about}</small></span>
                    </td>
                    <td class="num">
                        <span>{tracks}</span>
                    </td>
                    {cells}
                </tr>
            }
        })
        .collect_view();
    view! {
        <p class="c-note">
            <span>{f.album.folder.clone()}</span>
            {online
                .then(|| {
                    view! {
                        <button class="link" type="button" disabled=searching on:click=move |_| search()>
                            {if searching { "Asking MusicBrainz…" } else { "Look up on MusicBrainz" }}
                        </button>
                    }
                })}
        </p>
        {f.note.map(|n| view! { <p class="err-msg" role="alert">{n}</p> })}
        {(none && !searching).then(|| view! { <p class="c-note">"No suggestion yet."</p> })}
        {nothing.then(|| view! { <p class="c-note">"Nothing to add from these."</p> })}
        {(!none)
            .then(|| {
                view! {
                    <table class="releases" aria-label="Releases" style:--n=columns>
                        <thead>
                            <tr>
                                <th scope="col">"Artist"</th>
                                <th scope="col">"Release"</th>
                                <th scope="col">"Tracks"</th>
                                {heads}
                            </tr>
                        </thead>
                        <tbody>{rows}</tbody>
                    </table>
                }
            })}
    }
    .into_any()
}

#[component]
pub fn Albums(w: Writes, tab: RwSignal<usize>) -> impl IntoView {
    let st = store();
    let s = Scanned::new(w);
    let unfolded = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<Issue>);
    let query = RwSignal::new(String::new());
    let all_sure = RwSignal::new(false);
    let unlinked_open = RwSignal::new(false);
    let shown = RwSignal::new(PAGE);
    let writable = Memo::new(move |_| w.work.with(|o| o.as_ref().is_some_and(|o| o.writable)));
    let online = Memo::new(move |_| s.read(|o| o.online));
    let running = Memo::new(move |_| s.read(|o| o.job.running));
    let row = Row {
        w,
        s,
        open: unfolded,
        writable,
        online,
    };

    let sure = Memo::new(move |_| {
        s.read(|o| {
            o.albums
                .iter()
                .filter(|a| a.sure.is_some())
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let rest = Memo::new(move |_| {
        s.read(|o| {
            o.albums
                .iter()
                .filter(|a| a.sure.is_none() && listed(a))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let matching = move |unlinked: bool| {
        let wanted = problem.get();
        let q = query.get().trim().to_lowercase();
        rest.with(|v| {
            v.iter()
                .filter(|a| unlinked_only(a) == unlinked)
                .filter(|a| wanted.is_none_or(|i| a.issues.contains(&i)))
                .filter(|a| {
                    q.is_empty()
                        || format!("{} {}", title_of(a), a.artist)
                            .to_lowercase()
                            .contains(&q)
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    };
    let care = Memo::new(move |_| matching(false));
    let unlinked = Memo::new(move |_| matching(true));
    let care_total =
        Memo::new(move |_| rest.with(|v| v.iter().filter(|a| !unlinked_only(a)).count()));
    let unlinked_total = Memo::new(move |_| rest.with(Vec::len) - care_total.get());
    let to_look_up =
        Memo::new(move |_| rest.with(|v| v.iter().filter(|a| a.lookup == Lookup::Not).count()));
    let state = s.state();

    // "Fix tags" on the File names tab: that album, unfolded and in view.
    Effect::new(move |_| {
        if state.get() != 2 {
            return;
        }
        let Some(id) = w.fix.get() else {
            return;
        };
        w.fix.set(None);
        let Some(a) = s.read(|o| o.albums.iter().find(|a| a.id == id && listed(a)).cloned()) else {
            st.flash("There is nothing to fix in its tags.");
            return;
        };
        problem.set(None);
        query.set(title_of(&a));
        all_sure.set(true);
        unlinked_open.set(unlinked_only(&a));
        unfolded.set(Some(id));
        set_timeout(
            || {
                let row = document().query_selector(".ctbl.cols>li.open");
                if let Ok(Some(row)) = row {
                    row.scroll_into_view();
                }
            },
            Duration::from_millis(100),
        );
    });

    let look_up_button = move |class: &'static str| {
        move || {
            let n = to_look_up.get();
            (online.get() && n > 0 && !running.get()).then(|| {
                view! {
                    <button class=class type="button" on:click=move |_| s.lookup(st, BulkAction::Start)>
                        {format!("Look up {n}")}
                    </button>
                }
            })
        }
    };

    let progress = move || {
        running.get().then(|| {
            view! {
                <div class="sect-h">
                    <p role="status">
                        {move || s.read(|o| format!("Looked up {} of {}", o.job.done, o.job.total))}
                        <small>{move || s.read(|o| o.job.current.clone())}</small>
                    </p>
                    <button class="btn ghost" type="button" on:click=move |_| s.lookup(st, BulkAction::Cancel)>
                        "Stop"
                    </button>
                </div>
            }
        })
    };

    let ready = move || {
        let n = sure.with(Vec::len);
        if n == 0 {
            let todo = to_look_up.get();
            return (online.get() && todo > 0 && !running.get())
                .then(|| {
                    view! {
                        <div class="sect-h">
                            <p>
                                "Find the albums that can be fixed in one go"
                                <small>"MusicBrainz is asked about one album a second."</small>
                            </p>
                            {look_up_button("btn")}
                        </div>
                    }
                })
                .into_any();
        }
        let replacing = sure.with(|v| {
            v.iter()
                .filter(|a| a.sure.as_ref().is_some_and(|s| !s.replaces.is_empty()))
                .count()
        });
        let warn = match replacing {
            0 => String::new(),
            1 => " 1 of them also replaces values.".into(),
            r => format!(" {r} of them also replace values."),
        };
        let ask = sure.with(|v| {
            apply_ask(
                format!(
                    "Write tags into the files of {}?{warn} It can be undone.",
                    plural(n as u32, "album")
                ),
                v,
            )
        });
        view! {
            <section>
                <div class="sect-h">
                    <h2>
                        {format!("Ready to fix · {n}")}
                        <small>"Certain matches: tracks and lengths agree"</small>
                    </h2>
                    {writable
                        .get()
                        .then(|| {
                            view! {
                                <button
                                    class="btn"
                                    type="button"
                                    disabled=move || !w.open() || running.get()
                                    on:click=move |_| w.ask.set(Some(ask.clone()))
                                >
                                    {format!("Fix {n}")}
                                </button>
                            }
                        })}
                </div>
                {row
                    .table(
                        st,
                        "Ready to fix",
                        "Will change",
                        Signal::derive(move || {
                            let take = if all_sure.get() { usize::MAX } else { FIRST_SURE };
                            sure.with(|v| v.iter().take(take).cloned().collect())
                        }),
                    )}
                {(n > FIRST_SURE)
                    .then(|| {
                        view! {
                            <button
                                class="more"
                                type="button"
                                aria-expanded=move || all_sure.get().to_string()
                                on:click=move |_| all_sure.update(|v| *v = !*v)
                            >
                                {move || if all_sure.get() { "Show fewer".to_owned() } else { format!("Show all {n}") }}
                            </button>
                        }
                    })}
            </section>
        }
        .into_any()
    };

    let filters = move || {
        let mut counts: BTreeMap<Issue, usize> = BTreeMap::new();
        rest.with(|v| {
            for i in v.iter().flat_map(|a| &a.issues) {
                if !short(*i).is_empty() {
                    *counts.entry(*i).or_default() += 1;
                }
            }
        });
        let keys: Vec<Issue> = counts.keys().copied().collect();
        view! {
            <div class="filters">
                <select
                    class="inp"
                    aria-label="Problem"
                    on:change=move |e| {
                        shown.set(PAGE);
                        problem
                            .set(
                                event_target_value(&e)
                                    .parse::<usize>()
                                    .ok()
                                    .and_then(|i| keys.get(i).copied()),
                            );
                    }
                >
                    <option value="" selected=move || problem.get().is_none()>
                        "All problems"
                    </option>
                    {counts
                        .into_iter()
                        .enumerate()
                        .map(|(i, (issue, n))| {
                            view! {
                                <option value=i.to_string() selected=move || problem.get() == Some(issue)>
                                    {format!("{} · {n}", issue.words())}
                                </option>
                            }
                        })
                        .collect_view()}
                </select>
                <input
                    class="inp"
                    type="search"
                    aria-label="Search these albums"
                    placeholder="Search"
                    prop:value=move || query.get()
                    on:input=move |e| {
                        shown.set(PAGE);
                        query.set(event_target_value(&e));
                    }
                />
            </div>
        }
    };

    view! {
        {move || match state.get() {
            2 => view! {
                {move || {
                    (s.read(|o| !o.spellings.is_empty() && o.albums.iter().all(|a| a.lookup == Lookup::Not)))
                        .then(|| {
                            view! {
                                <button class="more" type="button" on:click=move |_| tab.set(1)>
                                    {format!(
                                        "Fix artist names first ({})",
                                        s.read(|o| o.spellings.len()),
                                    )}
                                </button>
                            }
                        })
                }}
                {progress}
                {ready}
                {move || {
                    (sure.with(Vec::is_empty) && rest.with(Vec::is_empty))
                        .then(|| {
                            view! {
                                <p class="muted">
                                    {s.read(|o| match o.scanned {
                                        1 => "The album is complete.".to_owned(),
                                        n => format!("All {} are complete.", plural(n, "album")),
                                    })}
                                </p>
                            }
                        })
                }}
                <Show when=move || { care_total.get() > 0 || unlinked_total.get() > 0 }>
                    <section>
                        <div class="sect-h">
                            <h2>
                                {move || format!("Needs you · {}", care_total.get())}
                                <small>"Check these one by one"</small>
                            </h2>
                            {move || (!sure.with(Vec::is_empty)).then(|| look_up_button("btn ghost"))}
                        </div>
                        {filters}
                        {row
                            .table(
                                st,
                                "Needs you",
                                "Problem",
                                Signal::derive(move || {
                                    care.with(|v| v.iter().take(shown.get()).cloned().collect())
                                }),
                            )}
                        {move || {
                            let more = care.with(Vec::len).saturating_sub(shown.get());
                            (more > 0)
                                .then(|| {
                                    view! {
                                        <button class="more" type="button" on:click=move |_| shown.update(|n| *n += PAGE)>
                                            {format!("Show more ({more})")}
                                        </button>
                                    }
                                })
                        }}
                        <Show when=move || { unlinked_total.get() > 0 }>
                            <button
                                class="more"
                                type="button"
                                aria-expanded=move || unlinked_open.get().to_string()
                                on:click=move |_| unlinked_open.update(|v| *v = !*v)
                            >
                                {move || {
                                    format!("Only not linked to MusicBrainz · {}", unlinked_total.get())
                                }}
                            </button>
                            <Show when=move || unlinked_open.get()>
                                {row
                                    .table(
                                        st,
                                        "Only not linked to MusicBrainz",
                                        "Problem",
                                        Signal::derive(move || unlinked.get()),
                                    )}
                            </Show>
                        </Show>
                    </section>
                </Show>
            }
                .into_any(),
            other => s.waiting(other),
        }}
    }
}

fn artist_row(w: Writes, writable: Memo<bool>, g: SpellingGroup) -> impl IntoView {
    let first = g.names.first().map(|n| n.name.clone()).unwrap_or_default();
    let group = StoredValue::new(format!("keep-{first}"));
    let keep = RwSignal::new(first);
    let open = RwSignal::new(false);
    let names = StoredValue::new(g.names);
    let toggle = move |_| open.update(|v| *v = !*v);
    let tracks = move || {
        let keep = keep.get();
        names.with_value(|v| v.iter().find(|n| n.name == keep).map_or(0, |n| n.tracks))
    };
    let others = move || {
        let keep = keep.get();
        names.with_value(|v| {
            v.iter()
                .filter(|n| n.name != keep)
                .map(|n| format!("{} {}", n.name, n.tracks))
                .collect::<Vec<_>>()
                .join(" · ")
        })
    };
    let changed = move || {
        let keep = keep.get();
        names.with_value(|v| {
            v.iter()
                .filter(|n| n.name != keep)
                .map(|n| n.tracks)
                .sum::<u32>()
        })
    };
    let merge = move |_| {
        let name = keep.get_untracked();
        let n = changed();
        w.ask.set(Some(Ask {
            text: format!(
                "Change {} to \u{201c}{name}\u{201d}? It can be undone.",
                plural(n, "track")
            ),
            button: "Write tags",
            url: "/api/tidy/spelling".into(),
            body: Some(json!({ "name": name })),
        }));
    };
    view! {
        <li class:open=move || open.get()>
            <div class="ctr">
                <button class="c-main" type="button" on:click=toggle>
                    <span>{move || keep.get()}<i>{move || format!(" · {}", tracks())}</i></span>
                    <small>{move || format!("also {}", others())}</small>
                </button>
                <span class="c-meta">{move || format!("{} to change", changed())}</span>
                <div class="c-act">
                    {move || {
                        writable
                            .get()
                            .then(|| {
                                view! {
                                    <button
                                        class="btn ghost"
                                        type="button"
                                        aria-label=move || format!("Merge into {}", keep.get())
                                        disabled=move || !w.open()
                                        on:click=merge
                                    >
                                        "Merge"
                                    </button>
                                }
                            })
                    }}
                </div>
                <button
                    class="c-tog"
                    type="button"
                    aria-label=move || format!("Choose the spelling of {}", keep.get())
                    aria-expanded=move || open.get().to_string()
                    on:click=toggle
                >
                    <Ic n="chevron-right"/>
                </button>
            </div>
            <Show when=move || open.get()>
                <div class="c-more">
                    <fieldset>
                        <legend>"Spelling to keep"</legend>
                        {names
                            .get_value()
                            .into_iter()
                            .map(|n| {
                                let name = StoredValue::new(n.name.clone());
                                view! {
                                    <label>
                                        <input
                                            type="radio"
                                            name=group.get_value()
                                            prop:checked=move || name.with_value(|v| *v == keep.get())
                                            on:change=move |_| keep.set(name.get_value())
                                        />
                                        {format!("{} · {}", n.name, plural(n.tracks, "track"))}
                                    </label>
                                }
                            })
                            .collect_view()}
                    </fieldset>
                </div>
            </Show>
        </li>
    }
}

#[component]
pub fn Artists(w: Writes) -> impl IntoView {
    let s = Scanned::new(w);
    let writable = Memo::new(move |_| w.work.with(|o| o.as_ref().is_some_and(|o| o.writable)));
    let groups = Memo::new(move |_| s.read(|o| o.spellings.clone()));
    let state = s.state();
    view! {
        {move || match state.get() {
            2 => view! {
                <div class="sect-h">
                    <h2>
                        {move || match groups.with(Vec::len) {
                            0 => "Every artist is spelled one way".to_owned(),
                            1 => "1 artist spelled several ways".to_owned(),
                            n => format!("{n} artists spelled several ways"),
                        }}
                        <Show when=move || !groups.with(Vec::is_empty)>
                            <small>"Check each one. Unfold a row to keep another spelling."</small>
                        </Show>
                    </h2>
                </div>
                <ul class="ctbl" aria-label="Artists spelled several ways">
                    <For
                        each=move || groups.get()
                        key=|g| {
                            g.names.iter().map(|n| format!("{}={};", n.name, n.tracks)).collect::<String>()
                        }
                        children=move |g| artist_row(w, writable, g)
                    />
                </ul>
            }
                .into_any(),
            other => s.waiting(other),
        }}
    }
}

const IDS: &str = "MusicBrainz ids";

/// A field's column heading; the track number is not to be read as the count beside it.
fn heading(field: &str) -> String {
    match field {
        "Track" => "Track no.".to_owned(),
        f => f.to_owned(),
    }
}

/// What one release would write into one field.
struct Cell {
    value: String,
    was: String,
    /// One per distinct change, when the tracks do not all get the same one.
    lines: Vec<String>,
}

fn by_field(changes: &[Change]) -> Vec<(String, Cell)> {
    let mut distinct: Vec<(&str, &str, &str, Vec<&str>)> = Vec::new();
    let mut ids: Vec<&str> = Vec::new();
    for c in changes {
        if c.field.starts_with("MusicBrainz") {
            ids.push(&c.file);
            continue;
        }
        match distinct
            .iter_mut()
            .find(|l| l.0 == c.field && l.1 == c.old && l.2 == c.new)
        {
            Some(l) => l.3.push(&c.file),
            None => distinct.push((&c.field, &c.old, &c.new, vec![&c.file])),
        }
    }
    let count = |files: &[&str]| match files {
        [one] => one.rsplit('/').next().unwrap_or_default().to_owned(),
        many => format!("{} tracks", many.len()),
    };
    let or_empty = |old: &str| {
        if old.is_empty() {
            "empty".to_owned()
        } else {
            old.to_owned()
        }
    };
    let mut fields: Vec<&str> = Vec::new();
    for l in &distinct {
        if !fields.contains(&l.0) {
            fields.push(l.0);
        }
    }
    let mut out: Vec<(String, Cell)> = fields
        .into_iter()
        .map(|field| {
            let of: Vec<_> = distinct.iter().filter(|l| l.0 == field).collect();
            let cell = match of.as_slice() {
                [(_, old, new, files)] => Cell {
                    value: (*new).to_owned(),
                    was: if old.is_empty() {
                        format!("adds to {}", count(files))
                    } else {
                        format!("was {old}, {}", count(files))
                    },
                    lines: Vec::new(),
                },
                many => Cell {
                    value: format!("{} changes", many.len()),
                    was: String::new(),
                    lines: many
                        .iter()
                        .map(|(_, old, new, files)| {
                            format!("{}: {} → {new}", count(files), or_empty(old))
                        })
                        .collect(),
                },
            };
            (field.to_owned(), cell)
        })
        .collect();
    if !ids.is_empty() {
        ids.sort_unstable();
        ids.dedup();
        let cell = Cell {
            value: "added".into(),
            was: plural(ids.len() as u32, "track"),
            lines: Vec::new(),
        };
        out.push((IDS.into(), cell));
    }
    out
}
