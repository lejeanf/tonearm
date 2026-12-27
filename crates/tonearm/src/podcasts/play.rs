use crate::mpd::protocol::quote;

pub const FINISH_TAIL_MS: u32 = 15_000;
pub const RESUME_FLOOR_MS: u32 = 5_000;
pub const REWIND_MS: u32 = 3_000;

const IN_ORDER: [&str; 4] = ["random 0", "repeat 0", "single 0", "play 0"];

pub fn plan_play(
    file: &str,
    position_ms: u32,
    played: bool,
    from_start: bool,
    next_files: &[String],
) -> Result<Vec<String>, String> {
    let add = |f: &str| {
        quote(f)
            .map(|q| format!("add {q}"))
            .map_err(|_| "Invalid path".to_owned())
    };
    let mut lines = vec!["clear".to_owned(), add(file)?];
    for next in next_files {
        lines.push(add(next)?);
    }
    lines.extend(IN_ORDER.map(str::to_owned));
    if let Some(at) = resume_at(position_ms, played, from_start) {
        lines.push(seek_line(at));
    }
    Ok(lines)
}

pub fn resume_at(position_ms: u32, played: bool, from_start: bool) -> Option<u32> {
    (!from_start && !played && position_ms > RESUME_FLOOR_MS)
        .then(|| position_ms.saturating_sub(REWIND_MS))
}

fn seek_line(at: u32) -> String {
    format!("seekcur {}.{:03}", at / 1000, at % 1000)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    File(String),
    Stream {
        url: String,
        title: String,
        show: String,
    },
}

pub fn tag_lines(id: &str, title: &str, show: &str) -> Vec<String> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        return Vec::new();
    }
    [("Title", title), ("Artist", show), ("Album", show)]
        .into_iter()
        .filter(|(_, v)| !v.is_empty())
        .filter_map(|(tag, v)| quote(v).ok().map(|q| format!("addtagid {id} {tag} {q}")))
        .collect()
}

pub async fn run_steps(
    client: &crate::mpd::Client,
    steps: &[Step],
    seek_ms: Option<u32>,
) -> Result<(), crate::mpd::MpdError> {
    let to_error =
        |_| crate::mpd::MpdError::Unsupported("a path or a title the player cannot take");
    let mut lease = client.lease().await;
    lease.command("clear").await?;
    for step in steps {
        match step {
            Step::File(file) => {
                lease
                    .command(&format!("add {}", quote(file).map_err(to_error)?))
                    .await?;
            }
            Step::Stream { url, title, show } => {
                let added = lease
                    .command(&format!("addid {}", quote(url).map_err(to_error)?))
                    .await?;
                for line in tag_lines(added.get("Id").unwrap_or_default(), title, show) {
                    let _ = lease.command(&line).await;
                }
            }
        }
    }
    for line in IN_ORDER {
        lease.command(line).await?;
    }
    if let Some(at) = seek_ms {
        let _ = lease.command(&seek_line(at)).await;
    }
    Ok(())
}

pub fn with_known_length(mut heard: Heard, stored_seconds: Option<u32>) -> Heard {
    if heard.duration_ms == 0
        && let Some(s) = stored_seconds
    {
        heard.duration_ms = s.saturating_mul(1000);
    }
    heard
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Heard {
    pub file: String,
    pub position_ms: u32,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Progress {
    pub file: String,
    pub position_ms: u32,
    pub played: bool,
}

#[derive(Debug, Default)]
pub struct Tracker {
    last: Option<Heard>,
}

fn finished(h: &Heard) -> bool {
    h.duration_ms > 0 && h.position_ms + FINISH_TAIL_MS >= h.duration_ms
}

impl Tracker {
    pub fn observe(&mut self, now: Option<Heard>) -> Vec<Progress> {
        let mut out = Vec::new();
        if let Some(prev) = &self.last
            && now.as_ref().is_none_or(|n| n.file != prev.file)
            && finished(prev)
        {
            out.push(Progress {
                file: prev.file.clone(),
                position_ms: 0,
                played: true,
            });
        }
        if let Some(n) = &now {
            let done = finished(n);
            out.push(Progress {
                file: n.file.clone(),
                position_ms: if done { 0 } else { n.position_ms },
                played: done,
            });
        }
        self.last = now;
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn heard(file: &str, pos: u32, dur: u32) -> Option<Heard> {
        Some(Heard {
            file: file.into(),
            position_ms: pos,
            duration_ms: dur,
        })
    }

    #[test]
    fn a_resumed_episode_starts_a_little_before_where_it_stopped() {
        let next = vec!["Podcasts/s/b.mp3".to_owned()];
        let lines = plan_play("Podcasts/s/a.mp3", 125_500, false, false, &next).unwrap();
        assert_eq!(
            lines,
            [
                "clear",
                r#"add "Podcasts/s/a.mp3""#,
                r#"add "Podcasts/s/b.mp3""#,
                "random 0",
                "repeat 0",
                "single 0",
                "play 0",
                "seekcur 122.500"
            ]
        );
    }

    #[test]
    fn a_played_or_restarted_episode_starts_at_the_beginning() {
        for (pos, played, from_start) in [
            (90_000, true, false),
            (90_000, false, true),
            (2_000, false, false),
        ] {
            let lines = plan_play("Podcasts/a.mp3", pos, played, from_start, &[]).unwrap();
            assert_eq!(
                lines.last().unwrap(),
                "play 0",
                "{pos} {played} {from_start}"
            );
        }
    }

    #[test]
    fn a_stream_is_added_with_its_title_and_show() {
        assert_eq!(
            tag_lines("12", "Ep \"one\"", "Show"),
            [
                r#"addtagid 12 Title "Ep \"one\"""#,
                r#"addtagid 12 Artist "Show""#,
                r#"addtagid 12 Album "Show""#
            ]
        );
        assert!(tag_lines("", "t", "s").is_empty());
        assert!(tag_lines("1 2", "t", "s").is_empty());
        assert!(tag_lines("x", "t", "s").is_empty());
        assert_eq!(tag_lines("3", "t", "").len(), 1);
    }

    #[test]
    fn resuming_rewinds_a_little_and_never_for_a_played_or_restarted_episode() {
        assert_eq!(resume_at(125_500, false, false), Some(122_500));
        assert_eq!(resume_at(5_000, false, false), None);
        assert_eq!(resume_at(5_001, false, false), Some(2_001));
        assert_eq!(resume_at(125_500, true, false), None);
        assert_eq!(resume_at(125_500, false, true), None);
    }

    #[test]
    fn an_unknown_length_is_filled_in_from_the_feed() {
        let h = |d| Heard {
            file: "f".into(),
            position_ms: 1,
            duration_ms: d,
        };
        assert_eq!(with_known_length(h(0), Some(600)).duration_ms, 600_000);
        assert_eq!(with_known_length(h(0), None).duration_ms, 0);
        assert_eq!(with_known_length(h(90_000), Some(600)).duration_ms, 90_000);
        assert_eq!(with_known_length(h(0), Some(0)).duration_ms, 0);
    }

    #[test]
    fn a_bad_path_is_refused() {
        assert!(plan_play("a\nb.mp3", 0, false, false, &[]).is_err());
    }

    #[test]
    fn position_is_followed_and_the_end_marks_played() {
        let mut t = Tracker::default();
        assert_eq!(
            t.observe(heard("a", 30_000, 600_000)),
            [Progress {
                file: "a".into(),
                position_ms: 30_000,
                played: false
            }]
        );
        let near_end = t.observe(heard("a", 590_000, 600_000));
        assert_eq!(
            near_end,
            [Progress {
                file: "a".into(),
                position_ms: 0,
                played: true
            }]
        );
    }

    #[test]
    fn moving_on_after_the_tail_counts_but_skipping_early_does_not() {
        let mut t = Tracker::default();
        t.observe(heard("a", 400_000, 600_000));
        let skipped = t.observe(heard("b", 1_000, 600_000));
        assert!(skipped.iter().all(|p| p.file != "a"));
        let mut t = Tracker::default();
        t.observe(heard("a", 590_000, 600_000));
        let moved = t.observe(None);
        assert_eq!(
            moved,
            [Progress {
                file: "a".into(),
                position_ms: 0,
                played: true
            }]
        );
    }

    #[test]
    fn an_unknown_length_is_never_finished() {
        let mut t = Tracker::default();
        t.observe(heard("a", 9_000_000, 0));
        let out = t.observe(None);
        assert!(out.is_empty());
    }
}
