//! Music › Liked & disliked (with the trash), and the "Remove album from disk" sheet.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::Rating;
use tonearm_proto::duplicates::fmt_bytes;
use tonearm_proto::library::LibItem;
use tonearm_proto::ratings::{
    RatedItem, RatedList, RemovePreview, RemoveRequest, TrashDone, TrashList, TrashRequest,
};

use super::rate::rate_button;
use crate::http;
use crate::route::Route;
use crate::ui::{Ic, Sheet, go, store};
use crate::ws::Conn;

fn files(n: u32) -> String {
    format!("{n} {}", if n == 1 { "file" } else { "files" })
}

/// Restores an album and says how it went; `then` runs afterwards.
fn restore(id: u64, then: impl FnOnce() + 'static) {
    let st = store();
    spawn_local(async move {
        match http::post_for::<_, TrashDone>("/api/trash/restore", &TrashRequest { id }).await {
            Ok(d) => match d.warnings.first() {
                Some(w) => st.flash(w),
                None => st.flash("Restored"),
            },
            Err(e) => st.tell(&e.text),
        }
        then();
    });
}

#[component]
pub fn Rated() -> impl IntoView {
    let tab = RwSignal::new(0usize);
    let seg = move |i: usize, text: &'static str| {
        view! {
            <button type="button" aria-pressed=move || (tab.get() == i).to_string() on:click=move |_| tab.set(i)>
                {text}
            </button>
        }
    };
    view! {
        <div class="seg" role="group" aria-label="Show" style:--n="3" style:--i=move || tab.get().to_string()>
            {seg(0, "Liked")}
            {seg(1, "Disliked")}
            {seg(2, "Trash")}
        </div>
        {move || match tab.get() {
            0 => view! { <Listed wanted=Rating::Like/> }.into_any(),
            1 => view! { <Listed wanted=Rating::Dislike/> }.into_any(),
            _ => view! { <Trash/> }.into_any(),
        }}
    }
}

#[component]
fn Listed(wanted: Rating) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let list = RwSignal::new(None::<Result<RatedList, String>>);
    // Read again after every change, so an unrated row leaves.
    Effect::new(move |_| {
        conn.ratings.track();
        spawn_local(async move {
            let r = http::get::<RatedList>("/api/ratings/list")
                .await
                .map_err(|e| e.text);
            list.try_set(Some(r));
        });
    });
    move || match list.get() {
        None => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
        Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
        Some(Ok(l)) => {
            let of = |v: Vec<RatedItem>| {
                v.into_iter()
                    .filter(|i| i.rating == wanted)
                    .collect::<Vec<_>>()
            };
            let (albums, tracks) = (of(l.albums), of(l.tracks));
            if albums.is_empty() && tracks.is_empty() {
                let words = match wanted {
                    Rating::Like => "Nothing liked yet. Tap the heart on a track or an album.",
                    Rating::Dislike => {
                        "Nothing disliked. The ban button keeps a track or an album out of shuffle."
                    }
                };
                return view! { <p class="muted pad">{words}</p> }.into_any();
            }
            let section = |title: &'static str, items: Vec<RatedItem>| {
                (!items.is_empty())
                    .then(|| {
                        view! {
                            <h2 class="gh">{title}</h2>
                            <ul class="list">{items.into_iter().map(|i| row(conn, i)).collect_view()}</ul>
                        }
                    })
            };
            view! {
                {section("Albums", albums)}
                {section("Tracks", tracks)}
                <a class="link-row" href="/api/ratings/export" download="tonearm-ratings.json">
                    "Download all ratings"
                </a>
            }
            .into_any()
        }
    }
}

fn row(conn: Conn, i: RatedItem) -> impl IntoView {
    let st = store();
    let sub = if i.album.is_empty() {
        i.artist.clone()
    } else {
        format!("{} \u{b7} {}", i.artist, i.album)
    };
    let play = i.item.clone();
    view! {
        <li class="split">
            <button
                class="row"
                type="button"
                on:click=move |_| match play.clone() {
                    LibItem::Album { id } => go(Route::Album(id)),
                    item => {
                        let cmd = tonearm_proto::Command::LibraryPlay { item, shuffle: false, from: None };
                        conn.send(cmd, move |r| {
                            if let Err(e) = r {
                                st.tell(&e);
                            }
                        });
                    }
                }
            >
                <span class="rt">{i.title.clone()}<small>{sub}</small></span>
            </button>
            <div class="tact">
                {rate_button(conn, i.item.clone(), &i.title, Rating::Like, "ib")}
                {rate_button(conn, i.item, &i.title, Rating::Dislike, "ib")}
            </div>
        </li>
    }
}

#[component]
fn Trash() -> impl IntoView {
    let st = store();
    let rev = RwSignal::new(0u32);
    let list = RwSignal::new(None::<Result<TrashList, String>>);
    let asking = RwSignal::new(false);
    let bump = move || {
        rev.try_update(|r| *r = r.wrapping_add(1));
    };
    Effect::new(move |_| {
        rev.get();
        spawn_local(async move {
            let r = http::get::<TrashList>("/api/trash")
                .await
                .map_err(|e| e.text);
            list.try_set(Some(r));
        });
    });
    let empty = move || {
        asking.set(false);
        spawn_local(async move {
            match http::post_for::<_, TrashDone>("/api/trash/empty", &None::<TrashRequest>).await {
                Ok(d) => {
                    if let Some(w) = d.warnings.first() {
                        st.flash(w);
                    }
                }
                Err(e) => st.tell(&e.text),
            }
            bump();
        });
    };
    let what = Memo::new(move |_| {
        list.with(|l| match l {
            Some(Ok(l)) => format!(
                "{} {} \u{b7} {}",
                l.items.len(),
                if l.items.len() == 1 {
                    "album"
                } else {
                    "albums"
                },
                fmt_bytes(l.bytes)
            ),
            _ => String::new(),
        })
    });
    view! {
        {move || match list.get() {
            None => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
            Some(Ok(l)) if l.items.is_empty() => view! { <p class="muted pad">"The trash is empty."</p> }.into_any(),
            Some(Ok(l)) => view! {
                <h2 class="big-h">{what}</h2>
                <p class="muted">"Still on disk until you empty the trash."</p>
                <button class="btn" type="button" on:click=move |_| asking.set(true)>"Empty trash"</button>
                <ul class="list gap">
                    {l
                        .items
                        .into_iter()
                        .map(|i| {
                            let id = i.id;
                            let sub = format!("{} \u{b7} {} \u{b7} {}", i.artist, files(i.files), fmt_bytes(i.bytes));
                            view! {
                                <li class="split">
                                    <div class="row">
                                        <span class="rt">{i.title.clone()}<small>{sub}</small></span>
                                    </div>
                                    <button
                                        class="btn ghost sm"
                                        type="button"
                                        aria-label=format!("Restore {}", i.title)
                                        on:click=move |_| restore(id, bump)
                                    >
                                        "Restore"
                                    </button>
                                </li>
                            }
                        })
                        .collect_view()}
                </ul>
            }
            .into_any(),
        }}
        <Sheet open=asking title="Empty trash?">
            <p>{move || format!("Delete {} for good? This cannot be undone.", what.get())}</p>
            <div class="btns">
                <button class="btn ghost" type="button" on:click=move |_| asking.set(false)>"Cancel"</button>
                <button class="btn" type="button" on:click=move |_| empty()>"Delete for good"</button>
            </div>
        </Sheet>
    }
}

/// Confirms and removes the album `sel`; the toast offers Undo.
#[component]
pub fn RemoveSheet(sel: RwSignal<Option<u32>>) -> impl IntoView {
    let st = store();
    let open = RwSignal::new(false);
    let preview = RwSignal::new(None::<(u32, Result<RemovePreview, String>)>);
    let unmonitor = RwSignal::new(true);
    let busy = RwSignal::new(false);
    Effect::new(move |_| {
        let Some(id) = sel.get() else {
            return;
        };
        open.set(true);
        preview.set(None);
        unmonitor.set(true);
        spawn_local(async move {
            let r = http::get::<RemovePreview>(&format!("/api/trash/preview/{id}"))
                .await
                .map_err(|e| e.text);
            preview.try_set(Some((id, r)));
        });
    });
    Effect::new(move |_| {
        if !open.get() && sel.with_untracked(Option::is_some) {
            sel.set(None);
        }
    });
    let remove = move |id: u32, lidarr: bool, title: String| {
        busy.set(true);
        let body = RemoveRequest {
            album: id,
            unmonitor: lidarr && unmonitor.get_untracked(),
        };
        spawn_local(async move {
            let r = http::post_for::<_, TrashDone>("/api/trash/remove", &body).await;
            busy.try_set(false);
            match r {
                Ok(d) => {
                    open.try_set(false);
                    go(Route::Artists);
                    let id = d.id;
                    st.say_undo(
                        &format!("{title} moved to the trash"),
                        Callback::new(move |()| restore(id, || {})),
                    );
                }
                Err(e) => st.tell(&e.text),
            }
        });
    };
    view! {
        <Sheet open=open title="Remove album from disk">
            {move || match preview.get() {
                None => view! { <p class="muted" role="status">"Looking at the files\u{2026}"</p> }.into_any(),
                Some((_, Err(e))) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
                Some((_, Ok(p))) if !p.blocked.is_empty() => {
                    view! { <p class="err-msg" role="alert">{p.blocked}</p> }.into_any()
                }
                Some((id, Ok(p))) => {
                    let (lidarr, title) = (p.lidarr, p.title.clone());
                    view! {
                        <p>
                            <b>{p.title.clone()}</b> " by " {p.artist.clone()} <br/>
                            {files(p.files)} ", " {fmt_bytes(p.bytes)}
                        </p>
                        <p class="muted">
                            "The files move to Tonearm's trash, where you can restore them. The space is freed when you empty the trash. The album is also marked disliked, so it is not suggested again."
                        </p>
                        {(!p.warning.is_empty()).then(|| view! { <p class="err-msg">{p.warning.clone()}</p> })}
                        {lidarr
                            .then(|| {
                                view! {
                                    <button
                                        class="act"
                                        type="button"
                                        role="checkbox"
                                        aria-checked=move || unmonitor.get().to_string()
                                        on:click=move |_| unmonitor.update(|v| *v = !*v)
                                    >
                                        <span class="chk" class:on=move || unmonitor.get()><Ic n="check"/></span>
                                        "Stop Lidarr from downloading it again"
                                    </button>
                                }
                            })}
                        <div class="btns">
                            <button class="btn ghost" type="button" on:click=move |_| open.set(false)>"Cancel"</button>
                            <button
                                class="btn danger"
                                type="button"
                                disabled=move || busy.get()
                                on:click=move |_| remove(id, lidarr, title.clone())
                            >
                                "Move to trash"
                            </button>
                        </div>
                    }
                    .into_any()
                }
            }}
        </Sheet>
    }
}
