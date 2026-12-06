//! Requests segment: ask Lidarr for music that is not in the library yet.

use leptos::prelude::*;

use crate::preview::{self, CATALOGUE, CoverState};
use crate::route::Route;
use crate::ui::{Avatar, CoverArt, Ic, Sheet, Toggle, store};

const STEPS: [&str; 4] = ["Requested", "Downloading", "Waiting for import", "Imported"];

/// Four segments, the finished ones filled. The text line is the accessible status.
#[component]
fn Steps(step: u8, pct: u8) -> impl IntoView {
    let label = if step == 1 {
        format!("Step 2 of 4 · Downloading {pct} %")
    } else {
        format!("Step {} of 4 · {}", step + 1, STEPS[usize::from(step)])
    };
    view! {
        <ol class="steps" aria-hidden="true">
            {(0..4u8)
                .map(|i| view! { <li class:done=i < step class:cur=i == step></li> })
                .collect_view()}
        </ol>
        <p class="muted">{label}</p>
        {(step == 1)
            .then(|| {
                view! {
                    <div
                        class="bar"
                        role="progressbar"
                        aria-label="Download progress"
                        aria-valuemin="0"
                        aria-valuemax="100"
                        aria-valuenow=pct
                    >
                        <i style:width=format!("{pct}%")></i>
                    </div>
                }
            })}
    }
}

#[component]
pub fn Requests() -> impl IntoView {
    let st = store();
    let upgrades = RwSignal::new(false);
    let discarded = RwSignal::new(false);
    let matches = move || {
        let q = st.search.get().trim().to_lowercase();
        if q.is_empty() {
            return (Vec::new(), false);
        }
        let hit: Vec<usize> = (0..CATALOGUE.len())
            .filter(|&i| CATALOGUE[i].0.to_lowercase().contains(&q))
            .collect();
        // The sample catalogue is tiny: show something even for a miss.
        if hit.is_empty() {
            ((0..3).collect(), true)
        } else {
            (hit, false)
        }
    };
    view! {
        {move || {
            let (hit, fallback) = matches();
            (!hit.is_empty())
                .then(|| {
                    view! {
                        <section aria-labelledby="h-rr">
                            <h2 class="gh" id="h-rr">
                                {if fallback { "Closest matches (sample)" } else { "Results" }}
                            </h2>
                            <ul class="list">
                                {hit
                                    .into_iter()
                                    .map(|i| {
                                        let (name, kind, year) = CATALOGUE[i];
                                        let done = move || st.requested.get() & (1 << i) != 0;
                                        view! {
                                            <li class="row">
                                                <CoverArt title=name state=CoverState::Ok small=true/>
                                                <span class="rt">
                                                    {name}
                                                    <small>
                                                        {kind}
                                                        {(year > 0).then(|| format!(" · {year}"))}
                                                    </small>
                                                </span>
                                                {(kind == "Artist")
                                                    .then(|| {
                                                        view! {
                                                            <a
                                                                class="btn ghost sm"
                                                                href=Route::RequestArtist(i as u32).href()
                                                                aria-label=format!("Choose albums by {name}")
                                                            >
                                                                "Choose albums"
                                                            </a>
                                                        }
                                                    })}
                                                <button
                                                    class="btn ghost sm"
                                                    type="button"
                                                    hidden=kind == "Artist"
                                                    disabled=done
                                                    aria-label=move || {
                                                        format!("{} {name}", if done() { "Requested:" } else { "Request" })
                                                    }
                                                    on:click=move |_| {
                                                        st.requested.update(|b| *b |= 1 << i);
                                                        st.say("Request sent to Lidarr");
                                                    }
                                                >
                                                    {move || {
                                                        if done() {
                                                            view! { <Ic n="check"/>"Requested" }.into_any()
                                                        } else {
                                                            "Request".into_any()
                                                        }
                                                    }}
                                                </button>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                        </section>
                    }
                })
        }}
        <section aria-labelledby="h-ip">
            <h2 class="gh" id="h-ip">"In progress"</h2>
            <ul class="list">
                {preview::IN_PROGRESS
                    .iter()
                    .map(|&(name, step, pct)| {
                        view! {
                            <li class="job">
                                <div class="rt">{name}</div>
                                <Steps step=step pct=pct/>
                            </li>
                        }
                    })
                    .collect_view()}
                {move || {
                    st.jobs
                        .get()
                        .into_iter()
                        .map(|n| {
                            view! {
                                <li class="job">
                                    <div class="rt">{n}</div>
                                    <Steps step=0 pct=0/>
                                </li>
                            }
                        })
                        .collect_view()
                }}
            </ul>
        </section>
        <section aria-labelledby="h-na">
            <h2 class="gh" id="h-na">"Needs attention"</h2>
            <ul class="list">
                {move || {
                    (!discarded.get())
                        .then(|| {
                            view! {
                                <li class="job warn-job">
                                    <div class="rt">"Low Water Letters · Brindle Coast"</div>
                                    <p class="muted">
                                        "Import rejected: 9 of 11 tracks found, the last two files are corrupt."
                                    </p>
                                    <div class="btns">
                                        <button
                                            class="btn ghost sm"
                                            type="button"
                                            on:click=move |_| st.say("Retrying import")
                                        >
                                            "Retry"
                                        </button>
                                        <button
                                            class="btn ghost sm"
                                            type="button"
                                            on:click=move |_| {
                                                discarded.set(true);
                                                st.say("Discarded");
                                            }
                                        >
                                            "Discard"
                                        </button>
                                    </div>
                                </li>
                            }
                        })
                }}
                {move || {
                    discarded.get().then(|| view! { <li class="job muted">"Nothing needs attention."</li> })
                }}
            </ul>
        </section>
        <ul class="list gap">
            <li>
                <button class="row" type="button" on:click=move |_| upgrades.set(true)>
                    <span class="ico"><Ic n="refresh"/></span>
                    <span class="rt">"Upgrades available · 3"</span>
                    <Ic n="chevron-right"/>
                </button>
            </li>
        </ul>
        <p class="muted pad">"Downloads land in your existing music folder and appear here once imported."</p>
        <Sheet open=upgrades title="Upgrades available">
            <p>"Replacing files with better quality ones comes in a later version of Tonearm."</p>
        </Sheet>
    }
}

/// Pick individual albums of a not-yet-owned artist instead of the whole discography.
/// M8 maps this to Lidarr: add the artist with monitoring "none", then monitor only the
/// chosen albums (and set the artist's monitor to "future" when the toggle is on).
#[component]
pub fn RequestArtist(id: u32) -> impl IntoView {
    let st = store();
    let idx = id as usize;
    let Some(&(name, _, _)) = CATALOGUE.get(idx) else {
        return view! { <p class="muted pad">"Artist not found."</p> }.into_any();
    };
    let rel = preview::discography(idx);
    let sel = RwSignal::new(0u32);
    let future = RwSignal::new(false);
    let open = [
        RwSignal::new(true),
        RwSignal::new(false),
        RwSignal::new(false),
        RwSignal::new(false),
    ];
    let status = move |i: usize| -> u8 {
        let r = &rel[i];
        if r.status != 0 {
            return r.status;
        }
        let full = format!("{} \u{b7} {name}", r.title);
        if st.jobs.with(|j| j.contains(&full)) {
            2
        } else {
            0
        }
    };
    // 0 none, 1 studio albums, 2 latest album, 3 all
    let preset = move |k: u8| -> u32 {
        let free = |i: usize| status(i) == 0;
        let latest = (0..rel.len())
            .filter(|&i| rel[i].kind == 0 && free(i))
            .max_by_key(|&i| rel[i].year);
        (0..rel.len())
            .filter(|&i| match k {
                1 => rel[i].kind == 0 && free(i),
                2 => Some(i) == latest,
                3 => free(i),
                _ => false,
            })
            .fold(0, |m, i| m | 1 << i)
    };
    let count = move || sel.get().count_ones();
    let request = move |_| {
        let m = sel.get_untracked();
        if m == 0 {
            return;
        }
        st.jobs.update(|j| {
            j.extend(
                (0..rel.len())
                    .filter(|&i| m & 1 << i != 0)
                    .map(|i| format!("{} \u{b7} {name}", rel[i].title)),
            );
        });
        sel.set(0);
        st.say("Request sent to Lidarr");
    };
    view! {
        <section class="head" aria-labelledby="h-ra">
            <Avatar name=name big=true/>
            <div class="htxt">
                <h2 id="h-ra">{name}</h2>
                <p class="muted">{rel.len()} " releases"</p>
            </div>
        </section>
        <div class="chips" role="group" aria-label="Quick select">
            {[("None", 0u8), ("Studio albums", 1), ("Latest album", 2), ("All", 3)]
                .into_iter()
                .map(|(label, k)| {
                    view! {
                        <button
                            class="chip"
                            type="button"
                            aria-pressed=move || if sel.get() == preset(k) { "true" } else { "false" }
                            on:click=move |_| sel.set(preset(k))
                        >
                            {label}
                        </button>
                    }
                })
                .collect_view()}
        </div>
        <p class="muted" role="status">
            {move || match count() {
                1 => "1 album selected".to_owned(),
                n => format!("{n} albums selected"),
            }}
        </p>
        {(0..4u8)
            .filter(|&k| rel.iter().any(|r| r.kind == k))
            .map(|k| {
                let ids: Vec<usize> = (0..rel.len()).filter(|&i| rel[i].kind == k).collect();
                let k = usize::from(k);
                view! {
                    <button
                        class="disclose"
                        type="button"
                        aria-expanded=move || if open[k].get() { "true" } else { "false" }
                        aria-controls=format!("rg-{k}")
                        on:click=move |_| open[k].update(|v| *v = !*v)
                    >
                        <span class="grow">{preview::RELEASE_KINDS[k]} " \u{b7} " {ids.len()}</span>
                        <span class="chev"><Ic n="chevron-right"/></span>
                    </button>
                    <ul class="list" id=format!("rg-{k}") hidden=move || !open[k].get()>
                        {ids
                            .into_iter()
                            .map(|i| {
                                let r = rel[i];
                                view! {
                                    <li>
                                        <button
                                            class="row"
                                            type="button"
                                            role="checkbox"
                                            aria-checked=move || if sel.get() & 1 << i != 0 { "true" } else { "false" }
                                            disabled=move || status(i) != 0
                                            on:click=move |_| sel.update(|m| *m ^= 1 << i)
                                        >
                                            <span class="chk" class:on=move || sel.get() & 1 << i != 0 aria-hidden="true">
                                                <Ic n="check"/>
                                            </span>
                                            <CoverArt title=r.title state=CoverState::Ok small=true/>
                                            <span class="rt">
                                                {r.title}
                                                <small>{r.year} " \u{b7} " {r.tracks} " tracks"</small>
                                            </span>
                                            <span class="val">
                                                {move || match status(i) {
                                                    1 => "In library",
                                                    2 => "Requested",
                                                    _ => "",
                                                }}
                                            </span>
                                        </button>
                                    </li>
                                }
                            })
                            .collect_view()}
                    </ul>
                }
            })
            .collect_view()}
        <div class="group">
            <Toggle
                quiet=true
                label="Also get future releases"
                on=future
                hint="New releases by this artist are requested automatically. Off: only the albums you pick."
            />
        </div>
        <div class="reqbar">
            <button class="btn" type="button" disabled=move || count() == 0 on:click=request>
                {move || match count() {
                    0 => "Request albums".to_owned(),
                    1 => "Request 1 album".to_owned(),
                    n => format!("Request {n} albums"),
                }}
            </button>
        </div>
    }
    .into_any()
}
