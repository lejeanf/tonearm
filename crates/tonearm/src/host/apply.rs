//! The root helper, `tonearm host-apply`, started by `tonearm-host.service`. The request is
//! untrusted input from the unprivileged service: it is removed first and checked again.
//! Without a request it only writes the status file, which tells the server it is set up.

use std::path::{Path, PathBuf};

use tonearm_proto::host::{
    Device, FolderReport, Job, JobKind, JobState, Output, OutputKind, folder_path,
};

use super::{Action, REQUEST_FILE, Request, STATUS_FILE, Status, files};
use crate::config::Config;
use crate::settings::Settings;
use tonearm_proto::setting;

const MAX_REQUEST: usize = 8 * 1024;

pub const MPD_CONF: &str = "/etc/mpd.conf";
pub const UNIT_DROPIN: &str = "/etc/systemd/system/tonearm.service.d/20-library.conf";
/// Sorts after the installer's `tonearm.conf`, whose `ProtectHome=` it may override.
pub const MPD_DROPIN: &str = "/etc/systemd/system/mpd.service.d/zz-library.conf";

/// What the helper asks of the machine.
pub trait System {
    /// The folder as `user` sees it.
    fn probe(&self, user: &str, path: &str) -> Result<FolderReport, String>;
    /// The path with its links resolved.
    fn resolve(&self, path: &str) -> Result<String, String>;
    fn systemctl(&self, args: &[&str]) -> Result<(), String>;
    /// Whether the unit still runs a moment after its restart.
    fn stays_up(&self, unit: &str) -> bool;
    fn devices(&self) -> Vec<Device>;
    /// `amixer scontents` of a card.
    fn mixer_contents(&self, device: &str) -> Option<String>;
}

pub struct Helper<S> {
    pub config: PathBuf,
    pub mpd_conf: PathBuf,
    pub unit_dropin: PathBuf,
    pub mpd_dropin: PathBuf,
    /// The server's state directory: request and status.
    pub state_dir: PathBuf,
    pub system: S,
}

/// What a file held before a change; `None`: it did not exist.
struct Before {
    path: PathBuf,
    text: Option<String>,
}

impl Before {
    fn read(path: &Path) -> Result<Self, String> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => Some(t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        };
        Ok(Self {
            path: path.to_path_buf(),
            text,
        })
    }

    fn restore(&self) {
        let r = match &self.text {
            Some(t) => write(&self.path, t),
            None => std::fs::remove_file(&self.path).map_err(|e| e.to_string()),
        };
        if let Err(e) = r {
            tracing::error!(file = %self.path.display(), "not restored: {e}");
        }
    }
}

/// Writes in place, so the file keeps its owner and mode (`mpd.conf` is `root:tonearm`).
fn write(path: &Path, text: &str) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    std::fs::write(path, text).map_err(|e| format!("cannot write {}: {e}", path.display()))
}

impl<S: System> Helper<S> {
    /// Runs the pending request, if any, and always leaves a fresh status file. `Ok(true)`:
    /// the music folder changed and the library is to be rescanned.
    pub fn run(&self) -> Result<bool, String> {
        let request_path = self.state_dir.join(REQUEST_FILE);
        let raw = match crate::update::read_limited(&request_path, MAX_REQUEST) {
            Ok(r) => Some(r),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => Some(Vec::new()),
        };
        // Gone before anything else: whatever happens, the path unit does not fire again.
        let _ = std::fs::remove_file(&request_path);
        let Some(raw) = raw else {
            let last = super::read_status(&self.state_dir).and_then(|s| s.job);
            self.write_status(last)?;
            return Ok(false);
        };
        let request: Request = match serde_json::from_slice(&raw) {
            Ok(r) => r,
            Err(_) => {
                self.write_status(None)?;
                return Err("invalid request".into());
            }
        };
        let id = request.id;
        let (kind, result) = match request.action {
            Action::Refresh => (JobKind::Refresh, Ok((String::new(), None, false))),
            Action::Test { path } => (JobKind::Test, self.test(&path)),
            Action::Folder { path } => (JobKind::Folder, self.set_folder(id, &path)),
            Action::Output { output } => (JobKind::Output, self.set_output(id, &output)),
        };
        let (state, message, report, rescan) = match &result {
            Ok((m, report, rescan)) => (JobState::Done, m.clone(), report.clone(), *rescan),
            Err(e) => (JobState::Failed, e.clone(), None, false),
        };
        self.write_status(Some(Job {
            id,
            kind,
            state,
            message,
            report,
        }))?;
        result.map(|_| rescan)
    }

    fn bundled(&self) -> Option<String> {
        std::fs::read_to_string(&self.mpd_conf)
            .ok()
            .filter(|c| files::is_bundled(c))
    }

    fn web_port(&self) -> Option<u16> {
        let config: toml::Table = std::fs::read_to_string(&self.config).ok()?.parse().ok()?;
        let bind = config.get("web")?.get("bind")?.as_str()?;
        bind.rsplit_once(':')?.1.parse().ok()
    }

    fn write_status(&self, job: Option<Job>) -> Result<(), String> {
        let mpd = self.bundled();
        let status = Status {
            job,
            bundled_mpd: mpd.is_some(),
            output: mpd.as_deref().and_then(files::read_output).map(|o| o.0),
            devices: self.system.devices(),
        };
        let json = serde_json::to_vec(&status).map_err(|e| e.to_string())?;
        crate::update::write_atomic(&self.state_dir.join(STATUS_FILE), &json, 0o644)
            .map_err(|e| format!("cannot write the status: {e}"))
    }

    fn running(&self, id: u64, kind: JobKind, message: &str) {
        let job = Job {
            id,
            kind,
            state: JobState::Running,
            message: message.to_owned(),
            report: None,
        };
        if let Err(e) = self.write_status(Some(job)) {
            tracing::warn!("{e}");
        }
    }

    /// The report for the folder: what `tonearm` sees, then whether `mpd` can read it too.
    fn look(&self, raw: &str) -> Result<(String, FolderReport), String> {
        let asked = folder_path(raw)?;
        if asked.starts_with("/tmp/") || asked == "/tmp" {
            return Err("The services have their own /tmp: choose another folder".into());
        }
        let mut report = self.system.probe("tonearm", &asked)?;
        if !report.readable {
            return Ok((asked, report));
        }
        // A link may lead somewhere the rules refuse.
        let path = folder_path(&self.system.resolve(&asked)?)?;
        if self.bundled().is_some() {
            let mpd = self.system.probe("mpd", &path)?;
            if !mpd.readable {
                report.readable = false;
                report.message = mpd.message;
            }
        }
        Ok((path, report))
    }

    fn test(&self, path: &str) -> Result<(String, Option<FolderReport>, bool), String> {
        let (_, report) = self.look(path)?;
        Ok((report.message.clone(), Some(report), false))
    }

    fn set_folder(
        &self,
        id: u64,
        raw: &str,
    ) -> Result<(String, Option<FolderReport>, bool), String> {
        let (path, report) = self.look(raw)?;
        if !report.readable {
            return Err(report.message);
        }
        self.running(id, JobKind::Folder, "Restarting with the new folder");
        let bundled = self.bundled();
        let mut changes = vec![
            (
                Before::read(&self.config)?,
                files::set_music_root(
                    &std::fs::read_to_string(&self.config)
                        .map_err(|e| format!("cannot read {}: {e}", self.config.display()))?,
                    &path,
                ),
            ),
            (Before::read(&self.unit_dropin)?, files::unit_dropin(&path)),
        ];
        let mut units = vec!["tonearm.service"];
        if let Some(conf) = &bundled {
            changes.push((
                Before::read(&self.mpd_conf)?,
                files::set_music_directory(conf, &path),
            ));
            changes.push((Before::read(&self.mpd_dropin)?, files::mpd_dropin(&path)));
            units.insert(0, "mpd.service");
        }
        self.change(&changes, &units)?;
        let message = if bundled.is_some() {
            format!("Music folder changed to {path}. Rescanning.")
        } else {
            format!("Music folder changed to {path}. Point your MPD's music_directory to it too.")
        };
        Ok((message, Some(report), true))
    }

    fn set_output(
        &self,
        id: u64,
        output: &Output,
    ) -> Result<(String, Option<FolderReport>, bool), String> {
        let output = output.checked()?;
        let Some(conf) = self.bundled() else {
            return Err(
                "This MPD is not Tonearm's: set its output in its own configuration".into(),
            );
        };
        if output.kind == OutputKind::Httpd && self.web_port() == Some(output.port) {
            return Err("That is the port of Tonearm's web interface: choose another".into());
        }
        let cuemix = self.has_cuemix();
        if !output.headphones.is_empty() {
            if cuemix {
                return Err("cuemix-web already has the headphones".into());
            }
            let has_volume = super::control_device(&output.headphones)
                .and_then(|card| self.system.mixer_contents(&card))
                .is_some_and(|c| super::playback_control(&c).is_some());
            if !has_volume {
                return Err("That card has no volume control Tonearm can turn".into());
            }
        }
        self.running(id, JobKind::Output, "Restarting the player");
        let release = files::read_output(&conf).is_none_or(|o| o.1);
        let mixer = super::mixer(&output, !cuemix, |card| self.system.mixer_contents(card));
        let next = files::replace_output(&conf, &files::render_output(&output, release, &mixer));
        self.change(&[(Before::read(&self.mpd_conf)?, next)], &["mpd.service"])?;
        Ok(("Audio output changed".into(), None, false))
    }

    /// As the server decides it: the setting saved from the interface, else the file.
    fn has_cuemix(&self) -> bool {
        let from_file = std::fs::read_to_string(&self.config)
            .ok()
            .and_then(|t| Config::parse_with_warnings(&t).ok())
            .map(|(c, _)| c.room.cuemix_url)
            .unwrap_or_default();
        let key = setting::ROOM_CUEMIX_URL;
        let defaults = [(key.to_owned(), from_file.clone())].into_iter().collect();
        match Settings::load(&self.state_dir, defaults) {
            Ok((settings, _)) => !settings.get(key).is_empty(),
            Err(_) => !from_file.is_empty(),
        }
    }

    /// Writes the files and restarts the units; puts everything back when one does not stay up.
    fn change(&self, changes: &[(Before, String)], units: &[&str]) -> Result<(), String> {
        let apply = || -> Result<(), String> {
            for (before, text) in changes {
                write(&before.path, text)?;
            }
            self.restart(units)
        };
        let Err(e) = apply() else { return Ok(()) };
        for (before, _) in changes {
            before.restore();
        }
        if let Err(again) = self.restart(units) {
            tracing::error!("after restoring: {again}");
        }
        Err(format!("{e}. The previous settings were restored."))
    }

    fn restart(&self, units: &[&str]) -> Result<(), String> {
        self.system.systemctl(&["daemon-reload"])?;
        for unit in units {
            self.system.systemctl(&["restart", unit])?;
            if !self.system.stays_up(unit) {
                return Err(format!(
                    "{unit} did not start (journalctl -u {unit} says why)"
                ));
            }
        }
        Ok(())
    }
}

/// The real machine.
pub struct Machine;

impl System for Machine {
    fn probe(&self, user: &str, path: &str) -> Result<FolderReport, String> {
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        let out = std::process::Command::new("runuser")
            .args(["-u", user, "--"])
            .arg(me)
            .args(["setup", "probe", "--json", path])
            .output()
            .map_err(|e| format!("cannot run runuser: {e}"))?;
        serde_json::from_slice(&out.stdout)
            .map_err(|_| format!("the folder could not be checked as user {user}"))
    }

    fn resolve(&self, path: &str) -> Result<String, String> {
        std::fs::canonicalize(path)
            .map_err(|e| format!("Can't read: {e}"))?
            .into_os_string()
            .into_string()
            .map_err(|_| "The folder name is not valid text".to_owned())
    }

    fn systemctl(&self, args: &[&str]) -> Result<(), String> {
        let status = std::process::Command::new("systemctl")
            .args(args)
            .status()
            .map_err(|e| format!("cannot run systemctl: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("systemctl {} failed ({status})", args.join(" ")))
        }
    }

    fn stays_up(&self, unit: &str) -> bool {
        std::thread::sleep(std::time::Duration::from_secs(3));
        self.systemctl(&["is-active", "--quiet", unit]).is_ok()
    }

    fn devices(&self) -> Vec<Device> {
        let mut devices = super::devices();
        for d in &mut devices {
            d.volume = super::control_device(&d.id)
                .and_then(|card| super::amixer(&card))
                .is_some_and(|c| super::playback_control(&c).is_some());
        }
        devices
    }

    fn mixer_contents(&self, device: &str) -> Option<String> {
        super::amixer(device)
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use tonearm_proto::host::OutputKind;

    #[derive(Default)]
    struct Fake {
        calls: RefCell<Vec<String>>,
        /// The unit that does not stay up.
        broken: Option<&'static str>,
        mpd_denied: bool,
        resolves_to: Option<&'static str>,
    }

    impl System for Fake {
        fn probe(&self, user: &str, _: &str) -> Result<FolderReport, String> {
            let denied = self.mpd_denied && user == "mpd";
            Ok(FolderReport {
                readable: !denied,
                audio_files: 3,
                message: if denied {
                    "Can't read: permission denied for user mpd".into()
                } else {
                    "3 audio files found".into()
                },
                notes: Vec::new(),
            })
        }
        fn resolve(&self, path: &str) -> Result<String, String> {
            Ok(self.resolves_to.unwrap_or(path).to_owned())
        }
        fn systemctl(&self, args: &[&str]) -> Result<(), String> {
            self.calls.borrow_mut().push(args.join(" "));
            Ok(())
        }
        fn stays_up(&self, unit: &str) -> bool {
            // The restored settings start again.
            let restarts = self
                .calls
                .borrow()
                .iter()
                .filter(|c| *c == &format!("restart {unit}"))
                .count();
            self.broken != Some(unit) || restarts > 1
        }
        fn devices(&self) -> Vec<Device> {
            Vec::new()
        }
        fn mixer_contents(&self, _: &str) -> Option<String> {
            None
        }
    }

    const CONFIG: &str = "[library]\nmusic_root = \"/mnt/music\"\n";
    const MPD: &str = "# Written by Tonearm's installer.\nmusic_directory       \"/mnt/music\"\n\naudio_output {\n  type \"null\"\n}\n";

    fn helper(tag: &str, system: Fake) -> (PathBuf, Helper<Fake>) {
        let d = std::env::temp_dir().join(format!("tonearm-host-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        std::fs::write(d.join("config.toml"), CONFIG).unwrap();
        std::fs::write(d.join("mpd.conf"), MPD).unwrap();
        let h = Helper {
            config: d.join("config.toml"),
            mpd_conf: d.join("mpd.conf"),
            unit_dropin: d.join("tonearm.d/20-library.conf"),
            mpd_dropin: d.join("mpd.d/zz-library.conf"),
            state_dir: d.clone(),
            system,
        };
        (d, h)
    }

    fn ask(h: &Helper<Fake>, action: Action) -> (Result<bool, String>, Job) {
        let json = serde_json::to_vec(&Request { id: 7, action }).unwrap();
        std::fs::write(h.state_dir.join(REQUEST_FILE), json).unwrap();
        let r = h.run();
        assert!(!h.state_dir.join(REQUEST_FILE).exists());
        let job = super::super::read_status(&h.state_dir)
            .unwrap()
            .job
            .unwrap();
        assert_eq!(job.id, 7);
        (r, job)
    }

    fn folder(path: &str) -> Action {
        Action::Folder { path: path.into() }
    }

    #[test]
    fn a_new_folder_reaches_every_file_and_restarts_both_services() {
        let (d, h) = helper("folder", Fake::default());
        let (r, job) = ask(&h, folder("/srv/new/"));
        assert_eq!(r, Ok(true));
        assert_eq!(job.state, JobState::Done);
        for (file, part) in [
            ("config.toml", "music_root = \"/srv/new\""),
            ("mpd.conf", "music_directory       \"/srv/new\""),
            ("tonearm.d/20-library.conf", "ReadWritePaths=\"-/srv/new\""),
            ("mpd.d/zz-library.conf", "ReadOnlyPaths=\"-/srv/new\""),
        ] {
            let text = std::fs::read_to_string(d.join(file)).unwrap();
            assert!(text.contains(part), "{file}: {text}");
        }
        assert_eq!(
            h.system.calls.borrow().as_slice(),
            [
                "daemon-reload",
                "restart mpd.service",
                "restart tonearm.service"
            ]
        );
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_service_that_does_not_stay_up_brings_the_old_files_back() {
        let (d, h) = helper(
            "rollback",
            Fake {
                broken: Some("mpd.service"),
                ..Fake::default()
            },
        );
        let (r, job) = ask(&h, folder("/srv/new"));
        assert!(r.is_err());
        assert_eq!(job.state, JobState::Failed);
        assert!(job.message.contains("restored"), "{}", job.message);
        assert_eq!(
            std::fs::read_to_string(d.join("config.toml")).unwrap(),
            CONFIG
        );
        assert_eq!(std::fs::read_to_string(d.join("mpd.conf")).unwrap(), MPD);
        assert!(!d.join("tonearm.d/20-library.conf").exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn nothing_changes_for_a_folder_that_is_refused() {
        for (tag, system, asked) in [
            ("system", Fake::default(), "/etc"),
            ("tmp", Fake::default(), "/tmp/music"),
            (
                "link",
                Fake {
                    resolves_to: Some("/etc/ssh"),
                    ..Fake::default()
                },
                "/srv/link",
            ),
            (
                "mpd",
                Fake {
                    mpd_denied: true,
                    ..Fake::default()
                },
                "/srv/new",
            ),
        ] {
            let (d, h) = helper(tag, system);
            let (r, job) = ask(&h, folder(asked));
            assert!(r.is_err(), "{tag}");
            assert_eq!(job.state, JobState::Failed, "{tag}");
            assert_eq!(
                std::fs::read_to_string(d.join("config.toml")).unwrap(),
                CONFIG
            );
            assert!(h.system.calls.borrow().is_empty(), "{tag}");
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn the_output_changes_only_tonearms_own_mpd() {
        let (d, h) = helper("output", Fake::default());
        let output = Output {
            kind: OutputKind::Alsa,
            device: "hw:2,0".into(),
            port: 0,
            ..Output::default()
        };
        let (r, _) = ask(
            &h,
            Action::Output {
                output: output.clone(),
            },
        );
        assert_eq!(r, Ok(false));
        let status = super::super::read_status(&d).unwrap();
        assert_eq!(status.output, Some(output.clone()));
        assert!(status.bundled_mpd);
        assert_eq!(
            h.system.calls.borrow().as_slice(),
            ["daemon-reload", "restart mpd.service"]
        );
        std::fs::write(h.config.clone(), "[web]\nbind = \"0.0.0.0:8080\"\n").unwrap();
        let stream = Output {
            kind: OutputKind::Httpd,
            device: String::new(),
            port: 8080,
            ..Output::default()
        };
        let (r, job) = ask(&h, Action::Output { output: stream });
        assert!(r.is_err());
        assert!(job.message.contains("web interface"), "{}", job.message);
        std::fs::write(d.join("mpd.conf"), "music_directory \"/x\"\n").unwrap();
        let (r, job) = ask(&h, Action::Output { output });
        assert!(r.is_err());
        assert!(job.message.contains("not Tonearm's"));
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn a_run_without_a_request_writes_the_status_and_a_bad_one_is_refused() {
        let (d, h) = helper("status", Fake::default());
        assert_eq!(h.run(), Ok(false));
        assert!(super::super::read_status(&d).unwrap().job.is_none());
        std::fs::write(d.join(REQUEST_FILE), "rm -rf /").unwrap();
        assert!(h.run().is_err());
        assert!(!d.join(REQUEST_FILE).exists());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn an_output_gets_a_volume_only_without_cuemix() {
        let output = Output {
            kind: OutputKind::Null,
            device: String::new(),
            port: 0,
            ..Output::default()
        };
        for (tag, config, mixer) in [
            ("volume", CONFIG.to_owned(), "software"),
            (
                "cuemix",
                format!("{CONFIG}[room]\ncuemix_url = \"http://192.0.2.9:8080\"\n"),
                "none",
            ),
        ] {
            let (d, h) = helper(tag, Fake::default());
            std::fs::write(&h.config, config).unwrap();
            h.set_output(1, &output).unwrap();
            let conf = std::fs::read_to_string(&h.mpd_conf).unwrap();
            assert!(conf.contains(&format!("mixer_type \"{mixer}\"")), "{conf}");
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
