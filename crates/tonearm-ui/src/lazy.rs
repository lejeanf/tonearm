//! The screens that are not part of the first load. Each `#[wasm_split]` loader is a chunk of
//! its own, fetched the first time one of its screens opens; `scripts/split-wasm.sh` cuts the
//! chunks out after cargo (see docs/ARCHITECTURE.md, "On-demand screens").
//!
//! A loader only hands back the chunk's render function. The page calls it from its own render
//! closure, so a screen is built under the same reactive owner as one of the first load.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::covers::CoverAlbum;
use wasm_split_helpers::{SplitLoaderError, wasm_split};

use crate::route::Section;

#[derive(Clone, Copy)]
pub enum Screen {
    Covers,
    /// The "Find cover" sheet of an album page.
    CoverFinder(RwSignal<Option<CoverAlbum>>),
    Tidy,
    Duplicates,
    Rated,
    /// The "Remove album from disk" sheet of an album page.
    RemoveAlbum(RwSignal<Option<u32>>),
    Requests,
    RequestArtist(&'static str),
    RequestLabel(&'static str),
    /// A Settings sub-page other than Devices and Automations.
    Settings(Section),
    Devices,
    Device(u32),
    Automations,
    Automation(u32),
}

type Render = fn(Screen) -> AnyView;
type Loaded = Result<Render, SplitLoaderError>;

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

fn tidy(_: Screen) -> AnyView {
    view! { <crate::views::tidy::Tidy/> }.into_any()
}

#[wasm_split(rated, fallible)]
fn load_rated() -> Loaded {
    Ok(rated)
}

fn rated(screen: Screen) -> AnyView {
    use crate::views::rated::{Rated, RemoveSheet};
    match screen {
        Screen::RemoveAlbum(sel) => view! { <RemoveSheet sel=sel/> }.into_any(),
        _ => view! { <Rated/> }.into_any(),
    }
}

#[wasm_split(duplicates, fallible)]
fn load_duplicates() -> Loaded {
    Ok(duplicates)
}

fn duplicates(_: Screen) -> AnyView {
    view! { <crate::views::duplicates::Duplicates/> }.into_any()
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
        _ => view! { <Requests/> }.into_any(),
    }
}

#[wasm_split(settings, fallible)]
fn load_settings() -> Loaded {
    Ok(settings)
}

fn settings(screen: Screen) -> AnyView {
    use crate::views::settings::SectionPage;
    match screen {
        Screen::Settings(section) => view! { <SectionPage section=section/> }.into_any(),
        _ => ().into_any(),
    }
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

/// `screen`, once its chunk is here. A chunk that cannot be fetched (the server is away, or was
/// updated under this page) leaves a button that reloads.
pub fn on_demand(screen: Screen) -> AnyView {
    // `None` while loading, `Some(None)` when it failed.
    let loaded = RwSignal::new(None::<Option<Render>>);
    spawn_local(async move {
        let result = match screen {
            Screen::Covers | Screen::CoverFinder(_) => load_covers().await,
            Screen::Tidy => load_tidy().await,
            Screen::Duplicates => load_duplicates().await,
            Screen::Rated | Screen::RemoveAlbum(_) => load_rated().await,
            Screen::Requests | Screen::RequestArtist(_) | Screen::RequestLabel(_) => {
                load_requests().await
            }
            Screen::Settings(_) => load_settings().await,
            Screen::Devices | Screen::Device(_) | Screen::Automations | Screen::Automation(_) => {
                load_automations().await
            }
        };
        // The user may have left the page meanwhile.
        loaded.try_set(Some(result.ok()));
    });
    (move || match loaded.get() {
        None => view! { <p class="muted pad" role="status">"Loading\u{2026}"</p> }.into_any(),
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
