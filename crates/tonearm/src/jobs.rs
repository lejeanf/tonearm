use std::sync::atomic::{AtomicBool, Ordering};

use tokio::sync::watch;
use tonearm_proto::tidy::WorkStatus;

pub struct Job {
    status: watch::Sender<WorkStatus>,
    stop: AtomicBool,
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
        }
    }

    pub fn subscribe(&self) -> watch::Receiver<WorkStatus> {
        self.status.subscribe()
    }

    pub fn status(&self) -> WorkStatus {
        self.status.borrow().clone()
    }

    pub fn update(&self, change: impl FnOnce(&mut WorkStatus)) {
        self.status.send_modify(change);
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
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
