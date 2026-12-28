use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use tonearm_proto::library::fold;

use crate::fileerror::FileError;

pub const FILE_NAME: &str = "plays.jsonl";
const KEPT: usize = 20_000;
const SPARE: usize = 2_000;
const LONGEST_FILE: usize = 32 * 1024 * 1024;
const HALF_LIFE_MS: f64 = 60.0 * 24.0 * 3600.0 * 1000.0;
const NEARLY_ALL: f64 = 0.9;
const EARLY: f64 = 0.25;
const LATE: f64 = 0.5;
const PASSING_MS: u32 = 5_000;
const LOWEST: f64 = -2.0;
const HIGHEST: f64 = 0.6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum End {
    Finished,
    Skipped,
    Left,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Play {
    pub at: u64,
    pub uri: String,
    pub artist: String,
    pub title: String,
    pub heard_ms: u32,
    pub of_ms: u32,
    pub end: End,
    pub ours: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub why: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after: Option<String>,
}

pub fn same_song(artist: &str, title: &str) -> u64 {
    let mut same = DefaultHasher::new();
    (fold(artist), fold(title)).hash(&mut same);
    same.finish()
}

pub struct Listening {
    pub id: u32,
    uri: String,
    artist: String,
    title: String,
    of_ms: u32,
    pub ours: bool,
    pub why: Option<String>,
    pub after: Option<String>,
    heard: Duration,
    since: Option<Instant>,
}

impl Listening {
    pub fn new(id: u32, uri: String, artist: String, title: String, of_ms: u32) -> Self {
        Self {
            id,
            uri,
            artist,
            title,
            of_ms,
            ours: false,
            why: None,
            after: None,
            heard: Duration::ZERO,
            since: None,
        }
    }

    pub fn runs(&mut self, playing: bool, now: Instant) {
        if let Some(since) = self.since.take() {
            self.heard += now.saturating_duration_since(since);
        }
        self.since = playing.then_some(now);
    }

    pub fn ended(mut self, skipped: bool, now: Instant, at: u64) -> Play {
        self.runs(false, now);
        let heard_ms = u32::try_from(self.heard.as_millis()).unwrap_or(u32::MAX);
        let nearly = f64::from(self.of_ms) * NEARLY_ALL;
        let end = if skipped {
            End::Skipped
        } else if self.of_ms > 0 && f64::from(heard_ms) >= nearly {
            End::Finished
        } else {
            End::Left
        };
        Play {
            at,
            uri: self.uri,
            artist: self.artist,
            title: self.title,
            heard_ms,
            of_ms: self.of_ms,
            end,
            ours: self.ours,
            why: self.why,
            after: self.after,
        }
    }
}

#[derive(Debug, Default)]
pub struct Memory {
    songs: HashMap<u64, (f64, u64)>,
    after_skip: bool,
}

fn faded(points: f64, from: u64, to: u64) -> f64 {
    points * (-(to.saturating_sub(from) as f64) / HALF_LIFE_MS).exp2()
}

impl Memory {
    pub fn note(&mut self, p: &Play) {
        let skipped = p.end == End::Skipped;
        let passing = std::mem::replace(&mut self.after_skip, skipped);
        let part = f64::from(p.heard_ms) / f64::from(p.of_ms.max(1));
        let points = match (p.end, p.ours) {
            (End::Left, _) => 0.0,
            (End::Finished, true) => 0.2,
            (End::Finished, false) => 0.4,
            (End::Skipped, _) if passing && p.heard_ms < PASSING_MS => 0.0,
            (End::Skipped, _) if part >= LATE => 0.0,
            (End::Skipped, true) if part < EARLY => -1.0,
            (End::Skipped, _) => -0.4,
        };
        if points != 0.0 {
            let one = self.songs.entry(same_song(&p.artist, &p.title));
            let (sum, at) = one.or_insert((0.0, p.at));
            *sum = (faded(*sum, *at, p.at) + points).clamp(LOWEST, HIGHEST);
            *at = p.at;
        }
    }

    pub fn weights(&self, now: u64) -> HashMap<u64, f64> {
        let weight = |&(sum, at): &(f64, u64)| faded(sum, at, now).exp2();
        self.songs.iter().map(|(s, v)| (*s, weight(v))).collect()
    }
}

#[derive(Debug, Default)]
pub struct Log {
    path: Option<PathBuf>,
    lines: usize,
}

fn read(path: &Path) -> Vec<Play> {
    let text = match crate::fsutil::read_limited(path, LONGEST_FILE) {
        Ok(text) => text,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                tracing::warn!(error = %e, "cannot read {FILE_NAME}");
            }
            return Vec::new();
        }
    };
    let lines = text.split(|b| *b == b'\n');
    lines
        .filter_map(|l| serde_json::from_slice(l).ok())
        .collect()
}

fn append(path: &Path, line: &[u8]) -> std::io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).append(true).create(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    let mut data = Vec::with_capacity(line.len() + 2);
    if file.metadata()?.len() > 0 {
        let mut last = [0];
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
        if last != *b"\n" {
            data.push(b'\n');
        }
    }
    data.extend_from_slice(line);
    data.push(b'\n');
    file.write_all(&data)
}

fn shorten(path: &Path) -> std::io::Result<usize> {
    let all = read(path);
    let kept = &all[all.len().saturating_sub(KEPT)..];
    let mut out = Vec::new();
    for p in kept {
        serde_json::to_writer(&mut out, p).map_err(std::io::Error::other)?;
        out.push(b'\n');
    }
    crate::fsutil::write_atomic(path, &out, 0o600)?;
    Ok(kept.len())
}

impl Log {
    pub fn open(state_dir: Option<&Path>) -> (Self, Memory) {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let all = path.as_deref().map(read).unwrap_or_default();
        let mut memory = Memory::default();
        for p in &all {
            memory.note(p);
        }
        let lines = all.len();
        (Self { path, lines }, memory)
    }

    pub async fn add(&mut self, play: Play) {
        let Some(path) = self.path.clone() else {
            return;
        };
        let lines = self.lines + 1;
        let done = crate::fsutil::off(move || {
            let line = serde_json::to_vec(&play).map_err(|e| FileError::Other(e.to_string()))?;
            append(&path, &line)?;
            if lines > KEPT + SPARE {
                return Ok(shorten(&path)?);
            }
            Ok(lines)
        })
        .await;
        match done {
            Ok(lines) => self.lines = lines,
            Err(e) => tracing::warn!(error = %e, "cannot write {FILE_NAME}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u64 = 24 * 3600 * 1000;

    fn play(title: &str, end: End, ours: bool, heard_s: u32, at: u64) -> Play {
        Play {
            at,
            uri: format!("{title}.flac"),
            artist: "Neu!".into(),
            title: title.into(),
            heard_ms: heard_s * 1000,
            of_ms: 200_000,
            end,
            ours,
            why: None,
            after: None,
        }
    }

    fn weight(plays: &[Play], now: u64) -> f64 {
        let mut memory = Memory::default();
        for p in plays {
            memory.note(p);
        }
        let all = memory.weights(now);
        all.get(&same_song("NEU!", "a")).copied().unwrap_or(1.0)
    }

    #[test]
    fn a_suggestion_skipped_early_comes_half_as_often_and_that_fades() {
        let skip = [play("a", End::Skipped, true, 20, DAY)];
        assert!((weight(&skip, DAY) - 0.5).abs() < 1e-9);
        assert!(weight(&skip, 61 * DAY) > 0.7);
        assert!(weight(&skip, 400 * DAY) > 0.98);
        let many: Vec<Play> = (0..9)
            .map(|n| play("a", End::Skipped, true, 20, DAY + n))
            .collect();
        assert!((weight(&many, DAY + 9) - 0.25).abs() < 1e-6, "never gone");
    }

    #[test]
    fn a_skip_is_read_with_what_came_before() {
        let of = |plays: &[Play]| weight(plays, DAY);
        assert_eq!(of(&[play("a", End::Skipped, true, 150, DAY)]), 1.0, "late");
        let before = play("b", End::Skipped, true, 20, DAY);
        let passed = play("a", End::Skipped, true, 2, DAY);
        assert_eq!(of(&[before.clone(), passed.clone()]), 1.0, "one of a run");
        assert_eq!(of(&[passed]), 0.5, "the first of a run");
        let heard = play("a", End::Skipped, true, 20, DAY);
        assert_eq!(of(&[before, heard]), 0.5, "listened to, then skipped");
        assert_eq!(of(&[play("a", End::Left, true, 20, DAY)]), 1.0, "left");
        assert!(
            of(&[play("a", End::Skipped, false, 20, DAY)]) > 0.7,
            "yours"
        );
    }

    #[test]
    fn a_song_heard_to_its_end_comes_a_little_more_often() {
        let ours = weight(&[play("a", End::Finished, true, 200, DAY)], DAY);
        let yours = weight(&[play("a", End::Finished, false, 200, DAY)], DAY);
        assert!(1.0 < ours && ours < yours && yours < 1.5);
        let many: Vec<Play> = (0..50)
            .map(|n| play("a", End::Finished, false, 200, DAY + n))
            .collect();
        assert!(weight(&many, DAY + 50) < 1.6, "never a favourite by itself");
    }

    #[test]
    fn only_the_time_it_played_counts() {
        let t = Instant::now();
        let at = |s| t + Duration::from_secs(s);
        let new = || Listening::new(1, "a".into(), String::new(), String::new(), 100_000);
        let mut l = new();
        l.runs(true, at(0));
        l.runs(true, at(20));
        l.runs(false, at(40));
        l.runs(false, at(500));
        l.runs(true, at(600));
        let p = l.ended(false, at(610), 7);
        assert_eq!((p.heard_ms, p.end, p.at), (50_000, End::Left, 7));
        let mut l = new();
        l.runs(true, at(0));
        assert_eq!(l.ended(false, at(95), 0).end, End::Finished);
        let mut l = new();
        l.runs(true, at(0));
        assert_eq!(l.ended(true, at(95), 0).end, End::Skipped);
    }

    #[test]
    fn a_line_cut_short_costs_only_itself_and_the_file_stays_short() {
        let dir = crate::testing::TempDir::new("plays");
        let path = dir.join(FILE_NAME);
        let line = |n: u64| serde_json::to_vec(&play("a", End::Left, true, 1, n)).unwrap();
        append(&path, &line(1)).unwrap();
        let mut cut = std::fs::read(&path).unwrap();
        cut.extend_from_slice(b"{\"at\":2,\"uri\":\"b");
        std::fs::write(&path, cut).unwrap();
        append(&path, &line(3)).unwrap();
        let at: Vec<u64> = read(&path).iter().map(|p| p.at).collect();
        assert_eq!(at, [1, 3]);
        let mut long = Vec::new();
        for n in 0..(KEPT as u64 + 50) {
            long.extend(line(n));
            long.push(b'\n');
        }
        std::fs::write(&path, long).unwrap();
        assert_eq!(shorten(&path).unwrap(), KEPT);
        let all = read(&path);
        assert_eq!((all.len(), all[0].at), (KEPT, 50), "the newest stay");
    }
}
