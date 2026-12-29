use std::collections::BTreeSet;

use leptos::prelude::*;
use tonearm_proto::tidy::{SetTag, TidyAlbum};

use super::confirm::Ask;
use super::tidy::{Writes, plural};
use super::tidy_albums::Picked;

const SETTABLE: [&str; 5] = ["Album artist", "Artist", "Album", "Year", "Genre"];

fn ask(albums: &BTreeSet<String>, tracks: u32, field: &str, value: &str) -> Ask {
    Ask {
        text: format!(
            "Set {} to \u{201c}{value}\u{201d} on {} of {}? It can be undone.",
            field.to_lowercase(),
            plural(tracks, "track"),
            plural(albums.len(), "album"),
        ),
        button: "Write tags",
        url: "/api/tidy/set".into(),
        body: serde_json::to_value(SetTag {
            albums: albums.iter().cloned().collect(),
            field: field.to_owned(),
            value: value.to_owned(),
        })
        .ok(),
    }
}

#[component]
pub(super) fn PickBar(
    w: Writes,
    picked: Picked,
    listed: Memo<Vec<TidyAlbum>>,
    every: Memo<Vec<TidyAlbum>>,
) -> impl IntoView {
    let field = RwSignal::new(SETTABLE[0]);
    let value = RwSignal::new(String::new());
    let count = Memo::new(move |_| picked.with(|p| p.as_ref().map_or(0, BTreeSet::len)));
    let shown = Memo::new(move |_| listed.with(Vec::len));
    let ready = Memo::new(move |_| count.get() > 0 && !value.with(|v| v.trim().is_empty()));
    let write = move |_| {
        let Some(albums) = picked.get_untracked() else {
            return;
        };
        let tracks = every.with_untracked(|v| {
            let mine = v.iter().filter(|a| albums.contains(&a.id));
            mine.map(|a| a.tracks).sum()
        });
        let value = value.get_untracked();
        w.ask.set(Some(ask(
            &albums,
            tracks,
            field.get_untracked(),
            value.trim(),
        )));
    };
    let pick_all = move |_| {
        let ids = listed.with_untracked(|v| v.iter().map(|a| a.id.clone()).collect());
        picked.set(Some(ids));
    };
    view! {
        <div class="ctbl-bar pick" role="group" aria-label="Change the selected albums">
            <span class="grow" role="status">
                {move || match count.get() {
                    0 => "Tick the albums to change".to_owned(),
                    n => format!("{n} selected"),
                }}
            </span>
            <Show when=move || count.get() < shown.get()>
                <button class="btn ghost" type="button" on:click=pick_all>
                    {move || format!("All {}", shown.get())}
                </button>
            </Show>
            <button class="btn ghost" type="button" on:click=move |_| picked.set(None)>
                "Cancel"
            </button>
            <Show when=move || { count.get() > 0 }>
                <div class="pick-set">
                    <select
                        class="inp"
                        aria-label="Tag to change"
                        on:change=move |e| {
                            let v = event_target_value(&e);
                            if let Some(f) = SETTABLE.iter().find(|f| **f == v) {
                                field.set(f);
                            }
                        }
                    >
                        {SETTABLE
                            .iter()
                            .map(|f| view! { <option value=*f selected=*f == field.get_untracked()>{*f}</option> })
                            .collect_view()}
                    </select>
                    <input
                        class="inp"
                        type="text"
                        autocomplete="off"
                        aria-label="New value"
                        placeholder="New value"
                        prop:value=move || value.get()
                        on:input=move |e| value.set(event_target_value(&e))
                    />
                    <Show when=move || ready.get() && w.open()>
                        <button class="btn" type="button" on:click=write>
                            {move || format!("Write to {}", plural(count.get(), "album"))}
                        </button>
                    </Show>
                </div>
            </Show>
        </div>
    }
}
