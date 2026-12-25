use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::library::{LibItem, THUMB_LARGE, THUMB_SMALL};
use tonearm_proto::playlist::AddSource;
use tonearm_proto::podcasts::is_podcast_uri;
use tonearm_proto::tidy::plural;
use tonearm_proto::{Command, KeepPlaying, Rating, Track};
use wasm_bindgen::JsCast;
use web_sys::{Element, MouseEvent, PointerEvent};

use super::keep_playing::KeepHead;
use super::rate::{IN_MUSIC, rate_button};
use crate::library::fmt_total;
use crate::library::{Lib, lib, track_cover};
use crate::live::{Live, fmt_audio, fmt_ms, live as live_ctx, next_repeat, repeat_mode};
use crate::route::Route;
use crate::station;
use crate::ui::CoverState;
use crate::ui::{AddTarget, CoverArt, Ic, store};
use crate::views::seek::SeekBar;
use crate::ws::Conn;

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
    let lib = lib();
    let hold = long_press();
    let dragging = RwSignal::new(None::<u32>);
    let length = Memo::new(move |_| {
        live.player
            .with(|p| p.current.as_ref().map(|t| t.duration_ms))
    });
    let by_key = crate::keys::keyboard();
    let close = NodeRef::<leptos::html::Button>::new();
    let sheet = NodeRef::<leptos::html::Div>::new();
    Effect::new(move |_| {
        if let (Some(sheet), Some(close)) = (sheet.get(), close.get()) {
            let _ = if by_key { close.focus() } else { sheet.focus() };
        }
    });
    on_cleanup(move || {
        if by_key
            && crate::keys::keyboard()
            && let Some(el) = document()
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
            node_ref=sheet
            tabindex="-1"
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
                    let links = library_links(lib, &t.artist);
                    let cover = view! { <CoverArt title=tile state=CoverState::Ok logo=pic fill/> };
                    let cover = match &links {
                        Some((page, ..)) => view! { <a class="p-cv" href=page.clone() aria-label="Open album">{cover}</a> }.into_any(),
                        None => view! { <div class="p-cv">{cover}</div> }.into_any(),
                    };
                    let line = match links {
                        Some((page, title, who)) => {
                            let title = if t.album.is_empty() { title } else { t.album.clone() };
                            let artist = (!t.artist.is_empty())
                                .then(|| view! { <a href=who>{t.artist.clone()}</a> " · " });
                            view! { {artist} <a href=page>{title}</a> }.into_any()
                        }
                        None => shown.sub.clone().into_any(),
                    };
                    let item = LibItem::Track { uri: t.uri.clone() };
                    view! {
                        {cover}
                        <div class="p-head">
                            {rate_button::<IN_MUSIC>(conn, item.clone(), "this track", Rating::Dislike, "tg")}
                            <h2 class="p-title">{shown.title.clone()}</h2>
                            {rate_button::<IN_MUSIC>(conn, item, "this track", Rating::Like, "tg")}
                        </div>
                        <p class="p-sub">{line}</p>
                        {fmt.map(|f| view! { <p class="p-sub muted">{f}</p> })}
                        {move || {
                            conn.keep
                                .with(|k| k.why(t.id).map(|w| format!("Added for you \u{b7} {w}")))
                                .map(|w| view! { <p class="p-sub muted p-why">{w}</p> })
                        }}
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
            {move || {
                live.current()
                    .filter(|t| is_podcast_uri(&t.uri))
                    .map(|_| {
                        view! {
                            <div class="p-skip">
                                {SKIPS
                                    .into_iter()
                                    .map(|(label, by)| {
                                        view! {
                                            <button
                                                class="btn ghost sm"
                                                type="button"
                                                aria-label=skip_label(by)
                                                on:click=move |_| skip(live, conn, by)
                                            >
                                                {label}
                                            </button>
                                        }
                                    })
                                    .collect_view()}
                            </div>
                        }
                    })
            }}
            {move || {
                lib.playing
                    .get()
                    .map(|(id, _)| {
                        view! {
                            <a class="btn ghost sm p-albbtn" href=Route::Album(id).href()>
                                <Ic n="list-music"/>
                                "Show album"
                            </a>
                        }
                    })
            }}
        </div>
    }
}

struct LongPress<D, U, C> {
    down: D,
    up: U,
    click: C,
}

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

fn library_links(lib: Lib, artist: &str) -> Option<(String, String, String)> {
    let (id, album_artist) = lib.playing.get()?;
    lib.catalog.with(|c| {
        let c = c.as_ref()?;
        let who = c.artist_named(artist).unwrap_or(album_artist);
        Some((
            Route::Album(id).href(),
            c.album(id)?.title.clone(),
            Route::Artist(who).href(),
        ))
    })
}

use crate::station::artist_album as subtitle;

fn row(t: Track, why: Option<String>, on_tap: impl Fn() + 'static) -> impl IntoView {
    let dur = t.duration_ms.map(fmt_ms).unwrap_or_default();
    let sub = subtitle(&t);
    view! {
        <button class="row" type="button" on:click=move |_| on_tap()>
            <span class="rt">{t.title}<small>{sub}</small></span>
            {why.map(|w| view! { <span class="why">{w}</span> })}
            <span class="val">{dur}</span>
        </button>
    }
}

struct Entry {
    at: usize,
    track: Track,
    why: Option<String>,
    can_up: bool,
    can_down: bool,
}

fn entry(conn: Conn, e: Entry) -> impl IntoView {
    let Entry {
        at,
        track: t,
        why,
        can_up,
        can_down,
    } = e;
    let (id, title) = (t.id, t.title.clone());
    let to = move |at: usize| {
        let to = u32::try_from(at).unwrap_or(u32::MAX);
        conn.command(Command::QueueMove { id, to }, None);
    };
    view! {
        <li class="split">
            {row(t, why, move || conn.command(Command::PlayFrom { id }, None))}
            <div class="tact">
                <button
                    class="ib"
                    type="button"
                    aria-label=format!("Move {title} up")
                    title="Move up"
                    disabled=!can_up
                    on:click=move |_| to(at.saturating_sub(1))
                >
                    <Ic n="up"/>
                </button>
                <button
                    class="ib"
                    type="button"
                    aria-label=format!("Move {title} down")
                    title="Move down"
                    disabled=!can_down
                    on:click=move |_| to(at + 1)
                >
                    <Ic n="down"/>
                </button>
                <button
                    class="ib"
                    type="button"
                    aria-label=format!("Remove {title} from the queue")
                    title="Remove"
                    on:click=move |_| conn.command(Command::QueueRemove { id }, None)
                >
                    <Ic n="x"/>
                </button>
            </div>
        </li>
    }
}

fn entries(ahead: Vec<(usize, Track)>, first: usize, keep: &KeepPlaying) -> [Vec<Entry>; 2] {
    let last_of = |ours: bool| {
        let mut of = ahead.iter().rev();
        of.find(|(_, t)| keep.why(t.id).is_some() == ours)
            .map(|(at, _)| *at)
    };
    let last = [last_of(false), last_of(true)];
    let (yours, ours) = ahead
        .into_iter()
        .map(|(at, track)| {
            let why = keep.why(track.id).map(str::to_owned);
            Entry {
                at,
                can_up: at > first,
                can_down: last[usize::from(why.is_some())] != Some(at),
                track,
                why,
            }
        })
        .partition(|e| e.why.is_none());
    [yours, ours]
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

    let split = move || {
        let cur = live.current_index();
        live.queue.with(|q| {
            let first = cur.map_or(0, |c| c + 1);
            let before: Vec<(usize, Track)> = cur
                .map(|c| q.tracks[..c].iter().cloned().enumerate().rev().collect())
                .unwrap_or_default();
            let after: Vec<(usize, Track)> =
                q.tracks.iter().cloned().enumerate().skip(first).collect();
            (first, before, after)
        })
    };
    let ahead = move || {
        let (first, _, after) = split();
        conn.keep.with(|k| entries(after, first, k))
    };
    view! {
        <section class="qhead">
            <p class="muted">
                {move || {
                    live.queue
                        .with(|q| {
                            let total: u64 = q.tracks.iter().filter_map(|t| t.duration_ms).map(u64::from).sum();
                            let secs = u32::try_from(total / 1000).unwrap_or(u32::MAX);
                            format!("{} · {}", plural(q.tracks.len(), "track"), fmt_total(secs))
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
                let [yours, _] = ahead();
                if yours.is_empty() {
                    return view! { <li class="row muted">"Nothing up next."</li> }.into_any();
                }
                let more = yours.len().saturating_sub(MAX_ROWS);
                let rows = yours.into_iter().take(MAX_ROWS).map(|e| entry(conn, e)).collect_view();
                view! {
                    {rows}
                    {(more > 0).then(|| view! { <li class="row muted">{format!("and {more} more")}</li> })}
                }
                    .into_any()
            }}
        </ul>
        <KeepHead listed=Signal::derive(move || !ahead()[1].is_empty())/>
        <ul class="list kp-list" aria-label="Added for you">
            {move || {
                let [_, ours] = ahead();
                ours.into_iter().map(|e| entry(conn, e)).collect_view()
            }}
        </ul>
        <button
            class="disclose"
            type="button"
            aria-expanded=move || if hist_open.get() { "true" } else { "false" }
            aria-controls="hist-list"
            on:click=move |_| hist_open.update(|v| *v = !*v)
        >
            <span class="grow">{move || format!("History · {}", split().1.len())}</span>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <ul class="list" id="hist-list" hidden=move || !hist_open.get()>
            {move || {
                split()
                    .1
                    .into_iter()
                    .take(MAX_ROWS)
                    .map(|(_, t)| {
                        let id = t.id;
                        view! { <li>{row(t, None, move || play_from(id))}</li> }
                    })
                    .collect_view()
            }}
        </ul>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::keep_playing::Suggested;

    #[test]
    fn your_last_song_does_not_move_down_past_the_suggestions() {
        let track = |id: u32| Track {
            id,
            uri: String::new(),
            title: String::new(),
            artist: String::new(),
            album: String::new(),
            name: String::new(),
            duration_ms: None,
        };
        let ahead = (3..7).map(|at| (at, track(at as u32))).collect();
        let why = "Random pick".to_owned();
        let keep = KeepPlaying {
            songs: [5, 6]
                .map(|id| Suggested {
                    id,
                    why: why.clone(),
                })
                .to_vec(),
            ..KeepPlaying::default()
        };
        let [yours, ours] = entries(ahead, 3, &keep);
        let shape = |list: &[Entry]| -> Vec<(usize, bool, bool)> {
            list.iter().map(|e| (e.at, e.can_up, e.can_down)).collect()
        };
        assert_eq!(shape(&yours), [(3, false, true), (4, true, false)]);
        assert_eq!(shape(&ours), [(5, true, true), (6, true, false)]);
        assert_eq!(ours[0].why, Some(why));
    }
}

const SKIPS: [(&str, i32); 4] = [
    ("\u{2212}30", -30),
    ("\u{2212}15", -15),
    ("+15", 15),
    ("+30", 30),
];

fn skip_label(by: i32) -> String {
    let way = if by < 0 { "Back" } else { "Forward" };
    format!("{way} {} seconds", by.abs())
}

pub fn skip_target(elapsed_ms: u32, by_s: i32, duration_ms: Option<u32>) -> u32 {
    let at = i64::from(elapsed_ms) + i64::from(by_s) * 1000;
    let top = duration_ms.map_or(i64::from(u32::MAX), i64::from);
    u32::try_from(at.clamp(0, top)).unwrap_or(0)
}

fn skip(live: Live, conn: Conn, by_s: i32) {
    let duration = live.current().and_then(|t| t.duration_ms);
    let ms = skip_target(live.elapsed_ms.get_untracked(), by_s, duration);
    conn.command(Command::Seek { ms }, None);
}

#[cfg(test)]
mod skip_tests {
    use super::skip_target;

    #[test]
    fn a_skip_stays_inside_the_episode() {
        assert_eq!(skip_target(100_000, 30, Some(600_000)), 130_000);
        assert_eq!(skip_target(10_000, -30, Some(600_000)), 0);
        assert_eq!(skip_target(590_000, 30, Some(600_000)), 600_000);
        assert_eq!(skip_target(5_000, 15, None), 20_000);
    }
}
