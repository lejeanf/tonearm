//! Editing an album's tags in place of its track list; part of the Tags & names chunk.

use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::tidy::{Change, EditTags, TagRow, Tags, TagsOf, Work};

use crate::http;
use crate::library::lib;
use crate::route::Route;
use crate::ui::{Sheet, store};

const POLL: Duration = Duration::from_millis(500);
/// How long a saved edit waits for the library to catch up before the editor closes.
const PATIENCE: Duration = Duration::from_secs(8);
const LISTED: usize = 40;
const ALBUM_FIELDS: [&str; 4] = ["Album", "Album artist", "Year", "Genre"];
const TRACK_FIELDS: [&str; 3] = ["Track", "Title", "Artist"];

fn value(row: &TagRow, field: &str) -> String {
    let number = |n: u16| if n == 0 { String::new() } else { n.to_string() };
    match field {
        "Title" => row.title.clone(),
        "Artist" => row.artist.clone(),
        "Album artist" => row.album_artist.clone(),
        "Album" => row.album.clone(),
        "Genre" => row.genre.clone(),
        "Track" => number(row.track),
        "Year" => number(row.year.unwrap_or(0)),
        _ => String::new(),
    }
}

/// What every file holds, if they agree.
fn shared(rows: &[TagRow], field: &str) -> Option<String> {
    let first = value(rows.first()?, field);
    rows.iter()
        .all(|r| value(r, field) == first)
        .then_some(first)
}

#[derive(Clone, Copy)]
struct Form {
    rows: StoredValue<Vec<(TagRow, [RwSignal<String>; 3])>>,
    album: [RwSignal<String>; 4],
    shared: StoredValue<[Option<String>; 4]>,
}

impl Form {
    fn new(rows: Vec<TagRow>) -> Self {
        let common: [Option<String>; 4] = ALBUM_FIELDS.map(|f| shared(&rows, f));
        let album = std::array::from_fn(|i| RwSignal::new(common[i].clone().unwrap_or_default()));
        let rows = rows
            .into_iter()
            .map(|r| {
                let typed = TRACK_FIELDS.map(|f| RwSignal::new(value(&r, f)));
                (r, typed)
            })
            .collect();
        Self {
            rows: StoredValue::new(rows),
            album,
            shared: StoredValue::new(common),
        }
    }

    /// An album field left as it was shown changes nothing, also where the files differ.
    fn changes(self) -> Vec<Change> {
        let mut out = Vec::new();
        let mut set = |row: &TagRow, field: &str, new: String| {
            let old = value(row, field);
            if new.trim() != old {
                out.push(Change {
                    file: row.file.clone(),
                    field: field.to_owned(),
                    old,
                    new: new.trim().to_owned(),
                });
            }
        };
        let album: Vec<Option<String>> = (0..ALBUM_FIELDS.len())
            .map(|i| {
                let typed = self.album[i].get();
                let shown = self.shared.with_value(|s| s[i].clone().unwrap_or_default());
                (typed != shown).then_some(typed)
            })
            .collect();
        self.rows.with_value(|rows| {
            for (row, typed) in rows {
                for (field, new) in ALBUM_FIELDS.iter().zip(&album) {
                    if let Some(new) = new {
                        set(row, field, new.clone());
                    }
                }
                for (field, typed) in TRACK_FIELDS.iter().zip(typed) {
                    set(row, field, typed.get());
                }
            }
        });
        out
    }

    /// The album's title and artist once saved, to find it again.
    fn now(self) -> (String, String) {
        (
            self.album[0].get_untracked().trim().to_owned(),
            self.album[1].get_untracked().trim().to_owned(),
        )
    }
}

fn input(
    value: RwSignal<String>,
    class: &'static str,
    label: String,
    placeholder: &'static str,
) -> impl IntoView {
    view! {
        <input
            class=class
            type="text"
            autocomplete="off"
            aria-label=label
            placeholder=placeholder
            prop:value=move || value.get()
            on:input=move |e| value.set(event_target_value(&e))
        />
    }
}

#[component]
pub fn TagEditor(album: u32, editing: RwSignal<Option<Vec<String>>>) -> impl IntoView {
    let read = RwSignal::new(None::<Result<Tags, String>>);
    let files = editing.get_untracked().unwrap_or_default();
    spawn_local(async move {
        let r = http::post_for("/api/tidy/tags", &TagsOf { files }).await;
        read.try_set(Some(r.map_err(String::from)));
    });
    let close = move || editing.set(None);
    view! {
        <section class="tagedit" aria-label="Edit tags">
            {move || match read.get() {
                None => view! { <p class="muted pad" role="status">"Reading the tags\u{2026}"</p> }.into_any(),
                Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                Some(Ok(t)) if !t.writable => view! {
                    <p class="muted">{t.why}</p>
                    <button class="btn ghost" type="button" on:click=move |_| close()>"Close"</button>
                }
                .into_any(),
                Some(Ok(t)) => form(album, editing, t.rows).into_any(),
            }}
        </section>
    }
}

fn form(album: u32, editing: RwSignal<Option<Vec<String>>>, rows: Vec<TagRow>) -> impl IntoView {
    let st = store();
    let lib = lib();
    let form = Form::new(rows);
    let changes = Memo::new(move |_| form.changes().len());
    let review = RwSignal::new(false);
    let saving = RwSignal::new(false);
    // Set once the files are written: the library hash from before.
    let written = RwSignal::new(None::<Option<String>>);
    let hash = move || {
        lib.catalog
            .with_untracked(|c| c.as_ref().map(|c| c.idx.hash.clone()))
    };

    let leave = move || {
        let Some(catalog) = lib.catalog.get_untracked() else {
            editing.try_set(None);
            return;
        };
        // A new title or album artist makes it another album to the library.
        if catalog.album(album).is_none() {
            let (title, artist) = form.now();
            let found = catalog.idx.albums.iter().find(|a| {
                a.title == title && (artist.is_empty() || catalog.artist_name(a.artist) == artist)
            });
            let to = found.map_or(Route::Artists, |a| Route::Album(a.id));
            let _ = window()
                .location()
                .set_hash(to.href().trim_start_matches('#'));
        }
        editing.try_set(None);
    };
    Effect::new(move |_| {
        let Some(before) = written.get() else {
            return;
        };
        let now = lib.catalog.with(|c| c.as_ref().map(|c| c.idx.hash.clone()));
        if now != before {
            leave();
        }
    });

    fn wait(done: Callback<Vec<String>>) {
        set_timeout(
            move || {
                spawn_local(async move {
                    match http::get::<Work>("/api/tidy/work").await {
                        Ok(w) if w.status.running => wait(done),
                        Ok(w) => {
                            done.try_run(w.status.failed);
                        }
                        Err(e) => {
                            done.try_run(vec![e.text]);
                        }
                    }
                });
            },
            POLL,
        );
    }
    let done = Callback::new(move |failed: Vec<String>| {
        match failed.first() {
            Some(why) => st.flash(why),
            None => st.flash("Tags saved. Undo is in Tags & names, Changes."),
        }
        let before = hash();
        written.try_set(Some(before));
        set_timeout(
            move || {
                if editing.try_get_untracked().flatten().is_some() {
                    leave();
                }
            },
            PATIENCE,
        );
    });
    let save = move || {
        review.set(false);
        saving.set(true);
        let body = EditTags {
            changes: untrack(|| form.changes()),
        };
        spawn_local(async move {
            match http::post("/api/tidy/edit", &body).await {
                Ok(_) => wait(done),
                Err(e) => {
                    saving.try_set(false);
                    st.flash(&e.text);
                }
            }
        });
    };

    let rows = form.rows.with_value(|rows| {
        rows.iter()
            .enumerate()
            .map(|(i, (_, typed))| {
                let n = i + 1;
                view! {
                    <li>
                        {input(typed[0], "inp te-no", format!("Number of track {n}"), "#")}
                        {input(typed[1], "inp te-title", format!("Title of track {n}"), "Title")}
                        {input(typed[2], "inp te-artist", format!("Artist of track {n}"), "Artist")}
                    </li>
                }
            })
            .collect_view()
    });
    let fields = ALBUM_FIELDS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            let differs = form.shared.with_value(|s| s[i].is_none());
            view! {
                <label>
                    <span>{*name}</span>
                    {input(form.album[i], "inp", (*name).to_owned(), if differs { "differs" } else { "" })}
                </label>
            }
        })
        .collect_view();

    view! {
        <div class="sumbar">
            <p class="grow" role="status">
                {move || {
                    if saving.get() {
                        return "Saving\u{2026}".to_owned();
                    }
                    match changes.get() {
                        0 => "Edit the tags".to_owned(),
                        1 => "1 change".to_owned(),
                        n => format!("{n} changes"),
                    }
                }}
            </p>
            <button class="btn ghost" type="button" on:click=move |_| editing.set(None)>
                "Cancel"
            </button>
            <button
                class="btn"
                type="button"
                disabled=move || saving.get() || changes.get() == 0
                on:click=move |_| review.set(true)
            >
                "Save"
            </button>
        </div>
        <div class="te-album">{fields}</div>
        <ol class="te-tracks">{rows}</ol>
        <Sheet open=review title="Save these changes?">
            {
                let all = untrack(|| form.changes());
                let more = all.len().saturating_sub(LISTED);
                view! {
                    <ul class="te-changes" aria-label="Changes to write" tabindex="0">
                        {all
                            .into_iter()
                            .take(LISTED)
                            .map(|c| {
                                let file = c.file.rsplit('/').next().unwrap_or_default().to_owned();
                                let shown = |v: String| if v.is_empty() { "\u{2014}".to_owned() } else { v };
                                view! {
                                    <li>
                                        <small>{format!("{} \u{b7} {file}", c.field)}</small>
                                        {format!("{} \u{2192} {}", shown(c.old), shown(c.new))}
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                    {(more > 0).then(|| view! { <p class="muted">{format!("and {more} more")}</p> })}
                    <div class="btns">
                        <button class="btn ghost" type="button" on:click=move |_| review.set(false)>
                            "Back"
                        </button>
                        <button class="btn" type="button" on:click=move |_| save()>
                            "Write tags"
                        </button>
                    </div>
                }
            }
        </Sheet>
    }
}
