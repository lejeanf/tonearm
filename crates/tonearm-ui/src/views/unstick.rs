use std::time::Duration;

use crate::ui::failed;
use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{FollowRequest, RequestItem, Stage, not_started};
use tonearm_proto::unstick::{
    Candidate, Candidates, GrabRequest, LINK_FORMATS, LinkRequest, Stuck, WhyState,
};

use super::lidarr::lidarr_words;
use crate::dates::ago;
use crate::http;
use crate::ui::{Ic, store};
use crate::ws::Conn;

const SLSKD_EVERY: Duration = Duration::from_secs(15);

type Why = RwSignal<WhyState>;

fn load(why: Why) {
    spawn_local(async move {
        if let Ok(w) = http::get::<WhyState>("/api/lidarr/why").await
            && why.try_with_untracked(|old| old != &w) == Some(true)
        {
            why.try_set(w);
        }
    });
}

fn tick(why: Why) {
    set_timeout(
        move || {
            let Some(slskd) = why.try_with_untracked(|w| w.slskd) else {
                return;
            };
            if slskd {
                load(why);
            }
            tick(why);
        },
        SLSKD_EVERY,
    );
}

pub fn provide() {
    let conn = expect_context::<Conn>();
    let why: Why = RwSignal::new(WhyState::default());
    provide_context(why);
    let seen = Memo::new(move |_| {
        conn.lidarr.with(|l| {
            let stages: Vec<(String, Stage)> =
                l.requests.iter().map(|r| (r.id.clone(), r.stage)).collect();
            (l.rev, stages)
        })
    });
    Effect::new(move |_| {
        seen.with(|_| ());
        load(why);
    });
    tick(why);
}

pub fn stuck_of(id: String) -> Memo<Stuck> {
    let why = expect_context::<Why>();
    Memo::new(move |_| {
        why.with(|w| w.items.iter().find(|s| s.id == id).cloned())
            .unwrap_or_default()
    })
}

fn count(n: u32, one: &str) -> String {
    match n {
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

pub fn summary(item: &RequestItem, s: &Stuck, plain: String) -> String {
    if s.searching {
        return "Searching\u{2026}".to_owned();
    }
    if !s.link.is_empty() {
        return s.link.clone();
    }
    match item.stage {
        Stage::Requested if not_started(&item.note) => plain,
        Stage::Downloading if !s.queue.is_empty() => format!("{plain} \u{b7} {}", s.queue),
        Stage::Requested if !s.error.is_empty() => "Lidarr could not ask the indexers".to_owned(),
        Stage::Requested if s.checked_ms.is_some() => match (s.results, s.rejected) {
            (0, _) => "Lidarr: nothing found".to_owned(),
            (n, r) if n == r => format!("No source taken \u{b7} {r} rejected"),
            (n, r) => format!(
                "No source taken yet \u{b7} {} Lidarr would accept, {r} rejected",
                count(n - r, "release")
            ),
        },
        _ => plain,
    }
}

pub fn soulseek(s: &Stuck) -> String {
    match s.soulseek_ms {
        Some(at) => format!(
            "{} \u{b7} searched {}",
            s.soulseek,
            ago(at / 1000).to_lowercase()
        ),
        None => s.soulseek.clone(),
    }
}

fn reasons(s: &Stuck) -> Vec<String> {
    let mut out = Vec::new();
    if !s.error.is_empty() {
        out.push(s.error.clone());
    }
    if let Some(at) = s.checked_ms {
        let when = ago(at / 1000).to_lowercase();
        let why: Vec<String> = s
            .reasons
            .iter()
            .map(|r| format!("{} \u{d7}{}", r.label, r.count))
            .collect();
        out.push(match (s.results, s.rejected) {
            (0, _) => format!("Lidarr: no results from any indexer \u{b7} checked {when}"),
            (n, 0) => format!("{} found \u{b7} checked {when}", count(n, "release")),
            (_, r) => format!(
                "{} rejected: {} \u{b7} checked {when}",
                count(r, "result"),
                why.join(", ")
            ),
        });
    }
    if !s.queue.is_empty() {
        out.push(format!("In the download client: {}", s.queue));
    }
    if !s.link.is_empty() {
        out.push(s.link.clone());
    }
    out
}

fn size(bytes: u64) -> String {
    const MB: f64 = 1_000_000.0;
    let b = bytes as f64;
    if b >= 1000.0 * MB {
        format!("{:.1} GB", b / (1000.0 * MB))
    } else {
        format!("{:.0} MB", b / MB)
    }
}

fn facts(c: &Candidate) -> String {
    [
        c.quality.clone(),
        if c.size > 0 {
            size(c.size)
        } else {
            String::new()
        },
        match c.seeders {
            Some(n) if c.protocol == "torrent" => count(n, "seeder"),
            _ => c.protocol.clone(),
        },
        c.indexer.clone(),
    ]
    .into_iter()
    .filter(|s| !s.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ")
}

fn act<B: serde::Serialize + 'static>(
    path: &'static str,
    body: B,
    ok: &'static str,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    done: impl FnOnce() + 'static,
) {
    let st = store();
    let why = expect_context::<Why>();
    busy.set(true);
    error.set(String::new());
    spawn_local(async move {
        match http::post(path, &body).await {
            Ok(_) => {
                st.flash(ok);
                done();
            }
            Err(e) => {
                error.try_set(lidarr_words(e));
            }
        }
        busy.try_set(false);
        load(why);
    });
}

#[component]
pub fn Panel(
    id: String,
    artist: String,
    title: String,
    stage: Memo<Stage>,
    #[prop(optional)] no_search: bool,
) -> impl IntoView {
    let why = expect_context::<Why>();
    let stuck = stuck_of(id.clone());
    let slskd = Memo::new(move |_| why.with(|w| w.slskd));
    let busy = RwSignal::new(false);
    let error = RwSignal::new(String::new());
    let found = RwSignal::new(None::<Result<Candidates, String>>);
    let asking = RwSignal::new(false);
    let confirm_remove = RwSignal::new(false);
    let linking = RwSignal::new(false);
    let key = StoredValue::new(id.clone());
    let ask = move |refresh: bool| {
        asking.set(true);
        let url = format!(
            "/api/lidarr/releases/{}{}",
            key.get_value(),
            if refresh { "?refresh=1" } else { "" }
        );
        spawn_local(async move {
            let r = http::get::<Candidates>(&url).await.map_err(lidarr_words);
            found.try_set(Some(r));
            asking.try_set(false);
        });
    };
    let checked = Memo::new(move |_| stuck.with(|s| s.checked_ms));
    Effect::new(move |_| {
        if checked.get().is_some() {
            ask(false);
        }
    });
    let search = move |_| {
        let body = FollowRequest {
            id: key.get_value(),
        };
        found.set(None);
        act(
            "/api/lidarr/retry",
            body,
            "Searching again",
            busy,
            error,
            || {},
        );
    };
    let remove = move |_| {
        let body = FollowRequest {
            id: key.get_value(),
        };
        confirm_remove.set(false);
        act(
            "/api/lidarr/blocklist",
            body,
            "Removed. Lidarr looks for another release",
            busy,
            error,
            || {},
        );
    };
    let query = http::seg(&format!("{artist} {title}"));
    view! {
        <div class="stuck">
            <ul class="whylist">
                {move || {
                    let s = stuck.get();
                    let told = no_search.then(|| soulseek(&s)).filter(|t| !t.is_empty());
                    reasons(&s)
                        .into_iter()
                        .chain(told)
                        .map(|line| view! { <li>{line}</li> })
                        .collect_view()
                }}
                {move || {
                    (!slskd.get() && stage.get() == Stage::Requested)
                        .then(|| {
                            view! {
                                <li>
                                    "Soulseek: not connected. Add slskd in "
                                    <a href="#/settings/requests">"Settings, Requests"</a>
                                    " to see its searches and downloads here."
                                </li>
                            }
                        })
                }}
            </ul>
            <div class="stuck-btns">
                {(!no_search)
                    .then(|| {
                        view! {
                            <button
                                class="btn ghost sm"
                                type="button"
                                disabled=move || busy.get() || stuck.with(|s| s.searching)
                                on:click=search
                            >
                                {move || {
                                    if stuck.with(|s| s.searching) { "Searching\u{2026}" } else { "Search again" }
                                }}
                            </button>
                        }
                    })}
                {move || {
                    found
                        .with(Option::is_none)
                        .then(|| {
                            view! {
                                <button
                                    class="btn ghost sm"
                                    type="button"
                                    disabled=move || asking.get()
                                    on:click=move |_| ask(false)
                                >
                                    {move || {
                                        if asking.get() { "Asking the indexers\u{2026}" } else { "Pick another source" }
                                    }}
                                </button>
                            }
                        })
                }}
                <button
                    class="btn ghost sm"
                    type="button"
                    aria-expanded=move || if linking.get() { "true" } else { "false" }
                    on:click=move |_| linking.update(|v| *v = !*v)
                >
                    "Use a link"
                </button>
                {move || {
                    stuck
                        .with(|s| s.removable)
                        .then(|| {
                            view! {
                                <button
                                    class="btn ghost sm"
                                    type="button"
                                    disabled=move || busy.get()
                                    on:click=move |_| confirm_remove.set(true)
                                >
                                    "Remove and blocklist"
                                </button>
                            }
                        })
                }}
            </div>
            {move || {
                confirm_remove
                    .get()
                    .then(|| {
                        view! {
                            <div class="confirm" role="alertdialog" aria-label="Remove and blocklist">
                                <p>
                                    "The download is deleted from the download client and this release is never taken again. Lidarr then looks for another."
                                </p>
                                <div class="stuck-btns">
                                    <button class="btn sm" type="button" on:click=remove>"Remove it"</button>
                                    <button
                                        class="btn ghost sm"
                                        type="button"
                                        on:click=move |_| confirm_remove.set(false)
                                    >
                                        "Cancel"
                                    </button>
                                </div>
                            </div>
                        }
                    })
            }}
            {move || {
                let e = error.get();
                (!e.is_empty()).then(|| failed(e))
            }}
            {move || linking.get().then(|| view! { <UseLink id=key.get_value() busy=busy error=error open=linking/> })}
            {move || {
                found
                    .get()
                    .map(|r| match r {
                        Err(e) => failed(e),
                        Ok(c) => {
                            let n = c.items.len();
                            view! {
                                <div class="ctbl-head">
                                    <span class="grow">{count(n as u32, "release")}</span>
                                    <button
                                        class="btn ghost sm"
                                        type="button"
                                        disabled=move || asking.get()
                                        on:click=move |_| ask(true)
                                    >
                                        {move || if asking.get() { "Asking\u{2026}" } else { "Ask the indexers again" }}
                                    </button>
                                </div>
                                <ul class="ctbl rel" aria-label="Releases">
                                    {c
                                        .items
                                        .into_iter()
                                        .map(|c| view! { <Release id=key.get_value() c=c busy=busy error=error/> })
                                        .collect_view()}
                                </ul>
                            }
                                .into_any()
                        }
                    })
            }}
            <p class="muted elsewhere">
                "Find elsewhere: "
                <a href=format!("https://bandcamp.com/search?q={query}") target="_blank" rel="noopener noreferrer">
                    "Bandcamp"
                </a>
                " \u{b7} "
                <a
                    href=format!("https://www.qobuz.com/us-en/search/albums/{query}")
                    target="_blank"
                    rel="noopener noreferrer"
                >
                    "Qobuz"
                </a>
            </p>
        </div>
    }
}

#[component]
fn Release(
    id: String,
    c: Candidate,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
) -> impl IntoView {
    let confirm = RwSignal::new(false);
    let rejected = c.rejections.join("; ");
    let refused = !rejected.is_empty();
    let body = StoredValue::new(GrabRequest {
        id,
        guid: c.guid.clone(),
        indexer_id: c.indexer_id,
    });
    let grab = move || {
        confirm.set(false);
        act(
            "/api/lidarr/grab",
            body.get_value(),
            "Sent to the download client",
            busy,
            error,
            || {},
        );
    };
    let sure = rejected.clone();
    view! {
        <li>
            <div class="ctr">
                <span class="c-main">
                    <span>{c.title.clone()}</span>
                    <small>{facts(&c)}</small>
                    {refused.then(|| view! { <small class="why-not">{format!("Rejected: {rejected}")}</small> })}
                </span>
                <span class="c-act">
                    <button
                        class="btn ghost"
                        type="button"
                        aria-label=format!("Get {}", c.title)
                        disabled=move || busy.get()
                        on:click=move |_| if refused { confirm.set(true) } else { grab() }
                    >
                        <Ic n="download"/>
                        "Get"
                    </button>
                </span>
            </div>
            {move || {
                confirm
                    .get()
                    .then(|| {
                        view! {
                            <div class="confirm" role="alertdialog" aria-label="Get a rejected release">
                                <p>{format!("Lidarr rejected this release: {sure}. Get it anyway?")}</p>
                                <div class="stuck-btns">
                                    <button class="btn sm" type="button" on:click=move |_| grab()>"Get anyway"</button>
                                    <button class="btn ghost sm" type="button" on:click=move |_| confirm.set(false)>
                                        "Cancel"
                                    </button>
                                </div>
                            </div>
                        }
                    })
            }}
        </li>
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Torrent,
    Soulseek,
    File,
}

#[component]
fn UseLink(
    id: String,
    busy: RwSignal<bool>,
    error: RwSignal<String>,
    open: RwSignal<bool>,
) -> impl IntoView {
    let why = expect_context::<Why>();
    let kind = RwSignal::new(Kind::Torrent);
    let url = RwSignal::new(String::new());
    let format = RwSignal::new(LINK_FORMATS[0].to_owned());
    let user = RwSignal::new(String::new());
    let folder = RwSignal::new(String::new());
    let (slskd, direct) = why.with_untracked(|w| (w.slskd, w.direct));
    let key = StoredValue::new(id);
    let send = move |ev: leptos::ev::SubmitEvent| {
        ev.prevent_default();
        let id = key.get_value();
        let body = match kind.get_untracked() {
            Kind::Torrent => LinkRequest::Torrent {
                id,
                url: url.get_untracked(),
                format: format.get_untracked(),
            },
            Kind::Soulseek => LinkRequest::Soulseek {
                id,
                user: user.get_untracked(),
                folder: folder.get_untracked(),
            },
            Kind::File => LinkRequest::File {
                id,
                url: url.get_untracked(),
            },
        };
        act(
            "/api/lidarr/link",
            body,
            "Link accepted",
            busy,
            error,
            move || {
                open.try_set(false);
            },
        );
    };
    let text = |label: &'static str, hint: &'static str, value: RwSignal<String>| {
        view! {
            <input
                class="inp"
                type="text"
                aria-label=label
                placeholder=hint
                autocomplete="off"
                spellcheck="false"
                required
                prop:value=move || value.get()
                on:input=move |e| value.set(event_target_value(&e))
            />
        }
    };
    view! {
        <form class="uselink" on:submit=send>
            <select
                class="inp"
                aria-label="Kind of link"
                on:change=move |e| {
                    kind.set(
                        match event_target_value(&e).as_str() {
                            "slsk" => Kind::Soulseek,
                            "file" => Kind::File,
                            _ => Kind::Torrent,
                        },
                    )
                }
            >
                <option value="torrent">"Magnet or .torrent link"</option>
                {slskd.then(|| view! { <option value="slsk">"Soulseek user and folder"</option> })}
                {direct.then(|| view! { <option value="file">"Audio file or zip address"</option> })}
            </select>
            {move || match kind.get() {
                Kind::Torrent => {
                    view! {
                        {text("Link", "magnet:?xt=\u{2026} or https://\u{2026}.torrent", url)}
                        <select
                            class="inp"
                            aria-label="Format of the files"
                            on:change=move |e| format.set(event_target_value(&e))
                        >
                            {LINK_FORMATS
                                .iter()
                                .map(|f| view! { <option value=*f>{f.replace('-', " ")}</option> })
                                .collect_view()}
                        </select>
                    }
                        .into_any()
                }
                Kind::Soulseek => {
                    view! {
                        {text("Soulseek user", "User name", user)}
                        {text("Folder", "Folder, as slskd shows it", folder)}
                    }
                        .into_any()
                }
                Kind::File => view! { {text("Address", "https://\u{2026}/album.zip", url)} }.into_any(),
            }}
            <button class="btn sm" type="submit" disabled=move || busy.get()>"Use this link"</button>
            <p class="muted">
                "Only use sources you have the right to download from. Lidarr imports the files as usual."
                {(!(slskd && direct))
                    .then_some(" Soulseek folders need slskd (Settings, Requests); file addresses need an import folder (see the user guide).")}
            </p>
        </form>
    }
}
