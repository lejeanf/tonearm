use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::library::ListStatus;
use tonearm_proto::tidy::{grouped, plural};

use super::settings::Group;
use crate::http;
use crate::ui::store;

const LOOKS: u32 = 20;

fn when(ms: u64) -> String {
    js_sys::Date::new(&wasm_bindgen::JsValue::from_f64(ms as f64))
        .to_locale_string("default", &wasm_bindgen::JsValue::UNDEFINED)
        .into()
}

pub fn saved_line(s: &ListStatus) -> String {
    match s.written_ms {
        Some(ms) => format!("{} \u{b7} {}", when(ms), plural(s.albums, "album")),
        None => "Not saved yet".to_owned(),
    }
}

pub fn shrunk_line(s: &ListStatus) -> Option<String> {
    s.shrunk_from.map(|before| {
        format!(
            "The list went from {} albums to {}. It was saved; the lists before it are kept.",
            grouped(before),
            grouped(s.albums)
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shrink_names_both_counts_and_nothing_is_said_without_one() {
        let mut s = ListStatus {
            albums: 4200,
            ..ListStatus::default()
        };
        assert_eq!(shrunk_line(&s), None);
        s.shrunk_from = Some(12_345);
        assert_eq!(
            shrunk_line(&s).as_deref(),
            Some(
                "The list went from 12,345 albums to 4,200. It was saved; the lists before it are kept."
            )
        );
    }
}

#[component]
pub fn LibraryList() -> impl IntoView {
    let st = store();
    let status = RwSignal::new(None::<ListStatus>);
    let busy = RwSignal::new(false);
    spawn_local(async move {
        if let Ok(s) = http::get::<ListStatus>("/api/library-list").await {
            status.try_set(Some(s));
        }
    });
    let read = move |f: fn(&ListStatus) -> String| {
        Signal::derive(move || status.with(|s| s.as_ref().map(f).unwrap_or_default()))
    };
    let named = move |f: fn(&ListStatus) -> Option<String>, without: &'static str| {
        Signal::derive(move || {
            status
                .with(|s| s.as_ref().and_then(f))
                .unwrap_or_else(|| without.to_owned())
        })
    };
    let folder = named(
        |s| s.folder.clone(),
        "Not set: kept beside Tonearm's own files only",
    );
    let file = named(|s| s.file.clone(), "None yet");
    let save = move |_| {
        busy.set(true);
        spawn_local(async move {
            let before = status.try_get_untracked().flatten();
            if let Err(e) = http::post_empty("/api/library-list/save").await {
                st.tell(&e.text);
                busy.try_set(false);
                return;
            }
            for _ in 0..LOOKS {
                super::host::pause().await;
                let Ok(now) = http::get::<ListStatus>("/api/library-list").await else {
                    continue;
                };
                let done = Some(&now) != before.as_ref() || now.problem.is_some();
                status.try_set(Some(now));
                if done {
                    break;
                }
            }
            busy.try_set(false);
            st.flash("Library list checked");
        });
    };
    view! {
        <Group title="Library list">
            <p class="note">
                "A list of every album with its MusicBrainz ids, enough to request the library again if the music disk is lost. Saved after the library changes, one dated file per change."
            </p>
            <div class="setrow">
                <span class="grow">"Folder"<small class="path">{folder}</small></span>
            </div>
            <div class="setrow">
                <span class="grow">"Latest file"<small class="path">{file}</small></span>
            </div>
            <div class="setrow">
                <span class="grow">
                    "Last saved"
                    <small role="status">{read(saved_line)}</small>
                </span>
                <button class="btn ghost sm" type="button" disabled=busy on:click=save>
                    {move || if busy.get() { "Saving\u{2026}" } else { "Save now" }}
                </button>
            </div>
            {move || {
                status
                    .with(|s| s.as_ref().and_then(|s| s.problem.clone()))
                    .map(|p| view! { <p class="err-msg note" role="alert">{p}</p> })
            }}
            {move || {
                status
                    .with(|s| s.as_ref().and_then(shrunk_line))
                    .map(|w| view! { <p class="note" role="status">{w}</p> })
            }}
        </Group>
    }
}
