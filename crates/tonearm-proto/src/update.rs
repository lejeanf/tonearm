//! The server and the root installer helper both check a release before it is installed.

use std::cmp::Ordering;

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct UpdateState {
    pub current: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<String>,
    /// Newest first, pre-releases included.
    #[serde(default)]
    pub releases: Vec<Release>,
    /// Unix seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked_at: Option<u64>,
    #[serde(default)]
    pub checking: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default)]
    pub helper: bool,
    /// Or the outcome of the last one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<Job>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    /// Without the `v`.
    pub version: String,
    /// `YYYY-MM-DD`.
    pub date: String,
    pub prerelease: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    /// Binary, checksums and both signatures are all present.
    pub installable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Job {
    pub action: JobAction,
    pub version: String,
    pub stage: Stage,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub done: u64,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub total: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobAction {
    Install,
    Rollback,
}

/// The first three run in the server, the rest in the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    Downloading,
    Verifying,
    Waiting,
    Installing,
    Restarting,
    HealthCheck,
    Done,
    RolledBack,
    Failed,
}

impl Stage {
    pub fn finished(self) -> bool {
        matches!(self, Self::Done | Self::RolledBack | Self::Failed)
    }
}

/// Build metadata is not supported.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Version<'a> {
    pub core: [u64; 3],
    pub pre: Option<&'a str>,
}

impl<'a> Version<'a> {
    /// A leading `v` is accepted; otherwise strict.
    pub fn parse(text: &'a str) -> Option<Self> {
        let text = text.strip_prefix('v').unwrap_or(text);
        if text.len() > 64 {
            return None;
        }
        let (core, pre) = match text.split_once('-') {
            Some((c, p)) => (c, Some(p)),
            None => (text, None),
        };
        let mut parts = core.split('.');
        let mut out = [0u64; 3];
        for slot in &mut out {
            let p = parts.next()?;
            if p.is_empty()
                || !p.bytes().all(|b| b.is_ascii_digit())
                || (p.len() > 1 && p.starts_with('0'))
            {
                return None;
            }
            *slot = p.parse().ok()?;
        }
        if parts.next().is_some() {
            return None;
        }
        if let Some(p) = pre
            && !p.split('.').all(|id| {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            })
        {
            return None;
        }
        Some(Self { core: out, pre })
    }

    pub fn precedence(&self, other: &Self) -> Ordering {
        self.core
            .cmp(&other.core)
            .then_with(|| match (self.pre, other.pre) {
                (None, None) => Ordering::Equal,
                (None, Some(_)) => Ordering::Greater,
                (Some(_), None) => Ordering::Less,
                (Some(a), Some(b)) => {
                    let mut a = a.split('.');
                    let mut b = b.split('.');
                    loop {
                        match (a.next(), b.next()) {
                            (None, None) => return Ordering::Equal,
                            (None, Some(_)) => return Ordering::Less,
                            (Some(_), None) => return Ordering::Greater,
                            (Some(x), Some(y)) => {
                                let o = match (x.parse::<u64>(), y.parse::<u64>()) {
                                    (Ok(x), Ok(y)) => x.cmp(&y),
                                    (Ok(_), Err(_)) => Ordering::Less,
                                    (Err(_), Ok(_)) => Ordering::Greater,
                                    (Err(_), Err(_)) => x.cmp(y),
                                };
                                if o != Ordering::Equal {
                                    return o;
                                }
                            }
                        }
                    }
                }
            })
    }
}

/// `None` when either is not a version.
pub fn compare(a: &str, b: &str) -> Option<Ordering> {
    Some(Version::parse(a)?.precedence(&Version::parse(b)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_follows_semver() {
        let ordered = [
            "0.0.0",
            "0.1.0-rc.1",
            "0.1.0-rc.2",
            "0.1.0-rc.10",
            "0.1.0-rc.a",
            "0.1.0",
            "0.1.1",
            "0.10.0",
            "1.0.0-alpha",
            "1.0.0-alpha.1",
            "1.0.0-beta",
            "1.0.0",
        ];
        for w in ordered.windows(2) {
            assert_eq!(compare(w[0], w[1]), Some(Ordering::Less), "{w:?}");
            assert_eq!(compare(w[1], w[0]), Some(Ordering::Greater), "{w:?}");
        }
        assert_eq!(compare("v1.2.3", "1.2.3"), Some(Ordering::Equal));
    }

    #[test]
    fn only_plain_versions_parse() {
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.2.3-",
            "1.2.3-a..b",
            "1.2.x",
            "1.2.3+b",
            "1.2.3-é",
            "v",
            "../1.2.3",
        ] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
        assert_eq!(
            Version::parse("1.2.3-rc.1"),
            Some(Version {
                core: [1, 2, 3],
                pre: Some("rc.1")
            })
        );
    }

    #[test]
    fn state_round_trips_and_an_empty_one_is_small() {
        let s = UpdateState {
            current: "0.1.0".into(),
            ..UpdateState::default()
        };
        let json = serde_json::to_string(&s).unwrap();
        assert_eq!(
            json,
            r#"{"current":"0.1.0","releases":[],"checking":false,"helper":false}"#
        );
        let full = UpdateState {
            current: "0.1.0".into(),
            previous: Some("0.0.9".into()),
            releases: vec![Release {
                version: "0.2.0".into(),
                date: "2026-12-06".into(),
                prerelease: false,
                notes: "Fixes".into(),
                installable: true,
            }],
            checked_at: Some(1),
            checking: true,
            error: None,
            helper: true,
            job: Some(Job {
                action: JobAction::Install,
                version: "0.2.0".into(),
                stage: Stage::Downloading,
                done: 1,
                total: 2,
                message: None,
            }),
        };
        let back: UpdateState =
            serde_json::from_str(&serde_json::to_string(&full).unwrap()).unwrap();
        assert_eq!(back, full);
        assert!(Stage::RolledBack.finished() && !Stage::Waiting.finished());
    }
}
