//! The music folder and the audio output, changed from the interface. The files are root's, so
//! the service writes a request into its state directory and `tonearm host-apply` (root, see
//! [`apply`]) carries it out. See docs/ARCHITECTURE.md, "Host helper".

pub mod apply;
pub mod files;
pub mod probe;
pub mod setup;

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tonearm_proto::host::{Device, HostInfo, Job, JobKind, JobState, Output, folder_path};

pub const REQUEST_FILE: &str = "host-request";
pub const STATUS_FILE: &str = "host-status.json";
/// A helper that said nothing for this long is not coming.
const HELPER_TIMEOUT: Duration = Duration::from_secs(90);

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "do", rename_all = "lowercase", deny_unknown_fields)]
pub enum Action {
    Refresh,
    Test { path: String },
    Folder { path: String },
    Output { output: Output },
}

impl Action {
    fn kind(&self) -> JobKind {
        match self {
            Self::Refresh => JobKind::Refresh,
            Self::Test { .. } => JobKind::Test,
            Self::Folder { .. } => JobKind::Folder,
            Self::Output { .. } => JobKind::Output,
        }
    }

    /// Refused here as well as by the helper, so the user hears at once.
    fn checked(self) -> Result<Self, String> {
        Ok(match self {
            Self::Refresh => Self::Refresh,
            Self::Test { path } => Self::Test {
                path: folder_path(&path)?,
            },
            Self::Folder { path } => Self::Folder {
                path: folder_path(&path)?,
            },
            Self::Output { output } => Self::Output {
                output: output.checked()?,
            },
        })
    }
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub id: u64,
    #[serde(flatten)]
    pub action: Action,
}

/// Written by the helper, read by the server.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct Status {
    pub job: Option<Job>,
    pub bundled_mpd: bool,
    pub output: Option<Output>,
    pub devices: Vec<Device>,
}

pub fn read_status(state_dir: &Path) -> Option<Status> {
    let raw = crate::fsutil::read_limited(&state_dir.join(STATUS_FILE), 64 * 1024).ok()?;
    serde_json::from_slice(&raw).ok()
}

/// The playback devices from ALSA's `pcm` and `cards` lists.
fn parse_devices(pcm: &str, cards: &str) -> Vec<Device> {
    let card_name = |n: u32| {
        cards.lines().find_map(|l| {
            let (index, rest) = l.trim().split_once(' ')?;
            (index.parse() == Ok(n)).then(|| rest.split(" - ").nth(1))?
        })
    };
    pcm.lines()
        .filter(|l| l.contains("playback"))
        .filter_map(|l| {
            let mut fields = l.split(':');
            let (card, device) = fields.next()?.split_once('-')?;
            let (card, device) = (card.parse::<u32>().ok()?, device.parse::<u32>().ok()?);
            let pcm_name = fields.next()?.trim();
            let name = match card_name(card) {
                Some(c) => format!("{}: {pcm_name}", c.trim()),
                None => pcm_name.to_owned(),
            };
            Some(Device {
                id: format!("hw:{card},{device}"),
                name,
            })
        })
        .collect()
}

pub fn devices() -> Vec<Device> {
    let read = |p| std::fs::read_to_string(p).unwrap_or_default();
    parse_devices(&read("/proc/asound/pcm"), &read("/proc/asound/cards"))
}

/// The user the server runs as, for messages.
pub fn user_name() -> String {
    std::env::var("USER")
        .ok()
        .filter(|u| !u.is_empty())
        .unwrap_or_else(|| "tonearm".to_owned())
}

#[derive(Debug, Default)]
struct State {
    last_id: u64,
    /// Asked of the helper and not answered yet.
    pending: Option<(u64, JobKind, Instant)>,
    /// A test run by the server itself, without a helper.
    local: Option<Job>,
}

/// The server's side.
#[derive(Debug)]
pub struct Host {
    state_dir: Option<PathBuf>,
    folder: PathBuf,
    state: Arc<Mutex<State>>,
}

fn lock(state: &Mutex<State>) -> std::sync::MutexGuard<'_, State> {
    state.lock().unwrap_or_else(|p| p.into_inner())
}

impl Host {
    pub fn new(state_dir: Option<PathBuf>, folder: PathBuf) -> Self {
        Self {
            state_dir,
            folder,
            state: Arc::default(),
        }
    }

    fn status(&self) -> Option<Status> {
        self.state_dir.as_deref().and_then(read_status)
    }

    pub fn info(&self) -> HostInfo {
        let status = self.status();
        let helper = status.is_some();
        let status = status.unwrap_or_default();
        let mut state = lock(&self.state);
        let answered = |id| status.job.as_ref().is_some_and(|j| j.id == id);
        let job = match state.pending {
            Some((id, ..)) if answered(id) => {
                if status
                    .job
                    .as_ref()
                    .is_some_and(|j| j.state != JobState::Running)
                {
                    state.pending = None;
                }
                status.job.clone()
            }
            Some((id, kind, since)) => Some(if since.elapsed() < HELPER_TIMEOUT {
                Job {
                    id,
                    kind,
                    state: JobState::Running,
                    message: String::new(),
                    report: None,
                }
            } else {
                Job {
                    id,
                    kind,
                    state: JobState::Failed,
                    message: "The helper did not answer: check systemctl status tonearm-host.path on the server".into(),
                    report: None,
                }
            }),
            None if helper => status.job.clone(),
            None => state.local.clone(),
        };
        HostInfo {
            helper,
            folder: self.folder.to_string_lossy().into_owned(),
            bundled_mpd: status.bundled_mpd,
            output: status.output,
            devices: status.devices,
            job,
        }
    }

    /// Starts an action; the result appears in [`Host::info`] under the returned id.
    pub fn submit(&self, action: Action) -> Result<u64, String> {
        let action = action.checked()?;
        let status = self.status();
        let helper = status.is_some();
        let since_epoch = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default();
        // Its id is the time it was asked: a restart of the server does not forget it.
        if status.and_then(|s| s.job).is_some_and(|j| {
            j.state == JobState::Running
                && since_epoch.saturating_sub(Duration::from_millis(j.id)) < HELPER_TIMEOUT
        }) {
            return Err("Tonearm is still working on the last change".into());
        }
        let kind = action.kind();
        let mut state = lock(&self.state);
        let busy = |j: &Job| j.state == JobState::Running;
        if state
            .pending
            .is_some_and(|(_, _, since)| since.elapsed() < HELPER_TIMEOUT)
            || state.local.as_ref().is_some_and(busy)
        {
            drop(state);
            // An answered request is no longer pending.
            let info = self.info();
            if info.job.as_ref().is_some_and(busy) {
                return Err("Tonearm is still working on the last change".into());
            }
            state = lock(&self.state);
        }
        let now = u64::try_from(since_epoch.as_millis()).unwrap_or_default();
        let id = now.max(state.last_id + 1);
        state.last_id = id;
        match (&self.state_dir, helper, action) {
            (Some(dir), true, action) => {
                let json =
                    serde_json::to_vec(&Request { id, action }).map_err(|e| e.to_string())?;
                crate::fsutil::write_atomic(&dir.join(REQUEST_FILE), &json, 0o600).map_err(
                    |e| {
                        tracing::warn!(error = %e, "cannot write the helper request");
                        "Could not ask the server's helper".to_owned()
                    },
                )?;
                state.pending = Some((id, kind, Instant::now()));
            }
            (_, _, Action::Test { path }) => {
                state.local = Some(Job {
                    id,
                    kind,
                    state: JobState::Running,
                    message: String::new(),
                    report: None,
                });
                let shared = self.state.clone();
                tokio::task::spawn_blocking(move || {
                    let report = probe::probe(Path::new(&path), &user_name());
                    lock(&shared).local = Some(Job {
                        id,
                        kind,
                        state: JobState::Done,
                        message: report.message.clone(),
                        report: Some(report),
                    });
                });
            }
            _ => {
                return Err("This install can't change that from here yet: run the installer on the server once, with --upgrade".into());
            }
        }
        Ok(id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn playback_devices_are_read_from_alsa() {
        let pcm = "00-00: ALC892 Analog : ALC892 Analog : playback 1 : capture 1\n00-02: Alt : Alt : capture 1\n01-03: HDMI 0 : HDMI 0 : playback 1\n";
        let cards = " 0 [PCH            ]: HDA-Intel - HDA Intel PCH\n                      HDA Intel PCH at 0x1 irq 1\n 1 [NVidia         ]: HDA-Intel - HDA NVidia\n";
        let devices = parse_devices(pcm, cards);
        assert_eq!(devices.len(), 2);
        assert_eq!(devices[0].id, "hw:0,0");
        assert_eq!(devices[0].name, "HDA Intel PCH: ALC892 Analog");
        assert_eq!(devices[1].id, "hw:1,3");
    }

    fn state_dir(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("tonearm-hostsrv-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn with_a_helper_a_request_is_written_and_stays_running_until_it_answers() {
        let d = state_dir("helper");
        std::fs::write(
            d.join(STATUS_FILE),
            serde_json::to_vec(&Status::default()).unwrap(),
        )
        .unwrap();
        let host = Host::new(Some(d.clone()), "/mnt/music".into());
        assert!(host.info().helper);
        let id = host
            .submit(Action::Folder {
                path: "/srv/new/".into(),
            })
            .unwrap();
        let sent: Request =
            serde_json::from_slice(&std::fs::read(d.join(REQUEST_FILE)).unwrap()).unwrap();
        assert_eq!(sent.id, id);
        assert_eq!(
            sent.action,
            Action::Folder {
                path: "/srv/new".into()
            }
        );
        assert_eq!(host.info().job.unwrap().state, JobState::Running);
        assert!(host.submit(Action::Refresh).is_err());
        let answer = Status {
            job: Some(Job {
                id,
                kind: JobKind::Folder,
                state: JobState::Done,
                message: "ok".into(),
                report: None,
            }),
            ..Status::default()
        };
        std::fs::write(d.join(STATUS_FILE), serde_json::to_vec(&answer).unwrap()).unwrap();
        assert_eq!(host.info().job.unwrap().state, JobState::Done);
        assert!(host.submit(Action::Refresh).is_ok());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[tokio::test]
    async fn without_a_helper_a_folder_can_be_tested_but_not_saved() {
        let d = state_dir("none");
        let host = Host::new(Some(d.clone()), "/mnt/music".into());
        assert!(!host.info().helper);
        assert!(
            host.submit(Action::Folder {
                path: "/srv/a".into()
            })
            .is_err()
        );
        assert!(
            host.submit(Action::Test {
                path: "/etc".into()
            })
            .is_err()
        );
        let id = host
            .submit(Action::Test {
                path: "/srv/surely-not-there".into(),
            })
            .unwrap();
        for _ in 0..100 {
            if host.info().job.is_some_and(|j| j.state == JobState::Done) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let job = host.info().job.unwrap();
        assert_eq!(job.id, id);
        assert!(!job.report.unwrap().readable);
        let _ = std::fs::remove_dir_all(&d);
    }
}
