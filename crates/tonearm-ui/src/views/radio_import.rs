//! Settings › Radios › Import: pick myMPD's `webradio_favorites.mpack` (or `.m3u` / `.pls`
//! playlists), look at what the server found, tick the stations and import them.
//!
//! The server does all the reading and checking (`POST /api/radio/import/mympd` answers with
//! a preview, `POST /api/radio/import/commit` saves the ticked ones); this view only shows it.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::{ImportCommit, ImportPreview, ImportProblem, ImportResult, StationDraft};
use wasm_bindgen::{JsCast, JsValue};
use wasm_bindgen_futures::JsFuture;
use web_sys::{File, HtmlInputElement, RequestInit, Response};

use crate::route::Route;
use crate::ui::{Ic, Sheet, store};

/// One station of a file, with its tick.
#[derive(Clone)]
struct Entry {
    station: StationDraft,
    /// Already a favourite (or repeated in the file): shown, not importable.
    duplicate: bool,
    ticked: RwSignal<bool>,
}

/// What one chosen file held.
#[derive(Clone)]
struct Found {
    file: String,
    format: String,
    entries: Vec<Entry>,
    problems: Vec<ImportProblem>,
}

impl Found {
    fn new(file: String, p: ImportPreview) -> Self {
        Self {
            file,
            format: p.format,
            entries: p
                .items
                .into_iter()
                .map(|i| Entry {
                    ticked: RwSignal::new(!i.duplicate),
                    duplicate: i.duplicate,
                    station: i.station,
                })
                .collect(),
            problems: p.problems,
        }
    }
}

/// The server's answer as text, or a plain description of what went wrong.
async fn fetch_text(url: &str, init: &RequestInit) -> Result<String, String> {
    let window = web_sys::window().ok_or("no window")?;
    let resp = JsFuture::from(window.fetch_with_str_and_init(url, init))
        .await
        .map_err(|_| "Tonearm could not be reached".to_owned())?
        .dyn_into::<Response>()
        .map_err(|_| "unexpected answer".to_owned())?;
    let text = JsFuture::from(resp.text().map_err(|_| "unreadable answer".to_owned())?)
        .await
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    if resp.ok() {
        Ok(text)
    } else {
        let text = text.trim();
        Err(if text.is_empty() {
            format!("the server answered {}", resp.status())
        } else {
            text.chars().take(300).collect()
        })
    }
}

async fn upload(file: &File) -> Result<ImportPreview, String> {
    let name = js_sys::encode_uri_component(&file.name())
        .as_string()
        .unwrap_or_default();
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_body(file.as_ref());
    let text = fetch_text(&format!("/api/radio/import/mympd?name={name}"), &init).await?;
    serde_json::from_str(&text).map_err(|_| "unexpected answer from the server".to_owned())
}

async fn commit(stations: Vec<StationDraft>) -> Result<ImportResult, String> {
    let body = serde_json::to_string(&ImportCommit { stations }).map_err(|e| e.to_string())?;
    let headers = js_sys::Object::new();
    let _ = js_sys::Reflect::set(
        &headers,
        &JsValue::from_str("Content-Type"),
        &JsValue::from_str("application/json"),
    );
    let init = RequestInit::new();
    init.set_method("POST");
    init.set_headers(&headers);
    init.set_body(&JsValue::from_str(&body));
    let text = fetch_text("/api/radio/import/commit", &init).await?;
    serde_json::from_str(&text).map_err(|_| "unexpected answer from the server".to_owned())
}

fn meta(s: &StationDraft) -> String {
    let quality = if s.bitrate > 0 {
        format!("{} {} kbps", s.codec, s.bitrate)
    } else {
        s.codec.clone()
    };
    [
        s.tags
            .iter()
            .take(3)
            .cloned()
            .collect::<Vec<_>>()
            .join(", "),
        s.country.clone(),
        quality,
    ]
    .into_iter()
    .map(|p| p.trim().to_owned())
    .filter(|p| !p.is_empty())
    .collect::<Vec<_>>()
    .join(" \u{b7} ")
}

fn kind(format: &str) -> &'static str {
    match format {
        "mympd" => "myMPD favourites",
        "pls" => "PLS playlist",
        _ => "M3U playlist",
    }
}

fn plural(n: usize) -> String {
    if n == 1 {
        "1 station".to_owned()
    } else {
        format!("{n} stations")
    }
}

/// The Import group's content: the file button, the help text, and the preview sheet.
#[component]
pub fn RadioImport() -> impl IntoView {
    let st = store();
    let open = RwSignal::new(false);
    let busy = RwSignal::new(false);
    let note = RwSignal::new(None::<(bool, String)>);
    let found = RwSignal::new(Vec::<Found>::new());
    // An error inside the sheet (the commit failed); the sheet stays open.
    let sheet_error = RwSignal::new(None::<String>);

    let on_pick = move |e: leptos::ev::Event| {
        let input = event_target::<HtmlInputElement>(&e);
        let files: Vec<File> = input
            .files()
            .map(|l| (0..l.length()).filter_map(|i| l.item(i)).collect())
            .unwrap_or_default();
        // So that choosing the same file again fires another change.
        input.set_value("");
        if files.is_empty() {
            return;
        }
        busy.set(true);
        note.set(None);
        sheet_error.set(None);
        spawn_local(async move {
            let mut all = Vec::new();
            let mut errors = Vec::new();
            for f in files {
                match upload(&f).await {
                    Ok(p) => all.push(Found::new(f.name(), p)),
                    Err(e) => errors.push(format!("{}: {e}", f.name())),
                }
            }
            busy.set(false);
            if !errors.is_empty() {
                note.set(Some((true, errors.join(" "))));
            }
            if all.is_empty() {
                return;
            }
            found.set(all);
            open.set(true);
        });
    };

    let ticked = move || {
        found.with(|f| {
            f.iter()
                .flat_map(|x| &x.entries)
                .filter(|e| !e.duplicate && e.ticked.get())
                .count()
        })
    };
    let do_import = move |_| {
        let chosen: Vec<StationDraft> = found.with_untracked(|f| {
            f.iter()
                .flat_map(|x| &x.entries)
                .filter(|e| !e.duplicate && e.ticked.get_untracked())
                .map(|e| e.station.clone())
                .collect()
        });
        if chosen.is_empty() {
            return;
        }
        busy.set(true);
        sheet_error.set(None);
        spawn_local(async move {
            let result = commit(chosen).await;
            busy.set(false);
            match result {
                Ok(r) => {
                    open.set(false);
                    let mut msg = format!("{} imported", plural(r.added as usize));
                    if r.skipped > 0 {
                        msg.push_str(&format!(", {} already there", r.skipped));
                    }
                    if !r.problems.is_empty() {
                        msg.push_str(&format!(", {} refused", r.problems.len()));
                    }
                    msg.push('.');
                    note.set(Some((false, msg.clone())));
                    st.tell(&msg);
                }
                Err(e) => sheet_error.set(Some(e)),
            }
        });
    };

    view! {
        <div class="setrow">
            <span class="grow">
                "Stations from myMPD"
                <small>"A favourites file, or an .m3u / .pls playlist"</small>
            </span>
            <label class="btn ghost filebtn">
                <Ic n="upload"/>
                {move || if busy.get() { "Reading\u{2026}" } else { "Choose files" }}
                <input
                    type="file"
                    multiple
                    accept=".mpack,.m3u,.m3u8,.pls"
                    disabled=move || busy.get()
                    on:change=on_pick
                />
            </label>
        </div>
        {move || {
            note.get()
                .map(|(bad, m)| {
                    if bad {
                        view! { <p class="setrow err-msg" role="alert">{m}</p> }.into_any()
                    } else {
                        view! {
                            <p class="setrow ok-msg" role="status">
                                <Ic n="check"/>
                                {m}
                                " "
                                <a class="link" href=Route::Radios.href()>"Open Favourites"</a>
                            </p>
                        }
                            .into_any()
                    }
                })
        }}
        <div class="setrow col">
            <p class="muted">
                "myMPD keeps your web radio favourites in a file called "
                <code>"webradio_favorites.mpack"</code>
                ". On most installs it is in "
                <code>"/var/lib/mympd/tags/"</code>
                " (find it with "
                <code>"find / -name webradio_favorites.mpack"</code>
                "); copy it to this device and choose it above. Stations you saved as playlists live in MPD\u{2019}s playlist folder, often "
                <code>"/var/lib/mpd/playlists/"</code>
                "."
            </p>
            <p class="muted">
                "You see what was found first, and nothing is saved until you press Import. On a server without a screen: "
                <code>"tonearm import-mympd <file>"</code>
                "."
            </p>
        </div>
        <Sheet open=open title="Import stations">
            {move || {
                let files = found.get();
                view! {
                    <div class="stack">
                        {files
                            .into_iter()
                            .map(|f| {
                                let n = f.entries.len();
                                view! {
                                    <h3 class="gh">{f.file.clone()} " \u{b7} " {kind(&f.format)} " \u{b7} " {plural(n)}</h3>
                                    <ul class="group plain">
                                        {f
                                            .entries
                                            .into_iter()
                                            .map(|e| {
                                                let line = if e.duplicate {
                                                    "Already in your favourites".to_owned()
                                                } else {
                                                    meta(&e.station)
                                                };
                                                let ticked = e.ticked;
                                                let name = e.station.name.clone();
                                                view! {
                                                    <li>
                                                        <label class="setrow pick">
                                                            <input
                                                                type="checkbox"
                                                                disabled=e.duplicate
                                                                prop:checked=move || ticked.get() && !e.duplicate
                                                                on:change=move |ev| ticked.set(event_target_checked(&ev))
                                                            />
                                                            <span class="grow">{name}<small>{line}</small></span>
                                                        </label>
                                                    </li>
                                                }
                                            })
                                            .collect_view()}
                                    </ul>
                                    {(!f.problems.is_empty())
                                        .then(|| {
                                            view! {
                                                <p class="muted">"Not importable:"</p>
                                                <ul class="plain probs">
                                                    {f
                                                        .problems
                                                        .into_iter()
                                                        .map(|p| {
                                                            view! { <li class="muted">{p.label} ": " {p.reason}</li> }
                                                        })
                                                        .collect_view()}
                                                </ul>
                                            }
                                        })}
                                    {(n == 0).then(|| view! { <p class="muted">"No importable station in this file."</p> })}
                                }
                            })
                            .collect_view()}
                        {move || sheet_error.get().map(|m| view! { <p class="err-msg" role="alert">{m}</p> })}
                        <button
                            class="btn"
                            type="button"
                            disabled=move || busy.get() || ticked() == 0
                            on:click=do_import
                        >
                            {move || {
                                let n = ticked();
                                if n == 0 { "Nothing to import".to_owned() } else { format!("Import {}", plural(n)) }
                            }}
                        </button>
                        <button class="btn ghost" type="button" on:click=move |_| open.set(false)>
                            "Cancel"
                        </button>
                    </div>
                }
            }}
        </Sheet>
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::ImportItem;

    fn draft(name: &str) -> StationDraft {
        StationDraft {
            name: name.into(),
            streams: vec![format!("https://stream.example.com/{name}")],
            ..StationDraft::default()
        }
    }

    #[test]
    fn new_stations_start_ticked_and_known_ones_do_not() {
        let found = Found::new(
            "a.mpack".into(),
            ImportPreview {
                format: "mympd".into(),
                items: vec![
                    ImportItem {
                        station: draft("new"),
                        duplicate: false,
                    },
                    ImportItem {
                        station: draft("old"),
                        duplicate: true,
                    },
                ],
                problems: vec![],
            },
        );
        let ticks: Vec<bool> = found
            .entries
            .iter()
            .map(|e| e.ticked.get_untracked())
            .collect();
        assert_eq!(ticks, [true, false]);
    }

    #[test]
    fn counts_and_meta_read_well() {
        assert_eq!(plural(1), "1 station");
        assert_eq!(plural(13), "13 stations");
        assert_eq!(kind("mympd"), "myMPD favourites");
        assert_eq!(kind("pls"), "PLS playlist");
        let mut s = draft("x");
        s.tags = vec!["Jazz".into(), "Live".into()];
        s.country = "France".into();
        s.codec = "AAC".into();
        s.bitrate = 192;
        assert_eq!(meta(&s), "Jazz, Live \u{b7} France \u{b7} AAC 192 kbps");
        assert_eq!(meta(&draft("y")), "");
    }
}
