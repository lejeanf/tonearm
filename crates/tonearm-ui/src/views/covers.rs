//! Missing covers: the overview with filters, and the cover finder sheet.

use leptos::prelude::*;
use wasm_bindgen::{JsCast, closure::Closure};
use web_sys::{FileReader, HtmlInputElement};

use crate::preview::{CoverState, library};
use crate::ui::{CoverArt, Ic, Sheet, Store, cover_fix, store};

const FILTERS: [(CoverState, &str); 4] = [
    (CoverState::Missing, "Missing"),
    (CoverState::LowRes, "Low-res"),
    (CoverState::Wanted, "Wanted"),
    (CoverState::NoCover, "No cover exists"),
];

fn count(st: Store, s: CoverState) -> usize {
    library()
        .albums
        .iter()
        .filter(|a| st.cover_of(a.id, a.cover) == s)
        .count()
}

#[component]
pub fn Covers() -> impl IntoView {
    let st = store();
    let lib = library();
    let filter = RwSignal::new(CoverState::Missing);
    let sel = RwSignal::new(None::<u32>);
    view! {
        <section aria-labelledby="h-cov">
            <h2 id="h-cov" class="big-h">
                {move || count(st, CoverState::Missing)} " missing · " {move || count(st, CoverState::LowRes)}
                " low-res · " {move || count(st, CoverState::Wanted)} " wanted"
            </h2>
            <p class="muted">"Tap an album to find a cover for it."</p>
            <div class="chips" role="group" aria-label="Filter albums">
                {FILTERS
                    .into_iter()
                    .map(|(s, name)| {
                        view! {
                            <button
                                class="chip"
                                type="button"
                                aria-pressed=move || if filter.get() == s { "true" } else { "false" }
                                on:click=move |_| filter.set(s)
                            >
                                {name} " · " {move || count(st, s)}
                            </button>
                        }
                    })
                    .collect_view()}
            </div>
        </section>
        <ul class="grid">
            {move || {
                let f = filter.get();
                lib.albums
                    .iter()
                    .filter(|a| st.cover_of(a.id, a.cover) == f)
                    .map(|a| {
                        let id = a.id;
                        view! {
                            <li class="tilebox">
                                <button
                                    class="tile cover-tile"
                                    type="button"
                                    on:click=move |_| sel.set(Some(id))
                                >
                                    <CoverArt title=a.title.clone() state=a.cover badge=true/>
                                    <span class="tt">{a.title.clone()}</span>
                                    <span class="muted">{lib.artist_name(a.artist)}</span>
                                </button>
                                {cover_fix(id, &a.title, a.cover, sel, false)}
                            </li>
                        }
                    })
                    .collect_view()
            }}
        </ul>
        <FinderSheet sel=sel/>
    }
}

/// The cover finder, shown while `sel` holds an album id.
#[component]
pub fn FinderSheet(sel: RwSignal<Option<u32>>) -> impl IntoView {
    let open = RwSignal::new(false);
    // Both directions only write on a real change: `set` always notifies, and two effects
    // that keep re-notifying each other would never stop.
    Effect::new(move |_| {
        let want = sel.get().is_some();
        if open.get_untracked() != want {
            open.set(want);
        }
    });
    Effect::new(move |_| {
        if !open.get() && sel.get_untracked().is_some() {
            sel.set(None);
        }
    });
    view! {
        <Sheet open=open title="Find cover">
            {move || sel.get().map(|id| view! { <Finder id=id sel=sel/> })}
        </Sheet>
    }
}

/// (size, source) of the sample candidates, best first.
const CANDIDATES: [(&str, &str); 6] = [
    ("1200 × 1200", "Cover Art Archive"),
    ("1000 × 1000", "Cover Art Archive"),
    ("600 × 600", "Deezer"),
    ("600 × 600", "iTunes"),
    ("500 × 500", "Cover Art Archive"),
    ("300 × 300", "Deezer"),
];

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    None,
    Words,
    Url,
    Upload,
}

#[component]
fn Finder(id: u32, sel: RwSignal<Option<u32>>) -> impl IntoView {
    let st = store();
    let lib = library();
    let Some(album) = lib.album(id) else {
        return ().into_any();
    };
    let picked = RwSignal::new(None::<usize>);
    let confirming = RwSignal::new(false);
    let more = RwSignal::new(false);
    let key = move |e: leptos::ev::KeyboardEvent| {
        let n = CANDIDATES.len();
        let cur = picked.get_untracked().unwrap_or(0);
        let next = match e.key().as_str() {
            "ArrowRight" | "ArrowDown" => (cur + 1) % n,
            "ArrowLeft" | "ArrowUp" => (cur + n - 1) % n,
            _ => return,
        };
        e.prevent_default();
        picked.set(Some(next));
        confirming.set(false);
        let sel = format!("[role=radio][data-i=\"{next}\"]");
        if let Some(el) = document().query_selector(&sel).ok().flatten()
            && let Ok(h) = el.dyn_into::<web_sys::HtmlElement>()
        {
            let _ = h.focus();
        }
    };
    let mode = RwSignal::new(Mode::None);
    let done = RwSignal::new(None::<&'static str>);
    let artist_q = RwSignal::new(lib.artist_name(album.artist).to_owned());
    let album_q = RwSignal::new(album.title.clone());
    let url = RwSignal::new(String::new());
    let image = RwSignal::new(None::<String>);
    let title = album.title.clone();

    let on_file = move |e: leptos::ev::Event| {
        let input = event_target::<HtmlInputElement>(&e);
        let Some(file) = input.files().and_then(|l| l.item(0)) else {
            return;
        };
        let Ok(reader) = FileReader::new() else {
            return;
        };
        let r = reader.clone();
        // A data: URL, because the CSP only allows `data:` images, not `blob:`.
        let cb = Closure::once_into_js(move || {
            if let Some(s) = r.result().ok().and_then(|v| v.as_string()) {
                image.set(Some(s));
            }
        });
        reader.set_onloadend(Some(cb.unchecked_ref()));
        let _ = reader.read_as_data_url(&file);
    };
    let toggle = move |m: Mode| mode.update(|c| *c = if *c == m { Mode::None } else { m });

    view! {
        <p>
            <strong>{title}</strong>
            " · "
            {lib.artist_name(album.artist)}
        </p>
        {move || {
            done.get()
                .map(|msg| {
                    view! {
                        <p class="ok-msg" role="status">
                            <Ic n="check"/>
                            {msg}
                        </p>
                    }
                })
        }}
        <h3 class="gh" id="cand-h">"Candidates, best first"</h3>
        <div class="grid cand" role="radiogroup" aria-labelledby="cand-h" on:keydown=key>
            {CANDIDATES
                .iter()
                .enumerate()
                .map(|(i, (size, src))| {
                    view! {
                        <button
                            class="tile"
                            type="button"
                            role="radio"
                            attr:data-i=i
                            aria-checked=move || if picked.get() == Some(i) { "true" } else { "false" }
                            tabindex=move || if picked.get() == Some(i) || (picked.get().is_none() && i == 0) { "0" } else { "-1" }
                            on:click=move |_| {
                                picked.set(Some(i));
                                confirming.set(false);
                                done.set(None);
                            }
                        >
                            <CoverArt title=format!("{} {i}", album.title) state=CoverState::Ok/>
                            <span class="chk" class:on=move || picked.get() == Some(i) aria-hidden="true">
                                <Ic n="check"/>
                            </span>
                            <span class="muted">{*size} " · " {*src}</span>
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <button
            class="btn"
            type="button"
            disabled=move || picked.get().is_none()
            on:click=move |_| confirming.set(true)
        >
            "Use this cover"
        </button>
        {move || {
            confirming
                .get()
                .then(|| {
                    view! {
                        <div class="confirm">
                            <p>"Write cover.jpg to the album folder?"</p>
                            <div class="btns">
                                <button
                                    class="btn"
                                    type="button"
                                    on:click=move |_| {
                                        st.fixed
                                            .update(|f| {
                                                if !f.contains(&id) {
                                                    f.push(id);
                                                }
                                            });
                                        st.say_undo(
                                            "Cover written (preview: nothing was saved)",
                                            Callback::new(move |()| st.fixed.update(|f| f.retain(|x| *x != id))),
                                        );
                                        sel.set(None);
                                    }
                                >
                                    "Write cover.jpg"
                                </button>
                                <button class="btn ghost" type="button" on:click=move |_| confirming.set(false)>
                                    "Cancel"
                                </button>
                            </div>
                        </div>
                    }
                })
        }}
        <button
            class="disclose"
            type="button"
            aria-expanded=move || if more.get() { "true" } else { "false" }
            aria-controls="cf-more"
            on:click=move |_| more.update(|v| *v = !*v)
        >
            <span class="grow">"Not here?"</span>
            <span class="chev"><Ic n="chevron-right"/></span>
        </button>
        <ul class="list" id="cf-more" hidden=move || !more.get()>
            <li>
                <button
                    class="row"
                    type="button"
                    aria-expanded=move || if mode.get() == Mode::Words { "true" } else { "false" }
                    on:click=move |_| toggle(Mode::Words)
                >
                    <span class="ico"><Ic n="search"/></span>
                    <span class="rt">"Search with different words"</span>
                </button>
            </li>
            {move || {
                (mode.get() == Mode::Words)
                    .then(|| {
                        view! {
                            <li class="job">
                                <label class="setrow col">
                                    <span>"Artist"</span>
                                    <input
                                        class="inp"
                                        prop:value=move || artist_q.get()
                                        on:input=move |e| artist_q.set(event_target_value(&e))
                                    />
                                </label>
                                <label class="setrow col">
                                    <span>"Album"</span>
                                    <input
                                        class="inp"
                                        prop:value=move || album_q.get()
                                        on:input=move |e| album_q.set(event_target_value(&e))
                                    />
                                </label>
                                <button class="btn" type="button" on:click=move |_| st.say("Searching again")>
                                    "Search"
                                </button>
                            </li>
                        }
                    })
            }}
            <li>
                <button
                    class="row"
                    type="button"
                    aria-expanded=move || if mode.get() == Mode::Url { "true" } else { "false" }
                    on:click=move |_| toggle(Mode::Url)
                >
                    <span class="ico"><Ic n="link"/></span>
                    <span class="rt">"Paste image URL"</span>
                </button>
            </li>
            {move || {
                (mode.get() == Mode::Url)
                    .then(|| {
                        view! {
                            <li class="job">
                                <label class="setrow col">
                                    <span>"Image address"</span>
                                    <input
                                        class="inp"
                                        type="url"
                                        placeholder="https://example.com/cover.jpg"
                                        prop:value=move || url.get()
                                        on:input=move |e| url.set(event_target_value(&e))
                                    />
                                </label>
                                <p class="muted">"The server downloads it; the picture is not shown here."</p>
                                <button class="btn" type="button" on:click=move |_| st.say("Fetching image")>
                                    "Fetch"
                                </button>
                            </li>
                        }
                    })
            }}
            <li>
                <button
                    class="row"
                    type="button"
                    aria-expanded=move || if mode.get() == Mode::Upload { "true" } else { "false" }
                    on:click=move |_| toggle(Mode::Upload)
                >
                    <span class="ico"><Ic n="upload"/></span>
                    <span class="rt">"Upload a photo"</span>
                </button>
            </li>
            {move || {
                (mode.get() == Mode::Upload)
                    .then(|| {
                        view! {
                            <li class="job">
                                <label class="setrow col">
                                    <span>"Image file"</span>
                                    <input class="inp" type="file" accept="image/*" on:change=on_file/>
                                </label>
                                {move || {
                                    image
                                        .get()
                                        .map(|src| {
                                            view! {
                                                <img class="crop" src=src alt="Square crop preview of the chosen image"/>
                                                <button
                                                    class="btn"
                                                    type="button"
                                                    on:click=move |_| st.say("Cover written")
                                                >
                                                    "Use this image"
                                                </button>
                                            }
                                        })
                                }}
                            </li>
                        }
                    })
            }}
            <li>
                <button
                    class="row"
                    type="button"
                    on:click=move |_| {
                        done.set(Some("Added to Wanted: re-checked weekly"));
                        st.say("Added to Wanted");
                    }
                >
                    <span class="ico"><Ic n="clock"/></span>
                    <span class="rt">"Add to Wanted (re-check weekly)"</span>
                </button>
            </li>
            <li>
                <button
                    class="row"
                    type="button"
                    on:click=move |_| {
                        done.set(Some("Marked: no cover exists for this album"));
                        st.say("Marked as no cover exists");
                    }
                >
                    <span class="ico"><Ic n="ban"/></span>
                    <span class="rt">"No cover exists"</span>
                </button>
            </li>
        </ul>
    }
    .into_any()
}
