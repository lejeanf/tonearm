use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::podcasts::{KeysRequest, KeysStatus};

use crate::http;
use crate::ui::{LOADING, failed, fetch_into, loading, store};

const URL: &str = "/api/podcasts/keys";

#[component]
pub fn PodcastKeys() -> impl IntoView {
    let keys = RwSignal::new(None::<Result<KeysStatus, String>>);
    fetch_into(keys, URL);
    move || match keys.get() {
        None => loading(LOADING),
        Some(Err(e)) => failed(e),
        Some(Ok(_)) => view! {
            <KeyRow label="Key" secret=false keys=keys/>
            <KeyRow label="Secret" secret=true keys=keys/>
        }
        .into_any(),
    }
}

#[component]
fn KeyRow(
    label: &'static str,
    secret: bool,
    keys: RwSignal<Option<Result<KeysStatus, String>>>,
) -> impl IntoView {
    let st = store();
    let editing = RwSignal::new(false);
    let text = RwSignal::new(String::new());
    let is_set = move || {
        keys.with(|k| match k {
            Some(Ok(k)) => {
                if secret {
                    k.secret
                } else {
                    k.key
                }
            }
            _ => false,
        })
    };
    let save = move |value: String| {
        spawn_local(async move {
            let mut body = KeysRequest::default();
            if secret {
                body.secret = Some(value);
            } else {
                body.key = Some(value);
            }
            match http::post_for::<_, KeysStatus>(URL, &body).await {
                Ok(k) => {
                    keys.try_set(Some(Ok(k)));
                    st.flash("Saved");
                }
                Err(e) => st.flash(&e.text),
            }
        });
    };
    view! {
        <div class="setrow col">
            <span>{label}</span>
            <div class="inline">
                {move || {
                    if editing.get() {
                        view! {
                            <input
                                class="inp"
                                type="password"
                                aria-label=format!("Podcast Index {}", label.to_lowercase())
                                autocomplete="off"
                                prop:value=move || text.get()
                                on:input=move |e| text.set(event_target_value(&e))
                            />
                            <button
                                class="btn ghost"
                                type="button"
                                on:click=move |_| {
                                    let v = text.get_untracked().trim().to_owned();
                                    if !v.is_empty() {
                                        save(v);
                                    }
                                    text.set(String::new());
                                    editing.set(false);
                                }
                            >
                                "Done"
                            </button>
                        }
                            .into_any()
                    } else {
                        view! {
                            <span class="val grow">{move || if is_set() { "Set" } else { "Not set" }}</span>
                            <button class="btn ghost" type="button" on:click=move |_| editing.set(true)>
                                {move || if is_set() { "Replace" } else { "Add" }}
                            </button>
                            {move || {
                                is_set()
                                    .then(|| {
                                        view! {
                                            <button class="btn ghost" type="button" on:click=move |_| save(String::new())>
                                                "Remove"
                                            </button>
                                        }
                                    })
                            }}
                        }
                            .into_any()
                    }
                }}
            </div>
        </div>
    }
}
