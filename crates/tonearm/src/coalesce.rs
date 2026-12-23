use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;

pub struct Outcome(oneshot::Receiver<Result<(), String>>, &'static str);

impl Outcome {
    pub fn new(answer: oneshot::Receiver<Result<(), String>>, lost: &'static str) -> Self {
        Self(answer, lost)
    }

    pub async fn wait(self) -> Result<(), String> {
        self.0.await.unwrap_or_else(|_| Err(self.1.to_owned()))
    }
}

pub struct Coalescer<K, W> {
    interval: Duration,
    after: fn(K) -> Option<K>,
    slots: HashMap<K, Slot<W>>,
}

struct Slot<W> {
    last_write: Option<Instant>,
    in_flight: bool,
    pending: Option<(i32, Vec<W>)>,
}

impl<K: Copy + Eq + Hash + Debug, W> Coalescer<K, W> {
    pub fn new(interval: Duration) -> Self {
        Self {
            interval,
            after: |_| None,
            slots: HashMap::new(),
        }
    }

    pub fn with_after(mut self, after: fn(K) -> Option<K>) -> Self {
        self.after = after;
        self
    }

    fn busy(&self, key: K) -> bool {
        self.slots
            .get(&key)
            .is_some_and(|s| s.in_flight || s.pending.is_some())
    }

    fn blocked(&self, key: K) -> bool {
        (self.after)(key).is_some_and(|k| self.busy(k))
    }

    pub fn release_all(&mut self) {
        for s in self.slots.values_mut() {
            s.in_flight = false;
        }
    }

    pub fn push(&mut self, key: K, value: i32, waiter: W) {
        let slot = self.slots.entry(key).or_insert(Slot {
            last_write: None,
            in_flight: false,
            pending: None,
        });
        match &mut slot.pending {
            Some((v, waiters)) => {
                *v = value;
                waiters.push(waiter);
            }
            None => slot.pending = Some((value, vec![waiter])),
        }
    }

    pub fn due(&mut self, now: Instant) -> Vec<(K, i32, Vec<W>)> {
        let keys: Vec<K> = self.slots.keys().copied().collect();
        let mut out = Vec::new();
        for key in keys {
            if self.blocked(key) {
                continue;
            }
            let interval = self.interval;
            let Some(slot) = self.slots.get_mut(&key) else {
                continue;
            };
            if slot.in_flight {
                continue;
            }
            let ready = slot
                .last_write
                .is_none_or(|t| now.duration_since(t) >= interval);
            if ready && let Some((v, waiters)) = slot.pending.take() {
                slot.in_flight = true;
                slot.last_write = Some(now);
                out.push((key, v, waiters));
            }
        }
        out
    }

    pub fn finished(&mut self, key: K) {
        if let Some(slot) = self.slots.get_mut(&key) {
            slot.in_flight = false;
        }
    }

    pub fn next_due(&self) -> Option<Instant> {
        self.slots
            .iter()
            .filter(|(k, s)| !s.in_flight && s.pending.is_some() && !self.blocked(**k))
            .map(|(_, s)| {
                s.last_write
                    .map_or_else(Instant::now, |t| t + self.interval)
            })
            .min()
    }

    pub fn drain(&mut self) -> Vec<W> {
        self.slots
            .values_mut()
            .filter_map(|s| s.pending.take())
            .flat_map(|(_, w)| w)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_burst_of_knob_values_becomes_one_write_with_the_last_value() {
        let t0 = Instant::now();
        let mut c: Coalescer<u8, u32> = Coalescer::new(Duration::from_millis(50));
        c.push(1, -20, 1);
        assert_eq!(c.due(t0), vec![(1, -20, vec![1])]);
        for (i, db) in [-21, -22, -23, -24].into_iter().enumerate() {
            c.push(1, db, 10 + i as u32);
        }
        assert!(c.due(t0 + Duration::from_millis(10)).is_empty());
        c.finished(1);
        assert!(c.due(t0 + Duration::from_millis(20)).is_empty());
        assert_eq!(c.next_due(), Some(t0 + Duration::from_millis(50)));
        assert_eq!(
            c.due(t0 + Duration::from_millis(50)),
            vec![(1, -24, vec![10, 11, 12, 13])]
        );
        assert!(c.due(t0 + Duration::from_secs(9)).is_empty());
        assert_eq!(c.next_due(), None);
    }

    #[test]
    fn at_most_twenty_writes_a_second_per_knob_and_knobs_are_independent() {
        let t0 = Instant::now();
        let mut c: Coalescer<u8, ()> = Coalescer::new(Duration::from_millis(50));
        let mut writes = [0u32; 2];
        c.push(1, -5, ());
        for ms in 0..1000u64 {
            c.push(0, -(ms as i32 % 60), ());
            for (k, _, _) in c.due(t0 + Duration::from_millis(ms)) {
                writes[usize::from(k)] += 1;
                c.finished(k);
            }
        }
        assert!(writes[0] <= 21, "{writes:?}");
        assert!(writes[0] >= 15, "{writes:?}");
        assert_eq!(writes[1], 1);
        c.drain();
        c.push(0, -1, ());
        c.push(0, -2, ());
        assert_eq!(c.drain().len(), 2);
    }

    #[test]
    fn a_dead_task_releases_its_keys() {
        let t0 = Instant::now();
        let mut c: Coalescer<u8, u32> = Coalescer::new(Duration::from_millis(1));
        c.push(1, 5, 1);
        assert_eq!(c.due(t0).len(), 1);
        c.push(1, 6, 2);
        assert!(c.due(t0 + Duration::from_secs(1)).is_empty());
        c.release_all();
        assert_eq!(c.due(t0 + Duration::from_secs(1)), vec![(1, 6, vec![2])]);
    }
}
