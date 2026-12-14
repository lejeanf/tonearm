use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::tidy::{
    Blocked, LidarrNaming, NamePlan, Rename, RenameAlbum, files_to_rename, grouped,
};

use super::tidy::{Ask, Writes, plural};
use crate::http;
use crate::ui::{Ic, store};

const FIRST: usize = 100;

fn folders(dir: &str) -> (&str, &str) {
    dir.split_once('/').unwrap_or(("", dir))
}

fn common(a: &[char], b: &[char]) -> (usize, usize) {
    let head = a.iter().zip(b).take_while(|(x, y)| x == y).count();
    let tail = a[head..]
        .iter()
        .rev()
        .zip(b[head..].iter().rev())
        .take_while(|(x, y)| x == y)
        .count();
    (head, tail)
}

fn marked(name: &[char], (head, tail): (usize, usize)) -> impl IntoView {
    let text = |c: &[char]| c.iter().collect::<String>();
    let end = name.len() - tail;
    view! {
        <span class="line">
            {text(&name[..head])}<b>{text(&name[head..end])}</b>{text(&name[end..])}
        </span>
    }
}

fn part(from: &str, to: &str) -> AnyView {
    if from == to {
        return view! { <span class="name"><span class="line">{to.to_owned()}</span></span> }
            .into_any();
    }
    let from = if from.is_empty() { "\u{2014}" } else { from };
    let (a, b): (Vec<char>, Vec<char>) = (from.chars().collect(), to.chars().collect());
    let same = common(&a, &b);
    view! { <span class="name changes">{marked(&a, same)}{marked(&b, same)}</span> }.into_any()
}

pub(super) fn files_table(files: Vec<Rename>) -> impl IntoView {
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

fn rename_button(
    w: Writes,
    differs: Memo<bool>,
    class: &'static str,
    text: &'static str,
    ask: Ask,
) -> impl IntoView {
    view! {
        <button
            class=class
            type="button"
            disabled=move || !w.open() || differs.get()
            on:click=move |_| w.ask.set(Some(ask.clone()))
        >
            {text}
        </button>
    }
}

fn album_row(
    w: Writes,
    differs: Memo<bool>,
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
    let n = plural(a.files, "file");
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
                <div class="c-act">{rename_button(w, differs, "btn ghost", "Rename", ask)}</div>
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

fn left_alone(w: Writes, blocked: Vec<Blocked>, files: u32) -> impl IntoView {
    let shown = RwSignal::new(false);
    let blocked = StoredValue::new(blocked);
    let writable = move || w.work.with(|o| o.as_ref().is_some_and(|o| o.writable));
    view! {
        <div class="left-head">
            <button class="more" type="button" aria-expanded=move || shown.get().to_string() on:click=move |_| shown.update(|s| *s = !*s)>
                {match files {
                    1 => "Left alone: 1 file, fix its tags first".to_owned(),
                    n => format!("Left alone: {}, fix their tags first", plural(n, "file")),
                }}
            </button>
            {move || writable().then(|| view! {
                <button class="btn" type="button" disabled=move || !w.open() on:click=move |_| w.walking.set(true)>
                    "Fix all tags"
                </button>
            })}
        </div>
        <Show when=move || shown.get()>
            <table class="files why left" aria-label="Left alone">
                <thead>
                    <tr>
                        <th scope="col">"Folder"</th>
                        <th scope="col">"Files"</th>
                        <th scope="col">"Why"</th>
                        <th scope="col" aria-label="Fix"></th>
                    </tr>
                </thead>
                <tbody>
                    {blocked
                        .get_value()
                        .into_iter()
                        .map(|b| {
                            let label = format!("Fix tags: {}", b.folder);
                            view! {
                                <tr>
                                    <td>{b.folder}</td>
                                    <td>{b.files}</td>
                                    <td>{b.reason}</td>
                                    <td>
                                        <button class="link" type="button" aria-label=label on:click=move |_| w.fix.set(Some(b.id.clone()))>
                                            "Fix tags"
                                        </button>
                                    </td>
                                </tr>
                            }
                        })
                        .collect_view()}
                </tbody>
            </table>
        </Show>
    }
}

fn plan_view(w: Writes, differs: Memo<bool>, p: NamePlan) -> impl IntoView {
    let query = RwSignal::new(String::new());
    let all = RwSignal::new(false);
    let open = RwSignal::new(None::<String>);
    if let Some(id) = w.names.get_untracked() {
        w.names.set(None);
        match p.albums.iter().find(|a| a.id == id) {
            Some(a) => {
                query.set(a.title.clone());
                all.set(true);
                open.set(Some(id));
            }
            None => store().flash("This album has no file left to rename."),
        }
    }
    let albums = StoredValue::new(p.albums);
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
            "Rename {} into {}? Playlists, ratings and play counts follow, and each batch can be undone.",
            plural(p.renames, "file"),
            plural(p.folders, "folder"),
        ),
        button: "Rename",
        url: "/api/tidy/rename".into(),
        body: Some(json!({ "album": null })),
    };
    let some = p.renames > 0;
    let running = Memo::new(move |_| w.status.with(|s| s.running));
    view! {
        <section>
            <div class="sumbar">
                <p class="grow">
                    <strong>{files_to_rename(p.renames)}</strong>
                    {format!(
                        " · {} · {} along · {} already right",
                        plural(p.folders, "folder"),
                        if p.others == 1 { "1 other moves".to_owned() } else { format!("{} others move", grouped(p.others)) },
                        grouped(p.ok),
                    )}
                    <small>"Album Artist / Year - Album / 01 - Title"</small>
                </p>
                {some
                    .then(|| {
                        view! {
                            <Show when=move || !running.get()>
                                {rename_button(w, differs, "btn", "Rename all", ask.clone())}
                            </Show>
                        }
                    })}
            </div>
            <div hidden=move || running.get()>
            {some
                .then(|| {
                    view! {
                        <div class="filters">
                            <input
                                class="inp"
                                type="search"
                                placeholder="Search"
                                aria-label="Search these albums"
                                prop:value=move || query.get()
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
                                children=move |(a, first)| album_row(w, differs, open, a, first)
                            />
                        </ul>
                        <Show when=move || !all.get() && found.with(|f| f.len() > FIRST)>
                            <button class="more" type="button" on:click=move |_| all.set(true)>
                                {move || format!("Show all {}", found.with(Vec::len))}
                            </button>
                        </Show>
                    }
                })}
            {(p.blocked > 0).then(|| left_alone(w, p.blocked_items, p.blocked))}
            </div>
        </section>
    }
}

fn lidarr_view(w: Writes, l: LidarrNaming) -> impl IntoView {
    if let Some(e) = l.error {
        return view! { <p class="err-msg" role="alert">{e}</p> }.into_any();
    }
    let shown = RwSignal::new(false);
    let settings = StoredValue::new(l.settings);
    let write_tags = StoredValue::new(l.write_tags);
    let ask = Ask {
        text: "Change Lidarr's naming to the values shown? Its other settings stay as they are."
            .into(),
        button: "Apply to Lidarr",
        url: "/api/tidy/lidarr/apply".into(),
        body: None,
    };
    view! {
        <section class="lidarr" aria-label="Lidarr's naming">
            <div class="sumbar">
                <p class="grow">
                    "Lidarr would name new downloads differently"
                    <button
                        class="link"
                        type="button"
                        aria-expanded=move || shown.get().to_string()
                        on:click=move |_| shown.update(|s| *s = !*s)
                    >
                        {move || if shown.get() { "Hide differences" } else { "Show differences" }}
                    </button>
                </p>
                <button class="btn" type="button" on:click=move |_| w.ask.set(Some(ask.clone()))>
                    "Apply to Lidarr"
                </button>
            </div>
            <Show when=move || shown.get()>
                <table class="files why lidarr" aria-label="Differences">
                    <thead>
                        <tr>
                            <th scope="col">"Setting"</th>
                            <th scope="col">"Now"</th>
                            <th scope="col">"Becomes"</th>
                        </tr>
                    </thead>
                    <tbody>
                        {settings
                            .get_value()
                            .into_iter()
                            .filter(|s| s.current != s.wanted)
                            .map(|s| {
                                view! {
                                    <tr>
                                        <td>{s.name}</td>
                                        <td>{s.current}</td>
                                        <td>{s.wanted}</td>
                                    </tr>
                                }
                            })
                            .collect_view()}
                    </tbody>
                </table>
                {(!write_tags.with_value(String::is_empty))
                    .then(|| {
                        view! {
                            <p class="muted">
                                "Lidarr's \u{201c}write audio tags\u{201d} is " {write_tags.get_value()}
                                " and stays that way."
                            </p>
                        }
                    })}
            </Show>
        </section>
    }
    .into_any()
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
    let differs =
        Memo::new(move |_| lidarr.with(|l| l.as_ref().is_some_and(|l| l.set_up && !l.matches)));
    view! {
        {move || lidarr.get().filter(|l| l.set_up && !l.matches).map(|l| lidarr_view(w, l))}
        {move || match plan.get() {
            None => view! { <p class="muted" role="status">"Working out the new names…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
            Some(Ok(p)) => plan_view(w, differs, p).into_any(),
        }}
    }
}
