//! Mirror of MPD's state. Pure: no I/O and no clock (callers pass `Instant`s).

use std::time::Instant;

use tonearm_proto::{
    ActivityEntry, Audio, MAX_QUEUE_LEN, MpdState, Options, Patch, PlayState, Player, Queue,
    QueuePatch, Snapshot, Track,
};

use crate::mpd::protocol::Status;

/// A running track's elapsed time is not re-sent while it matches the extrapolation this closely.
const ELAPSED_TOLERANCE_MS: i64 = 800;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueInput {
    /// `plchanges <our version>`: entries that are new or moved.
    Delta(Vec<(u32, Track)>),
    /// `playlistinfo`: the whole queue.
    Full(Vec<Track>),
}

/// The delta did not fit; read the whole queue.
#[derive(Debug, PartialEq, Eq)]
pub struct NeedFull;

#[derive(Debug, Clone)]
pub struct Mirror {
    pub player: Player,
    pub queue: Queue,
    pub mpd: MpdState,
    pub audio: Audio,
    /// When `player.elapsed_ms` was read.
    elapsed_at: Instant,
}

impl Mirror {
    pub fn new(now: Instant) -> Self {
        Self {
            player: Player::default(),
            queue: Queue::default(),
            mpd: MpdState::default(),
            audio: Audio::default(),
            elapsed_at: now,
        }
    }

    pub fn snapshot(&self, activity: Vec<ActivityEntry>) -> Snapshot {
        Snapshot {
            player: self.player.clone(),
            queue: self.queue.clone(),
            mpd: self.mpd,
            activity,
            audio: self.audio.clone(),
        }
    }

    /// What MPD says about its volume. A volume above zero ends a mute, whoever
    /// raised it. `None` when nothing changed.
    pub fn apply_audio(&mut self, volume: Option<u8>) -> Option<Audio> {
        let next = Audio {
            volume,
            muted_from: self.audio.muted_from.filter(|_| volume == Some(0)),
        };
        (next != self.audio).then(|| {
            self.audio = next.clone();
            next
        })
    }

    pub fn elapsed_now_ms(&self, now: Instant) -> Option<u32> {
        let base = self.player.elapsed_ms?;
        if self.player.state != PlayState::Play {
            return Some(base);
        }
        let dt = now.saturating_duration_since(self.elapsed_at);
        Some(base.saturating_add(u32::try_from(dt.as_millis()).unwrap_or(u32::MAX)))
    }

    /// Fold the queue reading into the mirror. `Ok(None)` when nothing changed.
    pub fn apply_queue(
        &mut self,
        status: &Status,
        input: QueueInput,
    ) -> Result<Option<QueuePatch>, NeedFull> {
        if status.playlist_length as usize > MAX_QUEUE_LEN {
            return Err(NeedFull);
        }
        match input {
            QueueInput::Full(tracks) => {
                let new = Queue {
                    version: status.playlist,
                    tracks,
                };
                if new == self.queue {
                    return Ok(None);
                }
                self.queue = new.clone();
                Ok(Some(QueuePatch::Full { queue: new }))
            }
            QueueInput::Delta(changes) => {
                let len = status.playlist_length;
                if changes.is_empty()
                    && status.playlist == self.queue.version
                    && self.queue.tracks.len() == len as usize
                {
                    return Ok(None);
                }
                let patch = QueuePatch::Delta {
                    from: self.queue.version,
                    to: status.playlist,
                    len,
                    changes,
                };
                let mut next = self.queue.clone();
                if !next.apply(&patch) || next.tracks.len() != len as usize {
                    return Err(NeedFull);
                }
                self.queue = next;
                Ok(Some(patch))
            }
        }
    }

    /// `None` when the status names a song the queue does not have (ask `currentsong`).
    pub fn current_track(&self, status: &Status) -> Result<Option<Track>, NeedFull> {
        let (Some(pos), Some(id)) = (status.song, status.song_id) else {
            return Ok(None);
        };
        match self.queue.tracks.get(pos as usize) {
            Some(t) if t.id == id => Ok(Some(t.clone())),
            _ => Err(NeedFull),
        }
    }

    pub fn apply_player(
        &mut self,
        status: &Status,
        current: Option<Track>,
        now: Instant,
    ) -> Option<Player> {
        let playing_or_paused = status.state != PlayState::Stop;
        let new = Player {
            state: status.state,
            current,
            position: status.song,
            elapsed_ms: status.elapsed_ms,
            options: Options {
                repeat: status.repeat,
                random: status.random,
                single: status.single,
                consume: status.consume,
                crossfade_s: status.crossfade_s,
            },
            audio: if playing_or_paused {
                status.audio.clone()
            } else {
                None
            },
        };
        if self.player_unchanged(&new, now) {
            return None;
        }
        self.player = new.clone();
        self.elapsed_at = now;
        Some(new)
    }

    /// Equal, once a running track's elapsed time is allowed to have moved on by itself.
    fn player_unchanged(&self, new: &Player, now: Instant) -> bool {
        let mut old = self.player.clone();
        if old.state == PlayState::Play
            && new.state == PlayState::Play
            && let (Some(_), Some(n)) = (self.elapsed_now_ms(now), new.elapsed_ms)
        {
            let expected = i64::from(self.elapsed_now_ms(now).unwrap_or(0));
            if (expected - i64::from(n)).abs() <= ELAPSED_TOLERANCE_MS {
                old.elapsed_ms = new.elapsed_ms;
            }
        }
        old == *new
    }

    pub fn set_connected(&mut self, connected: bool) -> Option<MpdState> {
        if self.mpd.connected == connected {
            return None;
        }
        self.mpd.connected = connected;
        Some(self.mpd)
    }
}

pub fn activity_patch(entry: ActivityEntry) -> Patch {
    Patch {
        activity: vec![entry],
        ..Patch::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use tonearm_proto::Single;

    fn track(id: u32) -> Track {
        Track {
            id,
            uri: format!("a/{id}.flac"),
            title: format!("T{id}"),
            artist: "A".into(),
            album: "B".into(),
            name: String::new(),
            duration_ms: Some(180_000),
        }
    }

    fn status(version: u32, len: u32) -> Status {
        Status {
            state: PlayState::Stop,
            repeat: false,
            random: false,
            single: Single::Off,
            consume: false,
            crossfade_s: 0,
            volume: None,
            playlist: version,
            playlist_length: len,
            song: None,
            song_id: None,
            elapsed_ms: None,
            duration_ms: None,
            audio: None,
            error: None,
        }
    }

    fn playing(mut s: Status, pos: u32, id: u32, elapsed: u32) -> Status {
        s.state = PlayState::Play;
        s.song = Some(pos);
        s.song_id = Some(id);
        s.elapsed_ms = Some(elapsed);
        s.audio = Some("44100:16:2".into());
        s
    }

    fn mirror_with(ids: &[u32], version: u32) -> Mirror {
        let mut m = Mirror::new(Instant::now());
        m.queue = Queue {
            version,
            tracks: ids.iter().map(|&i| track(i)).collect(),
        };
        m
    }

    #[test]
    fn the_first_read_is_a_full_queue() {
        let mut m = Mirror::new(Instant::now());
        let s = status(5, 3);
        let p = m
            .apply_queue(&s, QueueInput::Full(vec![track(1), track(2), track(3)]))
            .unwrap();
        assert!(matches!(p, Some(QueuePatch::Full { queue }) if queue.version == 5));
        let again = m
            .apply_queue(&s, QueueInput::Full(vec![track(1), track(2), track(3)]))
            .unwrap();
        assert_eq!(again, None);
    }

    #[test]
    fn a_delta_appends_removes_and_moves() {
        let mut m = mirror_with(&[1, 2, 3], 5);
        let p = m
            .apply_queue(&status(6, 4), QueueInput::Delta(vec![(3, track(4))]))
            .unwrap();
        assert!(matches!(
            p,
            Some(QueuePatch::Delta {
                from: 5,
                to: 6,
                len: 4,
                ..
            })
        ));
        let p = m
            .apply_queue(
                &status(7, 3),
                QueueInput::Delta(vec![(1, track(3)), (2, track(4))]),
            )
            .unwrap();
        assert!(p.is_some());
        let ids: Vec<u32> = m.queue.tracks.iter().map(|t| t.id).collect();
        assert_eq!(ids, [1, 3, 4]);
        let p = m
            .apply_queue(&status(8, 2), QueueInput::Delta(vec![]))
            .unwrap();
        assert!(matches!(p, Some(QueuePatch::Delta { len: 2, .. })));
        assert_eq!(m.queue.tracks.len(), 2);
        assert_eq!(
            m.apply_queue(&status(8, 2), QueueInput::Delta(vec![]))
                .unwrap(),
            None
        );
    }

    #[test]
    fn a_delta_that_does_not_fit_asks_for_the_whole_queue() {
        let mut m = mirror_with(&[1, 2], 5);
        assert_eq!(
            m.apply_queue(&status(6, 5), QueueInput::Delta(vec![(4, track(9))])),
            Err(NeedFull)
        );
        assert_eq!(m.queue.tracks.len(), 2);
        assert_eq!(m.queue.version, 5);
        assert_eq!(
            m.apply_queue(&status(6, 10_000_000), QueueInput::Delta(vec![])),
            Err(NeedFull)
        );
    }

    #[test]
    fn the_current_track_comes_from_the_queue() {
        let m = mirror_with(&[10, 11, 12], 1);
        let s = playing(status(1, 3), 1, 11, 0);
        assert_eq!(m.current_track(&s).unwrap().map(|t| t.id), Some(11));
        assert_eq!(m.current_track(&status(1, 3)).unwrap(), None);
        assert_eq!(
            m.current_track(&playing(status(1, 3), 1, 99, 0)),
            Err(NeedFull)
        );
    }

    #[test]
    fn a_running_track_does_not_chatter() {
        let t0 = Instant::now();
        let mut m = mirror_with(&[1], 1);
        let s = playing(status(1, 1), 0, 1, 10_000);
        assert!(m.apply_player(&s, Some(track(1)), t0).is_some());
        let later = t0 + Duration::from_secs(5);
        let s2 = playing(status(1, 1), 0, 1, 15_100);
        assert_eq!(m.apply_player(&s2, Some(track(1)), later), None);
        let s3 = playing(status(1, 1), 0, 1, 90_000);
        let p = m.apply_player(&s3, Some(track(1)), later);
        assert_eq!(p.and_then(|p| p.elapsed_ms), Some(90_000));
        let mut s4 = playing(status(1, 1), 0, 1, 91_000);
        s4.state = PlayState::Pause;
        let p = m.apply_player(&s4, Some(track(1)), later).unwrap();
        assert_eq!(p.state, PlayState::Pause);
        assert_eq!(p.elapsed_ms, Some(91_000));
    }

    #[test]
    fn extrapolation_runs_only_while_playing() {
        let t0 = Instant::now();
        let mut m = mirror_with(&[1], 1);
        m.apply_player(&playing(status(1, 1), 0, 1, 1_000), Some(track(1)), t0);
        assert_eq!(m.elapsed_now_ms(t0 + Duration::from_secs(2)), Some(3_000));
        let mut paused = playing(status(1, 1), 0, 1, 3_000);
        paused.state = PlayState::Pause;
        m.apply_player(&paused, Some(track(1)), t0);
        assert_eq!(m.elapsed_now_ms(t0 + Duration::from_secs(9)), Some(3_000));
    }

    #[test]
    fn options_and_audio_follow_the_status() {
        let t0 = Instant::now();
        let mut m = Mirror::new(t0);
        let mut s = status(1, 0);
        s.repeat = true;
        s.single = Single::Oneshot;
        s.crossfade_s = 4;
        s.audio = Some("48000:24:2".into());
        let p = m.apply_player(&s, None, t0).unwrap();
        assert!(p.options.repeat && p.options.crossfade_s == 4);
        assert_eq!(p.options.single, Single::Oneshot);
        assert_eq!(p.audio, None);
    }

    #[test]
    fn connection_changes_are_reported_once() {
        let mut m = Mirror::new(Instant::now());
        assert_eq!(m.set_connected(false), None);
        assert_eq!(m.set_connected(true), Some(MpdState { connected: true }));
        assert_eq!(m.set_connected(true), None);
    }

    #[test]
    fn snapshots_carry_everything() {
        let m = mirror_with(&[1, 2], 3);
        let snap = m.snapshot(vec![]);
        assert_eq!(snap.queue.tracks.len(), 2);
        assert!(!snap.mpd.connected);
    }
}
