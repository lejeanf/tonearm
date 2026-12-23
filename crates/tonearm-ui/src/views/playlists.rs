use crate::ui::{failed, loading};
use leptos::prelude::*;
use tonearm_proto::Command;
use tonearm_proto::library::fold;
use tonearm_proto::playlist::{
    PlaylistInfo, PlaylistTrack, PlaylistTracks, clean_name, is_stream, playlist_id,
};
use tonearm_proto::tidy::plural;

use super::music::{album_cover, ib, ib_off};
use crate::dates::{MONTHS_SHORT, civil};
use crate::http;
use crate::library::{fmt_total, lib};
use crate::live::fmt_ms;
use crate::route::Route;
use crate::ui::{Ic, Sheet, Store, go, store};
use crate::ws::Conn;

const MAX_ROWS: usize = 1000;

fn send(conn: Conn, st: Store, cmd: Command, ok: &'static str) {
    conn.send(cmd, move |r| match r {
        Ok(()) if !ok.is_empty() => st.flash(ok),
        Ok(()) => {}
        Err(e) => st.tell(&e),
    });
}

pub(super) fn tracks(n: u32) -> String {
    plural(n as usize, "track")
}

fn facts(p: &PlaylistInfo) -> String {
    if p.tracks == 0 {
        return "Empty".to_owned();
    }
    let mut s = tracks(p.tracks);
    if p.secs > 0 {
        s.push_str(" \u{b7} ");
        s.push_str(&fmt_total(p.secs));
    }
    s
}

fn fmt_date(secs: u64) -> String {
    if secs == 0 {
        return String::new();
    }
    let (year, month, day) = civil(i64::try_from(secs / 86_400).unwrap_or(0));
    format!("{day} {} {year}", MONTHS_SHORT[month as usize - 1])
}

fn playlist_row(p: &PlaylistInfo) -> impl IntoView + use<> {
    let when = fmt_date(p.modified);
    let sub = if when.is_empty() {
        facts(p)
    } else {
        format!("{} \u{b7} {when}", facts(p))
    };
    view! {
        <li>
            <a class="row" href=Route::Playlist(p.id).href()>
                <span class="ico"><Ic n="list-music"/></span>
                <span class="rt">{p.name.clone()}<small>{sub}</small></span>
                <Ic n="chevron-right"/>
            </a>
        </li>
    }
}

pub(super) fn name_form(
    st: Store,
    name: RwSignal<String>,
    button: &'static str,
    ok: Box<dyn Fn(String)>,
) -> AnyView {
    view! {
        <form
            class="stack"
            on:submit=move |e| {
                e.prevent_default();
                match clean_name(&name.get_untracked()) {
                    Ok(n) => ok(n),
                    Err(why) => st.flash(why),
                }
            }
        >
            <label class="setrow col">
                <span>"Name"</span>
                <input
                    class="inp"
                    autocomplete="off"
                    maxlength="100"
                    prop:value=move || name.get()
                    on:input=move |e| name.set(event_target_value(&e))
                />
            </label>
            <button class="btn" type="submit">{button}</button>
        </form>
    }
    .into_any()
}

#[component]
pub fn Playlists() -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let creating = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let create = move |n: String| {
        conn.send(Command::PlaylistCreate { name: n }, move |r| match r {
            Ok(()) => {
                name.try_set(String::new());
                creating.try_set(false);
                st.flash("Playlist created");
            }
            Err(e) => st.tell(&e),
        });
    };
    view! {
        <div class="btns">
            <button class="btn ghost" type="button" on:click=move |_| creating.set(true)>
                <Ic n="plus"/>"New playlist"
            </button>
        </div>
        {move || {
            let list = conn.playlists.get();
            if !list.loaded {
                return loading("Loading playlists\u{2026}");
            }
            if list.playlists.is_empty() {
                return view! {
                    <p class="muted pad">
                        "No playlists yet. Make one here, or add a track, an album or the queue to a new one."
                    </p>
                }
                    .into_any();
            }
            let q = fold(st.search.get().trim());
            let rows: Vec<_> = list
                .playlists
                .iter()
                .filter(|p| fold(&p.name).contains(&q))
                .map(playlist_row)
                .collect();
            if rows.is_empty() {
                return view! { <p class="muted pad">"No playlist matches."</p> }.into_any();
            }
            view! { <ul class="list">{rows}</ul> }.into_any()
        }}
        <Sheet open=creating title="New playlist">{name_form(st, name, "Create", Box::new(create))}</Sheet>
    }
}

async fn fetch_tracks(name: &str) -> Result<Vec<PlaylistTrack>, String> {
    let q: String = js_sys::encode_uri_component(name).into();
    let found: PlaylistTracks = http::get(&format!("/api/playlists/tracks?name={q}")).await?;
    Ok(found.tracks)
}

fn row_sub(t: &PlaylistTrack) -> String {
    if t.missing {
        return "Missing from the library".to_owned();
    }
    if is_stream(&t.uri) {
        return "Stream".to_owned();
    }
    match (t.artist.is_empty(), t.album.is_empty()) {
        (false, false) => format!("{} \u{b7} {}", t.artist, t.album),
        (false, true) => t.artist.clone(),
        (true, false) => t.album.clone(),
        (true, true) => String::new(),
    }
}

fn track_rows(conn: Conn, st: Store, name: &str, list: &[PlaylistTrack]) -> impl IntoView + use<> {
    let lib = lib();
    let n = list.len();
    let more = n.saturating_sub(MAX_ROWS);
    let rows = list
        .iter()
        .take(MAX_ROWS)
        .enumerate()
        .map(|(i, t)| {
            let pos = u32::try_from(i).unwrap_or(u32::MAX);
            let station = conn.radios.with(|r| {
                r.as_ref().and_then(|v| {
                    v.iter()
                        .find(|s| s.has_stream(&t.uri))
                        .map(|s| s.station.name.clone())
                })
            });
            let title = station.unwrap_or_else(|| t.title.clone());
            let (play_name, up_name, down_name, rm_name) = (
                name.to_owned(),
                name.to_owned(),
                name.to_owned(),
                name.to_owned(),
            );
            let (up_uri, down_uri, rm_uri) = (t.uri.clone(), t.uri.clone(), t.uri.clone());
            let icon = if t.missing {
                "ban"
            } else if is_stream(&t.uri) {
                "radio"
            } else {
                "disc"
            };
            let album = t.album_id;
            let cover = move || match lib.catalog.with(|c| {
                c.as_ref()
                    .and_then(|c| album.and_then(|a| c.album(a).cloned()))
            }) {
                Some(al) => album_cover(&al, true, false).into_any(),
                None => view! { <span class="ico"><Ic n=icon/></span> }.into_any(),
            };
            let dur = if t.ms > 0 {
                fmt_ms(t.ms)
            } else {
                String::new()
            };
            let sub = row_sub(t);
            let (t_up, t_down, t_rm, gone) =
                (title.clone(), title.clone(), title.clone(), title.clone());
            view! {
                <li class="split" class:miss=t.missing>
                    <button
                        class="row"
                        type="button"
                        disabled=t.missing
                        on:click=move |_| {
                            send(
                                conn,
                                st,
                                Command::PlaylistPlay {
                                    name: play_name.clone(),
                                    shuffle: false,
                                    from: Some(pos),
                                },
                                "",
                            )
                        }
                    >
                        {cover}
                        <span class="rt">{title}<small>{sub}</small></span>
                        <span class="val">{dur}</span>
                    </button>
                    <div class="tact">
                        {ib_off("up", format!("Move {t_up} up"), i == 0, Box::new(move || {
                            send(conn, st, Command::PlaylistMove { name: up_name.clone(), from: pos, to: pos.saturating_sub(1), uri: up_uri.clone() }, "")
                        }))}
                        {ib_off("down", format!("Move {t_down} down"), i + 1 == n, Box::new(move || {
                            send(conn, st, Command::PlaylistMove { name: down_name.clone(), from: pos, to: pos.saturating_add(1), uri: down_uri.clone() }, "")
                        }))}
                        {ib_off("x", format!("Remove {t_rm} from the playlist"), false, Box::new(move || {
                            let (name, gone) = (rm_name.clone(), gone.clone());
                            let cmd = Command::PlaylistRemove { name: name.clone(), pos, uri: rm_uri.clone() };
                            conn.send(cmd, move |r| match r {
                                Ok(()) => st.say_undo(
                                    &format!("Removed \u{201c}{gone}\u{201d}"),
                                    Callback::new(move |()| {
                                        send(conn, st, Command::PlaylistRestore { name: name.clone() }, "")
                                    }),
                                ),
                                Err(e) => st.tell(&e),
                            });
                        }))}
                    </div>
                </li>
            }
        })
        .collect_view();
    view! {
        <ol class="list tracks">
            {rows}
            {(more > 0).then(|| view! { <li class="row muted">{format!("and {more} more")}</li> })}
        </ol>
    }
}

#[component]
pub fn PlaylistPage(id: u32) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let info = Memo::new(move |_| conn.playlists.with(|l| l.find(id).cloned()));
    let tracks = RwSignal::new(None::<Result<Vec<PlaylistTrack>, String>>);
    let seq = StoredValue::new(0u32);
    Effect::new(move |_| {
        let Some(name) = conn.playlists.with(|l| l.find(id).map(|p| p.name.clone())) else {
            return;
        };
        let n = seq.try_get_value().unwrap_or(0).wrapping_add(1);
        seq.try_set_value(n);
        leptos::task::spawn_local(async move {
            let r = fetch_tracks(&name).await;
            if seq.try_get_value() == Some(n) {
                tracks.try_set(Some(r));
            }
        });
    });
    let menu = RwSignal::new(false);
    let arm = RwSignal::new(false);
    let rename = RwSignal::new(String::new());
    let moved = RwSignal::new(None::<u32>);
    Effect::new(move |_| {
        if let Some(to) = moved.get()
            && conn.playlists.with(|l| l.find(to).is_some())
        {
            go(Route::Playlist(to));
        }
    });
    let name_now = move || info.get_untracked().map(|p| p.name);
    let play = move |shuffle: bool| {
        if let Some(name) = name_now() {
            send(
                conn,
                st,
                Command::PlaylistPlay {
                    name,
                    shuffle,
                    from: None,
                },
                "",
            );
        }
    };
    let queue = move |next: bool| {
        if let Some(name) = name_now() {
            menu.set(false);
            send(
                conn,
                st,
                Command::PlaylistQueue { name, next },
                if next { "Plays next" } else { "Added to queue" },
            );
        }
    };
    view! {
        {move || {
            let Some(p) = info.get() else {
                return if conn.playlists.with(|l| l.loaded) {
                    view! { <p class="muted pad">"This playlist does not exist any more."</p> }.into_any()
                } else {
                    loading("Loading playlist\u{2026}")
                };
            };
            let sub = facts(&p);
            let name = p.name.clone();
            view! {
                <section class="head" aria-labelledby="h-pl">
                    <span class="av big sq" aria-hidden="true"><Ic n="list-music"/></span>
                    <div class="htxt">
                        <h2 id="h-pl">{p.name.clone()}</h2>
                        <p class="muted">{sub}</p>
                        <div class="hbtns">
                            <button class="btn" type="button" on:click=move |_| play(false)>
                                <Ic n="play"/>"Play"
                            </button>
                            <button class="btn ghost" type="button" on:click=move |_| play(true)>
                                <Ic n="shuffle"/>"Shuffle"
                            </button>
                            {ib(
                                "more",
                                "Playlist options".into(),
                                move || {
                                    rename.set(name.clone());
                                    arm.set(false);
                                    menu.set(true);
                                },
                            )}
                        </div>
                    </div>
                </section>
                {move || match tracks.get() {
                    None => loading("Loading tracks\u{2026}"),
                    Some(Err(e)) => failed(format!("Could not load the tracks: {e}")),
                    Some(Ok(list)) if list.is_empty() => {
                        view! { <p class="muted pad">"No tracks yet. Add some from an album, a track or the queue."</p> }.into_any()
                    }
                    Some(Ok(list)) => {
                        let name = info.get_untracked().map(|p| p.name).unwrap_or_default();
                        track_rows(conn, st, &name, &list).into_any()
                    }
                }}
            }
                .into_any()
        }}
        <Sheet open=menu title="Playlist options">
            {name_form(st, rename, "Rename", Box::new(move |to| {
                let Some(name) = name_now() else { return };
                if to == name {
                    menu.set(false);
                    return;
                }
                let new_id = playlist_id(&to);
                conn.send(Command::PlaylistRename { name, to }, move |r| match r {
                    Ok(()) => {
                        menu.try_set(false);
                        moved.try_set(Some(new_id));
                        st.flash("Renamed");
                    }
                    Err(e) => st.tell(&e),
                });
            }))}
            <div class="btns">
                <button class="btn ghost" type="button" on:click=move |_| queue(false)>"Add to queue"</button>
                <button class="btn ghost" type="button" on:click=move |_| queue(true)>"Play next"</button>
            </div>
            <button
                class="btn danger"
                type="button"
                on:click=move |_| {
                    if !arm.get_untracked() {
                        arm.set(true);
                        return;
                    }
                    let Some(name) = name_now() else { return };
                    conn.send(
                        Command::PlaylistDelete { name },
                        move |r| match r {
                            Ok(()) => {
                                menu.try_set(false);
                                go(Route::Playlists);
                                st.flash("Playlist deleted");
                            }
                            Err(e) => st.tell(&e),
                        },
                    );
                }
            >
                <Ic n="trash"/>
                {move || if arm.get() { "Tap again to delete" } else { "Delete playlist" }}
            </button>
        </Sheet>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_are_written_in_words() {
        assert_eq!(fmt_date(0), "");
        assert_eq!(fmt_date(1_577_934_245), "2 Jan 2020");
        assert_eq!(fmt_date(1_709_208_000), "29 Feb 2024");
        assert_eq!(fmt_date(951_868_800), "1 Mar 2000");
    }

    #[test]
    fn facts_and_rows_describe_what_is_there() {
        let mut p = PlaylistInfo {
            id: 1,
            name: "x".into(),
            tracks: 0,
            secs: 0,
            modified: 0,
        };
        assert_eq!(facts(&p), "Empty");
        p.tracks = 1;
        assert_eq!(facts(&p), "1 track");
        p.tracks = 12;
        p.secs = 2900;
        assert_eq!(facts(&p), "12 tracks \u{b7} 48 min");
        let mut t = PlaylistTrack {
            uri: "a/b.flac".into(),
            title: "b".into(),
            artist: "A".into(),
            album: "B".into(),
            ms: 0,
            album_id: None,
            missing: false,
        };
        assert_eq!(row_sub(&t), "A \u{b7} B");
        t.uri = "http://radio.example/s".into();
        assert_eq!(row_sub(&t), "Stream");
        t.missing = true;
        assert_eq!(row_sub(&t), "Missing from the library");
    }
}
