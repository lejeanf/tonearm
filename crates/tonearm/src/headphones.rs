//! The second sound card's volume, turned on the card itself with `amixer`.
//!
//! MPD has one volume, and its own `setvol` reaches every output that has a mixer, so the
//! headphones output has none (`mixer_type "none"`); this module owns that card's control.

use std::sync::{Arc, Mutex};
use std::time::Duration;

use tokio::sync::{mpsc, oneshot, watch};
use tonearm_proto::HeadphonesState;

use crate::host::{self, Host};
use crate::room::Outcome;

/// Where unmuting goes back to when the card has no mute switch and its level was lost.
const UNMUTE_PERCENT: u8 = 25;
const POLL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmd {
    Volume(u8),
    Mute(bool),
}

/// Runs `amixer` with the given arguments; `None` when it fails.
type Amixer = dyn Fn(&[&str]) -> Option<String> + Send + Sync;

struct Target {
    device: String,
    control: String,
    /// The control has a mute switch; else muting sets the level to 0.
    switch: bool,
}

/// What `amixer sget` says: the level and, when there is a switch, whether it is on.
fn parse_level(text: &str) -> Option<(u8, Option<bool>)> {
    let line = text.lines().find(|l| l.contains("%]"))?;
    let end = line.find("%]")?;
    let level = line[..end].rsplit('[').next()?.parse::<u8>().ok()?;
    let on = if line.contains("[off]") {
        Some(false)
    } else {
        line.contains("[on]").then_some(true)
    };
    Some((level.min(100), on))
}

struct Inner {
    run: Box<Amixer>,
    host: Arc<Host>,
    /// The level a card without a mute switch returns to, while it sits at 0.
    muted_from: Mutex<Option<u8>>,
    state: watch::Sender<HeadphonesState>,
}

impl Inner {
    fn target(&self) -> Option<Target> {
        let output = self.host.info().output?;
        let device = host::control_device(&output.headphones)?;
        let contents = (self.run)(&["-D", &device, "scontents"])?;
        let control = host::playback_control(&contents)?;
        let switch = contents
            .split("Simple mixer control ")
            .find(|c| c.starts_with(&format!("'{control}',0")))
            .is_some_and(|c| c.contains("pswitch"));
        Some(Target {
            device,
            control,
            switch,
        })
    }

    fn card_level(&self, t: &Target) -> Option<(u8, Option<bool>)> {
        parse_level(&(self.run)(&["-D", &t.device, "sget", &t.control])?)
    }

    fn read(&self, t: &Target) -> Option<HeadphonesState> {
        let (level, on) = self.card_level(t)?;
        let from = *self.muted_from.lock().unwrap_or_else(|p| p.into_inner());
        Some(HeadphonesState {
            available: true,
            volume: from.unwrap_or(level),
            muted: on == Some(false) || from.is_some(),
        })
    }

    fn publish(&self) {
        let next = self
            .target()
            .and_then(|t| self.read(&t))
            .unwrap_or_default();
        self.state.send_if_modified(|s| {
            let changed = *s != next;
            *s = next;
            changed
        });
    }

    fn apply(&self, cmd: Cmd) -> Result<(), String> {
        let t = self
            .target()
            .ok_or("The headphones card has no volume control")?;
        let set = |value: &str| {
            (self.run)(&["-D", &t.device, "sset", &t.control, value])
                .map(|_| ())
                .ok_or_else(|| "The headphones card did not accept the change".to_owned())
        };
        let mut from = self.muted_from.lock().unwrap_or_else(|p| p.into_inner());
        match cmd {
            Cmd::Volume(p) if from.is_some() => *from = Some(p.min(100)),
            Cmd::Volume(p) => set(&format!("{}%", p.min(100)))?,
            Cmd::Mute(true) if t.switch => set("mute")?,
            Cmd::Mute(true) => {
                let level = self.card_level(&t).map_or(UNMUTE_PERCENT, |l| l.0);
                set("0%")?;
                *from = Some(level);
            }
            Cmd::Mute(false) if t.switch => set("unmute")?,
            Cmd::Mute(false) => {
                let back = from.filter(|v| *v > 0).unwrap_or(UNMUTE_PERCENT);
                set(&format!("{back}%"))?;
                *from = None;
            }
        }
        drop(from);
        self.publish();
        Ok(())
    }
}

#[derive(Clone)]
pub struct Headphones {
    inner: Arc<Inner>,
    queue: mpsc::UnboundedSender<(Cmd, oneshot::Sender<Result<(), String>>)>,
}

impl Headphones {
    /// Starts the worker that runs commands in order and the poll that follows the card chosen
    /// in Settings. Needs a Tokio runtime.
    pub fn start(host: Arc<Host>) -> Self {
        Self::with(host, Box::new(amixer))
    }

    fn with(host: Arc<Host>, run: Box<Amixer>) -> Self {
        let inner = Arc::new(Inner {
            run,
            host,
            muted_from: Mutex::new(None),
            state: watch::channel(HeadphonesState::default()).0,
        });
        let (queue, mut commands) =
            mpsc::unbounded_channel::<(Cmd, oneshot::Sender<Result<(), String>>)>();
        let worker = inner.clone();
        tokio::spawn(async move {
            while let Some((cmd, reply)) = commands.recv().await {
                let job = worker.clone();
                let done = tokio::task::spawn_blocking(move || job.apply(cmd))
                    .await
                    .unwrap_or_else(|_| Err("The headphones volume failed".to_owned()));
                let _ = reply.send(done);
            }
        });
        let poll = inner.clone();
        tokio::spawn(async move {
            let mut device: Option<String> = None;
            loop {
                let job = poll.clone();
                let seen = device.clone();
                let now = tokio::task::spawn_blocking(move || {
                    let now = job.host.info().output.map(|o| o.headphones);
                    if now != seen {
                        job.publish();
                    }
                    now
                })
                .await;
                let Ok(now) = now else { break };
                device = now;
                tokio::time::sleep(POLL).await;
            }
        });
        Self { inner, queue }
    }

    pub fn subscribe(&self) -> watch::Receiver<HeadphonesState> {
        self.inner.state.subscribe()
    }

    pub fn submit(&self, cmd: Cmd) -> Outcome {
        let (reply, answer) = oneshot::channel();
        if let Err(lost) = self.queue.send((cmd, reply)) {
            let _ = lost
                .0
                .1
                .send(Err("The headphones volume is not available".to_owned()));
        }
        Outcome::new(answer)
    }
}

fn amixer(args: &[&str]) -> Option<String> {
    let out = std::process::Command::new("amixer")
        .args(args)
        .output()
        .ok()?;
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_level_and_switch_come_from_amixer() {
        let text = "Simple mixer control 'PCM',0\n  Capabilities: pvolume pswitch\n  Front Left: Playback 200 [78%] [-8.00dB] [off]\n";
        assert_eq!(parse_level(text), Some((78, Some(false))));
        let plain = "  Mono: Playback 10 [100%] [0.00dB]\n";
        assert_eq!(parse_level(plain), Some((100, None)));
        assert_eq!(parse_level("nothing here"), None);
    }
}
