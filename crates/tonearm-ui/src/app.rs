use leptos::prelude::*;
use tonearm_proto::library::THUMB_LARGE;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::Storage;

use std::cell::RefCell;

use tonearm_proto::Command;

use crate::keys;
use crate::lazy::{Screen, on_demand};
use crate::library;
use crate::live::{self, Live};
use crate::media;
use crate::now_playing::{NowPlaying, STORAGE_KEY};
use crate::route::{Route, Section, Tab};
use crate::station;
use crate::trail::Trail;
use crate::ui::{Ic, Logo, Store, go};
use crate::views::playlists::AddToPlaylist;
use crate::views::seek::{Peaks, Scrub, SeekBar, use_waveform};
use crate::ws::{Conn, Status};

// Runtime strings: `view!` templates literal-only elements, which breaks SVG `<use_>`.
const ICON_PLAY: &str = "#i-play";
const ICON_PREV: &str = "#i-prev";
const ICON_NEXT: &str = "#i-next";
const ICON_PAUSE: &str = "#i-pause";
const ICON_QUEUE: &str = "#i-list-music";

fn progress(live: Live) -> String {
    let dur = live
        .player
        .with(|p| p.current.as_ref().and_then(|t| t.duration_ms));
    format!("{}%", live::percent(live.elapsed_ms.get(), dur))
}

fn storage() -> Option<Storage> {
    web_sys::window()?.local_storage().ok()?
}

pub fn current_route() -> Route {
    let hash = web_sys::window()
        .and_then(|w| w.location().hash().ok())
        .unwrap_or_default();
    Route::from_hash(&hash)
}

/// The page under the player: the player itself opens over the music page.
fn page_of(route: Route) -> Route {
    if route == Route::Player {
        Route::Artists
    } else {
        route
    }
}

thread_local! {
    static TRAIL: RefCell<Trail> = RefCell::new(Trail::default());
}

fn history() -> Option<web_sys::History> {
    web_sys::window().and_then(|w| w.history().ok())
}

fn stored_index(h: &web_sys::History) -> Option<u32> {
    h.state().ok()?.as_f64().map(|n| n as u32)
}

fn note_navigation(to: Route, start: bool) {
    let Some(h) = history() else { return };
    let state = stored_index(&h);
    let new = TRAIL.with_borrow_mut(|t| {
        if start {
            t.start(state, to)
        } else {
            t.arrive(state, to)
        }
    });
    if let Some(index) = new {
        let _ = h.replace_state(&JsValue::from_f64(f64::from(index)), "");
    }
}

fn go_back(parent: Route) {
    match history() {
        Some(h) if TRAIL.with_borrow(Trail::previous) == Some(parent) => {
            let _ = h.back();
        }
        _ => go(parent),
    }
}

fn page_title(r: Route) -> String {
    let auto = expect_context::<Conn>().auto;
    let cat = library::lib().catalog.get();
    match r {
        Route::Artist(id) => cat
            .as_ref()
            .and_then(|c| c.artist(id))
            .map_or("Artist", |a| a.name.as_str())
            .to_owned(),
        Route::RequestArtist(_) | Route::RequestLabel(_) => {
            let name = crate::ui::store().artist_title.get();
            if name.is_empty() {
                r.label().to_owned()
            } else {
                name
            }
        }
        Route::Album(id) => cat
            .as_ref()
            .and_then(|c| c.album(id))
            .map_or("Album", |a| a.title.as_str())
            .to_owned(),
        Route::Playlist(id) => expect_context::<Conn>()
            .playlists
            .with(|l| l.find(id).map(|p| p.name.clone()))
            .unwrap_or_else(|| "Playlist".to_owned()),
        Route::Device(id) => auto
            .devices
            .with(|v| v.iter().find(|d| d.id == id).map(|d| d.name.clone()))
            .unwrap_or_else(|| "Device".to_owned()),
        Route::Automation(0) => "New automation".to_owned(),
        Route::Automation(id) => auto
            .rules
            .with(|v| v.iter().find(|a| a.id == id).map(|a| a.name.clone()))
            .unwrap_or_else(|| "Automation".to_owned()),
        r => r.label().to_owned(),
    }
}

fn back_of(r: Route) -> Option<(Route, String)> {
    let parent = r.parent()?;
    if let Route::Album(id) = r
        && let Some(back) = library::lib().catalog.with(|c| {
            let c = c.as_ref()?;
            let a = c.album(id)?;
            Some((Route::Artist(a.artist), c.artist_name(a.artist).to_owned()))
        })
    {
        return Some(back);
    }
    Some((parent, r.parent_label().to_owned()))
}

fn banner_text(live: Live, conn: Conn) -> Option<&'static str> {
    if conn.status.get() != Status::Connected {
        // The first connect is not an outage.
        return conn
            .server_version
            .with(Option::is_some)
            .then_some("Reconnecting to the server");
    }
    (live.ready.get() && !live.mpd_up.get()).then_some("Reconnecting to player")
}

/// This page's interface build (the `ta-build` meta tag written by `scripts/gen-sw.sh`).
fn page_build() -> Option<String> {
    document()
        .query_selector(r#"meta[name="ta-build"]"#)
        .ok()
        .flatten()
        .and_then(|m| m.get_attribute("content"))
}

/// Reloads a page left on an older interface once no update job is running (docs/ARCHITECTURE.md,
/// "Performance rules"). The signal is true when a reload was already tried and did not bring
/// that build.
fn follow_server_version(conn: Conn) -> RwSignal<bool> {
    let stale = RwSignal::new(false);
    let own_build = page_build();
    Effect::new(move |_| {
        let busy = conn.update.with(|u| {
            u.as_ref()
                .and_then(|u| u.job.as_ref())
                .is_some_and(|j| !j.stage.finished())
        });
        let connected = conn.status.get() == Status::Connected;
        let Some(version) = conn.server_version.get() else {
            return;
        };
        let server_build = conn.server_ui_build.get();
        let other_build = matches!((&own_build, &server_build), (Some(a), Some(b)) if a != b);
        if version == env!("CARGO_PKG_VERSION") && !other_build {
            stale.set(false);
        } else if connected && !busy {
            // taRefresh reloads once per value: the build tells two betas of one version apart.
            let target = match server_build {
                Some(b) => format!("{version}+{b}"),
                None => version,
            };
            let started = js_sys::Reflect::get(&window(), &"taRefresh".into())
                .ok()
                .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
                .and_then(|f| f.call1(&JsValue::NULL, &target.into()).ok())
                .and_then(|r| r.as_bool());
            stale.set(started != Some(true));
        }
    });
    stale
}

#[component]
pub fn App() -> impl IntoView {
    let conn = Conn::start();
    let live = conn.live;
    library::install(conn);

    let store = Store::new();
    provide_context(store);
    Effect::new(move |_| {
        if let Some(msg) = conn.refused.get() {
            store.flash(&msg);
            conn.refused.set(None);
        }
    });
    media::install(conn);
    let stale = follow_server_version(conn);
    keys::install(conn);
    provide_context(Peaks(use_waveform(live)));
    let np_dur = Memo::new(move |_| {
        live.player
            .with(|p| p.current.as_ref().and_then(|t| t.duration_ms))
    });
    let np_drag = RwSignal::new(None::<u32>);
    let scrub = Scrub::new(np_dur.into(), np_drag, conn);
    let album_cover = Memo::new(move |_| {
        live.player.with(|p| {
            p.current
                .as_ref()
                .and_then(|t| library::track_cover(t, THUMB_LARGE))
        })
    });
    Effect::new(move |_| {
        let player = live.player.get();
        let cover = album_cover.get();
        conn.radios
            .with(|r| media::update(&player, live.mpd_up.get(), r.as_deref(), cover));
    });

    let route = RwSignal::new(current_route());
    let start = route.get_untracked();
    let base = RwSignal::new(page_of(start));
    note_navigation(start, true);
    let _ = window_event_listener(leptos::ev::hashchange, move |_| {
        let r = current_route();
        note_navigation(r, false);
        route.set(r);
        if r != Route::Player {
            base.set(r);
        }
    });
    Effect::new(move |_| {
        document().set_title(&format!("{} · Tonearm", page_title(base.get())));
    });
    let key = Memo::new(move |_| match base.get() {
        Route::Playlists | Route::Requests => Route::Artists,
        Route::RadiosDiscover => Route::Radios,
        r => r,
    });
    // Read, not `track()`: a memo only follows its sources when its value is read.
    Effect::new(move |_| {
        key.get();
        if let Some(shell) = document().query_selector(".shell").ok().flatten() {
            shell.scroll_to_with_x_and_y(0.0, 0.0);
        }
    });

    let np = RwSignal::new(
        storage()
            .and_then(|s| s.get_item(STORAGE_KEY).ok().flatten())
            .and_then(|raw| NowPlaying::from_json(&raw))
            .unwrap_or_else(NowPlaying::idle),
    );
    Effect::new(move |_| {
        if live.ready.get() {
            np.set(
                station::shown_now(conn)
                    .map(|s| NowPlaying {
                        title: s.title,
                        artist: s.sub,
                    })
                    .unwrap_or_else(NowPlaying::idle),
            );
        }
    });
    let logo = Memo::new(move |_| {
        live.ready
            .get()
            .then(|| {
                station::shown_now(conn)
                    .and_then(|s| s.logo)
                    .or_else(|| album_cover.get())
            })
            .flatten()
    });
    Effect::new(move |_| {
        if let Some(s) = storage() {
            let _ = s.set_item(STORAGE_KEY, &np.get().to_json());
        }
    });

    view! {
        <div class="shell">
            <header class="top" inert=move || route.get() == Route::Player class:sub=move || back_of(base.get()).is_some()>
                {move || {
                    back_of(base.get())
                        .map(|(parent, name)| {
                            view! {
                                <a
                                    class="back"
                                    href=parent.href()
                                    on:click=move |e| {
                                        e.prevent_default();
                                        go_back(parent);
                                    }
                                >
                                    <Ic n="chevron-left"/>
                                    <span>{name}</span>
                                </a>
                            }
                        })
                }}
                <h1 id="page-title">{move || page_title(base.get())}</h1>
                {move || {
                    shows_sample(base.get())
                        .then(|| {
                            view! {
                                <span
                                    class="pill"
                                    role="note"
                                    aria-label="Preview: this page shows sample data, not your library or settings"
                                >
                                    <i></i>
                                    "Preview"
                                </span>
                            }
                        })
                }}
                {move || {
                    conn.server_beta
                        .get()
                        .map(|build| {
                            let label = format!("Beta build: {build}");
                            view! {
                                <a
                                    class="pill beta"
                                    href=Route::Settings.href()
                                    title=label.clone()
                                    aria-label=label
                                >
                                    <i></i>
                                    "Beta"
                                </a>
                            }
                        })
                }}
                <span
                    class="dot"
                    role="img"
                    class:ok=move || conn.status.get() == Status::Connected
                    class:off=move || conn.status.get() == Status::Offline
                    aria-label=move || conn.status.get().label()
                    title=move || conn.status.get().label()
                ></span>
            </header>
            <main id="main" class="content" class:setpg=move || matches!(base.get(), Route::Settings | Route::Section(_) | Route::Device(_) | Route::Automation(_)) inert=move || route.get() == Route::Player>
                {move || match key.get() {
                    Route::Radios | Route::RadiosDiscover => on_demand(Screen::RadiosTab(base)),
                    Route::Artists | Route::Playlists | Route::Requests => on_demand(Screen::MusicTab(base)),
                    Route::Artist(id) => on_demand(Screen::Artist(id)),
                    Route::Album(id) => on_demand(Screen::Album(id)),
                    Route::Playlist(id) => on_demand(Screen::Playlist(id)),
                    Route::Covers => on_demand(Screen::Covers),
                    at @ (Route::Tidy | Route::TidyAlbum(_) | Route::TidyNames(_)) => on_demand(Screen::Tidy(at)),
                    Route::Duplicates => on_demand(Screen::Duplicates(None)),
                    Route::DuplicatesOf(id) => on_demand(Screen::Duplicates(Some(id))),
                    Route::Rated => on_demand(Screen::Rated),
                    Route::Trash => on_demand(Screen::Trash),
                    Route::RequestArtist(id) => on_demand(Screen::RequestArtist(id)),
                    Route::RequestLabel(id) => on_demand(Screen::RequestLabel(id)),
                    Route::RequestComplete(id) => on_demand(Screen::RequestComplete(id)),
                    Route::Queue => on_demand(Screen::Queue),
                    Route::Settings => on_demand(Screen::SettingsTab),
                    Route::Section(Section::Devices) => on_demand(Screen::Devices),
                    Route::Section(Section::Automations) => on_demand(Screen::Automations),
                    Route::Section(s) => on_demand(Screen::Section(s)),
                    Route::Device(id) => on_demand(Screen::Device(id)),
                    Route::Automation(id) => on_demand(Screen::Automation(id)),
                    Route::Player => ().into_any(),
                }}
            </main>
            <div class="toast" class:show=move || store.toast.get().is_some() role="status">
                {move || store.toast.get()}
                {move || {
                    store
                        .toast_undo
                        .get()
                        .map(|cb| {
                            view! {
                                <button
                                    class="toast-undo"
                                    type="button"
                                    on:click=move |_| {
                                        cb.run(());
                                        store.toast.set(None);
                                        store.toast_undo.set(None);
                                    }
                                >
                                    "Undo"
                                </button>
                            }
                        })
                }}
            </div>
            <AddToPlaylist/>
            <section
                class="np"
                aria-label="Now playing"
                inert=move || route.get() == Route::Player
                on:pointerdown=move |e| scrub.down(&e, false)
                on:pointermove=move |e| scrub.moved(&e)
                on:pointerup=move |e| scrub.up(&e)
                on:pointercancel=move |_| scrub.cancel()
                on:capture:click=move |e| scrub.click(&e)
                on:dragstart=move |e| e.prevent_default()
            >
                <a class="np-open" href=Route::Player.href()>
                    <div class="cover" class:fill=move || logo.get().is_some() && logo.get() == album_cover.get() aria-hidden="true">
                        {move || {
                            logo.get()
                                .map(|src| {
                                    let loaded = RwSignal::new(false);
                                    view! { <Logo src loaded/> }
                                })
                        }}
                    </div>
                    <div class="np-text">
                        <div class="np-title" id="np-title">{move || np.get().title}</div>
                        <div class="np-artist" id="np-artist">{move || np.get().artist}</div>
                    </div>
                </a>
                <button class="btn-ic" type="button" aria-label="Previous track" on:click=move |_| conn.command(Command::Previous, None)>
                    <svg class="ic" aria-hidden="true"><use_ href=ICON_PREV></use_></svg>
                </button>
                <button
                    class="btn-ic"
                    type="button"
                    aria-label=move || if live.is_playing() { "Pause" } else { "Play" }
                    on:click=move |_| conn.command(Command::Toggle, None)
                >
                    {move || {
                        if live.is_playing() {
                            view! { <svg class="ic" aria-hidden="true"><use_ href=ICON_PAUSE></use_></svg> }.into_any()
                        } else {
                            view! { <svg class="ic" aria-hidden="true"><use_ href=ICON_PLAY></use_></svg> }.into_any()
                        }
                    }}
                </button>
                <button class="btn-ic" type="button" aria-label="Next track" on:click=move |_| conn.command(Command::Next, None)>
                    <svg class="ic" aria-hidden="true"><use_ href=ICON_NEXT></use_></svg>
                </button>
                <a class="btn-ic" href=Route::Queue.href() aria-label="Queue">
                    <svg class="ic" aria-hidden="true"><use_ href=ICON_QUEUE></use_></svg>
                </a>
                <div class="np-progress" aria-hidden="true"><i style:--p=move || progress(live)></i></div>
                {move || view! { <SeekBar dur=np_dur.get() dragging=np_drag live=live conn=conn mini=true/> }}
                {move || {
                    banner_text(live, conn)
                        .map(|text| view! { <div class="np-banner" role="status">{text}</div> })
                }}
                {move || {
                    stale
                        .get()
                        .then(|| {
                            view! {
                                <button class="np-banner" type="button" on:click=move |_| {
                                    let _ = window().location().reload();
                                }>
                                    "New version: tap to reload"
                                </button>
                            }
                        })
                }}
            </section>
            {move || {
                (route.get() == Route::Player)
                    .then(|| on_demand(Screen::Player(Callback::new(move |_| go_back(base.get_untracked())))))
            }}
            <nav class="tabs" aria-label="Main" inert=move || route.get() == Route::Player>
                {Tab::ALL
                    .into_iter()
                    .map(|t| {
                        view! {
                            <a
                                class="tab"
                                href=t.href()
                                aria-current=move || (base.get().tab() == t).then_some("page")
                            >
                                <svg class="ic" aria-hidden="true"><use_ href=t.icon()></use_></svg>
                                <span>{t.label()}</span>
                            </a>
                        }
                    })
                    .collect_view()}
            </nav>
        </div>
    }
}

fn shows_sample(r: Route) -> bool {
    match r {
        Route::Radios
        | Route::RadiosDiscover
        | Route::Player
        | Route::Queue
        | Route::Settings
        | Route::Artists
        | Route::Artist(_)
        | Route::Album(_)
        | Route::Requests
        | Route::RequestArtist(_)
        | Route::RequestLabel(_)
        | Route::RequestComplete(_)
        | Route::Covers
        | Route::Tidy
        | Route::TidyAlbum(_)
        | Route::TidyNames(_)
        | Route::Duplicates
        | Route::DuplicatesOf(_)
        | Route::Rated
        | Route::Trash
        | Route::Playlists
        | Route::Playlist(_)
        | Route::Device(_)
        | Route::Automation(_) => false,
        Route::Section(s) => !matches!(
            s,
            Section::Playback
                | Section::RoomAudio
                | Section::Radios
                | Section::Requests
                | Section::Updates
                | Section::About
                | Section::Activity
                | Section::Devices
                | Section::Automations
        ),
    }
}
