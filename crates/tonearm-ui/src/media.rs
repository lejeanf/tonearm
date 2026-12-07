//! Media Session: the lock screen, notification shade and headset buttons show what plays
//! and control it.
//!
//! The music plays on the server, not in the browser, and mobile browsers show media controls
//! only for a page that is playing media. So while MPD plays, the page loops a second of
//! silence (`/silence.wav`) in an `<audio>` element: that is what makes the controls appear
//! (the browser may refuse until the first tap on the page; the next tap retries).
//!
//! The buttons:
//! - play, pause, stop: the player's Play and Pause (MPD has no separate stop here: a stopped
//!   radio would lose its place in the favourites).
//! - next / previous track: the next or previous favourite while a favourite radio plays,
//!   otherwise the queue's next or previous track.
//! - No seekforward / seekbackward handlers: iOS draws ±10 s buttons instead of the track
//!   buttons as soon as those exist, and a radio cannot seek. Library tracks still seek by
//!   dragging the lock screen's progress bar (`seekto`).
//!
//! The commands go through [`Conn::deliver`]: a phone that was locked often hands the page
//! back with a closed or dead socket, and a plain send would be lost.
//!
//! What the platform does not allow (see docs/USER-GUIDE.md, "Lock screen"): the Media
//! Session API has a fixed list of actions, none for volume or for a custom button, so the
//! room's volume and power cannot be on the lock screen; the volume slider there is the
//! phone's own output volume, which a page can neither read nor follow.
//!
//! Written with `Reflect` calls instead of web-sys bindings: the Media Session types are still
//! behind web-sys's unstable-API flag.

use std::cell::{Cell, RefCell};

use js_sys::{Array, Function, Object, Reflect};
use leptos::prelude::GetUntracked as _;
use tonearm_proto::{Command, PlayState, Player, Station, Track};
use wasm_bindgen::{JsCast, JsValue, closure::Closure};
use web_sys::HtmlAudioElement;

use crate::station;
use crate::ws::Conn;

/// A Media Session action handler kept alive by this module.
type Handler = Closure<dyn FnMut(JsValue)>;

thread_local! {
    /// Swallows the rejection of `play()` (one closure, not one per tap).
    static IGNORE: Closure<dyn FnMut(JsValue)> = Closure::new(|_| {});
    static AUDIO: RefCell<Option<HtmlAudioElement>> = const { RefCell::new(None) };
    /// What the lock screen shows now, to set the metadata only when it changes.
    static SHOWN: RefCell<Option<Shown>> = const { RefCell::new(None) };
    /// The silent loop should be running (MPD is playing).
    static WANT_AUDIO: Cell<bool> = const { Cell::new(false) };
    /// The `seekto` handler, registered while a track with a duration is current.
    static SEEK_TO: RefCell<Option<Handler>> = const { RefCell::new(None) };
    static SEEKABLE: Cell<bool> = const { Cell::new(false) };
}

/// The lock screen's text and picture.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub artist: String,
    pub album: String,
    /// A station's logo or the album's cover on this server; `None` for the app icon.
    pub logo: Option<String>,
}

fn session() -> Option<JsValue> {
    let nav = web_sys::window()?.navigator();
    let ms = Reflect::get(&nav, &JsValue::from_str("mediaSession")).ok()?;
    (!ms.is_undefined() && !ms.is_null()).then_some(ms)
}

fn call(obj: &JsValue, name: &str, args: &[JsValue]) -> Option<JsValue> {
    let f: Function = Reflect::get(obj, &JsValue::from_str(name))
        .ok()?
        .dyn_into()
        .ok()?;
    let list = Array::new();
    for a in args {
        list.push(a);
    }
    Reflect::apply(&f, obj, &list).ok()
}

fn set(obj: &JsValue, key: &str, value: impl Into<JsValue>) {
    let _ = Reflect::set(obj, &JsValue::from_str(key), &value.into());
}

/// `setActionHandler(action, handler)`; `None` removes the handler. Browsers throw for an
/// action they do not know: that is ignored.
fn handle(ms: &JsValue, action: &str, handler: Option<&JsValue>) {
    let _ = call(
        ms,
        "setActionHandler",
        &[
            JsValue::from_str(action),
            handler.cloned().unwrap_or(JsValue::NULL),
        ],
    );
}

/// Wire the lock screen and headset buttons to the player. Call once.
pub fn install(conn: Conn) {
    if let Some(ms) = session() {
        let on = |action: &'static str, run: Box<dyn Fn()>| {
            let handler = Closure::<dyn FnMut(JsValue)>::new(move |_| run());
            handle(&ms, action, Some(handler.as_ref()));
            handler.forget();
        };
        on(
            "play",
            Box::new(move || {
                // Inside the button press the browser lets the silent loop start, which keeps
                // the controls up; the server's answer would come too late for that.
                set_audio(true);
                set_state("playing");
                conn.deliver(Command::Play);
            }),
        );
        for action in ["pause", "stop"] {
            on(
                action,
                Box::new(move || {
                    set_audio(false);
                    set_state("paused");
                    conn.deliver(Command::Pause);
                }),
            );
        }
        on("nexttrack", Box::new(move || step(conn, true)));
        on("previoustrack", Box::new(move || step(conn, false)));
        // With these, iOS shows ±10 s instead of the track buttons.
        handle(&ms, "seekforward", None);
        handle(&ms, "seekbackward", None);
    }
    let seek = Closure::<dyn FnMut(JsValue)>::new(move |details: JsValue| {
        let secs = Reflect::get(&details, &JsValue::from_str("seekTime"))
            .ok()
            .and_then(|v| v.as_f64())
            .filter(|s| s.is_finite() && *s >= 0.0);
        if let Some(s) = secs {
            conn.deliver(Command::Seek {
                ms: (s * 1000.0) as u32,
            });
        }
    });
    SEEK_TO.with(|s| *s.borrow_mut() = Some(seek));
    // The first tap anywhere lets the browser start the silent loop it refused before.
    let tap = Closure::<dyn FnMut()>::new(kick);
    if let Some(doc) = web_sys::window().and_then(|w| w.document()) {
        let _ = doc.add_event_listener_with_callback("pointerdown", tap.as_ref().unchecked_ref());
    }
    tap.forget();
}

/// Next or previous: the neighbouring favourite while one is current, else the queue.
fn step(conn: Conn, forward: bool) {
    let player = conn.live.player.get_untracked();
    let radios = conn.radios.get_untracked();
    let station = radios.as_deref().and_then(|list| {
        let current = station::find(list, &player.current.as_ref()?.uri)?;
        let ids: Vec<u32> = list.iter().map(|s| s.id).collect();
        Some(neighbour(&ids, current.id, forward))
    });
    match station {
        // The only favourite: nothing to change to.
        Some(None) => {}
        Some(Some(id)) => conn.deliver(Command::RadioPlay { id }),
        None => conn.deliver(if forward {
            Command::Next
        } else {
            Command::Previous
        }),
    }
}

/// The id after (or before) `current` in `ids`, wrapping around; `None` when there is no
/// other one.
fn neighbour(ids: &[u32], current: u32, forward: bool) -> Option<u32> {
    let at = ids.iter().position(|&id| id == current)?;
    if ids.len() < 2 {
        return None;
    }
    let n = ids.len();
    let to = if forward {
        (at + 1) % n
    } else {
        (at + n - 1) % n
    };
    Some(ids[to])
}

fn set_state(state: &str) {
    if let Some(ms) = session() {
        set(&ms, "playbackState", state);
    }
}

/// What the lock screen shows for `t`. A radio shows the song (the stream's own title) over
/// the station's name; a library track its title, artist and album.
pub fn describe(t: &Track, fav: Option<&Station>) -> Shown {
    if !station::is_stream(t) {
        return Shown {
            title: t.title.clone(),
            artist: t.artist.clone(),
            album: t.album.clone(),
            logo: None,
        };
    }
    match (fav, station::stream_title(t)) {
        (Some(s), Some(now)) => Shown {
            title: now,
            artist: s.station.name.clone(),
            album: String::new(),
            logo: s.logo_src(),
        },
        (Some(s), None) => Shown {
            title: s.station.name.clone(),
            artist: station::genre_line(s),
            album: String::new(),
            logo: s.logo_src(),
        },
        (None, _) => {
            let d = station::describe(t, None);
            Shown {
                title: d.title,
                artist: d.sub,
                album: String::new(),
                logo: None,
            }
        }
    }
}

/// The app icon for the lock screen: `index.html`'s `ta-artwork` meta (the build adds a
/// content hash to it), a full-bleed opaque square so iOS rounds it itself.
fn app_artwork() -> String {
    web_sys::window()
        .and_then(|w| w.document())
        .and_then(|d| d.query_selector("meta[name=ta-artwork]").ok().flatten())
        .and_then(|m| m.get_attribute("content"))
        .unwrap_or_else(|| "/icon-512.png".to_owned())
}

/// Show `player` on the lock screen. Call when the player state or the favourites change.
/// `cover`: the playing album's cover on this server, shown on the lock screen instead of the app icon.
pub fn update(player: &Player, mpd_up: bool, radios: Option<&[Station]>, cover: Option<String>) {
    let playing = mpd_up && player.state == PlayState::Play;
    set_audio(playing);
    let Some(ms) = session() else { return };
    let state = match (&player.current, player.state) {
        (None, _) => "none",
        (Some(_), PlayState::Play) if mpd_up => "playing",
        (Some(_), _) => "paused",
    };
    set(&ms, "playbackState", state);

    let Some(track) = &player.current else {
        SHOWN.with(|s| s.borrow_mut().take());
        set(&ms, "metadata", JsValue::NULL);
        set_seekable(&ms, false);
        return;
    };
    let fav = radios.and_then(|r| station::find(r, &track.uri));
    let mut shown = describe(track, fav);
    if shown.logo.is_none() && !station::is_stream(track) {
        shown.logo = cover;
    }
    if SHOWN.with(|s| s.borrow().as_ref() != Some(&shown)) {
        let init = Object::new();
        set(&init, "title", shown.title.as_str());
        set(&init, "artist", shown.artist.as_str());
        set(&init, "album", shown.album.as_str());
        let art = Object::new();
        match &shown.logo {
            Some(logo) => set(&art, "src", logo.as_str()),
            None => {
                set(&art, "src", app_artwork());
                set(&art, "sizes", "512x512");
                set(&art, "type", "image/png");
            }
        }
        set(&init, "artwork", Array::of1(&art));
        let meta = Reflect::get(&js_sys::global(), &JsValue::from_str("MediaMetadata"))
            .ok()
            .and_then(|c| c.dyn_into::<Function>().ok())
            .and_then(|c| Reflect::construct(&c, &Array::of1(&init)).ok());
        if let Some(meta) = meta {
            set(&ms, "metadata", meta);
        }
        SHOWN.with(|s| *s.borrow_mut() = Some(shown));
    }
    match (track.duration_ms, player.elapsed_ms) {
        (Some(d), Some(e)) if d > 0 => {
            set_seekable(&ms, true);
            let pos = Object::new();
            set(&pos, "duration", f64::from(d) / 1000.0);
            set(&pos, "position", f64::from(e.min(d)) / 1000.0);
            set(&pos, "playbackRate", 1.0);
            // Throws when the numbers are inconsistent for a moment; the next event fixes it.
            let _ = call(&ms, "setPositionState", &[pos.into()]);
        }
        (Some(d), None) if d > 0 => set_seekable(&ms, true),
        _ => {
            // A stream: no progress bar, nothing to seek (no arguments clears the position).
            set_seekable(&ms, false);
            let _ = call(&ms, "setPositionState", &[]);
        }
    }
}

fn set_seekable(ms: &JsValue, on: bool) {
    if SEEKABLE.get() == on {
        return;
    }
    SEEKABLE.set(on);
    SEEK_TO.with(|s| {
        let s = s.borrow();
        let handler = s.as_ref().filter(|_| on).map(|c| c.as_ref());
        handle(ms, "seekto", handler);
    });
}

fn audio() -> Option<HtmlAudioElement> {
    AUDIO.with(|a| {
        let mut a = a.borrow_mut();
        if a.is_none()
            && let Ok(el) = HtmlAudioElement::new_with_src("/silence.wav")
        {
            el.set_loop(true);
            el.set_volume(0.0);
            *a = Some(el);
        }
        a.clone()
    })
}

fn set_audio(on: bool) {
    WANT_AUDIO.set(on);
    if on {
        kick();
    } else if let Some(el) = audio() {
        let _ = el.pause();
    }
}

/// Start the silent loop when it is wanted and not running.
fn kick() {
    if !WANT_AUDIO.get() {
        return;
    }
    let Some(el) = audio() else { return };
    if !el.paused() {
        return;
    }
    if let Ok(promise) = el.play() {
        // Refused before the first tap: not an error worth a console line.
        IGNORE.with(|ignore| {
            let _ = promise.catch(ignore);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::StationDraft;

    const URL: &str = "http://radio.example.com/house";

    fn fav() -> Station {
        Station {
            id: 7,
            station: StationDraft {
                name: "Example House".into(),
                streams: vec![URL.into()],
                logo: "https://img.example.com/l.png".into(),
                tags: vec!["House".into()],
                ..StationDraft::default()
            },
        }
    }

    fn track(uri: &str, title: &str) -> Track {
        Track {
            id: 1,
            uri: uri.into(),
            title: title.into(),
            artist: "Artist".into(),
            album: "Album".into(),
            name: String::new(),
            duration_ms: None,
        }
    }

    #[test]
    fn next_and_previous_wrap_around_the_favourites() {
        assert_eq!(neighbour(&[3, 5, 9], 5, true), Some(9));
        assert_eq!(neighbour(&[3, 5, 9], 9, true), Some(3));
        assert_eq!(neighbour(&[3, 5, 9], 3, false), Some(9));
        assert_eq!(neighbour(&[3, 5, 9], 5, false), Some(3));
        assert_eq!(neighbour(&[3], 3, true), None);
        assert_eq!(neighbour(&[3, 5], 4, true), None);
    }

    #[test]
    fn a_favourite_radio_shows_the_song_over_the_station_and_its_logo() {
        let s = fav();
        let shown = describe(&track(URL, "Some DJ - Some Track"), Some(&s));
        assert_eq!(shown.title, "Some DJ - Some Track");
        assert_eq!(shown.artist, "Example House");
        assert_eq!(shown.album, "");
        assert_eq!(shown.logo, s.logo_src());
        // Without a stream title: the station's name, then its genres.
        let shown = describe(&track(URL, URL), Some(&s));
        assert_eq!(shown.title, "Example House");
        assert_eq!(shown.artist, "House");
    }

    #[test]
    fn a_library_track_shows_title_artist_album_and_the_app_icon() {
        let shown = describe(&track("A/B/01.flac", "Song"), None);
        assert_eq!(
            shown,
            Shown {
                title: "Song".into(),
                artist: "Artist".into(),
                album: "Album".into(),
                logo: None
            }
        );
    }
}
