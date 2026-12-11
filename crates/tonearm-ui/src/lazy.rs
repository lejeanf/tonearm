//! The screens that are not in the first module. Each `#[wasm_split]` loader is a chunk of its
//! own; `scripts/split-wasm.sh` cuts the chunks out after cargo. The opening page's chunk is
//! loaded before the app replaces the skeleton, the other tabs right after the first frame, the
//! tools when the browser is idle, and the rest on first use (docs/ARCHITECTURE.md, "Chunks").
//!
//! A loader only hands back the chunk's render function. The page calls it from its own render
//! closure, so a screen is built under the same reactive owner as one of the first module.

use std::cell::Cell;
use std::time::Duration;

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::covers::CoverAlbum;
use wasm_split_helpers::{SplitLoaderError, wasm_split};

use crate::app::current_route;
use crate::perf;
use crate::route::{Route, Section};

#[derive(Clone, Copy)]
pub enum Screen {
    RadiosTab(RwSignal<Route>),
    MusicTab(RwSignal<Route>),
    Artist(u32),
    Album(u32),
    Playlist(u32),
    SettingsTab,
    /// The full-screen player, with its "close".
    Player(Callback<()>),
    Queue,
    Covers,
    /// The "Find cover" sheet of an album page.
    CoverFinder(RwSignal<Option<CoverAlbum>>),
    /// Tags & names, at the album its route names if it names one.
    Tidy(Route),
    /// The tag editor of an album page: the album and its files.
    TagEditor(u32, RwSignal<Option<Vec<String>>>),
    /// "Check this album" on an album page: the album, whether the block shows, and what
    /// opens the page's Find cover sheet.
    AlbumCheck(u32, RwSignal<bool>, Callback<()>),
    /// Duplicates, for one library album if it is given.
    Duplicates(Option<u32>),
    Rated,
    Trash,
    /// The "Remove album from disk" sheet of an album page.
    RemoveAlbum(RwSignal<Option<u32>>),
    Requests,
    RequestArtist(&'static str),
    RequestLabel(&'static str),
    /// "Find the rest of an album" for this library album.
    RequestComplete(u32),
    /// A Settings sub-page other than Devices and Automations.
    Section(Section),
    /// The top of Settings with cuemix-web, and without: a setup only fetches its own.
    Room,
    Volume,
    Devices,
    Device(u32),
    Automations,
    Automation(u32),
}

#[derive(Clone, Copy)]
enum Chunk {
    Radios,
    Music,
    /// An artist's page and an album's page, which the Music tab's first frame does not show.
    Pages,
    Settings,
    Player,
    Covers,
    Tidy,
    Duplicates,
    Requests,
    Sections,
    Room,
    Volume,
    Automations,
}

const CHUNKS: usize = Chunk::Automations as usize + 1;

/// Fetched right after the first frame: what a first tap is likely to open.
const TABS: [Chunk; 5] = [
    Chunk::Player,
    Chunk::Pages,
    Chunk::Radios,
    Chunk::Music,
    Chunk::Settings,
];
const TOOLS: [Chunk; 4] = [
    Chunk::Covers,
    Chunk::Requests,
    Chunk::Duplicates,
    Chunk::Tidy,
];

type Render = fn(Screen) -> AnyView;
type Loaded = Result<Render, SplitLoaderError>;

thread_local! {
    /// The render functions of the chunks that are here, by `Chunk`.
    static READY: [Cell<Option<Render>>; CHUNKS] = const { [const { Cell::new(None) }; CHUNKS] };
}

impl Screen {
    /// What stands in for the screen while its chunk is on its way.
    pub fn loading(self) -> AnyView {
        match self {
            Self::Room | Self::Volume => {
                view! { <section class="levels wait" aria-hidden="true"></section> }.into_any()
            }
            _ => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
        }
    }

    fn chunk(self) -> Chunk {
        match self {
            Screen::RadiosTab(_) => Chunk::Radios,
            Screen::MusicTab(_) | Screen::Playlist(_) => Chunk::Music,
            Screen::Artist(_) | Screen::Album(_) => Chunk::Pages,
            Screen::SettingsTab => Chunk::Settings,
            Screen::Player(_) | Screen::Queue => Chunk::Player,
            Screen::Covers | Screen::CoverFinder(_) => Chunk::Covers,
            Screen::Tidy(_) | Screen::TagEditor(..) | Screen::AlbumCheck(..) => Chunk::Tidy,
            Screen::Duplicates(_) | Screen::Rated | Screen::Trash | Screen::RemoveAlbum(_) => {
                Chunk::Duplicates
            }
            Screen::Requests
            | Screen::RequestArtist(_)
            | Screen::RequestLabel(_)
            | Screen::RequestComplete(_) => Chunk::Requests,
            Screen::Section(_) => Chunk::Sections,
            Screen::Room => Chunk::Room,
            Screen::Volume => Chunk::Volume,
            Screen::Devices | Screen::Device(_) | Screen::Automations | Screen::Automation(_) => {
                Chunk::Automations
            }
        }
    }
}

/// The chunk a page needs.
fn chunk_of(route: Route) -> Chunk {
    match route {
        Route::Radios | Route::RadiosDiscover => Chunk::Radios,
        // Requests is a segment of the Music page, which fetches its own chunk.
        Route::Artists | Route::Playlists | Route::Requests | Route::Playlist(_) => Chunk::Music,
        Route::Artist(_) | Route::Album(_) => Chunk::Pages,
        Route::Settings => Chunk::Settings,
        Route::Covers => Chunk::Covers,
        Route::Tidy | Route::TidyAlbum(_) | Route::TidyNames(_) => Chunk::Tidy,
        Route::Duplicates | Route::DuplicatesOf(_) | Route::Rated | Route::Trash => {
            Chunk::Duplicates
        }
        Route::RequestArtist(_) | Route::RequestLabel(_) | Route::RequestComplete(_) => {
            Chunk::Requests
        }
        Route::Section(Section::Devices | Section::Automations)
        | Route::Device(_)
        | Route::Automation(_) => Chunk::Automations,
        Route::Section(_) => Chunk::Sections,
        Route::Queue | Route::Player => Chunk::Player,
    }
}

#[wasm_split(radios, fallible)]
fn load_radios() -> Loaded {
    Ok(radios)
}

fn radios(screen: Screen) -> AnyView {
    match screen {
        Screen::RadiosTab(route) => {
            view! { <crate::views::radios::Radios route=route/> }.into_any()
        }
        _ => ().into_any(),
    }
}

#[wasm_split(music, fallible)]
fn load_music() -> Loaded {
    Ok(music)
}

fn music(screen: Screen) -> AnyView {
    use crate::views::playlists::PlaylistPage;
    match screen {
        Screen::MusicTab(route) => view! { <crate::views::music::Home route=route/> }.into_any(),
        Screen::Playlist(id) => view! { <PlaylistPage id=id/> }.into_any(),
        _ => ().into_any(),
    }
}

#[wasm_split(pages, fallible)]
fn load_pages() -> Loaded {
    Ok(pages)
}

fn pages(screen: Screen) -> AnyView {
    use crate::views::music::{AlbumPage, ArtistPage};
    match screen {
        Screen::Artist(id) => view! { <ArtistPage id=id/> }.into_any(),
        Screen::Album(id) => view! { <AlbumPage id=id/> }.into_any(),
        _ => ().into_any(),
    }
}

#[wasm_split(settings, fallible)]
fn load_settings() -> Loaded {
    Ok(settings)
}

fn settings(_: Screen) -> AnyView {
    view! { <crate::views::settings::Settings/> }.into_any()
}

#[wasm_split(player, fallible)]
fn load_player() -> Loaded {
    Ok(player)
}

fn player(screen: Screen) -> AnyView {
    use crate::views::player::{Player, Queue};
    match screen {
        Screen::Player(close) => view! { <Player on_close=close/> }.into_any(),
        _ => view! { <Queue/> }.into_any(),
    }
}

#[wasm_split(covers, fallible)]
fn load_covers() -> Loaded {
    Ok(covers)
}

fn covers(screen: Screen) -> AnyView {
    use crate::views::covers::{CoverFinder, Covers};
    match screen {
        Screen::CoverFinder(sel) => view! { <CoverFinder sel=sel/> }.into_any(),
        _ => view! { <Covers/> }.into_any(),
    }
}

#[wasm_split(tidy, fallible)]
fn load_tidy() -> Loaded {
    Ok(tidy)
}

fn tidy(screen: Screen) -> AnyView {
    match screen {
        Screen::TagEditor(album, editing) => {
            view! { <crate::views::tag_editor::TagEditor album=album editing=editing/> }.into_any()
        }
        Screen::AlbumCheck(album, open, find_cover) => {
            view! { <crate::views::album_check::AlbumCheck album=album open=open find_cover=find_cover/> }.into_any()
        }
        Screen::Tidy(at) => view! { <crate::views::tidy::Tidy at=at/> }.into_any(),
        _ => ().into_any(),
    }
}

#[wasm_split(duplicates, fallible)]
fn load_duplicates() -> Loaded {
    Ok(duplicates)
}

fn duplicates(screen: Screen) -> AnyView {
    use crate::views::rated::{Rated, RemoveSheet};
    match screen {
        Screen::Rated => view! { <Rated/> }.into_any(),
        Screen::Trash => view! { <crate::views::trash::Trash/> }.into_any(),
        Screen::RemoveAlbum(sel) => view! { <RemoveSheet sel=sel/> }.into_any(),
        Screen::Duplicates(of) => {
            view! { <crate::views::duplicates::Duplicates of=of/> }.into_any()
        }
        _ => ().into_any(),
    }
}

#[wasm_split(requests, fallible)]
fn load_requests() -> Loaded {
    Ok(requests)
}

fn requests(screen: Screen) -> AnyView {
    use crate::views::explore::RequestLabel;
    use crate::views::requests::{RequestArtist, Requests};
    match screen {
        Screen::RequestArtist(id) => view! { <RequestArtist id=id/> }.into_any(),
        Screen::RequestLabel(id) => view! { <RequestLabel id=id/> }.into_any(),
        Screen::RequestComplete(id) => {
            view! { <crate::views::complete::CompleteAlbum id=id/> }.into_any()
        }
        _ => view! { <Requests/> }.into_any(),
    }
}

#[wasm_split(sections, fallible)]
fn load_sections() -> Loaded {
    Ok(sections)
}

fn sections(screen: Screen) -> AnyView {
    use crate::views::settings::SectionPage;
    match screen {
        Screen::Section(section) => view! { <SectionPage section=section/> }.into_any(),
        _ => ().into_any(),
    }
}

#[wasm_split(room_card, fallible)]
fn load_room_card() -> Loaded {
    Ok(room_card)
}

fn room_card(_: Screen) -> AnyView {
    view! { <crate::views::room_card::RoomCard/> }.into_any()
}

#[wasm_split(volume, fallible)]
fn load_volume() -> Loaded {
    Ok(volume)
}

fn volume(_: Screen) -> AnyView {
    view! { <crate::views::volume::Volume/> }.into_any()
}

#[wasm_split(automations, fallible)]
fn load_automations() -> Loaded {
    Ok(automations)
}

fn automations(screen: Screen) -> AnyView {
    use crate::views::automations::{AutomationEditor, Automations, DevicePage, Devices};
    match screen {
        Screen::Devices => view! { <Devices/> }.into_any(),
        Screen::Device(id) => view! { <DevicePage id=id/> }.into_any(),
        Screen::Automation(id) => view! { <AutomationEditor id=id/> }.into_any(),
        _ => view! { <Automations/> }.into_any(),
    }
}

async fn load(chunk: Chunk) -> Option<Render> {
    let render = match chunk {
        Chunk::Radios => load_radios().await,
        Chunk::Music => load_music().await,
        Chunk::Pages => load_pages().await,
        Chunk::Settings => load_settings().await,
        Chunk::Player => load_player().await,
        Chunk::Covers => load_covers().await,
        Chunk::Tidy => load_tidy().await,
        Chunk::Duplicates => load_duplicates().await,
        Chunk::Requests => load_requests().await,
        Chunk::Sections => load_sections().await,
        Chunk::Room => load_room_card().await,
        Chunk::Volume => load_volume().await,
        Chunk::Automations => load_automations().await,
    }
    .ok()?;
    READY.with(|ready| ready[chunk as usize].set(Some(render)));
    Some(render)
}

/// Loads what `route` opens with. A failure is left to the page, which shows it.
pub async fn load_for(route: Route) {
    load(chunk_of(route)).await;
}

/// Fetches the other tabs, then the tools once the browser is idle, so that opening them does
/// not wait for the network. The tools are left alone when the browser asks to save data.
pub fn prefetch() {
    spawn_local(async {
        for chunk in TABS {
            load(chunk).await;
        }
        perf::mark("ta:tabs");
        if !save_data() {
            when_idle(|| {
                spawn_local(async {
                    for chunk in TOOLS {
                        load(chunk).await;
                    }
                    perf::mark("ta:prefetched");
                });
            });
        }
    });
}

fn when_idle(run: fn()) {
    // Safari has no `requestIdleCallback`.
    if request_idle_callback_with_handle(run).is_err() {
        set_timeout(run, Duration::from_secs(2));
    }
}

pub(crate) fn save_data() -> bool {
    js_sys::Reflect::get(&window().navigator(), &"connection".into())
        .and_then(|c| js_sys::Reflect::get(&c, &"saveData".into()))
        .is_ok_and(|v| v.is_truthy())
}

/// `screen`: at once when its chunk is here, else when it arrives. A chunk that cannot be
/// fetched (the server is away, or was updated under this page) leaves a button that reloads.
pub fn on_demand(screen: Screen) -> AnyView {
    let chunk = screen.chunk();
    if let Some(render) = READY.with(|ready| ready[chunk as usize].get()) {
        return render(screen);
    }
    // `None` while loading, `Some(None)` when it failed.
    let loaded = RwSignal::new(None::<Option<Render>>);
    let fetch = move || {
        spawn_local(async move {
            let render = load(chunk).await;
            // The user may have left the page meanwhile.
            loaded.try_set(Some(render));
        });
    };
    // The page under the full-screen player is out of sight: let the player paint first.
    if current_route() == Route::Player && !matches!(chunk, Chunk::Player) {
        request_animation_frame(move || set_timeout(fetch, Duration::ZERO));
    } else {
        fetch();
    }
    (move || match loaded.get() {
        None => screen.loading(),
        Some(Some(render)) => untrack(|| render(screen)),
        Some(None) => view! {
            <p class="muted pad" role="alert">"This page could not be loaded."</p>
            <button class="btn" type="button" on:click=move |_| {
                let _ = window().location().reload();
            }>
                "Reload"
            </button>
        }
        .into_any(),
    })
    .into_any()
}
