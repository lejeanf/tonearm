//! The live player state: what the server last said (snapshot, then patches), the elapsed
//! time between events, and the optimistic changes a tap makes before the server confirms.
//!
//! The server is always right: every patch replaces what a tap guessed, and a refused command
//! asks for a fresh snapshot.

use std::time::Duration;

use leptos::prelude::*;
use tonearm_proto::{
    ActivityEntry, Command, Options, Patch, PlayState, Player, Queue, Single, Snapshot, Track,
};

use crate::perf;

/// How often the elapsed time of a running track is recomputed.
const TICK: Duration = Duration::from_millis(250);
/// The Activity entries kept in the browser.
const KEEP_ACTIVITY: usize = 100;

#[derive(Clone, Copy)]
pub struct Live {
    pub player: RwSignal<Player>,
    pub queue: RwSignal<Queue>,
    /// MPD is reachable from the server.
    pub mpd_up: RwSignal<bool>,
    /// A snapshot has arrived since the page loaded.
    pub ready: RwSignal<bool>,
    /// The WebSocket is down: everything shown is the last known state.
    pub stale: RwSignal<bool>,
    /// Milliseconds into the current track, moving while it plays.
    pub elapsed_ms: RwSignal<u32>,
    pub activity: RwSignal<Vec<ActivityEntry>>,
    /// `(performance.now() when the elapsed time was known, the elapsed time then)`.
    anchor: StoredValue<(f64, u32)>,
}

impl Live {
    pub fn new() -> Self {
        let live = Self {
            player: RwSignal::new(Player::default()),
            queue: RwSignal::new(Queue::default()),
            mpd_up: RwSignal::new(false),
            ready: RwSignal::new(false),
            stale: RwSignal::new(true),
            elapsed_ms: RwSignal::new(0),
            activity: RwSignal::new(Vec::new()),
            anchor: StoredValue::new((0.0, 0)),
        };
        // Lives as long as the page; the handle is dropped on purpose.
        let _ = set_interval_with_handle(move || live.tick(), TICK);
        live
    }

    fn reanchor(&self) {
        let base = self.player.with_untracked(|p| p.elapsed_ms).unwrap_or(0);
        self.anchor.set_value((perf::now(), base));
        self.elapsed_ms.set(base);
    }

    fn tick(&self) {
        let playing = self.player.with_untracked(|p| p.state == PlayState::Play);
        if !playing || self.stale.get_untracked() || !self.mpd_up.get_untracked() {
            return;
        }
        let (at, base) = self.anchor.get_value();
        let moved = (perf::now() - at).max(0.0) as u32;
        let mut ms = base.saturating_add(moved);
        let dur = self
            .player
            .with_untracked(|p| p.current.as_ref().and_then(|t| t.duration_ms));
        if let Some(d) = dur {
            ms = ms.min(d);
        }
        if ms != self.elapsed_ms.get_untracked() {
            self.elapsed_ms.set(ms);
        }
    }

    pub fn set_snapshot(&self, s: Snapshot) {
        self.player.set(s.player);
        self.queue.set(s.queue);
        self.mpd_up.set(s.mpd.connected);
        self.activity.set(s.activity);
        self.stale.set(false);
        self.reanchor();
        self.ready.set(true);
    }

    /// Fold a patch in. `false` when the queue patch does not fit (ask for a snapshot).
    pub fn apply_patch(&self, p: Patch) -> bool {
        let mut fits = true;
        if let Some(q) = &p.queue {
            self.queue.update(|queue| fits = queue.apply(q));
        }
        if let Some(m) = p.mpd {
            self.mpd_up.set(m.connected);
        }
        if let Some(player) = p.player {
            self.player.set(player);
            self.reanchor();
        }
        if !p.activity.is_empty() {
            self.activity.update(|log| merge_activity(log, p.activity));
        }
        fits
    }

    /// The WebSocket went away.
    pub fn mark_stale(&self) {
        self.stale.set(true);
    }

    /// Show the effect of `cmd` at once; the next server event replaces it.
    pub fn optimistic(&self, cmd: &Command) {
        let before = self.player.get_untracked().state;
        self.player.update(|p| {
            self.queue
                .update(|q| apply_optimistic(p, q, cmd, self.elapsed_ms.get_untracked()))
        });
        let after = self.player.with_untracked(|p| (p.state, p.elapsed_ms));
        if before != after.0 || matches!(cmd, Command::Seek { .. }) {
            self.reanchor_from(after.1);
        }
    }

    fn reanchor_from(&self, ms: Option<u32>) {
        let base = ms.unwrap_or(0);
        self.anchor.set_value((perf::now(), base));
        self.elapsed_ms.set(base);
    }

    // ------------------------------------------------------------- derived views ---

    pub fn current(&self) -> Option<Track> {
        self.player.with(|p| p.current.clone())
    }

    /// Index of the current track in the queue, found by its id (positions shift).
    pub fn current_index(&self) -> Option<usize> {
        let id = self.player.with(|p| p.current.as_ref().map(|t| t.id))?;
        self.queue
            .with(|q| q.tracks.iter().position(|t| t.id == id))
    }

    pub fn is_playing(&self) -> bool {
        self.player.with(|p| p.state == PlayState::Play)
    }
}

/// The change a tap makes before the server answers.
pub fn apply_optimistic(p: &mut Player, q: &mut Queue, cmd: &Command, elapsed_ms: u32) {
    match cmd {
        Command::Play => {
            if p.state == PlayState::Pause {
                p.state = PlayState::Play;
            }
        }
        Command::Pause => {
            if p.state == PlayState::Play {
                p.state = PlayState::Pause;
                p.elapsed_ms = Some(elapsed_ms);
            }
        }
        Command::Toggle => match p.state {
            PlayState::Play => {
                p.state = PlayState::Pause;
                p.elapsed_ms = Some(elapsed_ms);
            }
            PlayState::Pause => p.state = PlayState::Play,
            PlayState::Stop => {}
        },
        Command::Seek { ms } => {
            if p.current.is_some() {
                p.elapsed_ms = Some(*ms);
            }
        }
        Command::QueueRemove { id } => q.tracks.retain(|t| t.id != *id),
        Command::QueueMove { id, to } => {
            if let Some(from) = q.tracks.iter().position(|t| t.id == *id) {
                let to = (*to as usize).min(q.tracks.len().saturating_sub(1));
                let t = q.tracks.remove(from);
                q.tracks.insert(to, t);
            }
        }
        Command::QueueClear => q.tracks.clear(),
        Command::SetOptions {
            repeat,
            random,
            single,
            consume,
            crossfade_s,
        } => {
            let o = &mut p.options;
            if let Some(v) = repeat {
                o.repeat = *v;
            }
            if let Some(v) = random {
                o.random = *v;
            }
            if let Some(v) = single {
                o.single = *v;
            }
            if let Some(v) = consume {
                o.consume = *v;
            }
            if let Some(v) = crossfade_s {
                o.crossfade_s = *v;
            }
        }
        // Next, previous and play-from-here change the track: only the server knows which.
        _ => {}
    }
}

/// New entries append; a merged one (same id, higher count) replaces its older self.
pub fn merge_activity(log: &mut Vec<ActivityEntry>, new: Vec<ActivityEntry>) {
    for e in new {
        match log.iter_mut().find(|x| x.id == e.id) {
            Some(slot) => *slot = e,
            None => log.push(e),
        }
    }
    if log.len() > KEEP_ACTIVITY {
        let cut = log.len() - KEEP_ACTIVITY;
        log.drain(..cut);
    }
}

/// The repeat button's three states: 0 off, 1 repeat all, 2 repeat one.
pub fn repeat_mode(o: &Options) -> u8 {
    match (o.repeat, o.single) {
        (true, Single::On) => 2,
        (true, _) => 1,
        _ => 0,
    }
}

/// The command that moves the repeat button to its next state.
pub fn next_repeat(o: &Options) -> Command {
    let (repeat, single) = match repeat_mode(o) {
        0 => (true, Single::Off),
        1 => (true, Single::On),
        _ => (false, Single::Off),
    };
    Command::SetOptions {
        repeat: Some(repeat),
        random: None,
        single: Some(single),
        consume: None,
        crossfade_s: None,
    }
}

/// `3:07`, or `1:02:03` for an hour or more.
pub fn fmt_ms(ms: u32) -> String {
    let s = ms / 1000;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, (s / 60) % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

/// "1 h 12 min" / "42 min".
pub fn fmt_total(ms: u64) -> String {
    let m = (ms / 1000 + 30) / 60;
    if m >= 60 {
        format!("{} h {:02} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

/// MPD's `rate:bits:channels` as people say it: `44.1 kHz · 16 bit`. `None` for anything
/// that does not look like that (DSD and float formats carry letters).
pub fn fmt_audio(a: &str) -> Option<String> {
    let mut it = a.split(':');
    let rate: u32 = it.next()?.parse().ok()?;
    let bits: u32 = it.next()?.parse().ok()?;
    it.next()?.parse::<u32>().ok()?;
    if rate == 0 || bits == 0 {
        return None;
    }
    let khz = if rate.rem_euclid(1000) == 0 {
        format!("{}", rate / 1000)
    } else {
        format!("{:.1}", f64::from(rate) / 1000.0)
    };
    Some(format!("{khz} kHz · {bits} bit"))
}

/// Progress of the current track in percent, for the bar's thin line.
pub fn percent(elapsed_ms: u32, duration_ms: Option<u32>) -> u32 {
    match duration_ms {
        Some(d) if d > 0 => (u64::from(elapsed_ms.min(d)) * 100 / u64::from(d)) as u32,
        _ => 0,
    }
}

impl Default for Live {
    fn default() -> Self {
        Self::new()
    }
}

pub fn live() -> Live {
    expect_context::<Live>()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::{Severity, Source};

    fn track(id: u32) -> Track {
        Track {
            id,
            uri: format!("a/{id}.flac"),
            title: format!("T{id}"),
            artist: "A".into(),
            album: "B".into(),
            name: String::new(),
            duration_ms: Some(200_000),
        }
    }

    fn queue(ids: &[u32]) -> Queue {
        Queue {
            version: 1,
            tracks: ids.iter().map(|&i| track(i)).collect(),
        }
    }

    fn playing() -> Player {
        Player {
            state: PlayState::Play,
            current: Some(track(1)),
            position: Some(0),
            elapsed_ms: Some(1000),
            ..Player::default()
        }
    }

    #[test]
    fn a_tap_on_play_pause_shows_at_once() {
        let (mut p, mut q) = (playing(), queue(&[1, 2]));
        apply_optimistic(&mut p, &mut q, &Command::Toggle, 42_000);
        assert_eq!(p.state, PlayState::Pause);
        assert_eq!(p.elapsed_ms, Some(42_000), "the time it stopped at");
        apply_optimistic(&mut p, &mut q, &Command::Toggle, 42_000);
        assert_eq!(p.state, PlayState::Play);
        // Stopped: the server decides what plays.
        let mut stopped = Player::default();
        apply_optimistic(&mut stopped, &mut q, &Command::Toggle, 0);
        assert_eq!(stopped.state, PlayState::Stop);
    }

    #[test]
    fn queue_taps_edit_the_local_queue() {
        let mut p = playing();
        let mut q = queue(&[1, 2, 3, 4]);
        apply_optimistic(&mut p, &mut q, &Command::QueueRemove { id: 2 }, 0);
        assert_eq!(ids(&q), [1, 3, 4]);
        apply_optimistic(&mut p, &mut q, &Command::QueueMove { id: 4, to: 0 }, 0);
        assert_eq!(ids(&q), [4, 1, 3]);
        apply_optimistic(&mut p, &mut q, &Command::QueueMove { id: 4, to: 99 }, 0);
        assert_eq!(ids(&q), [1, 3, 4]);
        apply_optimistic(&mut p, &mut q, &Command::QueueClear, 0);
        assert!(q.tracks.is_empty());
    }

    fn ids(q: &Queue) -> Vec<u32> {
        q.tracks.iter().map(|t| t.id).collect()
    }

    #[test]
    fn a_seek_moves_the_time_and_options_flip() {
        let (mut p, mut q) = (playing(), queue(&[1]));
        apply_optimistic(&mut p, &mut q, &Command::Seek { ms: 90_000 }, 0);
        assert_eq!(p.elapsed_ms, Some(90_000));
        let next = next_repeat(&p.options);
        apply_optimistic(&mut p, &mut q, &next, 0);
        assert!(p.options.repeat);
    }

    #[test]
    fn the_repeat_button_cycles_off_all_one() {
        let mut o = Options::default();
        assert_eq!(repeat_mode(&o), 0);
        let mut seen = vec![];
        for _ in 0..3 {
            let Command::SetOptions {
                repeat: Some(r),
                single: Some(s),
                ..
            } = next_repeat(&o)
            else {
                panic!("not options");
            };
            o.repeat = r;
            o.single = s;
            seen.push(repeat_mode(&o));
        }
        assert_eq!(seen, [1, 2, 0]);
        // `single` on its own (repeat off) is not "repeat one".
        let single_only = Options {
            single: Single::On,
            ..Options::default()
        };
        assert_eq!(repeat_mode(&single_only), 0);
    }

    #[test]
    fn activity_merges_by_id_and_is_capped() {
        let entry = |id: u64, count: u32| ActivityEntry {
            id,
            ts_ms: 0,
            severity: Severity::Warn,
            source: Source::Mpd,
            code: "mpd.disconnected".into(),
            message: "x".into(),
            detail: None,
            retriable: true,
            action: None,
            count,
        };
        let mut log = vec![entry(1, 1)];
        merge_activity(&mut log, vec![entry(1, 2), entry(2, 1)]);
        assert_eq!(log.len(), 2);
        assert_eq!(log[0].count, 2);
        let many = (3..300).map(|i| entry(i, 1)).collect();
        merge_activity(&mut log, many);
        assert_eq!(log.len(), KEEP_ACTIVITY);
        assert_eq!(log.last().map(|e| e.id), Some(299));
    }

    #[test]
    fn audio_formats_are_readable() {
        assert_eq!(
            fmt_audio("44100:16:2").as_deref(),
            Some("44.1 kHz · 16 bit")
        );
        assert_eq!(fmt_audio("96000:24:2").as_deref(), Some("96 kHz · 24 bit"));
        assert_eq!(
            fmt_audio("192000:32:2").as_deref(),
            Some("192 kHz · 32 bit")
        );
        for bad in ["", "44100", "44100:f:2", "dsd64:2", "0:16:2", "44100:16"] {
            assert_eq!(fmt_audio(bad), None, "{bad}");
        }
    }

    #[test]
    fn times_read_like_a_player() {
        assert_eq!(fmt_ms(0), "0:00");
        assert_eq!(fmt_ms(187_900), "3:07");
        assert_eq!(fmt_ms(3_723_000), "1:02:03");
        assert_eq!(fmt_total(42 * 60_000), "42 min");
        assert_eq!(fmt_total(72 * 60_000), "1 h 12 min");
        assert_eq!(percent(50_000, Some(200_000)), 25);
        assert_eq!(percent(500_000, Some(200_000)), 100);
        assert_eq!(percent(5, None), 0);
        assert_eq!(percent(5, Some(0)), 0);
    }
}
