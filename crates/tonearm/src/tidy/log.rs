use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use tonearm_proto::tidy::{LogLine, LogResult, RunLog};

const KEPT: usize = 5000;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

pub(super) struct Entry<'a> {
    pub album: &'a str,
    pub file: &'a str,
    pub to: &'a str,
    pub result: LogResult,
    pub why: &'a str,
}

pub(super) struct Log {
    run: u64,
    next: u64,
    lines: VecDeque<LogLine>,
}

impl Default for Log {
    fn default() -> Self {
        Self {
            run: 0,
            next: now_ms(),
            lines: VecDeque::new(),
        }
    }
}

impl Log {
    pub fn start(&mut self) {
        self.run = now_ms().max(self.run + 1);
        self.lines.clear();
    }

    pub fn push(&mut self, e: Entry) {
        if self.lines.len() == KEPT {
            self.lines.pop_front();
        }
        self.next += 1;
        self.lines.push_back(LogLine {
            n: self.next,
            at_ms: now_ms(),
            album: e.album.to_owned(),
            file: e.file.to_owned(),
            to: e.to.to_owned(),
            result: e.result,
            why: e.why.to_owned(),
        });
    }

    pub fn after(&self, n: u64) -> RunLog {
        let from = self.lines.partition_point(|l| l.n <= n);
        RunLog {
            run: self.run,
            lines: self.lines.range(from..).cloned().collect(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_log_keeps_the_newest_lines_of_one_run() {
        let mut log = Log::default();
        log.start();
        let first = log.run;
        for n in 0..KEPT + 2 {
            log.push(Entry {
                album: "A",
                file: &n.to_string(),
                to: "",
                result: LogResult::Written,
                why: "",
            });
        }
        let all = log.after(0).lines;
        assert_eq!(all.len(), KEPT);
        assert_eq!(all[0].file, "2");
        assert_eq!(log.after(all[KEPT - 2].n).lines, all[KEPT - 1..]);
        log.start();
        assert!(log.after(0).lines.is_empty());
        assert!(log.run > first);
    }
}
