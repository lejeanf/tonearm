use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;
use tonearm_proto::tidy::WorkStatus;

#[cfg(test)]
type Hook = Box<dyn Fn(&WorkStatus) + Send + Sync>;

pub struct Job {
    status: watch::Sender<WorkStatus>,
    stop: AtomicBool,
    #[cfg(test)]
    hook: std::sync::OnceLock<Hook>,
}

impl Default for Job {
    fn default() -> Self {
        Self::resumed(WorkStatus::default())
    }
}

impl Job {
    pub fn resumed(status: WorkStatus) -> Self {
        Self {
            status: watch::channel(status).0,
            stop: AtomicBool::new(false),
            #[cfg(test)]
            hook: std::sync::OnceLock::new(),
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<WorkStatus> {
        self.status.subscribe()
    }

    pub fn status(&self) -> WorkStatus {
        self.status.borrow().clone()
    }

    #[cfg(test)]
    pub fn on_publish(&self, hook: impl Fn(&WorkStatus) + Send + Sync + 'static) {
        assert!(self.hook.set(Box::new(hook)).is_ok(), "one hook per job");
    }

    fn publishing(&self, status: &WorkStatus) {
        #[cfg(test)]
        if let Some(hook) = self.hook.get() {
            hook(status);
        }
        #[cfg(not(test))]
        let _ = (self, status);
    }

    pub fn update(&self, change: impl FnOnce(&mut WorkStatus)) {
        self.status.send_modify(|s| {
            change(s);
            self.publishing(s);
        });
    }

    pub fn begin(&self, what: &str, stoppable: bool) -> bool {
        self.status.send_if_modified(|s| {
            if s.running {
                return false;
            }
            self.stop.store(false, Ordering::SeqCst);
            *s = WorkStatus {
                running: true,
                stoppable,
                what: what.to_owned(),
                ..WorkStatus::default()
            };
            self.publishing(s);
            true
        })
    }

    pub fn ask_stop(&self) -> bool {
        self.status.send_if_modified(|s| {
            if !s.running || !s.stoppable {
                return false;
            }
            self.stop.store(true, Ordering::SeqCst);
            s.stopping = true;
            self.publishing(s);
            true
        })
    }

    pub fn stop_asked(&self) -> bool {
        self.stop.load(Ordering::SeqCst)
    }

    pub fn end(&self, finish: impl FnOnce(&mut WorkStatus)) {
        self.status.send_modify(|s| {
            s.running = false;
            s.stoppable = false;
            s.stopping = false;
            s.current.clear();
            s.current_to.clear();
            s.current_album.clear();
            finish(s);
            self.publishing(s);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_hook_is_told_every_status_a_watcher_may_skip() {
        let job = Job::default();
        let told = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let to = told.clone();
        job.on_publish(move |s| {
            to.lock()
                .expect("told")
                .push((s.running, s.stopping, s.done))
        });
        let mut watcher = job.subscribe();
        assert!(job.begin("Renaming", true));
        job.update(|s| s.done = 1);
        job.update(|s| s.done = 2);
        assert!(job.ask_stop());
        job.end(|_| {});
        assert!(
            !watcher.borrow_and_update().running,
            "a watcher sees the last"
        );
        assert_eq!(
            *told.lock().expect("told"),
            [
                (true, false, 0),
                (true, false, 1),
                (true, false, 2),
                (true, true, 2),
                (false, false, 2),
            ]
        );
    }

    #[test]
    fn one_job_at_a_time_and_a_stop_only_while_it_can_be_stopped() {
        let job = Job::default();
        assert!(!job.ask_stop(), "nothing runs");
        assert!(job.begin("Writing tags", false));
        assert!(!job.begin("Renaming", true), "one runs already");
        assert!(!job.ask_stop(), "not stoppable");
        job.end(|s| s.summary = "done".into());
        assert_eq!(job.status().summary, "done");
        assert!(job.begin("Renaming", true));
        assert_eq!(job.status().summary, "", "a new job starts clean");
        assert_eq!(job.status().what, "Renaming");
        let mut seen = job.subscribe();
        assert!(job.ask_stop() && job.stop_asked());
        assert!(seen.has_changed().unwrap_or(false));
        assert!(seen.borrow_and_update().stopping);
        job.end(|_| {});
        assert!(job.begin("Renaming", true));
        assert!(
            !job.stop_asked(),
            "an earlier stop does not halt the next job"
        );
    }
}
