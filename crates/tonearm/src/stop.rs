use std::future::Future;

use tokio::sync::watch;

pub struct Stop(watch::Sender<bool>);

impl Default for Stop {
    fn default() -> Self {
        Self(watch::Sender::new(false))
    }
}

impl Stop {
    pub fn ask(&self) {
        self.0.send_replace(true);
    }

    pub fn reset(&self) {
        self.0.send_replace(false);
    }

    pub fn asked(&self) -> bool {
        *self.0.borrow()
    }

    pub async fn unless<T>(&self, work: impl Future<Output = T>) -> Option<T> {
        let mut asked = self.0.subscribe();
        tokio::select! {
            biased;
            _ = asked.wait_for(|asked| *asked) => None,
            done = work => Some(done),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[tokio::test]
    async fn work_is_given_up_when_stop_is_asked_and_finished_when_it_is_not() {
        let stop = std::sync::Arc::new(Stop::default());
        assert_eq!(stop.unless(async { 7 }).await, Some(7));
        let asking = stop.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            asking.ask();
        });
        let never = stop.unless(std::future::pending::<u8>());
        let given_up = tokio::time::timeout(Duration::from_secs(1), never).await;
        assert_eq!(given_up, Ok(None), "work is given up when Stop is asked");
        assert_eq!(stop.unless(async { 7 }).await, None, "Stop stays asked");
        stop.reset();
        assert!(!stop.asked());
        assert_eq!(stop.unless(async { 7 }).await, Some(7));
    }
}
