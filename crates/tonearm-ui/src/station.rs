//! Which favourite the player is on, and how a stream is shown: the station's name instead of
//! the stream address, the stream's own "now playing" text (MPD's `Title`) as the second line.

use leptos::prelude::{Get, With};
use tonearm_proto::{PlayState, Player, Station, Track};

use crate::ws::Conn;

/// What the bar and the player page show for the current song.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shown {
    pub title: String,
    pub sub: String,
    /// The logo on this server, when the song is a favourite with one.
    pub logo: Option<String>,
}

/// The favourite that has `uri` as one of its streams.
pub fn find<'a>(radios: &'a [Station], uri: &str) -> Option<&'a Station> {
    radios.iter().find(|s| s.has_stream(uri))
}

/// What the current song shows (reactive): `None` when nothing is queued to play.
pub fn shown_now(conn: Conn) -> Option<Shown> {
    let radios = conn.radios.get();
    conn.live.player.with(|p| {
        let t = p.current.as_ref()?;
        let st = radios.as_deref().and_then(|r| find(r, &t.uri));
        Some(describe(t, st))
    })
}

/// The id of the favourite the player is on (reactive), while it plays or is paused.
pub fn playing_id(conn: Conn) -> Option<u32> {
    conn.radios.with(|r| {
        let r = r.as_deref()?;
        conn.live.player.with(|p| playing(r, p).map(|s| s.id))
    })
}

/// The favourite the player is on, while it plays or is paused (a stopped player is on
/// nothing).
pub fn playing<'a>(radios: &'a [Station], player: &Player) -> Option<&'a Station> {
    if player.state == PlayState::Stop {
        return None;
    }
    find(radios, &player.current.as_ref()?.uri)
}

/// "Jazz, Soul · France": the second line of a favourite.
pub fn genre_line(s: &Station) -> String {
    let st = &s.station;
    let tags = st
        .tags
        .iter()
        .take(3)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    [tags, st.country.clone()]
        .into_iter()
        .map(|p| p.trim().to_owned())
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
}

pub fn is_stream(t: &Track) -> bool {
    t.uri.contains("://")
}

/// A stream's own "now playing" text (MPD's `Title`), when it sends one. Without one the
/// server puts the address in `title`.
pub fn stream_title(t: &Track) -> Option<String> {
    (t.title != t.uri && !t.title.trim().is_empty()).then(|| t.title.clone())
}

/// "Artist · Album", whichever of the two the file has.
pub fn artist_album(t: &Track) -> String {
    match (t.artist.is_empty(), t.album.is_empty()) {
        (false, false) => format!("{} \u{b7} {}", t.artist, t.album),
        (false, true) => t.artist.clone(),
        (true, false) => t.album.clone(),
        (true, true) => String::new(),
    }
}

/// The lines for `t`. `station` is the favourite whose stream it is, if any.
///
/// MPD's `Title` of a stream is the station's "now playing" text; without one the server
/// puts the address in `title`, which is never shown when a name is known.
pub fn describe(t: &Track, station: Option<&Station>) -> Shown {
    if !is_stream(t) {
        return Shown {
            title: t.title.clone(),
            sub: artist_album(t),
            logo: None,
        };
    }
    let now = stream_title(t);
    match station {
        Some(s) => Shown {
            title: s.station.name.clone(),
            sub: now.unwrap_or_else(|| genre_line(s)),
            logo: s.logo_src(),
        },
        None => {
            let name = t.name.trim();
            match (now, name.is_empty()) {
                (Some(now), false) => Shown {
                    title: now,
                    sub: name.to_owned(),
                    logo: None,
                },
                (Some(now), true) => Shown {
                    title: now,
                    sub: artist_album(t),
                    logo: None,
                },
                (None, false) => Shown {
                    title: name.to_owned(),
                    sub: String::new(),
                    logo: None,
                },
                (None, true) => Shown {
                    title: t.uri.clone(),
                    sub: String::new(),
                    logo: None,
                },
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::StationDraft;

    const URL: &str = "http://direct.example.com/live/glass-hifi.aac";

    fn station() -> Station {
        Station {
            id: 3,
            station: StationDraft {
                name: "Glass Wave".into(),
                streams: vec![URL.into()],
                logo: "https://img.example.com/g.webp".into(),
                country: "France".into(),
                tags: vec!["Electro".into(), "Ambient".into()],
                ..StationDraft::default()
            },
        }
    }

    fn track(uri: &str, title: &str, name: &str) -> Track {
        Track {
            id: 1,
            uri: uri.into(),
            title: title.into(),
            artist: String::new(),
            album: String::new(),
            name: name.into(),
            duration_ms: None,
        }
    }

    fn player(state: PlayState, uri: &str) -> Player {
        Player {
            state,
            current: Some(track(uri, uri, "")),
            ..Player::default()
        }
    }

    #[test]
    fn a_favourite_is_playing_while_it_plays_or_is_paused() {
        let list = [station()];
        assert_eq!(
            playing(&list, &player(PlayState::Play, URL)).map(|s| s.id),
            Some(3)
        );
        assert_eq!(
            playing(&list, &player(PlayState::Pause, URL)).map(|s| s.id),
            Some(3)
        );
        assert!(playing(&list, &player(PlayState::Stop, URL)).is_none());
        assert!(
            playing(
                &list,
                &player(PlayState::Play, "http://other.example.com/x")
            )
            .is_none()
        );
        assert!(playing(&list, &Player::default()).is_none());
    }

    #[test]
    fn a_favourite_shows_its_name_the_stream_text_and_its_logo() {
        let s = station();
        let bare = describe(&track(URL, URL, ""), Some(&s));
        assert_eq!(bare.title, "Glass Wave");
        assert_eq!(bare.sub, "Electro, Ambient \u{b7} France");
        assert!(bare.logo.unwrap().starts_with("/api/radio/logo/3?v="));
        let live = describe(&track(URL, "Artist - Track", "Glass Wave FM"), Some(&s));
        assert_eq!(
            (live.title.as_str(), live.sub.as_str()),
            ("Glass Wave", "Artist - Track")
        );
    }

    #[test]
    fn a_stream_that_is_no_favourite_falls_back_to_the_name_then_the_address() {
        let named = describe(&track(URL, URL, "Station Name"), None);
        assert_eq!(
            (named.title.as_str(), named.sub.as_str()),
            ("Station Name", "")
        );
        let now = describe(&track(URL, "Artist - Track", "Station Name"), None);
        assert_eq!(
            (now.title.as_str(), now.sub.as_str()),
            ("Artist - Track", "Station Name")
        );
        let bare = describe(&track(URL, URL, ""), None);
        assert_eq!(bare.title, URL);
        assert!(bare.logo.is_none());
    }

    #[test]
    fn a_file_is_shown_as_before() {
        let mut t = track("a/b.flac", "Song", "");
        t.artist = "Band".into();
        t.album = "Record".into();
        let d = describe(&t, Some(&station()));
        assert_eq!(
            (d.title.as_str(), d.sub.as_str()),
            ("Song", "Band \u{b7} Record")
        );
        assert!(d.logo.is_none());
    }
}
