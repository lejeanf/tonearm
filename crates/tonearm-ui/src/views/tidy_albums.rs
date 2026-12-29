use std::collections::{BTreeMap, BTreeSet};
use std::time::Duration;

use crate::ui::{LOADING, failed, loading};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::tidy::{
    AlbumFix, ApplyConfident, BulkAction, BulkLookup, EditTags, Issue, Lookup, MAX_EDITS, Overview,
    Pick, SpellingGroup, Sure, TagRow, Tags, TagsOf, TidyAlbum, grouped,
};

use super::confirm::Ask;
use super::job_card::StopSearch;
use super::tidy::{POLL, Writes, plural};
use super::tidy_diff::{detail, mixed, mixed_changes};
use super::tidy_fix::{FixEach, Stop};
use super::tidy_link::LinkList;
use super::tidy_pick::PickBar;
use super::tidy_spell::FixSpellings;
use crate::http;
use crate::ui::{Ic, Store, bump, store};

const PAGE: usize = 100;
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
        Issue::Contact => "contact info",
        Issue::MbId | Issue::Spelling => "",
    }
}

fn missing(i: Issue) -> bool {
    matches!(
        i,
        Issue::Title
            | Issue::Artist
            | Issue::AlbumArtist
            | Issue::Album
            | Issue::Track
            | Issue::Disc
            | Issue::Year
            | Issue::Genre
    )
}

fn problems(a: &TidyAlbum) -> String {
    if let Some(r) = &a.refused {
        return format!("{} not written: {}", plural(r.files, "file"), r.why);
    }
    let mixed = a.issues.contains(&Issue::MixedAlbumArtist);
    let (gone, wrong): (Vec<Issue>, Vec<Issue>) = a
        .issues
        .iter()
        .filter(|i| !(mixed && **i == Issue::AlbumArtist) && !short(**i).is_empty())
        .partition(|i| missing(**i));
    let list = |v: Vec<Issue>| v.into_iter().map(short).collect::<Vec<_>>().join(", ");
    let mut out = Vec::new();
    if !gone.is_empty() {
        out.push(format!("no {}", list(gone)));
    }
    if !wrong.is_empty() {
        out.push(list(wrong));
    }
    if out.is_empty() {
        "not linked to MusicBrainz".into()
    } else {
        out.join(", ")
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

pub(super) fn title_of(a: &TidyAlbum) -> String {
    if a.title.is_empty() {
        a.folder.clone()
    } else {
        a.title.clone()
    }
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

fn files_to_write(albums: &[TidyAlbum]) -> u32 {
    albums
        .iter()
        .filter_map(|a| a.sure.as_ref().map(|s| s.files))
        .sum()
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
        bump(self.tick);
    }

    fn read<T: Default>(self, f: impl FnOnce(&Overview) -> T) -> T {
        self.data.with(|d| match d {
            Some(Ok(o)) => f(o),
            _ => T::default(),
        })
    }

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
            loading("Reading the tags\u{2026}")
        } else {
            let e = self.data.with_untracked(|d| match d {
                Some(Err(e)) => e.clone(),
                _ => String::new(),
            });
            failed(e)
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
}

fn stop(a: &TidyAlbum) -> Stop {
    let artist = if a.artist.is_empty() {
        String::new()
    } else {
        format!("{} \u{b7} ", a.artist)
    };
    Stop {
        id: a.id.clone(),
        title: title_of(a),
        why: format!(
            "{artist}{} \u{b7} {}",
            problems(a),
            plural(a.tracks, "track")
        ),
    }
}

pub(super) type Picked = RwSignal<Option<BTreeSet<String>>>;

fn needs(a: TidyAlbum, picked: Picked, open: Callback<String>) -> impl IntoView {
    let id = StoredValue::new(a.id.clone());
    let title = StoredValue::new(title_of(&a));
    let words = problems(&a);
    let sub = if a.artist.is_empty() {
        words.clone()
    } else {
        format!("{} \u{b7} {words}", a.artist)
    };
    let picking = Memo::new(move |_| picked.with(Option::is_some));
    let ticked = move || {
        picked.with(|p| {
            p.as_ref()
                .is_some_and(|p| id.with_value(|id| p.contains(id)))
        })
    };
    let tick = move || {
        picked.update(|p| {
            let Some(p) = p else {
                return;
            };
            let id = id.get_value();
            if !p.remove(&id) {
                p.insert(id);
            }
        });
    };
    view! {
        <li>
            <div class="ctr">
                <span class="c-meta">{a.artist.clone()}</span>
                <span class="c-need">
                    <Show when=move || picking.get()>
                        <input
                            class="c-sel"
                            type="checkbox"
                            aria-label=format!("Choose {}", title.get_value())
                            prop:checked=ticked
                            on:change=move |_| tick()
                        />
                    </Show>
                    <button
                        class="c-main"
                        type="button"
                        on:click=move |_| {
                            if picking.get_untracked() { tick() } else { open.run(id.get_value()) }
                        }
                    >
                        <span>{title.get_value()}</span>
                        <small>{sub}</small>
                    </button>
                </span>
                <span class="c-meta c-num">{a.tracks}</span>
                <span class="c-meta c-why">{words}</span>
                <Show when=move || !picking.get()>
                    <span class="c-tog" aria-hidden="true"><Ic n="chevron-right"/></span>
                </Show>
            </div>
        </li>
    }
}

fn needs_table(
    label: &'static str,
    rows: Signal<Vec<TidyAlbum>>,
    picked: Picked,
    open: Callback<String>,
) -> impl IntoView {
    view! {
        <div class="ctbl-head cols need" aria-hidden="true">
            <span>"Artist"</span>
            <span>"Album"</span>
            <span>"Tracks"</span>
            <span>"What is wrong"</span>
        </div>
        <ul class="ctbl cols need" aria-label=label>
            <For
                each=move || rows.get()
                key=|a| (a.id.clone(), a.issues.clone(), a.refused.clone())
                children=move |a| needs(a, picked, open)
            />
        </ul>
    }
}

#[derive(Clone, Copy)]
struct Row {
    w: Writes,
    open: RwSignal<Option<String>>,
    writable: Memo<bool>,
    online: Memo<bool>,
}

impl Row {
    fn action(self, a: &TidyAlbum, toggle: impl Fn() + Copy + Send + 'static) -> AnyView {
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
            let label = StoredValue::new(format!("Fix: {title}"));
            let ask = StoredValue::new(ask);
            return view! {
                <Show when=move || w.open()>
                    <button
                        class="btn ghost"
                        type="button"
                        aria-label=label.get_value()
                        on:click=move |_| w.ask.set(Some(ask.get_value()))
                    >
                        "Fix"
                    </button>
                </Show>
            }
            .into_any();
        }
        plain("Preview")
    }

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
        let tags = RwSignal::new(None::<Result<Vec<TagRow>, String>>);
        let unticked = RwSignal::new(BTreeSet::<String>::new());
        let not_one = Memo::new(move |_| {
            fix.with(|f| {
                tags.with(|t| match (f, t) {
                    (Some(Ok(f)), Some(Ok(rows))) => mixed(f, rows).is_some(),
                    _ => false,
                })
            })
        });
        let allowed = move || {
            fix.with(|f| {
                tags.with(|t| match (f, t) {
                    (Some(Ok(f)), Some(Ok(rows))) => f
                        .candidates
                        .get(chosen.get())
                        .map(|c| unticked.with(|u| mixed_changes(f, c, rows, u))),
                    _ => None,
                })
            })
        };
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
                            bump(tick);
                        },
                        POLL,
                    );
                }
                let files: BTreeSet<String> = r
                    .iter()
                    .flat_map(|f| &f.candidates)
                    .flat_map(|c| c.changes.iter().map(|c| c.file.clone()))
                    .collect();
                fix.try_set(Some(r));
                if !files.is_empty() {
                    let files = TagsOf {
                        files: files.into_iter().collect(),
                    };
                    let r = http::post_for::<_, Tags>("/api/tidy/tags", &files).await;
                    tags.try_set(Some(r.map(|t| t.rows).map_err(String::from)));
                }
            });
        });
        let search = move || {
            spawn_local(async move {
                let url = format!("/api/tidy/album/{}/search", http::seg(&id.get_value()));
                if let Err(e) = http::post_empty(&url).await {
                    st.flash(&e.text);
                }
                bump(tick);
            });
        };
        let title = title_of(&a);
        let words = a.sure.as_ref().map_or_else(|| problems(&a), will_change);
        let words = StoredValue::new(words);
        let words = move || {
            if not_one.get() {
                "not one album".to_owned()
            } else {
                words.get_value()
            }
        };
        let artist = StoredValue::new(a.artist.clone());
        let sub = move || {
            artist.with_value(|artist| {
                if artist.is_empty() {
                    words()
                } else {
                    format!("{artist} · {}", words())
                }
            })
        };
        let label = title.clone();
        let w = self.w;
        let writes = move || {
            if not_one.get() {
                return allowed().is_some_and(|c| !c.is_empty());
            }
            fix.with(|f| {
                matches!(f, Some(Ok(f)) if f.candidates.get(chosen.get()).is_some_and(|c| !c.changes.is_empty()))
            })
        };
        let write = move || {
            if not_one.get_untracked() {
                let Some(mut changes) = untrack(allowed) else {
                    return;
                };
                let all = changes.len();
                changes.truncate(MAX_EDITS);
                let text = if all > MAX_EDITS {
                    format!(
                        "Write the first {} of {} title and artist changes? Run it again for the rest. It can be undone.",
                        grouped(changes.len() as u32),
                        grouped(all as u32),
                    )
                } else {
                    format!(
                        "Write {} title and artist changes into the files? It can be undone.",
                        grouped(all as u32),
                    )
                };
                w.ask.set(Some(Ask {
                    text,
                    button: "Write tags",
                    url: "/api/tidy/edit".into(),
                    body: serde_json::to_value(EditTags { changes }).ok(),
                }));
                return;
            }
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
                    <Show when=move || w.open() && writes()>
                        <button class="btn" type="button" aria-label=label.clone() on:click=move |_| write()>
                            "Write"
                        </button>
                    </Show>
                }
                .into_any()
            } else {
                album.with_value(|a| self.action(a, toggle))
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
                            None => loading(LOADING),
                            Some(Err(e)) => failed(e),
                            Some(Ok(f)) => detail(f, tags, chosen, unticked, self.online.get(), search),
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
                .filter(|a| a.sure.is_none() && a.listed())
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let matching = move |unlinked: bool| {
        let wanted = problem.get();
        let q = query.get().trim().to_lowercase();
        rest.with(|v| {
            v.iter()
                .filter(|a| a.unlinked_only() == unlinked)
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
        Memo::new(move |_| rest.with(|v| v.iter().filter(|a| !a.unlinked_only()).count()));
    let unlinked_total = Memo::new(move |_| rest.with(Vec::len) - care_total.get());
    let to_look_up = Memo::new(move |_| {
        s.read(|o| {
            o.albums
                .iter()
                .filter(|a| a.lookup == Lookup::Not)
                .filter(|a| a.issues.iter().any(|i| *i != Issue::Spelling))
                .count()
        })
    });
    let state = s.state();
    let picked: Picked = RwSignal::new(None);
    let walk = RwSignal::new(None::<(Vec<Stop>, usize)>);
    let walk_from = Callback::new(move |(from_unlinked, id): (bool, String)| {
        let list = if from_unlinked { unlinked } else { care };
        let stops: Vec<Stop> = list.with_untracked(|v| v.iter().map(stop).collect());
        let at = stops.iter().position(|s| s.id == id).unwrap_or(0);
        walk.set(Some((stops, at)));
    });
    let open_care = Callback::new(move |id| walk_from.run((false, id)));
    let open_unlinked = Callback::new(move |id| walk_from.run((true, id)));
    let left = Callback::new(move |()| {
        walk.set(None);
        s.again();
    });

    Effect::new(move |_| {
        if state.get() != 2 {
            return;
        }
        let Some(id) = w.fix.get() else {
            return;
        };
        w.fix.set(None);
        let Some(a) = s.read(|o| o.albums.iter().find(|a| a.id == id && a.listed()).cloned())
        else {
            st.flash("There is nothing to fix in its tags.");
            return;
        };
        problem.set(None);
        if a.sure.is_none() {
            query.set(String::new());
            walk_from.run((a.unlinked_only(), id));
            return;
        }
        all_sure.set(true);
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
                        {if class == "more" { format!("Look up {n} on MusicBrainz") } else { format!("Look up {n}") }}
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
                        {move || {
                            s.read(|o| {
                                if o.job.stopping {
                                    "Stopping\u{2026}".to_owned()
                                } else {
                                    format!("Looked up {} of {}", o.job.done, o.job.total)
                                }
                            })
                        }}
                        <small>{move || s.read(|o| o.job.current.clone())}</small>
                    </p>
                    <StopSearch
                        stopping=Signal::derive(move || s.read(|o| o.job.stopping))
                        on_stop=move || s.lookup(st, BulkAction::Cancel)
                    />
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
        let albums = plural(n, "album");
        let tracks = plural(sure.with(|v| files_to_write(v)), "track");
        let ask = sure.with(|v| {
            apply_ask(
                format!("Write tags into {tracks} of {albums}?{warn} It can be undone."),
                v,
            )
        });
        let ask = StoredValue::new(ask);
        view! {
            <section>
                <div class="sect-h">
                    <h2>
                        {format!("{albums} to fix")}
                        <span class="sep">" · "</span>
                        <span class="units">{tracks.clone()}</span>
                        <small>"Certain: the names, or tracks and lengths, agree"</small>
                    </h2>
                    <Show when=move || w.open() && !running.get()>
                        <button class="btn" type="button" on:click=move |_| w.ask.set(Some(ask.get_value()))>
                            {format!("Fix {}", plural(n, "album"))}
                        </button>
                    </Show>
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
            2 if walk.with(Option::is_some) => {
                let (stops, at) = walk.get_untracked().unwrap_or_default();
                view! { <FixEach w=w tab=tab stops=stops at=at online=online.get_untracked() leave=left/> }.into_any()
            }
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
                                <small>"Tap an album to check it, then write or skip."</small>
                            </h2>
                            <Show when=move || writable.get() && picked.with(Option::is_none)>
                                <button class="btn ghost" type="button" on:click=move |_| picked.set(Some(BTreeSet::new()))>
                                    "Select"
                                </button>
                                <Show when=move || !care.with(Vec::is_empty)>
                                    <button class="btn" type="button" on:click=move |_| open_care.run(String::new())>
                                        "Start"
                                    </button>
                                </Show>
                            </Show>
                        </div>
                        {move || (!sure.with(Vec::is_empty)).then(|| look_up_button("more"))}
                        {filters}
                        {needs_table(
                            "Needs you",
                            Signal::derive(move || {
                                care.with(|v| v.iter().take(shown.get()).cloned().collect())
                            }),
                            picked,
                            open_care,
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
                                {needs_table(
                                    "Only not linked to MusicBrainz",
                                    Signal::derive(move || unlinked.get()),
                                    picked,
                                    open_unlinked,
                                )}
                            </Show>
                        </Show>
                        <Show when=move || picked.with(Option::is_some)>
                            <PickBar w=w picked=picked listed=care every=rest/>
                        </Show>
                    </section>
                </Show>
            }
                .into_any(),
            other => s.waiting(other),
        }}
    }
}

type Picks = RwSignal<BTreeMap<String, String>>;

fn group_key(g: &SpellingGroup) -> String {
    g.names
        .iter()
        .map(|n| format!("{}={};", n.name, n.tracks))
        .collect()
}

fn tied(g: &SpellingGroup) -> bool {
    matches!(g.names.as_slice(), [a, b, ..] if a.tracks == b.tracks)
}

#[derive(Clone, Debug, Default, PartialEq)]
struct MergeAll {
    names: Vec<String>,
    tracks: u32,
    tied: usize,
}

fn merge_all(groups: &[SpellingGroup], picks: &BTreeMap<String, String>) -> MergeAll {
    let mut all = MergeAll::default();
    for g in groups {
        let picked = picks
            .get(&group_key(g))
            .filter(|p| g.names.iter().any(|n| n.name == **p));
        let keep = match picked {
            Some(p) => p.clone(),
            None if tied(g) => {
                all.tied += 1;
                continue;
            }
            None => match g.names.first() {
                Some(n) => n.name.clone(),
                None => continue,
            },
        };
        all.tracks += g
            .names
            .iter()
            .filter(|n| n.name != keep)
            .map(|n| n.tracks)
            .sum::<u32>();
        all.names.push(keep);
    }
    all
}

fn merge_all_words(all: &MergeAll) -> String {
    let left = match all.tied {
        0 => String::new(),
        1 => " 1 artist has no most used spelling and is left alone: choose one in the list."
            .to_owned(),
        n => format!(
            " {n} artists have no most used spelling and are left alone: choose one in the list."
        ),
    };
    format!(
        "Change {} across {}? It can be undone.{left}",
        plural(all.tracks, "track"),
        plural(all.names.len(), "artist"),
    )
}

fn artist_row(w: Writes, picks: Picks, g: SpellingGroup) -> impl IntoView {
    let first = g.names.first().map(|n| n.name.clone()).unwrap_or_default();
    let group = StoredValue::new(format!("keep-{first}"));
    let key = StoredValue::new(group_key(&g));
    let keep = RwSignal::new(
        picks
            .with_untracked(|p| p.get(&key.get_value()).cloned())
            .unwrap_or(first),
    );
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
                    <Show when=move || w.open()>
                        <button
                            class="btn ghost"
                            type="button"
                            aria-label=move || format!("Merge into {}", keep.get())
                            on:click=merge
                        >
                            "Merge"
                        </button>
                    </Show>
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
                                            on:change=move |_| {
                                                keep.set(name.get_value());
                                                picks.update(|p| {
                                                    p.insert(key.get_value(), name.get_value());
                                                });
                                            }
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
    let walking = RwSignal::new(false);
    let picks: Picks = RwSignal::new(BTreeMap::new());
    let all = Memo::new(move |_| groups.with(|g| picks.with(|p| merge_all(g, p))));
    let ask_all = move |_| {
        let all = all.get_untracked();
        w.ask.set(Some(Ask {
            text: merge_all_words(&all),
            button: "Write tags",
            url: "/api/tidy/spellings".into(),
            body: Some(json!({ "names": all.names })),
        }));
    };
    view! {
        {move || match state.get() {
            _ if walking.get() => {
                view! { <FixSpellings w=w on=walking groups=groups.get_untracked()/> }.into_any()
            }
            2 => view! {
                <LinkList w=w/>
                <div class="sect-h sp-head">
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
                    <Show when=move || writable.get() && !groups.with(Vec::is_empty)>
                        <Show when=move || w.open() && !all.with(|a| a.names.is_empty())>
                            <button class="btn ghost" type="button" on:click=ask_all>
                                {move || format!("Merge all ({})", all.with(|a| a.names.len()))}
                            </button>
                        </Show>
                        <button class="btn" type="button" on:click=move |_| walking.set(true)>
                            "Fix all spellings"
                        </button>
                    </Show>
                </div>
                <ul class="ctbl" aria-label="Artists spelled several ways">
                    <For
                        each=move || groups.get()
                        key=group_key
                        children=move |g| artist_row(w, picks, g)
                    />
                </ul>
            }
                .into_any(),
            other => s.waiting(other),
        }}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::tidy::Spelling;

    fn group(names: &[(&str, u32)]) -> SpellingGroup {
        SpellingGroup {
            names: names
                .iter()
                .map(|(name, tracks)| Spelling {
                    name: (*name).to_owned(),
                    tracks: *tracks,
                })
                .collect(),
        }
    }

    #[test]
    fn merge_all_keeps_the_most_used_spelling_or_the_chosen_one() {
        let groups = [
            group(&[("Salt & Cedar", 46), ("Salt and Cedar", 9)]),
            group(&[("Nova", 12), ("NOVA", 3), ("N\u{f3}va", 1)]),
        ];
        let all = merge_all(&groups, &BTreeMap::new());
        assert_eq!(
            all.names,
            ["Salt & Cedar", "Nova"],
            "the most used spelling is kept"
        );
        assert_eq!(all.tracks, 13);
        let picks = BTreeMap::from([(group_key(&groups[0]), "Salt and Cedar".to_owned())]);
        let all = merge_all(&groups, &picks);
        assert_eq!(
            all.names,
            ["Salt and Cedar", "Nova"],
            "a chosen spelling wins"
        );
        assert_eq!(all.tracks, 50);
    }

    #[test]
    fn merge_all_leaves_a_tie_alone_until_a_spelling_is_chosen() {
        let groups = [
            group(&[("EBB", 4), ("Ebb", 4)]),
            group(&[("Nova", 2), ("NOVA", 1)]),
        ];
        let all = merge_all(&groups, &BTreeMap::new());
        assert_eq!(all.names, ["Nova"], "a tie is not guessed");
        assert_eq!(all.tied, 1);
        assert_eq!(
            merge_all_words(&all),
            "Change 1 track across 1 artist? It can be undone. 1 artist has no most used spelling and is left alone: choose one in the list."
        );
        let picks = BTreeMap::from([(group_key(&groups[0]), "Ebb".to_owned())]);
        let all = merge_all(&groups, &picks);
        assert_eq!((all.names.len(), all.tied, all.tracks), (2, 0, 5));
        let gone = BTreeMap::from([(group_key(&groups[0]), "Nobody".to_owned())]);
        assert_eq!(
            merge_all(&groups, &gone).tied,
            1,
            "a choice that is not a spelling is ignored"
        );
    }
}
