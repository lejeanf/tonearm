//! The full player (a sheet over the current page) and the queue page, driven by the live
//! player state the server pushes (`live.rs`). A tap shows its effect at once; the next event
//! from the server corrects it.

use leptos::prelude::*;
use tonearm_proto::{Command, Track};
use wasm_bindgen::JsCast;

use crate::live::{Live, fmt_audio, fmt_ms, fmt_total, live as live_ctx, next_repeat, repeat_mode};
use crate::preview::CoverState;
use crate::route::Route;
use crate::station;
use crate::ui::{CoverArt, Ic, Sheet, store};
use crate::ws::Conn;

/// Rows drawn per list. Real virtual lists arrive in M3; until then a huge queue shows its
/// first rows and says how many more there are.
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

fn seek_secs(e: &leptos::ev::Event) -> u32 {
    event_target_value(e).parse().unwrap_or(0)
}

/// Full-height player. `on_close` goes back to the page underneath.
#[component]
pub fn Player(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let live = live_ctx();
    let conn = expect_context::<Conn>();
    let (sh, rp) = shuffle_repeat(live, conn);
    // While the thumb is dragged the slider shows the finger, not the clock.
    let dragging = RwSignal::new(None::<u32>);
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
    let elapsed_s = move || {
        dragging
            .get()
            .unwrap_or_else(|| live.elapsed_ms.get() / 1000)
    };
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
                <a class="btn-ic" href=Route::Queue.href() aria-label="Queue">
                    <Ic n="list-music"/>
                </a>
            </div>
            {move || match live.current() {
                None => view! { <p class="muted pad center">"Nothing playing."</p> }.into_any(),
                Some(t) => {
                    let dur = t.duration_ms;
                    let secs = dur.map_or(0, |d| d / 1000);
                    let fmt = live.player.with(|p| p.audio.as_deref().and_then(fmt_audio));
                    let shown = station::shown_now(conn).unwrap_or_else(|| station::describe(&t, None));
                    // A station's tile is named after the station; an album's after the album.
                    let tile = if shown.logo.is_some() { shown.title.clone() } else { t.album.clone() };
                    view! {
                        <div class="p-cv"><CoverArt title=tile state=CoverState::Ok logo=shown.logo.clone().unwrap_or_default()/></div>
                        <h2 class="p-title">{shown.title.clone()}</h2>
                        <p class="p-sub">{shown.sub.clone()}</p>
                        {fmt.map(|f| view! { <p class="p-sub muted">{f}</p> })}
                        <input
                            class="seek"
                            type="range"
                            min="0"
                            max=secs
                            step="1"
                            disabled=dur.is_none()
                            aria-label="Seek"
                            aria-valuetext=move || format!("{} of {}", fmt_ms(elapsed_s() * 1000), fmt_ms(dur.unwrap_or(0)))
                            prop:value=elapsed_s
                            on:input=move |e| dragging.set(Some(seek_secs(&e)))
                            on:change=move |e| {
                                let s = seek_secs(&e);
                                dragging.set(None);
                                conn.command(Command::Seek { ms: s.saturating_mul(1000) }, None);
                            }
                        />
                        <div class="p-time">
                            <span>{move || fmt_ms(elapsed_s() * 1000)}</span>
                            <span>
                                {move || match dur {
                                    Some(d) => format!("\u{2212}{}", fmt_ms(d.saturating_sub(elapsed_s() * 1000))),
                                    None => String::new(),
                                }}
                            </span>
                        </div>
                    }
                        .into_any()
                }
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
        </div>
    }
}

use crate::station::artist_album as subtitle;

/// One tappable row: title, "Artist · Album", length.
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
    let saving = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let confirm = RwSignal::new(false);
    let hist_open = RwSignal::new(false);
    let (sh, rp) = shuffle_repeat(live, conn);
    let play_from = move |id: u32| conn.command(Command::PlayFrom { id }, None);

    // (index of the current track, tracks before it newest first, tracks after it)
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
                <button class="btn ghost sm" type="button" on:click=move |_| saving.set(true)>
                    <Ic n="list-music"/>"Save as playlist"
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
                    view! {
                        <h2 class="gh">"Now playing"</h2>
                        <ul class="list">
                            <li>
                                <div class="row">
                                    <CoverArt title=tile state=CoverState::Ok small=true logo=shown.logo.clone().unwrap_or_default()/>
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
        <Sheet open=saving title="Save as playlist">
            <form
                class="stack"
                on:submit=move |e| {
                    e.prevent_default();
                    let n = name.get_untracked().trim().to_owned();
                    if n.is_empty() {
                        return;
                    }
                    conn.command(
                        Command::QueueSave { name: n },
                        Some(
                            Callback::new(move |err: Option<String>| match err {
                                None => {
                                    name.set(String::new());
                                    saving.set(false);
                                    st.flash("Playlist saved");
                                }
                                Some(e) => st.flash(&e),
                            }),
                        ),
                    );
                }
            >
                <label class="setrow col">
                    <span>"Name"</span>
                    <input
                        class="inp"
                        autocomplete="off"
                        prop:value=move || name.get()
                        on:input=move |e| name.set(event_target_value(&e))
                    />
                </label>
                <button class="btn" type="submit">"Save"</button>
            </form>
        </Sheet>
    }
}
