//! "Find the rest of an album": what the release of a library album holds next to what the
//! library has, and one button to request the whole album (`GET /api/lidarr/complete/{id}`).
//! Part of the Requests chunk; the album page opens it.

use leptos::prelude::*;
use leptos::task::spawn_local;
use tonearm_proto::lidarr::{AlbumHit, Completion, MatchedBy, Presence, ReleaseTrack, RequestBody};

use super::lidarr::lidarr_words;
use super::requests::{effective, kind_text, send_request};
use crate::http;
use crate::live::{fmt_ms, plural};
use crate::route::Route;
use crate::ui::{Ic, go, store};
use crate::ws::Conn;

#[component]
pub fn CompleteAlbum(id: u32) -> impl IntoView {
    let conn = expect_context::<Conn>();
    let configured = Memo::new(move |_| conn.lidarr.with(|l| l.configured));
    let found = RwSignal::new(None::<Result<Completion, String>>);
    Effect::new(move |done: Option<bool>| {
        if done == Some(true) || !configured.get() {
            return done.unwrap_or(false);
        }
        spawn_local(async move {
            let r = http::get::<Completion>(&format!("/api/lidarr/complete/{id}"))
                .await
                .map_err(lidarr_words);
            found.try_set(Some(r));
        });
        true
    });
    move || {
        if !configured.get() {
            return view! { <super::requests::NotConnected/> }.into_any();
        }
        match found.get() {
            None => view! {
                <p class="muted pad" role="status">
                    "Looking the album up on MusicBrainz and Lidarr\u{2026}"
                </p>
            }
            .into_any(),
            Some(Err(e)) => view! { <p class="err-msg pad" role="alert">{e}</p> }.into_any(),
            Some(Ok(Completion::Unsure { why, query })) => unsure(why, query).into_any(),
            Some(Ok(Completion::Whole { album })) => view! {
                {head(&album)}
                <p class="cmp-sum" role="status">
                    "You already have every track of this release."
                </p>
            }
            .into_any(),
            Some(Ok(Completion::Found {
                album,
                by,
                tracks,
                have,
            })) => view! { <Found id=id album=album by=by tracks=tracks have=have/> }.into_any(),
        }
    }
}

fn head(album: &AlbumHit) -> impl IntoView + use<> {
    let sub = [
        Some(album.artist.clone()),
        album.year.map(|y| y.to_string()),
        Some(kind_text(album.kind).to_owned()),
    ]
    .into_iter()
    .flatten()
    .collect::<Vec<_>>()
    .join(" \u{b7} ");
    view! {
        <div class="row cmp-head">
            {album.cover.then(|| view! { <super::discover::CoverThumb id=album.id.clone()/> })}
            <span class="rt">{album.title.clone()} <small>{sub}</small></span>
        </div>
    }
}

fn unsure(why: String, query: String) -> impl IntoView {
    let st = store();
    let search = move |_| {
        st.search.set(query.clone());
        go(Route::Requests);
    };
    view! {
        <ul class="list gap">
            <li class="job">
                <div class="rt">"Not sure which release this is"</div>
                <p class="muted">{why}</p>
                <p class="muted">
                    "Tonearm only offers the rest of an album when it can tell the release apart. Search Requests to choose it yourself."
                </p>
                <div class="btns">
                    <button class="btn" type="button" on:click=search>
                        <Ic n="search"/>
                        "Search Requests"
                    </button>
                </div>
            </li>
        </ul>
    }
}

fn track_rows(tracks: &[ReleaseTrack]) -> impl IntoView + use<> {
    let discs = tracks.iter().any(|t| t.disc > 1);
    tracks
        .iter()
        .map(|t| {
            let no = match (discs, t.no) {
                (_, 0) => String::new(),
                (true, n) => format!("{}-{n:02}", t.disc),
                (false, n) => format!("{n:02}"),
            };
            let len = if t.ms > 0 {
                fmt_ms(t.ms)
            } else {
                String::new()
            };
            let have = t.have;
            view! {
                <li class:have=have>
                    <div class="ctr">
                        <span class="c-no">{no}</span>
                        <span class="c-main">
                            <span>{t.title.clone()}</span>
                            <small>{len}</small>
                        </span>
                        <span class="c-meta">
                            {if have {
                                view! { <Ic n="check"/>"You have it" }.into_any()
                            } else {
                                "Missing".into_any()
                            }}
                        </span>
                    </div>
                </li>
            }
        })
        .collect_view()
}

#[component]
fn Found(
    id: u32,
    album: AlbumHit,
    by: MatchedBy,
    tracks: Vec<ReleaseTrack>,
    have: u16,
) -> impl IntoView {
    let st = store();
    let conn = expect_context::<Conn>();
    let busy = RwSignal::new(false);
    let rg = album.id.clone();
    let listed = album.presence;
    let presence = Memo::new(move |_| conn.lidarr.with(|s| effective(s, &rg, listed)));
    let body = RequestBody::Album {
        artist: album.artist_id.clone(),
        album: album.id.clone(),
        completes: Some(id),
    };
    let request = move |_| {
        busy.set(true);
        let body = body.clone();
        spawn_local(async move {
            send_request(st, &body).await;
            busy.try_set(false);
        });
    };
    let total = tracks.len();
    let missing = tracks.iter().filter(|t| !t.have).count();
    let how = match by {
        MatchedBy::ReleaseId => "Found by the MusicBrainz release id in your files.",
        MatchedBy::Names => "Found by artist and title; every track you have is on this release.",
    };
    view! {
        {head(&album)}
        <p class="cmp-sum">
            {format!(
                "You have {} of {}: {} missing.",
                have,
                plural(total, "track"),
                missing,
            )}
            <small>{how}</small>
        </p>
        <ul class="ctbl cmp" aria-label="Tracks of the release">
            {track_rows(&tracks)}
        </ul>
        <p class="muted cmp-note">
            "Lidarr chooses the edition it downloads, which may differ a little. When the album is in your library, Tonearm keeps the better of each pair of copies (lossless first, then the higher quality) and sets the other aside (Duplicates, Set aside), where you can put it back."
        </p>
        <div class="btns cmp-btns">
            {move || match presence.get() {
                Presence::InLibrary => view! {
                    <span class="val">"Lidarr already has the whole album"</span>
                }
                .into_any(),
                Presence::Requested => view! {
                    <a class="btn" href=Route::Requests.href()>
                        <Ic n="check"/>
                        "Requested \u{b7} follow it in Requests"
                    </a>
                }
                .into_any(),
                _ => view! {
                    <button
                        class="btn"
                        type="button"
                        disabled=move || busy.get()
                        on:click=request.clone()
                    >
                        "Request the full album"
                    </button>
                }
                .into_any(),
            }}
        </div>
    }
}
