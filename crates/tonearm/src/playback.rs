//! Applies the Playback settings to MPD (docs/ARCHITECTURE.md, "Playback settings").

use std::sync::Arc;

use tokio::sync::broadcast::error::RecvError;
use tonearm_proto::{Player, Queue, ServerMsg, Single, setting};

use crate::engine::Handle;
use crate::settings::Settings;

fn folder(uri: &str) -> &str {
    uri.rsplit_once('/').map_or("", |(dir, _)| dir)
}

/// Whether MPD goes from the current track straight on to the next one of the same album.
fn album_goes_on(p: &Player, q: &Queue) -> bool {
    if p.options.random || p.options.single != Single::Off {
        return false;
    }
    let Some(i) = p.position.map(|i| i as usize) else {
        return false;
    };
    let (Some(a), Some(b)) = (q.tracks.get(i), q.tracks.get(i + 1)) else {
        return false;
    };
    !a.uri.contains("://")
        && !a.album.is_empty()
        && a.album == b.album
        && (folder(&a.uri) == folder(&b.uri) || a.artist == b.artist)
}

/// The MPD command lines that are due: `[crossfade, replay_gain_mode]`.
fn wanted(settings: &Settings, p: &Player, q: &Queue) -> [String; 2] {
    let gapless = settings.get(setting::PLAYBACK_GAPLESS) == "on" && album_goes_on(p, q);
    let seconds = if gapless {
        "0".to_owned()
    } else {
        settings.get(setting::PLAYBACK_CROSSFADE)
    };
    [
        format!("crossfade {seconds}"),
        format!(
            "replay_gain_mode {}",
            settings.get(setting::PLAYBACK_REPLAYGAIN)
        ),
    ]
}

/// Sends each line when it changes and again after every reconnect, so an MPD that was
/// restarted (or never told) ends up as the settings say.
pub fn spawn(settings: Arc<Settings>, player: Handle) {
    tokio::spawn(async move {
        let mut changed = settings.subscribe();
        let mut sent: [String; 2] = Default::default();
        loop {
            let Some((snap, mut rx)) = player.subscribe().await else {
                return;
            };
            let (mut p, mut q, mut up) = (snap.player, snap.queue, snap.mpd.connected);
            loop {
                if up {
                    for (line, last) in wanted(&settings, &p, &q).into_iter().zip(&mut sent) {
                        if line != *last {
                            match player.run_list(std::slice::from_ref(&line)).await {
                                Ok(()) => *last = line,
                                Err(e) => tracing::warn!(%line, error = %e, "cannot set playback"),
                            }
                        }
                    }
                } else {
                    sent = Default::default();
                }
                tokio::select! {
                    r = changed.changed() => if r.is_err() { return },
                    msg = rx.recv() => match msg {
                        Ok(ServerMsg::Patch(patch)) => {
                            if let Some(np) = patch.player {
                                p = np;
                            }
                            if let Some(m) = patch.mpd {
                                up = m.connected;
                            }
                            if let Some(qp) = &patch.queue
                                && !q.apply(qp)
                            {
                                break;
                            }
                        }
                        Ok(ServerMsg::Snapshot(s)) => {
                            (p, q, up) = (s.player, s.queue, s.mpd.connected);
                        }
                        Ok(_) => {}
                        Err(RecvError::Lagged(_)) => break,
                        Err(RecvError::Closed) => return,
                    },
                }
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::Track;

    fn track(uri: &str, album: &str, artist: &str) -> Track {
        Track {
            id: 1,
            uri: uri.to_owned(),
            title: String::new(),
            artist: artist.to_owned(),
            album: album.to_owned(),
            name: String::new(),
            duration_ms: Some(200_000),
        }
    }

    fn goes_on(a: Track, b: Track) -> bool {
        let p = Player {
            position: Some(0),
            ..Player::default()
        };
        let q = Queue {
            version: 1,
            tracks: vec![a, b],
        };
        album_goes_on(&p, &q)
    }

    #[test]
    fn only_the_next_track_of_the_same_album_is_joined_without_a_fade() {
        let a = track("A/One/01.flac", "One", "A");
        assert!(goes_on(a.clone(), track("A/One/02.flac", "One", "A")));
        // A compilation: one folder, several artists.
        assert!(goes_on(a.clone(), track("A/One/02.flac", "One", "B")));
        // Two discs: two folders, one artist.
        assert!(goes_on(a.clone(), track("A/One CD2/01.flac", "One", "A")));
        assert!(!goes_on(a.clone(), track("B/One/01.flac", "One", "B")));
        assert!(!goes_on(a.clone(), track("A/Two/01.flac", "Two", "A")));
        let bare = track("x/1.mp3", "", "A");
        assert!(!goes_on(bare.clone(), bare));
    }

    #[test]
    fn shuffled_play_is_never_treated_as_an_album() {
        let a = track("A/One/01.flac", "One", "A");
        let q = Queue {
            version: 1,
            tracks: vec![a.clone(), a],
        };
        let mut p = Player {
            position: Some(0),
            ..Player::default()
        };
        p.options.random = true;
        assert!(!album_goes_on(&p, &q));
    }
}
