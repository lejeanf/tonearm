use std::collections::BTreeMap;

use crate::ui::{LOADING, failed, loading};
use leptos::prelude::*;
use leptos::task::spawn_local;
use serde_json::json;
use tonearm_proto::lidarr::valid_mbid;
use tonearm_proto::tidy::{
    BulkAction, BulkLookup, Link, LinkArtists, Lookup, Namesake, Unlinked, UnlinkedArtists,
};

use super::confirm::Ask;
use super::job_card::StopSearch;
use super::tidy::{POLL, Writes, plural};
use super::tidy_queue::queue;
use crate::http;
use crate::ui::{Ic, bump, store};

const PAGE: usize = 50;

fn id_in(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_hexdigit() || c == '-'))
        .find(|part| valid_mbid(part))
        .map(str::to_ascii_lowercase)
}

fn sub(a: &Unlinked) -> String {
    let albums = plural(a.albums.len(), "album");
    let found = match (a.lookup, a.found.len()) {
        (Lookup::Not, _) => "not looked up yet".to_owned(),
        (_, 0) => "not found by name".to_owned(),
        (_, 1) => "1 artist with this name".to_owned(),
        (_, n) => format!("{n} artists with this name"),
    };
    format!("{albums} \u{b7} {found}")
}

fn certain(v: &[Unlinked]) -> Vec<Link> {
    v.iter()
        .filter(|a| a.lookup == Lookup::Confident)
        .filter_map(|a| {
            Some(Link {
                key: a.key.clone(),
                id: a.found.first()?.id.clone(),
            })
        })
        .collect()
}

fn choice(n: &Namesake) -> (String, String) {
    let has = match n.albums.len() {
        0 => "none of your albums found".to_owned(),
        _ => format!("has {}", n.albums.join(", ")),
    };
    let about = match n.about.is_empty() {
        true => has,
        false => format!("{} \u{b7} {has}", n.about),
    };
    (n.name.clone(), about)
}

fn diff(new: impl IntoView + 'static) -> impl IntoView {
    view! {
        <dl class="lk-diff">
            <dt>"Before"</dt>
            <dd>"no MusicBrainz id"</dd>
            <dt>"After"</dt>
            <dd class="new">{new}</dd>
        </dl>
    }
}

fn linked(n: &Namesake) -> impl IntoView + use<> {
    let (name, about) = choice(n);
    let page = format!("https://musicbrainz.org/artist/{}", n.id);
    view! {
        <a class="link" href=page target="_blank" rel="noopener noreferrer">{name}</a>
        {format!(" \u{b7} {about}")}
    }
}

fn sure_row(a: Unlinked) -> impl IntoView {
    let found = a.found.first().map(|n| diff(linked(n)));
    view! {
        <li>
            {a.name}
            {found}
        </li>
    }
}

type Failures = RwSignal<BTreeMap<String, String>>;

#[derive(Clone, Copy)]
struct List {
    w: Writes,
    open: RwSignal<Option<String>>,
    rest: Memo<Vec<Unlinked>>,
    sent: RwSignal<Vec<String>>,
    failures: Failures,
}

impl List {
    fn next(self, key: &str) {
        let next = self.rest.with_untracked(|v| {
            let at = v.iter().position(|a| a.key == key)?;
            v.get(at + 1).map(|a| a.key.clone())
        });
        self.open.set(next);
    }

    fn write(self, key: String, id: String) {
        self.next(&key);
        self.failures.update(|f| {
            f.remove(&key);
        });
        self.sent.update(|s| s.push(key.clone()));
        let body = json!(LinkArtists {
            artists: vec![Link {
                key: key.clone(),
                id
            }],
        });
        queue(
            self.w,
            "/api/tidy/artists/link".to_owned(),
            body,
            move |how| {
                if let Err(why) = how {
                    self.sent.try_update(|s| s.retain(|k| *k != key));
                    self.failures.try_update(|f| f.insert(key, why));
                }
            },
        );
    }
}

fn artist(list: List, a: Unlinked) -> impl IntoView {
    let key = StoredValue::new(a.key.clone());
    let open = Memo::new(move |_| key.with_value(|k| list.open.with(|o| o.as_ref() == Some(k))));
    let toggle = move |_| {
        let next = (!open.get_untracked()).then(|| key.get_value());
        list.open.set(next);
    };
    let picked = RwSignal::new(
        a.found
            .first()
            .filter(|n| !n.albums.is_empty())
            .map(|n| n.id.clone()),
    );
    let typed = RwSignal::new(String::new());
    let ready = Memo::new(move |_| {
        let own = typed.with(|t| id_in(t));
        own.or_else(|| picked.get()).filter(|_| list.w.writable())
    });
    let why = move || key.with_value(|k| list.failures.with(|f| f.get(k).cloned()));
    let line = sub(&a);
    let albums = a.albums.join(", ");
    let found = StoredValue::new(a.found);
    let name = StoredValue::new(a.name);
    let group = StoredValue::new(format!("artist-{}", a.key));
    let search = StoredValue::new(format!(
        "https://musicbrainz.org/search?type=artist&query={}",
        http::seg(&name.get_value())
    ));
    view! {
        <li class:open=move || open.get()>
            <div class="ctr">
                <button class="c-main" type="button" aria-expanded=move || open.get().to_string() on:click=toggle>
                    <span>{name.get_value()}</span>
                    <small>{line}</small>
                </button>
                <span class="c-tog" aria-hidden="true"><Ic n="chevron-right"/></span>
            </div>
            {move || why().map(|w| failed(format!("Not written: {w}")))}
            <Show when=move || open.get()>
                <div class="c-more">
                    <p class="c-note">{format!("Your albums: {albums}")}</p>
                    <fieldset>
                        <legend class="sr">"Which artist"</legend>
                        {found
                            .get_value()
                            .into_iter()
                            .map(|n| {
                                let (called, about) = choice(&n);
                                let id = StoredValue::new(n.id.clone());
                                let page = format!("https://musicbrainz.org/artist/{}", n.id);
                                let label = format!("See {called} on MusicBrainz");
                                view! {
                                    <div class="lk-one">
                                        <label>
                                            <input
                                                type="radio"
                                                name=group.get_value()
                                                prop:checked=move || picked.with(|p| p.as_ref() == Some(&id.get_value()))
                                                on:change=move |_| {
                                                    typed.set(String::new());
                                                    picked.set(Some(id.get_value()));
                                                }
                                            />
                                            <span>{called}<small>{about}</small></span>
                                        </label>
                                        <a class="link" href=page target="_blank" rel="noopener noreferrer" aria-label=label>
                                            "See"
                                        </a>
                                    </div>
                                }
                            })
                            .collect_view()}
                    </fieldset>
                    <div class="lk-own">
                        <input
                            class="inp"
                            type="text"
                            autocomplete="off"
                            aria-label="MusicBrainz link of the artist"
                            placeholder="Or paste a MusicBrainz artist link"
                            prop:value=move || typed.get()
                            on:input=move |e| typed.set(event_target_value(&e))
                        />
                        <a class="link" href=search.get_value() target="_blank" rel="noopener noreferrer">"Search"</a>
                    </div>
                    {move || ready.get().map(|id| {
                        let known = found.with_value(|all| {
                            all.iter().find(|n| n.id == id).map(|n| {
                                match n.about.is_empty() {
                                    true => n.name.clone(),
                                    false => format!("{} \u{b7} {}", n.name, n.about),
                                }
                            })
                        });
                        diff(known.unwrap_or(id))
                    })}
                    <div class="btns lk-acts">
                        <button class="btn ghost" type="button" on:click=move |_| key.with_value(|k| list.next(k))>
                            "Skip"
                        </button>
                        {move || {
                            ready
                                .get()
                                .map(|id| {
                                    let id = StoredValue::new(id);
                                    view! {
                                        <button class="btn" type="button" on:click=move |_| list.write(key.get_value(), id.get_value())>
                                            "Link and next"
                                        </button>
                                    }
                                })
                        }}
                    </div>
                </div>
            </Show>
        </li>
    }
}

#[component]
pub(super) fn LinkList(w: Writes) -> impl IntoView {
    let st = store();
    let data = RwSignal::new(None::<Result<UnlinkedArtists, String>>);
    let tick = RwSignal::new(0u32);
    let shown = RwSignal::new(PAGE);
    Effect::new(move |_| {
        tick.get();
        w.rev.get();
        spawn_local(async move {
            let r = http::get::<UnlinkedArtists>("/api/tidy/artists").await;
            let busy = matches!(&r, Ok(o) if o.job.running);
            data.try_set(Some(r.map_err(String::from)));
            if busy {
                set_timeout(move || bump(tick), POLL);
            }
        });
    });
    let job = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => o.job.clone(),
            _ => Default::default(),
        })
    });
    let online = Memo::new(move |_| data.with(|d| matches!(d, Some(Ok(o)) if o.online)));
    let sent = RwSignal::new(Vec::<String>::new());
    let artists = Memo::new(move |_| {
        data.with(|d| match d {
            Some(Ok(o)) => o.artists.clone(),
            _ => Vec::new(),
        })
    });
    let rest = Memo::new(move |_| {
        let sent = sent.get();
        artists.with(|v| {
            v.iter()
                .filter(|a| a.lookup != Lookup::Confident && !sent.contains(&a.key))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let sure = Memo::new(move |_| artists.with(|v| certain(v)));
    let todo =
        Memo::new(move |_| artists.with(|v| v.iter().filter(|a| a.lookup == Lookup::Not).count()));
    let list = List {
        w,
        open: RwSignal::new(None),
        rest,
        sent,
        failures: RwSignal::new(BTreeMap::new()),
    };
    let look_up = move |action: BulkAction| {
        spawn_local(async move {
            let r = http::post("/api/tidy/artists/lookup", &BulkLookup { action }).await;
            if let Err(e) = r {
                st.flash(&e.text);
            }
            bump(tick);
        });
    };
    let link_all = move |_| {
        let artists = sure.get_untracked();
        w.ask.set(Some(Ask {
            text: format!(
                "Write the MusicBrainz id of {} into all their albums? It can be undone.",
                plural(artists.len(), "artist")
            ),
            button: "Write tags",
            url: "/api/tidy/artists/link".into(),
            body: serde_json::to_value(LinkArtists { artists }).ok(),
        }));
    };
    let head = move || {
        let n = artists.with(Vec::len) - sent.with(Vec::len).min(artists.with(Vec::len));
        match n {
            0 => "Every artist has a MusicBrainz id".to_owned(),
            n => format!("{} without a MusicBrainz id", plural(n, "artist")),
        }
    };
    view! {
        <section aria-label="Artists without a MusicBrainz id">
            {move || match data.with(|d| d.as_ref().map(|d| d.as_ref().err().cloned())) {
                None => loading(LOADING),
                Some(Some(e)) => failed(e),
                Some(None) => ().into_any(),
            }}
            <Show when=move || data.with(|d| matches!(d, Some(Ok(_))))>
                <div class="sect-h">
                    <h2>
                        {head}
                        <Show when=move || !artists.with(Vec::is_empty)>
                            <small>"Artist links in Radio and fanart.tv covers need it."</small>
                        </Show>
                    </h2>
                    {move || {
                        (online.get() && todo.get() > 0 && !job.with(|j| j.running))
                            .then(|| {
                                let class = if sure.with(Vec::is_empty) { "btn" } else { "btn ghost" };
                                view! {
                                    <button class=class type="button" on:click=move |_| look_up(BulkAction::Start)>
                                        {move || format!("Look up {}", todo.get())}
                                    </button>
                                }
                            })
                    }}
                    <Show when=move || w.open() && !sure.with(Vec::is_empty)>
                        <button class="btn" type="button" on:click=link_all>
                            {move || format!("Link {}", plural(sure.with(Vec::len), "artist"))}
                        </button>
                    </Show>
                </div>
                <Show when=move || job.with(|j| j.running)>
                    <div class="sect-h">
                        <p role="status">
                            {move || {
                                job.with(|j| match j.stopping {
                                    true => "Stopping\u{2026}".to_owned(),
                                    false => format!("Looked up {} of {}", j.done, j.total),
                                })
                            }}
                            <small>{move || job.with(|j| j.current.clone())}</small>
                        </p>
                        <StopSearch
                            stopping=Signal::derive(move || job.with(|j| j.stopping))
                            on_stop=move || look_up(BulkAction::Cancel)
                        />
                    </div>
                </Show>
                <Show when=move || !sure.with(Vec::is_empty)>
                    <details class="lk-sure">
                        <summary>
                            {move || {
                                let n = sure.with(Vec::len);
                                let are = if n == 1 { "is" } else { "are" };
                                format!("{} {are} certain: see before and after", plural(n, "artist"))
                            }}
                        </summary>
                        <ul aria-label="Certain artists">
                            {move || {
                                artists
                                    .get()
                                    .into_iter()
                                    .filter(|a| a.lookup == Lookup::Confident)
                                    .map(sure_row)
                                    .collect_view()
                            }}
                        </ul>
                    </details>
                </Show>
                <ul class="ctbl" aria-label="Artists to link">
                    <For
                        each=move || rest.with(|v| v.iter().take(shown.get()).cloned().collect::<Vec<_>>())
                        key=|a| (a.key.clone(), a.lookup as u8, a.found.len())
                        children=move |a| artist(list, a)
                    />
                </ul>
                <Show when=move || { rest.with(Vec::len) > shown.get() }>
                    <button class="more" type="button" on:click=move |_| shown.update(|n| *n += PAGE)>
                        {move || format!("Show more ({})", rest.with(Vec::len).saturating_sub(shown.get()))}
                    </button>
                </Show>
            </Show>
        </section>
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pasted_link_or_id_is_read() {
        let id = "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab";
        for text in [
            id.to_owned(),
            format!("https://musicbrainz.org/artist/{id}"),
            format!(
                " https://musicbrainz.org/artist/{}/releases?page=2 ",
                id.to_uppercase()
            ),
        ] {
            assert_eq!(id_in(&text).as_deref(), Some(id), "{text}");
        }
        assert_eq!(id_in("https://musicbrainz.org/artist/"), None);
        assert_eq!(id_in("Nova"), None);
    }
}
