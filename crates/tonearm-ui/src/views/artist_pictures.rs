//! Music › Covers › Artists: the artists without a photo. Namesakes the server could not tell
//! apart are offered side by side (**Needs you**); the others show an album cover and can be
//! looked for again. Every picture is served by this server (`/api/artist/…`).

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::library::{
    ArtistImage, ArtistPicture, ArtistPictures as Pictures, PictureState, THUMB_LARGE, THUMB_SMALL,
};
use tonearm_proto::{Command, setting};

use crate::http;
use crate::library::lib;
use crate::ui::{Avatar, Ic, Sheet, store};
use crate::ws::Conn;

const SENT: &str = "Photos come from your Lidarr and, with a key, fanart.tv (by MusicBrainz id); they are kept on this server and nothing is written to your music folder. Settings › Cover sources switches it off.";

fn photo(id: u32, size: u32, v: &str) -> String {
    format!("/api/artist/{id}/{size}/{}", http::seg(v))
}

#[component]
pub fn ArtistPictures() -> impl IntoView {
    let conn = expect_context::<Conn>();
    let st = store();
    let lib = lib();
    let list = RwSignal::new(None::<Result<Pictures, String>>);
    let choosing = RwSignal::new(None::<ArtistPicture>);
    let changed = Memo::new(move |_| conn.library.with(|l| l.as_ref().map(|l| l.hash.clone())));
    let again = RwSignal::new(0u32);
    Effect::new(move |_| {
        changed.get();
        again.get();
        spawn_local(async move {
            let r = http::get::<Pictures>("/api/artists/pictures").await;
            list.try_set(Some(r.map_err(String::from)));
        });
    });
    let set = move |id: u32, image: ArtistImage, done: &'static str| {
        conn.send(
            Command::LibraryArtistImage { id, image },
            move |r| match r {
                Ok(()) => {
                    st.flash(done);
                    again.update(|n| *n += 1);
                }
                Err(e) => st.tell(&e),
            },
        );
    };
    let fallback = move |id: u32| {
        lib.catalog.with_untracked(|c| {
            c.as_ref()
                .and_then(|c| c.artist(id).map(|a| c.artist_pic(a, THUMB_SMALL)))
                .unwrap_or_default()
        })
    };
    let all_found = RwSignal::new(false);
    view! {
        {move || match list.get() {
            None => view! { <p class="muted" role="status">"Loading…"</p> }.into_any(),
            Some(Err(e)) => view! { <p class="err-msg" role="alert">{e}</p> }.into_any(),
            Some(Ok(p)) => {
                let choose: Vec<ArtistPicture> = p.artists.iter().filter(|a| a.state == PictureState::Choose).cloned().collect();
                let rest: Vec<ArtistPicture> = p.artists.iter().filter(|a| a.state != PictureState::Choose).cloned().collect();
                let (nc, nr) = (choose.len(), rest.len());
                view! {
                    <h2 class="big-h">{p.with_photo} " with a photo · " {nr} " without"</h2>
                    {(!p.on).then(|| view! {
                        <div class="job">
                            <p>"Artist photos are off: artists show an album cover. Look for photos online?"</p>
                            <p class="muted">
                                "Tonearm asks your Lidarr for its artist pictures, and fanart.tv with a key (by MusicBrainz id). Photos are kept on this server; nothing is written to your music folder. Settings › Cover sources switches it off again."
                            </p>
                            <button
                                class="btn"
                                type="button"
                                on:click=move |_| {
                                    let cmd = Command::SetSetting { key: setting::ARTIST_PHOTOS.to_owned(), value: "on".to_owned() };
                                    conn.send(cmd, move |r| match r {
                                        Ok(()) => {
                                            st.flash("Looking for artist photos");
                                            again.update(|n| *n += 1);
                                        }
                                        Err(e) => st.tell(&e),
                                    });
                                }
                            >
                                "Turn on artist photos"
                            </button>
                        </div>
                    })}
                    <p class="muted" hidden=!p.on>
                        {if p.pending > 0 {
                            format!(
                                "{} {} still being looked up. {SENT}",
                                crate::live::plural(p.pending as usize, "artist"),
                                if p.pending == 1 { "is" } else { "are" },
                            )
                        } else {
                            SENT.to_owned()
                        }}
                    </p>
                    {(nc > 0)
                        .then(|| {
                            view! {
                                <div class="sect-h">
                                    <h3 class="gh">"Needs you · " {nc}</h3>
                                </div>
                                <ul class="list cov">
                                    {choose
                                        .into_iter()
                                        .map(|a| {
                                            let name = a.name.clone();
                                            let thumbs: Vec<String> = a.choices.iter().take(3).map(|c| photo(a.id, THUMB_SMALL, &c.v)).collect();
                                            let k = a.choices.len();
                                            let pick = a.clone();
                                            view! {
                                                <li class="row cov">
                                                    <Avatar name=name.clone() src=fallback(a.id)/>
                                                    <span class="rt">
                                                        {name.clone()}
                                                        <small>{format!("{} of this name", crate::live::plural(k, "artist"))}</small>
                                                    </span>
                                                    <span class="thumbs round" aria-hidden="true">
                                                        {thumbs.into_iter().map(|t| view! { <Avatar name=name.clone() src=t/> }).collect_view()}
                                                    </span>
                                                    <button
                                                        class="btn sm"
                                                        type="button"
                                                        aria-label=format!("Choose a photo for {name}")
                                                        on:click=move |_| choosing.set(Some(pick.clone()))
                                                    >
                                                        "Choose"
                                                    </button>
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                            }
                        })}
                    {(nr > 0)
                        .then(|| {
                            let shown = if all_found.get() { usize::MAX } else { 100 };
                            view! {
                                <div class="sect-h">
                                    <h3 class="gh">"No photo · " {nr}</h3>
                                </div>
                                <ul class="list cov">
                                    {rest
                                        .into_iter()
                                        .take(shown)
                                        .map(|a| {
                                            let (id, name) = (a.id, a.name.clone());
                                            let why = if a.state == PictureState::Album {
                                                "album cover chosen"
                                            } else {
                                                "not found, album cover shown"
                                            };
                                            view! {
                                                <li class="row cov">
                                                    <Avatar name=name.clone() src=fallback(id)/>
                                                    <span class="rt">{name.clone()}<small>{why}</small></span>
                                                    {p.on.then(|| view! {
                                                        <button
                                                            class="btn sm ghost"
                                                            type="button"
                                                            aria-label=format!("Look for a photo of {name}")
                                                            on:click=move |_| set(id, ArtistImage::Photo, "Looking for a photo")
                                                        >
                                                            "Look again"
                                                        </button>
                                                    })}
                                                </li>
                                            }
                                        })
                                        .collect_view()}
                                </ul>
                                {(nr > 100 && !all_found.get()).then(|| view! {
                                    <button class="btn ghost" type="button" on:click=move |_| all_found.set(true)>
                                        {format!("Show all {nr}")}
                                    </button>
                                })}
                            }
                        })}
                }
                    .into_any()
            }
        }}
        <Chooser choosing set/>
    }
}

#[component]
fn Chooser(
    choosing: RwSignal<Option<ArtistPicture>>,
    set: impl Fn(u32, ArtistImage, &'static str) + Copy + Send + Sync + 'static,
) -> impl IntoView {
    let open = super::covers::sheet_for(choosing);
    view! {
        <Sheet open title="Choose a photo">
            {move || {
                choosing
                    .get()
                    .map(|a| {
                        let id = a.id;
                        view! {
                            <p>
                                <strong>{a.name.clone()}</strong>
                                " · several artists have this name. Which one is in your library?"
                            </p>
                            <ul class="grid cand">
                                {a
                                    .choices
                                    .iter()
                                    .map(|c| {
                                        let v = c.v.clone();
                                        let what = if c.label.is_empty() { c.source.clone() } else { format!("{} · {}", c.label, c.source) };
                                        view! {
                                            <li>
                                                <button
                                                    class="tile"
                                                    type="button"
                                                    on:click=move |_| {
                                                        set(id, ArtistImage::Pick { v: v.clone() }, "Photo chosen");
                                                        choosing.set(None);
                                                    }
                                                >
                                                    <img class="round" src=photo(id, THUMB_LARGE, &c.v) alt="" loading="lazy"/>
                                                    <span class="muted">{what}</span>
                                                </button>
                                            </li>
                                        }
                                    })
                                    .collect_view()}
                            </ul>
                            <button
                                class="btn ghost"
                                type="button"
                                on:click=move |_| {
                                    set(id, ArtistImage::Album, "Using an album cover");
                                    choosing.set(None);
                                }
                            >
                                <Ic n="image"/>
                                "None of these: use an album cover"
                            </button>
                        }
                    })
            }}
        </Sheet>
    }
}
