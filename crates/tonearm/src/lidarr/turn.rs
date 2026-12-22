use std::sync::Mutex;
use std::time::Duration;

use tonearm_proto::lidarr::Stage;

use super::store::Entry;
use crate::util::lock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TurnLimits {
    pub no_source: Duration,
    pub no_progress: Duration,
}

impl Default for TurnLimits {
    fn default() -> Self {
        Self {
            no_source: Duration::from_secs(10 * 60),
            no_progress: Duration::from_secs(30 * 60),
        }
    }
}

#[derive(Debug, Clone)]
struct Current {
    id: String,
    began_ms: u64,
    moved_ms: u64,
    best: (u8, u8),
}

pub(super) struct Turn {
    limits: TurnLimits,
    current: Mutex<Option<Current>>,
}

impl Turn {
    pub(super) fn new(limits: Option<TurnLimits>) -> Self {
        Self {
            limits: limits.unwrap_or_default(),
            current: Mutex::new(None),
        }
    }

    pub(super) fn begin(&self, id: &str, now: u64) {
        let mut current = lock(&self.current);
        if current.as_ref().is_none_or(|c| c.id != id) {
            *current = Some(Current {
                id: id.to_owned(),
                began_ms: now,
                moved_ms: now,
                best: (0, 0),
            });
        }
    }

    pub(super) fn began_ms(&self, id: &str) -> u64 {
        lock(&self.current)
            .as_ref()
            .filter(|c| c.id == id)
            .map_or(0, |c| c.began_ms)
    }

    pub(super) fn forget(&self, id: &str) {
        lock(&self.current).take_if(|c| c.id == id);
    }

    pub(super) fn over(
        &self,
        e: &Entry,
        stage: Stage,
        pct: u8,
        (now, held_ms): (u64, u64),
    ) -> bool {
        let step = match stage {
            Stage::Imported | Stage::Failed => return true,
            Stage::Requested => 0,
            Stage::Downloading => 1,
            Stage::Importing => 2,
        };
        self.begin(&e.id, now);
        let mut current = lock(&self.current);
        let Some(c) = current.as_mut() else {
            return false;
        };
        if (step, pct) > c.best {
            c.best = (step, pct);
            c.moved_ms = now;
        }
        let limit = if stage == Stage::Requested && e.soulseek.is_none() {
            self.limits.no_source
        } else {
            self.limits.no_progress
        };
        u128::from(now.saturating_sub(c.moved_ms.max(held_ms))) >= limit.as_millis()
    }
}

pub(super) fn waits(e: &Entry) -> bool {
    !e.setup && e.error.is_none() && e.removed_ms.is_none()
}

fn in_line(e: &Entry) -> bool {
    e.turn_ms.is_some() && e.error.is_none() && e.removed_ms.is_none()
}

pub(super) fn first(entries: &[Entry]) -> Option<&Entry> {
    if !entries.iter().any(|e| in_line(e) && waits(e)) {
        return None;
    }
    entries
        .iter()
        .rev()
        .filter(|e| in_line(e))
        .min_by_key(|e| (waits(e), e.turn_ms, e.at_ms))
}

pub(super) fn line_up(entries: &mut [Entry], held: bool, now: u64) {
    if !held && first(entries).is_none() {
        for e in entries {
            e.turn_ms = None;
        }
        return;
    }
    let last = entries.iter().filter_map(|e| e.turn_ms).max().unwrap_or(0);
    for e in entries
        .iter_mut()
        .filter(|e| waits(e) && e.turn_ms.is_none())
    {
        e.turn_ms = Some(now.max(last));
    }
}

pub(super) fn to_the_end(entries: &mut [Entry], id: &str, now: u64) {
    let last = entries.iter().filter_map(|e| e.turn_ms).max().unwrap_or(0);
    if let Some(e) = entries.iter_mut().find(|e| e.id == id) {
        e.turn_ms = Some(now.max(last.saturating_add(1)));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lidarr::store::tests::entry;

    fn asked(id: &str, at_ms: u64) -> Entry {
        Entry { at_ms, ..entry(id) }
    }

    fn started(entries: &mut [Entry], id: &str) {
        entries.iter_mut().find(|e| e.id == id).unwrap().setup = true;
    }

    fn head(entries: &[Entry]) -> Option<&str> {
        first(entries).map(|e| e.id.as_str())
    }

    #[test]
    fn only_a_pause_makes_a_line_and_the_oldest_is_first() {
        let mut all = vec![
            asked("c", 30),
            asked("b2", 20),
            asked("b1", 20),
            asked("a", 10),
        ];
        line_up(&mut all, false, 100);
        assert_eq!(head(&all), None, "a line without a pause");
        line_up(&mut all, true, 100);
        assert_eq!(head(&all), Some("a"));
        started(&mut all, "a");
        assert_eq!(head(&all), Some("a"), "the running one keeps its turn");
        all[3].turn_ms = None;
        assert_eq!(head(&all), Some("b1"), "asked together: in the order asked");
        all[2].error = Some("no".into());
        assert_eq!(head(&all), Some("b2"));
        all[1].removed_ms = Some(1);
        assert_eq!(head(&all), Some("c"));
    }

    #[test]
    fn a_later_request_joins_the_end_even_if_the_clock_went_back() {
        let mut all = vec![asked("b", 20), asked("a", 10)];
        line_up(&mut all, true, 100);
        all.insert(0, asked("late", 5));
        line_up(&mut all, false, 50);
        assert_eq!(all[0].turn_ms, Some(100));
        started(&mut all, "a");
        line_up(&mut all, false, 60);
        assert_eq!(head(&all), Some("a"));
        to_the_end(&mut all, "a", 60);
        assert_eq!(all[2].turn_ms, Some(101));
    }

    #[test]
    fn the_line_ends_when_nobody_waits() {
        let mut all = vec![asked("b", 20), asked("a", 10)];
        line_up(&mut all, true, 100);
        all.iter_mut().for_each(|e| e.setup = true);
        line_up(&mut all, false, 200);
        assert!(all.iter().all(|e| e.turn_ms.is_none()));
        all.insert(0, asked("new", 30));
        line_up(&mut all, false, 300);
        assert_eq!(head(&all), None, "a normal request starts at once");
    }

    #[test]
    fn a_turn_ends_without_a_source_or_without_progress() {
        const MIN: u64 = 60_000;
        let turn = Turn::new(None);
        let e = asked("a", 1);
        let over = |stage, pct, at: u64| turn.over(&e, stage, pct, (at * MIN, 0));
        assert!(!over(Stage::Requested, 0, 100));
        assert!(!over(Stage::Requested, 0, 109));
        assert!(over(Stage::Requested, 0, 110));
        assert!(!over(Stage::Downloading, 0, 111));
        assert!(!over(Stage::Downloading, 1, 140), "it moved");
        assert!(!over(Stage::Downloading, 1, 169));
        assert!(over(Stage::Downloading, 1, 170));
        assert!(!over(Stage::Importing, 100, 171));
        assert!(!over(Stage::Downloading, 5, 180), "a second download");
        assert!(
            over(Stage::Downloading, 50, 201),
            "starting over is no progress"
        );
        assert!(over(Stage::Imported, 100, 201) && over(Stage::Failed, 0, 201));

        let turn = Turn::new(None);
        assert!(!turn.over(&e, Stage::Requested, 0, (MIN, 0)));
        assert!(
            !turn.over(&e, Stage::Requested, 0, (60 * MIN, 55 * MIN)),
            "the time of a pause counts"
        );
        let mut peer = asked("p", 1);
        peer.soulseek = Some(crate::lidarr::store::SoulseekFetch {
            user: "u".into(),
            folder: "f".into(),
        });
        assert!(!turn.over(&peer, Stage::Requested, 0, (MIN, 0)));
        assert!(!turn.over(&peer, Stage::Requested, 0, (20 * MIN, 0)));
        assert!(turn.over(&peer, Stage::Requested, 0, (31 * MIN, 0)));
    }
}
