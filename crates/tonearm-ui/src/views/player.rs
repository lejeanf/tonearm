//! The full player and the queue page. A tap shows its effect at once; the next server event
//! corrects it.

use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::library::{LibTrack, THUMB_LARGE, THUMB_SMALL};
use tonearm_proto::playlist::AddSource;
use tonearm_proto::{Command, Track};
use wasm_bindgen::JsCast;
use web_sys::{Element, MouseEvent, PointerEvent};

use super::rate::rate_button;
use crate::library::{self, lib, track_cover};
use crate::live::{Live, fmt_audio, fmt_ms, fmt_total, live as live_ctx, next_repeat, repeat_mode};
use crate::preview::CoverState;
use crate::route::Route;
use crate::station;
use crate::ui::{AddTarget, CoverArt, Ic, store};
use crate::views::music::track_list;
use crate::views::seek::SeekBar;
use crate::ws::Conn;
use tonearm_proto::Rating;
use tonearm_proto::library::LibItem;

const MAX_ROWS: usize = 300;

fn repeat_label(mode: u8) -> &'static str {
    ["Repeat: off", "Repeat: all", "Repeat: one"][usize::from(mode % 3)]
}

fn options_cmd(random: Option<bool>) -> Command {
    Command::SetOptions {
        repeat: None,
        random,
        single: None,
        consume: None,
        crossfade_s: None,
    }
}

fn play_pause(live: Live, conn: Conn) -> impl IntoView {
    view! {
        <button
            class="pp"
            type="button"
            aria-label=move || if live.is_playing() { "Pause" } else { "Play" }
            on:click=move |_| conn.command(Command::Toggle, None)
        >
            {move || if live.is_playing() { view! { <Ic n="pause"/> }.into_any() } else { view! { <Ic n="play"/> }.into_any() }}
        </button>
    }
}

fn shuffle_repeat(live: Live, conn: Conn) -> (impl IntoView, impl IntoView) {
    let random = move || live.player.with(|p| p.options.random);
    let mode = move || live.player.with(|p| repeat_mode(&p.options));
    let sh = view! {
        <button
            class="tg"
            type="button"
            aria-label="Shuffle"
            aria-pressed=move || if random() { "true" } else { "false" }
            on:click=move |_| conn.command(options_cmd(Some(!random())), None)
        >
            <Ic n="shuffle"/>
        </button>
    };
    let rp = view! {
        <button
            class="tg"
            type="button"
            aria-label=move || repeat_label(mode())
            aria-pressed=move || if mode() != 0 { "true" } else { "false" }
            on:click=move |_| conn.command(live.player.with_untracked(|p| next_repeat(&p.options)), None)
        >
            <Ic n="repeat"/>
            {move || (mode() == 2).then(|| view! { <b class="one" aria-hidden="true">"1"</b> })}
        </button>
    };
    (sh, rp)
}

#[component]
pub fn Player(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let st = store();
    let live = live_ctx();
    let conn = expect_context::<Conn>();
    let (sh, rp) = shuffle_repeat(live, conn);
    let hold = long_press();
    let dragging = RwSignal::new(None::<u32>);
    // `None`: nothing playing. A separate memo, so an unrelated update never rebuilds the
    // slider under a finger.
    let length = Memo::new(move |_| {
        live.player
            .with(|p| p.current.as_ref().map(|t| t.duration_ms))
    });
    // A real modal: focus moves in on open and back to the bar on close, Escape closes, and
    // the page underneath is `inert` meanwhile (app.rs), so Tab cannot leave the player.
    let close = NodeRef::<leptos::html::Button>::new();
    Effect::new(move |_| {
        if let Some(b) = close.get() {
            let _ = b.focus();
        }
    });
    on_cleanup(|| {
        if let Some(el) = document()
            .query_selector(".np-open")
            .ok()
            .flatten()
            .and_then(|el| el.dyn_into::<web_sys::HtmlElement>().ok())
        {
            let _ = el.focus();
        }
    });
    let elapsed_ms = move || dragging.get().unwrap_or_else(|| live.elapsed_ms.get());
    view! {
        <div
            class="player"
            role="dialog"
            aria-modal="true"
            aria-label="Player"
            on:keydown=move |e| {
                if e.key() == "Escape" {
                    on_close.run(());
                }
            }
        >
            <div class="grab" aria-hidden="true"></div>
            <div class="p-top">
                <button class="btn-ic" type="button" aria-label="Close player" node_ref=close on:click=move |_| on_close.run(())>
                    <Ic n="chevron-down"/>
                </button>
                <div
                    class="p-act"
                    on:pointerdown=hold.down
                    on:pointerup=hold.up
                    on:pointercancel=hold.up
                    on:click:capture=hold.click
                    on:contextmenu=|e| e.prevent_default()
                >
                    <button
                        class="btn-ic"
                        type="button"
                        aria-label="Add to a playlist"
                        data-tip="Add to playlist"
                        disabled=move || live.current().is_none()
                        on:click=move |_| {
                            if let Some(t) = live.current() {
                                let shown = station::shown_now(conn).unwrap_or_else(|| station::describe(&t, None));
                                st.add_to_playlist(AddTarget {
                                    label: shown.title,
                                    add: AddSource::QueueEntry { id: t.id },
                                });
                            }
                        }
                    >
                        <Ic n="list-plus"/>
                    </button>
                    <a class="btn-ic" href=Route::Queue.href() aria-label="Queue" data-tip="Queue">
                        <Ic n="list-music"/>
                    </a>
                </div>
            </div>
            {move || match live.current() {
                None => view! { <p class="muted pad center">"Nothing playing."</p> }.into_any(),
                Some(t) => {
                    let fmt = live.player.with(|p| p.audio.as_deref().and_then(fmt_audio));
                    let shown = station::shown_now(conn).unwrap_or_else(|| station::describe(&t, None));
                    let tile = if shown.logo.is_some() { shown.title.clone() } else { t.album.clone() };
                    let album = track_cover(&t, THUMB_LARGE).filter(|_| shown.logo.is_none());
                    let fill = album.is_some();
                    let pic = shown.logo.clone().or(album).unwrap_or_default();
                    // Streams have no rating.
                    let item = (!t.uri.contains("://")).then(|| LibItem::Track { uri: t.uri.clone() });
                    let rate = move |wanted: Rating| {
                        item.clone().map(|item| rate_button(conn, item, "this track", wanted, "tg"))
                    };
                    view! {
                        <div class="p-cv"><CoverArt title=tile state=CoverState::Ok logo=pic fill/></div>
                        <div class="p-head">
                            {rate(Rating::Dislike)}
                            <h2 class="p-title">{shown.title.clone()}</h2>
                            {rate(Rating::Like)}
                        </div>
                        <p class="p-sub">{shown.sub.clone()}</p>
                        {fmt.map(|f| view! { <p class="p-sub muted">{f}</p> })}
                    }
                        .into_any()
                }
            }}
            {move || {
                length
                    .get()
                    .map(|dur| {
                        view! {
                            <SeekBar dur=dur dragging=dragging live=live conn=conn/>
                            <div class="p-time">
                                <span>{move || fmt_ms(elapsed_ms())}</span>
                                <span>
                                    {move || match dur {
                                        Some(d) => format!("\u{2212}{}", fmt_ms(d.saturating_sub(elapsed_ms()))),
                                        None => String::new(),
                                    }}
                                </span>
                            </div>
                        }
                    })
            }}
            <div class="p-ctl">
                {sh}
                <button class="tg" type="button" aria-label="Previous track" on:click=move |_| conn.command(Command::Previous, None)>
                    <Ic n="prev"/>
                </button>
                {play_pause(live, conn)}
                <button class="tg" type="button" aria-label="Next track" on:click=move |_| conn.command(Command::Next, None)>
                    <Ic n="next"/>
                </button>
                {rp}
            </div>
            <ShowAlbum/>
        </div>
    }
}

struct LongPress<D, U, C> {
    down: D,
    up: U,
    click: C,
}

/// Holding a finger on a `[data-tip]` button shows its label; letting go then does nothing
/// else.
fn long_press() -> LongPress<
    impl Fn(PointerEvent) + Copy + 'static,
    impl Fn(PointerEvent) + Copy + 'static,
    impl Fn(MouseEvent) + 'static,
> {
    let held = StoredValue::new_local(None::<(Element, TimeoutHandle)>);
    let swallow = StoredValue::new(false);
    let down = move |e: PointerEvent| {
        swallow.set_value(false);
        if e.pointer_type() == "mouse" {
            return;
        }
        let Some(el) = e
            .target()
            .and_then(|t| t.dyn_into::<Element>().ok())
            .and_then(|el| el.closest("[data-tip]").ok().flatten())
        else {
            return;
        };
        let shown = el.clone();
        let timer = set_timeout_with_handle(
            move || {
                let _ = shown.set_attribute("data-held", "");
            },
            Duration::from_millis(450),
        );
        if let Ok(timer) = timer {
            held.set_value(Some((el, timer)));
        }
    };
    let up = move |_: PointerEvent| {
        let Some((el, timer)) = held.try_update_value(Option::take).flatten() else {
            return;
        };
        timer.clear();
        if el.has_attribute("data-held") {
            swallow.set_value(true);
            set_timeout(
                move || {
                    let _ = el.remove_attribute("data-held");
                },
                Duration::from_millis(1200),
            );
        }
    };
    let click = move |e: MouseEvent| {
        if swallow.get_value() {
            swallow.set_value(false);
            e.prevent_default();
            e.stop_propagation();
        }
    };
    LongPress { down, up, click }
}

#[component]
fn ShowAlbum() -> impl IntoView {
    let st = store();
    let live = live_ctx();
    let conn = expect_context::<Conn>();
    let lib = lib();
    let open = RwSignal::new(false);
    let panel = NodeRef::<leptos::html::Div>::new();
    let uri = Memo::new(move |_| {
        live.player
            .with(|p| p.current.as_ref().map(|t| t.uri.clone()))
    });
    let album = Memo::new(move |_| {
        let (id, _) = lib.playing.get()?;
        lib.catalog
            .with(|c| c.as_ref().map(|c| (id, c.idx.hash.clone())))
    });
    let tracks = RwSignal::new(None::<((u32, String), Vec<LibTrack>)>);
    Effect::new(move |_| {
        let Some(key) = album.get().filter(|_| open.get()) else {
            return;
        };
        if tracks.with_untracked(|t| t.as_ref().is_some_and(|(k, _)| *k == key)) {
            return;
        }
        leptos::task::spawn_local(async move {
            match library::album_tracks(key.0, &key.1).await {
                Ok(a) => {
                    let _ = tracks.try_set(Some((key, a.tracks)));
                }
                Err(e) => st.tell(&format!("Could not load the tracks: {e}")),
            }
        });
    });
    Effect::new(move |_| {
        uri.with(|_| ());
        tracks.with(|_| ());
        if !open.get() {
            return;
        }
        request_animation_frame(move || {
            if let Some(row) = panel
                .get_untracked()
                .and_then(|p| p.query_selector("[aria-current=true]").ok().flatten())
            {
                let how = web_sys::ScrollIntoViewOptions::new();
                how.set_block(web_sys::ScrollLogicalPosition::Nearest);
                row.scroll_into_view_with_scroll_into_view_options(&how);
            }
        });
    });
    view! {
        {move || {
            album
                .get()
                .map(|_| {
                    view! {
                        <button
                            class="btn ghost sm p-albbtn"
                            type="button"
                            aria-expanded=move || if open.get() { "true" } else { "false" }
                            on:click=move |_| open.update(|v| *v = !*v)
                        >
                            <Ic n="list-music"/>
                            {move || if open.get() { "Hide album" } else { "Show album" }}
                        </button>
                    }
                })
        }}
        <div class="p-alb" node_ref=panel>
            {move || {
                let key = album.get().filter(|_| open.get())?;
                tracks
                    .with(|t| {
                        t.as_ref()
                            .filter(|(k, _)| *k == key)
                            .map(|(_, list)| track_list(conn, st, key.0, list))
                    })
            }}
        </div>
    }
}

use crate::station::artist_album as subtitle;

fn row(t: Track, on_tap: impl Fn() + 'static) -> impl IntoView {
    let dur = t.duration_ms.map(fmt_ms).unwrap_or_default();
    let sub = subtitle(&t);
    view! {
        <button class="row" type="button" on:click=move |_| on_tap()>
            <span class="rt">{t.title}<small>{sub}</small></span>
            <span class="val">{dur}</span>
        </button>
    }
}

#[component]
pub fn Queue() -> impl IntoView {
    let st = store();
    let live = live_ctx();
    let conn = expect_context::<Conn>();
    let confirm = RwSignal::new(false);
    let hist_open = RwSignal::new(false);
    let (sh, rp) = shuffle_repeat(live, conn);
    let play_from = move |id: u32| conn.command(Command::PlayFrom { id }, None);

    // (current index, earlier tracks newest first, later tracks)
    let split = move || {
        let cur = live.current_index();
        live.queue.with(|q| {
            let first = cur.map_or(0, |c| c + 1);
            let before: Vec<(usize, Track)> = cur
                .map(|c| q.tracks[..c].iter().cloned().enumerate().rev().collect())
                .unwrap_or_default();
            let after: Vec<(usize, Track)> =
                q.tracks.iter().cloned().enumerate().skip(first).collect();
            (cur, first, before, after)
        })
    };
    view! {
        <section class="qhead">
            <p class="muted">
                {move || {
                    live.queue
                        .with(|q| {
                            let total: u64 = q.tracks.iter().filter_map(|t| t.duration_ms).map(u64::from).sum();
                            format!("{} tracks · {}", q.tracks.len(), fmt_total(total))
                        })
                }}
            </p>
            <div class="hbtns">
                {sh}
                {rp}
                <button
                    class="btn ghost sm"
                    type="button"
                    disabled=move || live.queue.with(|q| q.tracks.is_empty())
                    on:click=move |_| {
                        st.add_to_playlist(AddTarget {
                            label: "The queue".to_owned(),
                            add: AddSource::Queue,
                        })
                    }
                >
                    <Ic n="list-plus"/>"Add to playlist"
                </button>
                <button
                    class="btn ghost sm danger-ghost"
                    type="button"
                    on:click=move |_| {
                        if confirm.get_untracked() {
                            conn.command(Command::QueueClear, None);
                            confirm.set(false);
                        } else {
                            confirm.set(true);
                        }
                    }
                >
                    {move || if confirm.get() { "Tap again to clear" } else { "Clear" }}
                </button>
            </div>
        </section>
        {move || {
            live.queue
                .with(|q| q.tracks.is_empty())
                .then(|| view! { <p class="muted pad center">"Nothing queued. Add tracks from an album."</p> })
        }}
        {move || {
            live.current()
                .map(|t| {
                    let shown = station::shown_now(conn).unwrap_or_else(|| station::describe(&t, None));
                    let tile = if shown.logo.is_some() { shown.title.clone() } else { t.album.clone() };
                    let album = track_cover(&t, THUMB_SMALL).filter(|_| shown.logo.is_none());
                    let fill = album.is_some();
                    let pic = shown.logo.clone().or(album).unwrap_or_default();
                    view! {
                        <h2 class="gh">"Now playing"</h2>
                        <ul class="list">
                            <li>
                                <div class="row">
                                    <CoverArt title=tile state=CoverState::Ok small=true logo=pic fill/>
                                    <span class="rt">{shown.title.clone()}<small>{shown.sub.clone()}</small></span>
                                    <span class="val">{t.duration_ms.map(fmt_ms).unwrap_or_default()}</span>
                                </div>
                            </li>
                        </ul>
                    }
                })
        }}
        <h2 class="gh">"Up next"</h2>
        <ul class="list">
            {move || {
                let (_, first, _, after) = split();
                if after.is_empty() {
                    return view! { <li class="row muted">"Nothing up next."</li> }.into_any();
                }
                let n = after.len();
                let more = n.saturating_sub(MAX_ROWS);
                let rows = after
                    .into_iter()
                    .take(MAX_ROWS)
                    .map(|(abs, t)| {
                        let (id, title) = (t.id, t.title.clone());
                        let (up, down, rm) = (title.clone(), title.clone(), title.clone());
                        view! {
                            <li class="split">
                                {row(t, move || play_from(id))}
                                <div class="tact">
                                    <button
                                        class="ib"
                                        type="button"
                                        aria-label=format!("Move {up} up")
                                        title="Move up"
                                        disabled={abs <= first}
                                        on:click=move |_| conn.command(Command::QueueMove { id, to: u32::try_from(abs.saturating_sub(1)).unwrap_or(0) }, None)
                                    >
                                        <Ic n="up"/>
                                    </button>
                                    <button
                                        class="ib"
                                        type="button"
                                        aria-label=format!("Move {down} down")
                                        title="Move down"
                                        disabled={abs + 1 >= first + n}
                                        on:click=move |_| conn.command(Command::QueueMove { id, to: u32::try_from(abs + 1).unwrap_or(u32::MAX) }, None)
                                    >
                                        <Ic n="down"/>
                                    </button>
                                    <button
                                        class="ib"
                                        type="button"
                                        aria-label=format!("Remove {rm} from the queue")
                                        title="Remove"
                                        on:click=move |_| conn.command(Command::QueueRemove { id }, None)
                                    >
                                        <Ic n="x"/>
                                    </button>
                                </div>
                            </li>
                        }
                    })
                    .collect_view();
                view! {
                    {rows}
                    {(more > 0).then(|| view! { <li class="row muted">{format!("and {more} more")}</li> })}
                }
                    .into_any()
            }}
        </ul>
        <button
            class="disclose"
            type="button"
            aria-expanded=move || if hist_open.get() { "true" } else { "false" }
            aria-controls="hist-list"
            on:click=move |_| hist_open.update(|v| *v = !*v)
        >
            <span class="grow">{move || format!("History · {}", split().2.len())}</span>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <ul class="list" id="hist-list" hidden=move || !hist_open.get()>
            {move || {
                split()
                    .2
                    .into_iter()
                    .take(MAX_ROWS)
                    .map(|(_, t)| {
                        let id = t.id;
                        view! { <li>{row(t, move || play_from(id))}</li> }
                    })
                    .collect_view()
            }}
        </ul>
    }
}
