use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use tokio::sync::watch;
use tonearm_proto::tidy::WorkStatus;

use crate::util::lock;

#[cfg(not(test))]
const SETTLE: Duration = Duration::from_secs(2);
#[cfg(test)]
pub const SETTLE: Duration = Duration::from_secs(1);

#[cfg(test)]
type Hook = Box<dyn Fn(&WorkStatus) + Send + Sync>;

type Abandoned = Box<dyn FnOnce(&mut WorkStatus) + Send>;

pub enum Join {
    Joined,
    Start,
    Wait(watch::Receiver<bool>),
}

pub struct Queue<T> {
    open: bool,
    waiting: Vec<T>,
    turn: u64,
    ending: watch::Sender<bool>,
}

impl<T> Default for Queue<T> {
    fn default() -> Self {
        Self {
            open: false,
            waiting: Vec::new(),
            turn: 0,
            ending: watch::Sender::new(false),
        }
    }
}

impl<T: Clone> Queue<T> {
    pub fn join(&mut self, items: &[T]) -> Join {
        if *self.ending.borrow() {
            Join::Wait(self.ending.subscribe())
        } else if self.open {
            self.waiting.extend_from_slice(items);
            Join::Joined
        } else {
            Join::Start
        }
    }

    pub fn open(&mut self) {
        self.open = true;
    }

    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn take_waiting(&mut self) -> Vec<T> {
        if self.open && self.waiting.is_empty() {
            self.open = false;
            self.ending.send_replace(true);
        }
        std::mem::take(&mut self.waiting)
    }

    pub fn postpone(&mut self) -> u64 {
        self.turn += 1;
        self.turn
    }

    pub fn settle(&mut self) -> (u64, Duration) {
        (self.postpone(), SETTLE)
    }

    pub fn settled(&self, turn: u64) -> bool {
        self.turn == turn
    }

    fn close(&mut self) {
        self.open = false;
        self.waiting.clear();
        self.ending.send_replace(false);
    }
}

pub struct Line<R, T> {
    pub slot: R,
    pub queue: Queue<T>,
}

pub struct Job<R = (), T = ()> {
    status: watch::Sender<WorkStatus>,
    stop: AtomicBool,
    run: AtomicU64,
    line: Mutex<Line<R, T>>,
    #[cfg(test)]
    hook: std::sync::OnceLock<Hook>,
}

impl<R: Default, T: Clone> Default for Job<R, T> {
    fn default() -> Self {
        Self::resumed(WorkStatus::default())
    }
}

impl<R: Default, T: Clone> Job<R, T> {
    pub fn resumed(status: WorkStatus) -> Self {
        Self {
            status: watch::channel(status).0,
            stop: AtomicBool::new(false),
            run: AtomicU64::new(0),
            line: Mutex::new(Line {
                slot: R::default(),
                queue: Queue::default(),
            }),
            #[cfg(test)]
            hook: std::sync::OnceLock::new(),
        }
    }
}

impl<R, T: Clone> Job<R, T> {
    pub fn line(&self) -> MutexGuard<'_, Line<R, T>> {
        lock(&self.line)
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
            self.run.fetch_add(1, Ordering::SeqCst);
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

    fn ended(&self, finish: impl FnOnce(&mut WorkStatus)) {
        self.update(|s| {
            s.running = false;
            s.stoppable = false;
            s.stopping = false;
            s.current.clear();
            s.current_to.clear();
            s.current_album.clear();
            finish(s);
        });
    }

    pub fn end(&self, finish: impl FnOnce(&mut WorkStatus)) {
        let mut line = self.line();
        self.ended(finish);
        line.queue.close();
    }

    pub fn guard(
        self: &Arc<Self>,
        abandoned: impl FnOnce(&mut WorkStatus) + Send + 'static,
    ) -> Guard<R, T> {
        Guard {
            job: self.clone(),
            run: self.run.load(Ordering::SeqCst),
            abandoned: Some(Box::new(abandoned)),
        }
    }
}

pub struct Guard<R, T: Clone> {
    job: Arc<Job<R, T>>,
    run: u64,
    abandoned: Option<Abandoned>,
}

impl<R, T: Clone> Drop for Guard<R, T> {
    fn drop(&mut self) {
        let mut line = self.job.line();
        if self.job.run.load(Ordering::SeqCst) != self.run || !self.job.status.borrow().running {
            return;
        }
        let abandoned = self.abandoned.take();
        self.job.ended(|s| {
            "Interrupted".clone_into(&mut s.summary);
            if let Some(abandoned) = abandoned {
                abandoned(s);
            }
        });
        line.queue.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    type Plain = Job<(), u8>;

    #[test]
    fn a_hook_is_told_every_status_a_watcher_may_skip() {
        let job = Plain::default();
        let told = Arc::new(Mutex::new(Vec::new()));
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
        let job = Plain::default();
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

    #[tokio::test]
    async fn a_job_whose_task_panics_is_ended_and_takes_no_more() {
        let job = Arc::new(Plain::default());
        assert!(job.begin("Writing tags", true));
        job.line().queue.open();
        let guard = job.guard(|s| s.retry = 7);
        let task = tokio::spawn(async move {
            let _guard = guard;
            panic!("a defect");
        });
        assert!(task.await.is_err());
        let now = job.status();
        assert_eq!(
            (now.running, now.summary.as_str(), now.retry),
            (false, "Interrupted", 7)
        );
        assert!(!job.line().queue.is_open());
    }

    #[test]
    fn a_guard_leaves_alone_a_job_that_ended_and_the_one_after_it() {
        let job = Arc::new(Plain::default());
        assert!(job.begin("Restoring", true));
        let first = job.guard(|_| {});
        job.end(|s| s.summary = "1 of 1 restored".into());
        assert!(job.begin("Deleting", true));
        drop(first);
        assert!(job.status().running, "the next job goes on");
        job.end(|s| s.summary = "done".into());
        drop(job.guard(|_| {}));
        assert_eq!(job.status().summary, "done");
    }

    #[test]
    fn an_item_asked_while_the_job_takes_more_is_next_and_one_after_that_waits() {
        let job = Plain::default();
        let join = |item| job.line().queue.join(&[item]);
        assert!(matches!(join(1), Join::Start));
        assert!(job.begin("Writing tags", true));
        job.line().queue.open();
        assert!(matches!(join(2), Join::Joined));
        assert_eq!(job.line().queue.take_waiting(), [2]);
        assert!(job.line().queue.is_open());
        assert_eq!(job.line().queue.take_waiting(), [0u8; 0]);
        assert!(!job.line().queue.is_open());
        let Join::Wait(ended) = join(3) else {
            panic!("it waits for the job to end");
        };
        assert!(*ended.borrow());
        job.end(|_| {});
        assert!(!*ended.borrow());
        assert!(matches!(join(3), Join::Start));
    }

    #[test]
    fn what_is_asked_while_the_queue_settles_postpones_it() {
        let job = Plain::default();
        let (turn, delay) = job.line().queue.settle();
        assert_eq!(delay, SETTLE);
        assert!(job.line().queue.settled(turn));
        job.line().queue.postpone();
        assert!(!job.line().queue.settled(turn));
    }
}
