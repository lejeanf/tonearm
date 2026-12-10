//! The music folder (Settings > Library) and the audio output (Settings > Playback): asked of
//! the server, applied by its root helper, then watched until it answers.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::host::{
    Accepted, FolderRequest, HostInfo, Job, JobState, Output, OutputKind, folder_path,
};
use wasm_bindgen_futures::JsFuture;

use super::settings::Group;
use crate::http;
use crate::ui::{Choice, Info, store};

/// Two minutes: the helper restarts the services, so the server is away for a while.
const POLLS: u32 = 240;
const POLL_MS: i32 = 500;

async fn pause() {
    let promise = js_sys::Promise::new(&mut |resolve, _| {
        if let Some(w) = web_sys::window() {
            let _ = w.set_timeout_with_callback_and_timeout_and_arguments_0(&resolve, POLL_MS);
        }
    });
    let _ = JsFuture::from(promise).await;
}

/// Posts, then waits for the job to finish; the server not answering meanwhile is expected.
async fn run<B: serde::Serialize>(url: &str, body: &B) -> Result<(Job, HostInfo), String> {
    let accepted: Accepted = http::post_for(url, body).await?;
    for _ in 0..POLLS {
        pause().await;
        let Ok(info) = http::get::<HostInfo>("/api/host").await else {
            continue;
        };
        if let Some(job) = info.job.clone()
            && job.id == accepted.id
            && job.state != JobState::Running
        {
            return Ok((job, info));
        }
    }
    Err("No answer from the server yet: reload the page to see where it stands".to_owned())
}

#[derive(Clone)]
struct Outcome {
    ok: bool,
    message: String,
    notes: Vec<String>,
}

impl Outcome {
    fn failed(message: String) -> Self {
        Self {
            ok: false,
            message,
            notes: Vec::new(),
        }
    }

    fn of(job: Job) -> Self {
        let done = job.state == JobState::Done;
        match job.report {
            Some(r) => Self {
                ok: done && r.readable && r.audio_files > 0,
                message: job.message,
                notes: r.notes,
            },
            None => Self {
                ok: done,
                message: job.message,
                notes: Vec::new(),
            },
        }
    }
}

#[component]
fn Answer(
    busy: RwSignal<Option<&'static str>>,
    outcome: RwSignal<Option<Outcome>>,
) -> impl IntoView {
    view! {
        <div role="status">
            {move || {
                if let Some(doing) = busy.get() {
                    return Some(view! { <p class="note">{doing}</p> }.into_any());
                }
                outcome
                    .get()
                    .map(|o| {
                        view! {
                            <p class=if o.ok { "ok-msg note" } else { "err-msg note" }>{o.message}</p>
                            {o
                                .notes
                                .into_iter()
                                .map(|n| view! { <p class="note">{n}</p> })
                                .collect_view()}
                        }
                            .into_any()
                    })
            }}
        </div>
    }
}

/// The rows of the "Music folder" group.
#[component]
pub fn MusicFolder() -> impl IntoView {
    let st = store();
    let info = RwSignal::new(None::<HostInfo>);
    let draft = RwSignal::new(String::new());
    let busy = RwSignal::new(None::<&'static str>);
    let outcome = RwSignal::new(None::<Outcome>);
    let confirming = RwSignal::new(false);
    spawn_local(async move {
        match http::get::<HostInfo>("/api/host").await {
            Ok(i) => {
                if draft.try_with_untracked(String::is_empty) == Some(true) {
                    draft.try_set(i.folder.clone());
                }
                info.try_set(Some(i));
            }
            Err(e) => {
                outcome.try_set(Some(Outcome::failed(e.into())));
            }
        }
    });
    let current = move || info.with(|i| i.as_ref().map(|i| i.folder.clone()));
    let helper = move || info.with(|i| i.as_ref().is_some_and(|i| i.helper));
    let changed = move || {
        current().is_some_and(|c| folder_path(&draft.get()).ok().as_deref() != Some(c.as_str()))
    };
    let ask = move |url: &'static str, doing: &'static str| {
        confirming.set(false);
        let path = match folder_path(&draft.get_untracked()) {
            Ok(p) => p,
            Err(e) => {
                outcome.set(Some(Outcome::failed(e.to_owned())));
                return;
            }
        };
        draft.set(path.clone());
        busy.set(Some(doing));
        outcome.set(None);
        spawn_local(async move {
            let r = run(url, &FolderRequest { path }).await;
            if busy.try_set(None).is_some() {
                return;
            }
            match r {
                Ok((job, i)) => {
                    outcome.try_set(Some(Outcome::of(job)));
                    info.try_set(Some(i));
                }
                Err(e) => {
                    outcome.try_set(Some(Outcome::failed(e)));
                }
            }
        });
    };
    view! {
        <label class="setrow col">
            <span>"Folder path"</span>
            <input
                class="inp"
                autocomplete="off"
                autocapitalize="off"
                spellcheck="false"
                prop:value=move || draft.get()
                on:input=move |e| {
                    draft.set(event_target_value(&e));
                    outcome.set(None);
                    confirming.set(false);
                }
            />
        </label>
        <div class="setrow">
            <button
                class="btn ghost sm"
                type="button"
                disabled=move || busy.get().is_some() || draft.get().trim().is_empty()
                on:click=move |_| ask("/api/host/test", "Testing\u{2026}")
            >
                "Test"
            </button>
            <button
                class="btn sm"
                type="button"
                disabled=move || busy.get().is_some() || !helper() || !changed()
                on:click=move |_| confirming.set(true)
            >
                "Save"
            </button>
        </div>
        <Answer busy=busy outcome=outcome/>
        <Show when=move || confirming.get()>
            <div class="setrow col">
                <p>
                    "Change the music folder? Tonearm restarts and rescans; playlists that point to files missing from the new folder will show them as missing."
                </p>
                <button
                    class="btn"
                    type="button"
                    on:click=move |_| {
                        st.flash("Changing the music folder");
                        ask("/api/host/folder", "Saving, then restarting\u{2026}");
                    }
                >
                    "Change folder"
                </button>
                <button class="btn ghost" type="button" on:click=move |_| confirming.set(false)>
                    "Cancel"
                </button>
            </div>
        </Show>
        <Show when=move || info.with(|i| i.as_ref().is_some_and(|i| !i.helper))>
            <p class="note">
                "Saving from here needs the server's helper: run the installer on the server once with --upgrade."
            </p>
        </Show>
    }
}

const KINDS: [OutputKind; 3] = [OutputKind::Alsa, OutputKind::Httpd, OutputKind::Null];

#[component]
pub fn AudioOutput() -> impl IntoView {
    let info = RwSignal::new(None::<HostInfo>);
    let mpd_names = RwSignal::new(String::new());
    let kind = RwSignal::new(0usize);
    let device = RwSignal::new(String::new());
    let phones = RwSignal::new(String::new());
    let port = RwSignal::new(String::new());
    let busy = RwSignal::new(None::<&'static str>);
    let outcome = RwSignal::new(None::<Outcome>);
    let show = move |i: HostInfo| {
        if let Some(o) = &i.output {
            kind.try_set(KINDS.iter().position(|k| *k == o.kind).unwrap_or(0));
            let first = || i.devices.first().map(|d| d.id.clone()).unwrap_or_default();
            device.try_set(if o.device.is_empty() {
                first()
            } else {
                o.device.clone()
            });
            phones.try_set(o.headphones.clone());
            port.try_set(if o.port == 0 {
                "8000".to_owned()
            } else {
                o.port.to_string()
            });
        }
        info.try_set(Some(i));
    };
    spawn_local(async move {
        if let Ok(names) = http::get::<Vec<String>>("/api/outputs").await {
            mpd_names.try_set(names.join(", "));
        }
        if let Ok(i) = http::get::<HostInfo>("/api/host").await {
            show(i);
        }
    });
    let conn = expect_context::<crate::ws::Conn>();
    let cuemix = Memo::new(move |_| conn.room.with(|r| r.configured));
    let editable = Memo::new(move |_| {
        info.with(|i| {
            i.as_ref()
                .is_some_and(|i| i.helper && i.bundled_mpd && i.output.is_some())
        })
    });
    let chosen = move || {
        let kind = KINDS[kind.get().min(2)];
        Output {
            kind,
            device: device.get(),
            port: port.get().trim().parse().unwrap_or_default(),
            headphones: phones.get(),
        }
        .checked()
    };
    let changed = move || {
        chosen()
            .ok()
            .is_some_and(|c| info.with(|i| i.as_ref().and_then(|i| i.output.as_ref()) != Some(&c)))
    };
    let finish = move |r: Result<(Job, HostInfo), String>| {
        busy.try_set(None);
        match r {
            Ok((job, i)) => {
                outcome.try_set((!job.message.is_empty()).then(|| Outcome::of(job)));
                show(i);
            }
            Err(e) => {
                outcome.try_set(Some(Outcome::failed(e)));
            }
        }
    };
    let apply = move |_| {
        let output = match chosen() {
            Ok(o) => o,
            Err(e) => {
                outcome.set(Some(Outcome::failed(e.to_owned())));
                return;
            }
        };
        busy.set(Some("Restarting the player\u{2026}"));
        spawn_local(async move { finish(run("/api/host/output", &output).await) });
    };
    let rescan_cards = move |_| {
        busy.set(Some("Looking for sound cards\u{2026}"));
        spawn_local(async move { finish(run("/api/host/refresh", &()).await) });
    };
    view! {
        <Show
            when=move || editable.get()
            fallback=move || {
                view! {
                    <Group title="Audio output">
                        <Info label="MPD output" value=mpd_names/>
                    </Group>
                    <p class="muted pad">"The output is set on the server and shown here for reference."</p>
                }
            }
        >
            <Group title="Audio output">
                <Choice label="Play on" options=&["Sound card", "Stream", "Nothing"] value=kind quiet=true/>
                <Show when=move || kind.get() == 0>
                    <label class="setrow">
                        <span class="grow">"Device"</span>
                        <select class="inp" on:change=move |e| device.set(event_target_value(&e))>
                            {move || {
                                let mut devices = info
                                    .with(|i| i.as_ref().map(|i| i.devices.clone()))
                                    .unwrap_or_default();
                                let now = device.get();
                                if !now.is_empty() && !devices.iter().any(|d| d.id == now) {
                                    devices
                                        .push(tonearm_proto::host::Device {
                                            id: now.clone(),
                                            name: "set on the server".to_owned(),
                                            volume: false,
                                        });
                                }
                                devices
                                    .into_iter()
                                    .map(|d| {
                                        let selected = d.id == now;
                                        view! {
                                            <option value=d.id.clone() selected=selected>
                                                {format!("{} ({})", d.name, d.id)}
                                            </option>
                                        }
                                    })
                                    .collect_view()
                            }}
                        </select>
                    </label>
                    <Show when=move || !cuemix.get()>
                        <label class="setrow">
                            <span class="grow">
                                "Headphones card"
                                <small>"A second sound card that plays too, with its own volume"</small>
                            </span>
                            <select
                                class="inp"
                                aria-label="Headphones card"
                                on:change=move |e| phones.set(event_target_value(&e))
                            >
                                <option value="" selected=move || phones.get().is_empty()>
                                    "None"
                                </option>
                                {move || {
                                    let main = device.get();
                                    let now = phones.get();
                                    info.with(|i| i.as_ref().map(|i| i.devices.clone()))
                                        .unwrap_or_default()
                                        .into_iter()
                                        .filter(|d| d.volume && d.id != main)
                                        .map(|d| {
                                            let selected = d.id == now;
                                            view! {
                                                <option value=d.id.clone() selected=selected>
                                                    {format!("{} ({})", d.name, d.id)}
                                                </option>
                                            }
                                        })
                                        .collect_view()
                                }}
                            </select>
                        </label>
                    </Show>
                    <div class="setrow">
                        <button
                            class="btn ghost sm"
                            type="button"
                            disabled=move || busy.get().is_some()
                            on:click=rescan_cards
                        >
                            "Look for sound cards"
                        </button>
                    </div>
                </Show>
                <Show when=move || kind.get() == 1>
                    <label class="setrow">
                        <span class="grow">"Port"<small>"Listen at this server's address and port"</small></span>
                        <input
                            class="inp num"
                            inputmode="numeric"
                            prop:value=move || port.get()
                            on:input=move |e| port.set(event_target_value(&e))
                        />
                    </label>
                </Show>
                <div class="setrow">
                    <button
                        class="btn sm"
                        type="button"
                        disabled=move || busy.get().is_some() || !changed()
                        on:click=apply
                    >
                        "Apply"
                    </button>
                </div>
                <Answer busy=busy outcome=outcome/>
            </Group>
            <p class="muted pad">"Applying restarts the player; the queue comes back paused."</p>
        </Show>
    }
}
