//! The second sound card's volume, turned through the mixer service (`crate::mixer`).
//!
//! MPD has one volume, and its own `setvol` reaches every output that has a mixer, so the
//! headphones output has none (`mixer_type "none"`); this module owns that card's control.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tonearm_proto::HeadphonesState;

use crate::coalesce::{Coalescer, Outcome};
use crate::host::{self, Host};
use crate::mixer::{Card, Socket};

/// Where unmuting goes back to when the card has no mute switch and its level was lost.
const UNMUTE_PERCENT: u8 = 25;
const POLL: Duration = Duration::from_secs(5);
/// Two writes to the card are at least this far apart.
const MIN_WRITE_INTERVAL: Duration = Duration::from_millis(50);
/// Commands waiting for the worker; more are refused.
const QUEUE: usize = 32;
const NO_CARD: &str = "The headphones card is not available";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Volume(u8),
    Mute(bool),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Slot {
    Volume,
    Mute,
}

/// A mute never overtakes a level write.
fn after(slot: Slot) -> Option<Slot> {
    (slot == Slot::Mute).then_some(Slot::Volume)
}

/// What the card is, as far as commands need to know.
#[derive(Debug, Clone, Copy, Default)]
struct Model {
    state: HeadphonesState,
    /// Muting is the card's own switch; else it sets the level to 0.
    switch: bool,
}

struct Inner {
    card: Box<dyn Card>,
    host: Arc<Host>,
    model: Mutex<Model>,
    state: watch::Sender<HeadphonesState>,
}

impl Inner {
    fn model(&self) -> Model {
        *self.model.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn store(&self, model: Model) {
        *self.model.lock().unwrap_or_else(|p| p.into_inner()) = model;
        self.state.send_if_modified(|s| {
            let changed = *s != model.state;
            *s = model.state;
            changed
        });
    }

    /// The card chosen in Settings, as the mixer service names it.
    fn card_id(&self) -> Option<String> {
        let output = self.host.info().output?;
        let device = host::control_device(&output.headphones)?;
        device.strip_prefix("hw:").map(str::to_owned)
    }

    /// Reads the card: what the interface shows after a start or a change of card.
    fn refresh(&self) {
        let model = self
            .card_id()
            .and_then(|id| self.card.level(&id).ok())
            .map(|l| Model {
                switch: l.on.is_some(),
                state: HeadphonesState {
                    available: true,
                    volume: l.percent,
                    muted: l.on == Some(false) || (l.on.is_none() && l.percent == 0),
                },
            })
            .unwrap_or_default();
        self.store(model);
    }

    fn apply(&self, cmd: Cmd) -> Result<(), String> {
        let id = self.card_id().ok_or(NO_CARD)?;
        let mut model = self.model();
        if !model.state.available {
            return Err(NO_CARD.to_owned());
        }
        let state = &mut model.state;
        match cmd {
            Cmd::Volume(p) if state.muted && !model.switch => state.volume = p.min(100),
            Cmd::Volume(p) => {
                self.card.set(&id, p.min(100))?;
                state.volume = p.min(100);
            }
            Cmd::Mute(true) if model.switch => {
                self.card.switch(&id, false)?;
                state.muted = true;
            }
            Cmd::Mute(true) => {
                self.card.set(&id, 0)?;
                state.muted = true;
            }
            Cmd::Mute(false) if model.switch => {
                self.card.switch(&id, true)?;
                state.muted = false;
            }
            Cmd::Mute(false) => {
                let back = if state.volume > 0 {
                    state.volume
                } else {
                    UNMUTE_PERCENT
                };
                self.card.set(&id, back)?;
                state.volume = back;
                state.muted = false;
            }
        }
        self.store(model);
        Ok(())
    }
}

type Reply = oneshot::Sender<Result<(), String>>;

#[derive(Clone)]
pub struct Headphones {
    inner: Arc<Inner>,
    queue: mpsc::Sender<(Cmd, Reply)>,
}

impl Headphones {
    /// Starts the worker that writes to the card (a drag becomes a few writes, the last value
    /// winning) and the poll that follows the card chosen in Settings. Needs a Tokio runtime.
    pub fn start(host: Arc<Host>, socket: std::path::PathBuf) -> Self {
        Self::with(host, Box::new(Socket::new(socket)))
    }

    fn with(host: Arc<Host>, card: Box<dyn Card>) -> Self {
        let inner = Arc::new(Inner {
            card,
            host,
            model: Mutex::default(),
            state: watch::channel(HeadphonesState::default()).0,
        });
        let (queue, commands) = mpsc::channel(QUEUE);
        tokio::spawn(work(inner.clone(), commands));
        tokio::spawn(follow(inner.clone()));
        Self { inner, queue }
    }

    pub fn subscribe(&self) -> watch::Receiver<HeadphonesState> {
        self.inner.state.subscribe()
    }

    pub fn submit(&self, cmd: Cmd) -> Outcome {
        let (reply, answer) = oneshot::channel();
        if let Err(lost) = self.queue.try_send((cmd, reply)) {
            let (_, reply) = lost.into_inner();
            let _ = reply.send(Err("The headphones volume is busy, try again".to_owned()));
        }
        Outcome::new(answer, NO_CARD)
    }
}

async fn work(inner: Arc<Inner>, mut commands: mpsc::Receiver<(Cmd, Reply)>) {
    let mut coalescer: Coalescer<Slot, Reply> =
        Coalescer::new(MIN_WRITE_INTERVAL).with_after(after);
    loop {
        let wait = coalescer
            .next_due()
            .map(|t| t.saturating_duration_since(Instant::now()));
        tokio::select! {
            next = commands.recv() => match next {
                Some(command) => push(&mut coalescer, command),
                None => return,
            },
            () = tokio::time::sleep(wait.unwrap_or_default()), if wait.is_some() => {}
        }
        while let Ok(command) = commands.try_recv() {
            push(&mut coalescer, command);
        }
        for (slot, value, waiters) in coalescer.due(Instant::now()) {
            let cmd = match slot {
                Slot::Volume => Cmd::Volume(u8::try_from(value).unwrap_or(100)),
                Slot::Mute => Cmd::Mute(value != 0),
            };
            let job = inner.clone();
            let done = tokio::task::spawn_blocking(move || job.apply(cmd))
                .await
                .unwrap_or_else(|_| Err(NO_CARD.to_owned()));
            coalescer.finished(slot);
            for waiter in waiters {
                let _ = waiter.send(done.clone());
            }
        }
    }
}

fn push(coalescer: &mut Coalescer<Slot, Reply>, (cmd, reply): (Cmd, Reply)) {
    match cmd {
        Cmd::Volume(p) => coalescer.push(Slot::Volume, i32::from(p), reply),
        Cmd::Mute(on) => coalescer.push(Slot::Mute, i32::from(on), reply),
    }
}

/// Reads the card again when the one chosen in Settings changes.
async fn follow(inner: Arc<Inner>) {
    let mut seen: Option<Option<String>> = None;
    loop {
        let job = inner.clone();
        let before = seen.clone();
        let now = tokio::task::spawn_blocking(move || {
            let now = job.card_id();
            if before.as_ref() != Some(&now) {
                job.refresh();
            }
            now
        })
        .await;
        let Ok(now) = now else { return };
        seen = Some(now);
        tokio::time::sleep(POLL).await;
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex as Lock;

    use super::*;
    use crate::mixer::Level;

    /// A card kept in memory; `fail` makes every write fail.
    struct Fake {
        level: Lock<(u8, Option<bool>)>,
        writes: Lock<Vec<String>>,
        fail: bool,
        dir: Lock<Option<std::path::PathBuf>>,
    }

    impl Drop for Fake {
        fn drop(&mut self) {
            if let Some(dir) = self.dir.lock().unwrap().take() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }

    impl Card for Fake {
        fn level(&self, _: &str) -> Result<Level, String> {
            let (percent, on) = *self.level.lock().unwrap();
            Ok(Level { percent, on })
        }
        fn set(&self, _: &str, percent: u8) -> Result<(), String> {
            if self.fail {
                return Err("down".into());
            }
            self.level.lock().unwrap().0 = percent;
            self.writes.lock().unwrap().push(format!("set {percent}"));
            Ok(())
        }
        fn switch(&self, _: &str, on: bool) -> Result<(), String> {
            if self.fail {
                return Err("down".into());
            }
            self.level.lock().unwrap().1 = Some(on);
            self.writes.lock().unwrap().push(format!("switch {on}"));
            Ok(())
        }
    }

    fn inner(level: (u8, Option<bool>), fail: bool) -> (Inner, Arc<Fake>) {
        let fake = Arc::new(Fake {
            level: Lock::new(level),
            writes: Lock::default(),
            fail,
            dir: Lock::default(),
        });
        struct Shared(Arc<Fake>);
        impl Card for Shared {
            fn level(&self, c: &str) -> Result<Level, String> {
                self.0.level(c)
            }
            fn set(&self, c: &str, p: u8) -> Result<(), String> {
                self.0.set(c, p)
            }
            fn switch(&self, c: &str, on: bool) -> Result<(), String> {
                self.0.switch(c, on)
            }
        }
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-hp-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        *fake.dir.lock().unwrap() = Some(dir.clone());
        let status = r#"{"job":null,"bundled_mpd":true,"output":{"kind":"alsa","device":"hw:0,0","headphones":"hw:1,0"},"devices":[]}"#;
        std::fs::write(dir.join(host::STATUS_FILE), status).unwrap();
        let inner = Inner {
            card: Box::new(Shared(fake.clone())),
            host: Arc::new(Host::new(Some(dir), std::path::PathBuf::from("/m"))),
            model: Mutex::default(),
            state: watch::channel(HeadphonesState::default()).0,
        };
        inner.refresh();
        (inner, fake)
    }

    fn shown(i: &Inner) -> (u8, bool) {
        let s = i.model().state;
        (s.volume, s.muted)
    }

    #[test]
    fn a_card_with_a_switch_is_muted_by_it_and_keeps_its_level() {
        let (i, card) = inner((60, Some(true)), false);
        assert_eq!(shown(&i), (60, false));
        i.apply(Cmd::Volume(40)).unwrap();
        i.apply(Cmd::Mute(true)).unwrap();
        assert_eq!(shown(&i), (40, true));
        i.apply(Cmd::Volume(30)).unwrap();
        i.apply(Cmd::Mute(false)).unwrap();
        assert_eq!(shown(&i), (30, false));
        assert_eq!(
            *card.writes.lock().unwrap(),
            ["set 40", "switch false", "set 30", "switch true"]
        );
    }

    #[test]
    fn a_card_without_a_switch_goes_to_zero_and_comes_back_to_the_level() {
        let (i, card) = inner((60, None), false);
        i.apply(Cmd::Mute(true)).unwrap();
        assert_eq!(shown(&i), (60, true));
        assert_eq!(card.level.lock().unwrap().0, 0);
        i.apply(Cmd::Volume(35)).unwrap();
        assert_eq!(card.level.lock().unwrap().0, 0);
        i.apply(Cmd::Mute(false)).unwrap();
        assert_eq!(shown(&i), (35, false));
        assert_eq!(card.level.lock().unwrap().0, 35);
    }

    #[test]
    fn a_card_found_at_zero_after_a_restart_unmutes_to_a_default() {
        let (i, card) = inner((0, None), false);
        assert_eq!(shown(&i), (0, true));
        i.apply(Cmd::Mute(false)).unwrap();
        assert_eq!(shown(&i), (UNMUTE_PERCENT, false));
        assert_eq!(card.level.lock().unwrap().0, UNMUTE_PERCENT);
    }

    #[test]
    fn a_failing_card_changes_nothing_and_says_so() {
        let (i, _) = inner((60, Some(true)), true);
        assert_eq!(i.apply(Cmd::Volume(10)), Err("down".to_owned()));
        assert_eq!(i.apply(Cmd::Mute(true)), Err("down".to_owned()));
        assert_eq!(shown(&i), (60, false));
    }

    #[test]
    fn no_card_chosen_means_unavailable() {
        let (i, _) = inner((60, None), false);
        let none = Inner {
            card: Box::new(Fake {
                level: Lock::default(),
                writes: Lock::default(),
                fail: false,
                dir: Lock::default(),
            }),
            host: Arc::new(Host::new(None, std::path::PathBuf::from("/m"))),
            model: Mutex::default(),
            state: watch::channel(HeadphonesState::default()).0,
        };
        none.refresh();
        assert!(!none.model().state.available);
        assert_eq!(none.apply(Cmd::Volume(5)), Err(NO_CARD.to_owned()));
        assert!(i.model().state.available);
    }
}
