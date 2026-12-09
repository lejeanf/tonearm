//! What the room link and the second card's volume share: a reply that arrives later, and the
//! rule that a knob dragged quickly is written at most so often, last value winning.

use std::collections::HashMap;
use std::fmt::Debug;
use std::hash::Hash;
use std::time::Duration;

use tokio::sync::oneshot;
use tokio::time::Instant;

/// The answer to a command that a link or a worker will give later.
pub struct Outcome(oneshot::Receiver<Result<(), String>>, &'static str);

impl Outcome {
    /// `lost`: what the asker is told when the answer never comes.
    pub fn new(answer: oneshot::Receiver<Result<(), String>>, lost: &'static str) -> Self {
        Self(answer, lost)
    }

    pub async fn wait(self) -> Result<(), String> {
        self.0.await.unwrap_or_else(|_| Err(self.1.to_owned()))
    }
}

/// Keeps the last value per key and releases it at most once per `interval`, one write in
/// flight per key. Everyone who asked for a value that was overtaken waits for the write of
/// the value that replaced it ("last value wins") and gets its outcome.
///
/// A key may name another that must be idle first (see [`Self::with_after`]): a power change
/// never overtakes a level write of the same channel.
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

    /// `after(k)` is the key whose pending and in-flight writes go before `k`'s.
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

    /// Forgets that anything is in flight (their tasks are gone).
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

    /// The writes to make now; each is marked in flight until [`Self::finished`].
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

    /// When the next waiting write may go (`None`: nothing waits, or only behind a write in
    /// flight or an earlier key, whose end is an event of its own).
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

    /// Everything waiting, for an orderly goodbye when the link ends.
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
        // A burst while it is in flight, and after it has landed but within the interval.
        for (i, db) in [-21, -22, -23, -24].into_iter().enumerate() {
            c.push(1, db, 10 + i as u32);
        }
        assert!(c.due(t0 + Duration::from_millis(10)).is_empty());
        c.finished(1);
        assert!(c.due(t0 + Duration::from_millis(20)).is_empty());
        assert_eq!(c.next_due(), Some(t0 + Duration::from_millis(50)));
        // Last value wins; every asker is answered by that one write.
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
        // A drag at 1 kHz for one second on key 0, a single move on key 1.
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
        // Nothing waiting is lost on a goodbye.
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
