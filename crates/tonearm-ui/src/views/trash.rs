use crate::ui::{LOADING, failed, loading};
use leptos::prelude::*;

const AGAIN: std::time::Duration = std::time::Duration::from_millis(3000);
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::JobOf;
use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::ratings::{
    TrashDone, TrashGhost, TrashItem, TrashKind, TrashList, TrashRequest,
};
use tonearm_proto::tidy::{WorkStatus, plural};

use super::bin_table::{Ask, Columns, Confirm, Job, Picked, Row, Table, bump, send, wait_for};
use crate::http;
use crate::route::{Route, Section};
use crate::ui::store;
use crate::ws::Conn;

fn row(i: &TrashItem) -> Row {
    let (artist, under) = match i.kind {
        TrashKind::Album => (
            i.artist.clone(),
            format!("Album \u{b7} {}", plural(i.files, "file")),
        ),
        TrashKind::Song => {
            let by = [i.artist.as_str(), i.album.as_str()]
                .into_iter()
                .filter(|t| !t.is_empty())
                .collect::<Vec<_>>()
                .join(" \u{b7} ");
            (by, i.path.clone())
        }
    };
    let under = if i.lidarr_waits {
        format!("{under} \u{b7} Lidarr not told yet, trying again")
    } else {
        under
    };
    Row {
        key: i.id.to_string(),
        title: i.title.clone(),
        artist,
        under,
        bytes: i.bytes,
        since_ms: i.since_ms,
    }
}

fn what(items: &[TrashItem]) -> String {
    let count = |n: usize| u32::try_from(n).unwrap_or(u32::MAX);
    let albums = items.iter().filter(|i| i.kind == TrashKind::Album).count();
    let songs = items.len() - albums;
    match (count(albums), count(songs)) {
        (0, s) => plural(s, "song"),
        (a, 0) => plural(a, "album"),
        (a, s) => format!("{} and {}", plural(a, "album"), plural(s, "song")),
    }
}

fn empty_text(l: &TrashList) -> String {
    let mut what = [
        (!l.items.is_empty()).then(|| what(&l.items)),
        (!l.ghosts.is_empty()).then(|| {
            plural(
                u32::try_from(l.ghosts.len()).unwrap_or(u32::MAX),
                "unlisted folder",
            )
        }),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" and ");
    let bytes = l.bytes + l.ghosts.iter().map(|g| g.bytes).sum::<u64>();
    what.push_str(&format!(" ({})", fmt_bytes(bytes)));
    format!("Delete {what} for good? This cannot be undone.")
}

fn standing(l: &TrashList, job: &WorkStatus) -> String {
    if l.writable {
        wait_for(job)
    } else {
        l.why.clone()
    }
}

fn of<T: Default>(
    data: RwSignal<Option<Result<TrashList, String>>>,
    f: impl Fn(&TrashList) -> T,
) -> T {
    data.with(|d| match d {
        Some(Ok(l)) => f(l),
        _ => T::default(),
    })
}

#[component]
pub fn Trash() -> impl IntoView {
    let rev = RwSignal::new(0u32);
    let data = RwSignal::new(None::<Result<TrashList, String>>);
    let ask = RwSignal::new(None::<Ask>);
    let picked = RwSignal::new(Picked::default());
    Effect::new(move |_| {
        rev.get();
        spawn_local(async move {
            let r = http::get::<TrashList>("/api/trash")
                .await
                .map_err(|e| e.text);
            let failed = r.is_err();
            if data.try_set(Some(r)).is_none() && failed {
                set_timeout(move || bump(rev), AGAIN);
            }
        });
    });
    let state = Memo::new(move |_| {
        data.with(|d| {
            d.as_ref()
                .map(|r| r.as_ref().map(|_| ()).map_err(String::clone))
        })
    });
    let items = Memo::new(move |_| of(data, |l| l.items.clone()));
    let ghosts = Memo::new(move |_| of(data, |l| l.ghosts.clone()));
    let behind = Memo::new(move |_| of(data, |l| l.left_behind));
    let live = expect_context::<Conn>().job(JobOf::Trash);
    let why = Memo::new(move |_| live.with(|job| of(data, |l| standing(l, job))));
    let head = Memo::new(move |_| {
        of(data, |l| {
            if l.items.is_empty() {
                "Nothing listed".to_owned()
            } else {
                format!("{} \u{b7} {}", what(&l.items), fmt_bytes(l.bytes))
            }
        })
    });
    let rows = Memo::new(move |_| items.with(|i| i.iter().map(row).collect::<Vec<_>>()));
    let nothing = Memo::new(move |_| items.with(Vec::is_empty) && ghosts.with(Vec::is_empty));
    let writable = Signal::derive(move || {
        !live.with(|j| j.running) && data.with(|d| matches!(d, Some(Ok(l)) if l.writable))
    });
    let restore = Callback::new(move |keys: Vec<String>| {
        let ids: Vec<u64> = keys.iter().filter_map(|k| k.parse().ok()).collect();
        match ids.as_slice() {
            [id] => {
                let (st, id) = (store(), *id);
                spawn_local(async move {
                    match http::post_for::<_, TrashDone>("/api/trash/restore", &TrashRequest { id })
                        .await
                    {
                        Ok(d) => st.flash(d.warnings.first().map_or("Restored", String::as_str)),
                        Err(e) => st.tell(&e.text),
                    }
                    bump(rev);
                });
            }
            _ => send(
                "/api/trash/restore-many",
                Some(json!({ "ids": ids })),
                move || bump(rev),
            ),
        }
    });
    let empty = move |_| {
        let text = data.with_untracked(|d| match d {
            Some(Ok(l)) => empty_text(l),
            _ => String::new(),
        });
        ask.set(Some(Ask {
            text,
            button: "Delete for good",
            url: "/api/trash/empty",
            body: None,
        }));
    };
    let folder = Memo::new(move |_| of(data, |l| l.folder.clone()));
    let cols = Columns {
        what: "Album or song \u{b7} where it goes back",
        size: "Size \u{b7} trashed",
        label: "In the trash",
        every: "Select everything in the trash",
        verb: "Restore",
    };
    let page = move || {
        view! {
            <Show when=move || { behind.get() > 0 }>
                <p class="muted" role="status">
                    {move || {
                        format!(
                            "{} could not move from the old set-aside folder. Tonearm tries again at each start; ",
                            plural(behind.get(), "file"),
                        )
                    }}
                    <a class="link" href=Route::Section(Section::Activity).href()>
                        "Settings \u{203a} Activity"
                    </a>
                    " says why. A link in that folder is left alone: remove it by hand."
                </p>
            </Show>
            <Show when=move || folder.with(|f| !f.is_empty())>
                <p class="muted">
                    "The trash is the folder "
                    <span class="path">{move || folder.get()}</span>
                    ", at the top of the music folder."
                </p>
            </Show>
            <Show
                when=move || !nothing.get()
                fallback=|| view! { <p class="muted pad">"The trash is empty."</p> }
            >
                <h2 class="big-h">{move || head.get()}</h2>
                <p class="muted">"Still on disk until you empty the trash. Restored songs come back in Duplicates' To review."</p>
                <button class="btn" type="button" disabled=move || !writable.get() on:click=empty>
                    "Empty trash"
                </button>
                {move || {
                    let why = why.get();
                    (!why.is_empty()).then(|| view! { <p class="blocked" role="status">{why}</p> })
                }}
                <Show when=move || rows.with(|r| !r.is_empty())>
                    <Table rows=rows picked=picked cols=cols writable=writable act=restore/>
                </Show>
                <Unlisted ghosts=ghosts ask=ask writable=writable/>
            </Show>
        }
    };
    view! {
        <Job rev=rev/>
        {move || match state.get() {
            None => loading(LOADING),
            Some(Err(e)) => failed(e),
            Some(Ok(())) => page().into_any(),
        }}
        <Confirm ask=ask rev=rev/>
    }
}

#[component]
fn Unlisted(
    ghosts: Memo<Vec<TrashGhost>>,
    ask: RwSignal<Option<Ask>>,
    writable: Signal<bool>,
) -> impl IntoView {
    view! {
        <Show when=move || ghosts.with(|g| !g.is_empty())>
            <h2 class="gh">"Not in the list"</h2>
            <p class="muted">"Put in the trash folder by hand, or left by an older version. To get one back, move it out of the trash folder yourself."</p>
            <ul class="list gap" aria-label="Not in the list">
                <For
                    each=move || ghosts.get()
                    key=|g| (g.name.clone(), g.files, g.bytes)
                    children=move |g| {
                        let name = g.name.clone();
                        let sub = format!("{} \u{b7} {}", plural(g.files, "file"), fmt_bytes(g.bytes));
                        let gone = Ask {
                            text: format!("Delete {} ({}) for good? This cannot be undone.", g.name, fmt_bytes(g.bytes)),
                            button: "Delete for good",
                            url: "/api/trash/ghost/delete",
                            body: Some(json!({ "name": g.name })),
                        };
                        view! {
                            <li class="split">
                                <div class="row">
                                    <span class="rt">{g.name.clone()}<small>{sub}</small></span>
                                </div>
                                <button
                                    class="btn ghost sm"
                                    type="button"
                                    aria-label=format!("Delete {name}")
                                    disabled=move || !writable.get()
                                    on:click=move |_| ask.set(Some(gone.clone()))
                                >
                                    "Delete"
                                </button>
                            </li>
                        }
                    }
                />
            </ul>
        </Show>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(kind: TrashKind, id: u64) -> TrashItem {
        TrashItem {
            id,
            title: format!("t{id}"),
            artist: "A".into(),
            files: 2,
            bytes: 10,
            since_ms: 0,
            kind,
            album: "Al".into(),
            lidarr_waits: false,
            path: format!("A/Al/0{id}.flac"),
        }
    }

    #[test]
    fn the_confirmation_counts_albums_songs_and_unlisted_folders() {
        let mut l = TrashList {
            items: vec![
                item(TrashKind::Album, 1),
                item(TrashKind::Song, 2),
                item(TrashKind::Song, 3),
            ],
            bytes: 30,
            ..TrashList::default()
        };
        assert_eq!(what(&l.items), "1 album and 2 songs");
        l.ghosts.push(TrashGhost {
            name: "7".into(),
            files: 1,
            bytes: 5,
            numbered: true,
        });
        let t = empty_text(&l);
        assert!(
            t.starts_with("Delete 1 album and 2 songs and 1 unlisted folder ("),
            "{t}"
        );
        l.items.clear();
        assert!(empty_text(&l).starts_with("Delete 1 unlisted folder ("));
    }

    #[test]
    fn a_grey_button_always_has_its_reason() {
        let mut l = TrashList {
            writable: true,
            ..TrashList::default()
        };
        assert_eq!(standing(&l, &l.job), "");
        l.job.what = "Restoring".into();
        assert_eq!(standing(&l, &l.job), "", "a job that ended blocks nothing");
        l.job.running = true;
        assert!(standing(&l, &l.job).contains("Restoring"));
        l.writable = false;
        l.why = "read-only".into();
        assert_eq!(standing(&l, &l.job), "read-only");
    }

    #[test]
    fn an_album_row_says_its_files_and_a_song_row_where_it_goes_back() {
        let a = row(&item(TrashKind::Album, 1));
        assert_eq!(
            (a.key.as_str(), a.under.as_str()),
            ("1", "Album \u{b7} 2 files")
        );
        let waits = row(&TrashItem {
            lidarr_waits: true,
            ..item(TrashKind::Album, 1)
        });
        assert_eq!(
            waits.under,
            "Album \u{b7} 2 files \u{b7} Lidarr not told yet, trying again"
        );
        let s = row(&item(TrashKind::Song, 2));
        assert_eq!(
            (s.artist.as_str(), s.under.as_str()),
            ("A \u{b7} Al", "A/Al/02.flac")
        );
    }
}
