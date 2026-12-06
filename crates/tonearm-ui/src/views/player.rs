//! The full player (a sheet over the current page) and the queue page. Sample state
//! lives in the `Store`; M3 replaces it with the real player.

use leptos::prelude::*;
use wasm_bindgen::JsCast;

use crate::preview::{self, CoverState, library};
use crate::route::Route;
use crate::ui::{CoverArt, Ic, Playlist, Sheet, Store, store};

/// (album title, artist id, artist name, track) for a queue entry.
fn describe(item: (u32, u8)) -> Option<(String, u32, &'static str, preview::Track, CoverState)> {
    let lib = library();
    let a = lib.album(item.0)?;
    Some((
        a.title.clone(),
        a.artist,
        lib.artist_name(a.artist),
        preview::track(a, item.1),
        a.cover,
    ))
}

fn repeat_label(r: u8) -> &'static str {
    ["Repeat: off", "Repeat: all", "Repeat: one"][usize::from(r % 3)]
}

fn play_pause(st: Store) -> impl IntoView {
    view! {
        <button
            class="pp"
            type="button"
            aria-label=move || if st.playing.get() { "Pause" } else { "Play" }
            on:click=move |_| st.playing.update(|v| *v = !*v)
        >
            {move || if st.playing.get() { view! { <Ic n="pause"/> }.into_any() } else { view! { <Ic n="play"/> }.into_any() }}
        </button>
    }
}

fn shuffle_repeat(st: Store) -> (impl IntoView, impl IntoView) {
    let sh = view! {
        <button
            class="tg"
            type="button"
            aria-label="Shuffle"
            aria-pressed=move || if st.shuffle.get() { "true" } else { "false" }
            on:click=move |_| st.shuffle.update(|v| *v = !*v)
        >
            <Ic n="shuffle"/>
        </button>
    };
    let rp = view! {
        <button
            class="tg"
            type="button"
            aria-label=move || repeat_label(st.repeat.get())
            aria-pressed=move || if st.repeat.get() != 0 { "true" } else { "false" }
            on:click=move |_| st.repeat.update(|v| *v = (*v + 1) % 3)
        >
            <Ic n="repeat"/>
            {move || (st.repeat.get() == 2).then(|| view! { <b class="one" aria-hidden="true">"1"</b> })}
        </button>
    };
    (sh, rp)
}

/// Full-height player. `on_close` goes back to the page underneath.
#[component]
pub fn Player(#[prop(into)] on_close: Callback<()>) -> impl IntoView {
    let st = store();
    let (sh, rp) = shuffle_repeat(st);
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
            {move || match st.now.get().and_then(describe) {
                None => view! { <p class="muted pad center">"Nothing playing."</p> }.into_any(),
                Some((album, artist_id, artist, t, cover)) => {
                    let al_id = st.now.get().map_or(0, |n| n.0);
                    let secs = t.secs;
                    view! {
                        <div class="p-cv"><CoverArt title=album.clone() state=cover/></div>
                        <h2 class="p-title">{t.title.clone()}</h2>
                        <p class="p-sub">
                            <a class="link" href=Route::Artist(artist_id).href()>{artist}</a>
                            " · "
                            <a class="link" href=Route::Album(al_id).href()>{album.clone()}</a>
                        </p>
                        <input
                            class="seek"
                            type="range"
                            min="0"
                            max=secs
                            aria-label="Seek"
                            aria-valuetext=move || format!("{} of {}", preview::fmt_secs(st.pos.get()), preview::fmt_secs(secs))
                            prop:value=move || st.pos.get()
                            on:input=move |e| st.pos.set(event_target_value(&e).parse().unwrap_or(0))
                        />
                        <div class="p-time">
                            <span>{move || preview::fmt_secs(st.pos.get())}</span>
                            <span>{move || format!("\u{2212}{}", preview::fmt_secs(secs.saturating_sub(st.pos.get())))}</span>
                        </div>
                    }
                        .into_any()
                }
            }}
            <div class="p-ctl">
                {sh}
                <button class="tg" type="button" aria-label="Previous track" on:click=move |_| st.previous()>
                    <Ic n="prev"/>
                </button>
                {play_pause(st)}
                <button class="tg" type="button" aria-label="Next track" on:click=move |_| st.advance()>
                    <Ic n="next"/>
                </button>
                {rp}
            </div>
        </div>
    }
}

fn total_secs(items: &[(u32, u8)]) -> u32 {
    preview::playlist_secs(items)
}

#[component]
pub fn Queue() -> impl IntoView {
    let st = store();
    let saving = RwSignal::new(false);
    let name = RwSignal::new(String::new());
    let confirm = RwSignal::new(false);
    let hist_open = RwSignal::new(false);
    let swap = move |i: usize, j: usize| {
        st.queue.update(|q| {
            if j < q.len() {
                q.swap(i, j);
            }
        });
    };
    let (sh, rp) = shuffle_repeat(st);
    view! {
        <section class="qhead">
            <p class="muted">
                {move || {
                    let q = st.queue.get();
                    format!("{} tracks · {}", q.len(), preview::fmt_total(total_secs(&q)))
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
                            st.queue.set(vec![]);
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
            let empty = st.now.get().is_none() && st.queue.with(|q| q.is_empty());
            empty.then(|| view! { <p class="muted pad center">"Nothing queued. Add tracks from an album."</p> })
        }}
        <h2 class="gh">"Now playing"</h2>
        <ul class="list">
            {move || {
                st.now
                    .get()
                    .and_then(describe)
                    .map(|(album, _, artist, t, cover)| {
                        view! {
                            <li>
                                <div class="row">
                                    <CoverArt title=album state=cover small=true/>
                                    <span class="rt">{t.title.clone()}<small>{artist}</small></span>
                                    <span class="val">{preview::fmt_secs(t.secs)}</span>
                                </div>
                            </li>
                        }
                    })
            }}
        </ul>
        <h2 class="gh">"Up next"</h2>
        <ul class="list">
            {move || {
                let q = st.queue.get();
                if q.is_empty() {
                    return view! { <li class="row muted">"Nothing up next."</li> }.into_any();
                }
                let n = q.len();
                q.into_iter()
                    .enumerate()
                    .filter_map(|(i, item)| {
                        let (album, _, artist, t, _) = describe(item)?;
                        let title = t.title.clone();
                        Some(
                            view! {
                                <li class="split">
                                    <button class="row" type="button" on:click=move |_| st.play_from(i)>
                                        <span class="rt">{t.title.clone()}<small>{artist} " · " {album}</small></span>
                                        <span class="val">{preview::fmt_secs(t.secs)}</span>
                                    </button>
                                    <div class="tact">
                                        <button
                                            class="ib"
                                            type="button"
                                            aria-label=format!("Move {title} up")
                                            disabled=i == 0
                                            on:click=move |_| swap(i, i.wrapping_sub(1))
                                        >
                                            <Ic n="up"/>
                                        </button>
                                        <button
                                            class="ib"
                                            type="button"
                                            aria-label=format!("Move {title} down")
                                            disabled=i + 1 == n
                                            on:click=move |_| swap(i, i + 1)
                                        >
                                            <Ic n="down"/>
                                        </button>
                                        <button
                                            class="ib"
                                            type="button"
                                            aria-label=format!("Remove {title} from the queue")
                                            on:click=move |_| st.queue.update(|q| {
                                                if i < q.len() {
                                                    q.remove(i);
                                                }
                                            })
                                        >
                                            <Ic n="x"/>
                                        </button>
                                    </div>
                                </li>
                            },
                        )
                    })
                    .collect_view()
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
            <span class="grow">{move || format!("History · {}", st.history.with(Vec::len))}</span>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <ul class="list" id="hist-list" hidden=move || !hist_open.get()>
            {move || {
                st.history
                    .get()
                    .into_iter()
                    .filter_map(|item| {
                        let (album, _, artist, t, _) = describe(item)?;
                        Some(
                            view! {
                                <li>
                                    <button class="row" type="button" on:click=move |_| st.say("Playing again")>
                                        <span class="rt">{t.title.clone()}<small>{artist} " · " {album}</small></span>
                                        <span class="val">{preview::fmt_secs(t.secs)}</span>
                                    </button>
                                </li>
                            },
                        )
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
                    let mut items: Vec<(u32, u8)> = st.now.get_untracked().into_iter().collect();
                    items.extend(st.queue.get_untracked());
                    st.playlists.update(|v| {
                        let id = v.iter().map(|p| p.id + 1).max().unwrap_or(0);
                        v.push(Playlist { id, name: n, items });
                    });
                    name.set(String::new());
                    saving.set(false);
                    st.say("Playlist saved");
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
