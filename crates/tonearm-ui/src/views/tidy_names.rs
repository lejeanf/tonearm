//! The File names tab: the dry run by artist and album, a path part per column.

use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::tidy::{Blocked, LidarrNaming, NamePlan, Rename, RenameAlbum};

use super::tidy::{Ask, Writes};
use crate::http;
use crate::ui::Ic;

/// Rows drawn before "Show all".
const FIRST: usize = 100;

/// "Artist/Album[/Disc]" as the artist folder and what is under it.
fn folders(dir: &str) -> (&str, &str) {
    dir.split_once('/').unwrap_or(("", dir))
}

/// One path part, before and after; dim alone when it stays.
fn part(from: &str, to: &str) -> AnyView {
    if from == to {
        return view! { <span class="was">{to.to_owned()}</span> }.into_any();
    }
    let from = if from.is_empty() { "—" } else { from };
    view! {
        <span>
            <span class="was">{from.to_owned()}</span>
            " → "
            {to.to_owned()}
        </span>
    }
    .into_any()
}

fn files_table(files: Vec<Rename>) -> impl IntoView {
    view! {
        <table class="files" aria-label="Files">
            <thead>
                <tr>
                    <th scope="col">"Artist folder"</th>
                    <th scope="col">"Album folder"</th>
                    <th scope="col">"File name"</th>
                </tr>
            </thead>
            <tbody>
                {files
                    .into_iter()
                    .map(|r| {
                        let split = |p: &str| {
                            let (dir, file) = p.rsplit_once('/').unwrap_or(("", p));
                            let (artist, album) = folders(dir);
                            (artist.to_owned(), album.to_owned(), file.to_owned())
                        };
                        let (was, new) = (split(&r.from), split(&r.to));
                        view! {
                            <tr>
                                <td>{part(&was.0, &new.0)}</td>
                                <td>{part(&was.1, &new.1)}</td>
                                <td>{part(&was.2, &new.2)}</td>
                            </tr>
                        }
                    })
                    .collect_view()}
            </tbody>
        </table>
    }
}

/// An album's row, under its artist's name when it is that artist's first.
fn album_row(
    w: Writes,
    open: RwSignal<Option<String>>,
    a: RenameAlbum,
    first: bool,
) -> impl IntoView {
    let id = StoredValue::new(a.id.clone());
    let unfolded = Memo::new(move |_| id.with_value(|id| open.with(|o| o.as_ref() == Some(id))));
    let toggle = move || open.set((!unfolded.get_untracked()).then(|| id.get_value()));
    let files = RwSignal::new(None::<Result<Vec<Rename>, String>>);
    Effect::new(move |_| {
        if !unfolded.get() || files.with_untracked(Option::is_some) {
            return;
        }
        spawn_local(async move {
            let url = format!("/api/tidy/names/{}", http::seg(&id.get_value()));
            let r = http::get::<Vec<Rename>>(&url).await.map_err(String::from);
            files.try_set(Some(r));
        });
    });
    let (was_artist, was_album) = folders(&a.from);
    let (new_artist, new_album) = folders(&a.folder);
    let n = if a.files == 1 {
        "1 file".to_owned()
    } else {
        format!("{} files", a.files)
    };
    let title = if a.title.is_empty() {
        new_album.to_owned()
    } else {
        a.title.clone()
    };
    let ask = Ask {
        text: format!("Rename the files of this album into {}?", a.folder),
        button: "Rename",
        url: "/api/tidy/rename".into(),
        body: Some(json!({ "album": a.id })),
    };
    let moved = (was_artist != new_artist).then(|| part(was_artist, new_artist));
    view! {
        {first.then(|| view! { <li class="who">{a.artist.clone()}</li> })}
        <li class:open=move || unfolded.get()>
            <div class="ctr">
                <span class="c-meta">{part(was_artist, new_artist)}</span>
                <button class="c-main" type="button" on:click=move |_| toggle()>
                    {part(was_album, new_album)}
                    <small>{n.clone()} {moved.map(|m| view! { " · " {m} })}</small>
                </button>
                <span class="c-meta">{n}</span>
                <div class="c-act">{w.button("btn ghost", "Rename".into(), ask)}</div>
                <button
                    class="c-tog"
                    type="button"
                    aria-label=format!("Details: {title}")
                    aria-expanded=move || unfolded.get().to_string()
                    on:click=move |_| toggle()
                >
                    <Ic n="chevron-right"/>
                </button>
            </div>
            <Show when=move || unfolded.get()>
                <div class="c-more">
                    {move || match files.get() {
                        None => view! { <p role="status">"Loading…"</p> }.into_any(),
                        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                        Some(Ok(f)) => files_table(f).into_any(),
                    }}
                </div>
            </Show>
        </li>
    }
}

fn left_alone(blocked: Vec<Blocked>, files: u32) -> impl IntoView {
    let shown = RwSignal::new(false);
    let blocked = StoredValue::new(blocked);
    view! {
        <button class="more" type="button" aria-expanded=move || shown.get().to_string() on:click=move |_| shown.update(|s| *s = !*s)>
            {format!("Left alone: {files} files, fix their tags first")}
        </button>
        <Show when=move || shown.get()>
            <table class="files why" aria-label="Left alone">
                <thead>
                    <tr>
                        <th scope="col">"Folder"</th>
                        <th scope="col">"Files"</th>
                        <th scope="col">"Why"</th>
                    </tr>
                </thead>
                <tbody>
                    {blocked
                        .get_value()
                        .into_iter()
                        .map(|b| {
                            view! {
                                <tr>
                                    <td>{b.folder}</td>
                                    <td>{b.files}</td>
                                    <td>{b.reason}</td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        </Show>
    }
}

fn plan_view(w: Writes, p: NamePlan) -> impl IntoView {
    let albums = StoredValue::new(p.albums);
    let query = RwSignal::new(String::new());
    let all = RwSignal::new(false);
    let open = RwSignal::new(None::<String>);
    let found = Memo::new(move |_| {
        let q = query.with(|q| q.trim().to_lowercase());
        albums.with_value(|v| {
            v.iter()
                .filter(|a| {
                    q.is_empty()
                        || [&a.artist, &a.title, &a.folder]
                            .iter()
                            .any(|s| s.to_lowercase().contains(&q))
                })
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let ask = Ask {
        text: format!(
            "Rename {} files into {} folders? Playlists, ratings and play counts follow, and each batch can be undone.",
            p.renames, p.folders,
        ),
        button: "Rename",
        url: "/api/tidy/rename".into(),
        body: Some(json!({ "album": null })),
    };
    let some = p.renames > 0;
    view! {
        <section>
            <div class="sumbar">
                <p class="grow">
                    <strong>{format!("{} files to rename", p.renames)}</strong>
                    {format!(
                        " · {} folders · {} others move along · {} already right",
                        p.folders,
                        p.others,
                        p.ok,
                    )}
                    <small>"Album Artist / Year - Album / 01 - Title"</small>
                </p>
                {some.then(|| w.button("btn", "Rename all".into(), ask))}
            </div>
            {some
                .then(|| {
                    view! {
                        <div class="filters">
                            <input
                                class="inp"
                                type="search"
                                placeholder="Search"
                                aria-label="Search these albums"
                                on:input=move |e| query.set(event_target_value(&e))
                            />
                        </div>
                        <div class="ctbl-head paths" aria-hidden="true">
                            <span>"Artist folder"</span>
                            <span>"Album folder"</span>
                            <span>"File name"</span>
                        </div>
                        <ul class="ctbl paths" aria-label="To rename">
                            <For
                                each=move || {
                                    let mut v = found.get();
                                    if !all.get() {
                                        v.truncate(FIRST);
                                    }
                                    let mut last = None::<String>;
                                    v.into_iter()
                                        .map(|a| {
                                            let first = last.as_ref() != Some(&a.artist);
                                            last = Some(a.artist.clone());
                                            (a, first)
                                        })
                                        .collect::<Vec<_>>()
                                }
                                key=|(a, first)| (a.id.clone(), a.files, *first)
                                children=move |(a, first)| album_row(w, open, a, first)
                            />
                        </ul>
                        <Show when=move || !all.get() && found.with(|f| f.len() > FIRST)>
                            <button class="more" type="button" on:click=move |_| all.set(true)>
                                {move || format!("Show all {}", found.with(Vec::len))}
                            </button>
                        </Show>
                    }
                })}
            {(p.blocked > 0).then(|| left_alone(p.blocked_items, p.blocked))}
        </section>
    }
}

fn lidarr_view(w: Writes, l: LidarrNaming) -> impl IntoView {
    let apply = (l.error.is_none() && !l.matches).then(|| {
        let ask = Ask {
            text:
                "Change Lidarr's naming to the values shown? Its other settings stay as they are."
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
        <section>
            <div class="sect-h">
                <h2>
                    "Lidarr's naming"
                    {l.matches.then(|| view! { <small>"Lidarr names files the same way."</small> })}
                </h2>
                {apply}
            </div>
            {l.error.map(|e| view! { <p class="err-msg" role="alert">{e}</p> })}
            <table class="files why lidarr" aria-label="Lidarr's naming">
                <thead>
                    <tr>
                        <th scope="col">"Setting"</th>
                        <th scope="col">"Now"</th>
                        <th scope="col">"Becomes"</th>
                    </tr>
                </thead>
                <tbody>
                    {l
                        .settings
                        .into_iter()
                        .map(|s| {
                            let wanted = if s.current == s.wanted { "—".to_owned() } else { s.wanted };
                            view! {
                                <tr>
                                    <td>{s.name}</td>
                                    <td>{s.current}</td>
                                    <td>{wanted}</td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
            {(!l.write_tags.is_empty())
                .then(|| {
                    view! {
                        <p class="muted">
                            "Lidarr's \u{201c}write audio tags\u{201d} is " {l.write_tags} " and stays that way."
                        </p>
                    }
                })}
        </section>
    }
}

#[component]
pub fn Names(w: Writes) -> impl IntoView {
    let plan = RwSignal::new(None::<Result<NamePlan, String>>);
    let lidarr = RwSignal::new(None::<LidarrNaming>);
    spawn_local(async move {
        let r = http::get::<NamePlan>("/api/tidy/names").await;
        plan.try_set(Some(r.map_err(String::from)));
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
            Some(Ok(p)) => plan_view(w, p).into_any(),
        }}
        {move || lidarr.get().filter(|l| l.set_up).map(|l| lidarr_view(w, l))}
    }
}
