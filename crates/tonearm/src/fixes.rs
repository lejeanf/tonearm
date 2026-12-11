//! What is left to do on each fixing page, counted in one place; see docs/ARCHITECTURE.md,
//! "Fix counts".

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::{Notify, watch};
use tonearm_proto::album_check::{AlbumCheck, AlbumProblem, AlbumProblemKind as Kind, Unchecked};
use tonearm_proto::duplicates::songs_with_copies;
use tonearm_proto::library::FixCounts;
use tonearm_proto::tidy::files_to_rename;

use crate::covers::Covers;
use crate::duplicates::Duplicates;
use crate::library;
use crate::tidy::Tidy;

/// Changes that arrive together are counted once.
const SETTLE: Duration = Duration::from_millis(300);

/// Rung by a fixing module when its lists changed.
pub struct Bell(watch::Sender<u32>);

impl Default for Bell {
    fn default() -> Self {
        Self(watch::channel(0).0)
    }
}

impl Bell {
    pub fn ring(&self) {
        self.0.send_modify(|n| *n = n.wrapping_add(1));
    }

    pub fn subscribe(&self) -> watch::Receiver<u32> {
        self.0.subscribe()
    }
}

pub struct Sources {
    pub covers: Arc<Covers>,
    pub tidy: Arc<Tidy>,
    pub duplicates: Arc<Duplicates>,
    pub library: Option<library::Handle>,
}

impl Sources {
    /// What each fixing page would change in album `id`, by the rules of the counts below
    /// (the same functions), from their last scans: it never starts one. `None`: no such
    /// album.
    pub async fn album_check(&self, id: u32) -> Option<AlbumCheck> {
        let lib = self.library.as_ref()?;
        let index = lib.raw_index();
        let files: std::collections::HashSet<String> = index
            .album(id)?
            .tracks
            .iter()
            .map(|t| t.uri.clone())
            .collect();
        let mut out = AlbumCheck {
            album: id,
            ..AlbumCheck::default()
        };
        let covers = self.covers.clone();
        let cover = tokio::task::spawn_blocking(move || covers.album(&id.to_string()))
            .await
            .ok()
            .flatten();
        if let Some(c) = cover.filter(|c| c.state.to_fix()) {
            out.problems.push(AlbumProblem {
                kind: Kind::Cover,
                count: 1,
                target: String::new(),
                words: c.state.words(c.px),
            });
        }
        match self.tidy.album_to_fix(files.clone()).await {
            Ok(Some((tags, names))) => {
                for a in tags {
                    let words: Vec<&str> = a.issues.iter().map(|i| i.words()).collect();
                    out.problems.push(AlbumProblem {
                        kind: Kind::Tags,
                        count: a.tracks,
                        target: a.id,
                        words: words.join(", "),
                    });
                }
                for (group, n) in names {
                    out.problems.push(AlbumProblem {
                        kind: Kind::Names,
                        count: n,
                        target: group,
                        words: files_to_rename(n),
                    });
                }
            }
            Ok(None) => out.unchecked.push(Unchecked {
                kind: Kind::Tags,
                why: "not scanned yet".to_owned(),
            }),
            Err(e) => out.unchecked.push(Unchecked {
                kind: Kind::Tags,
                why: e.to_string(),
            }),
        }
        if self.duplicates.looked() {
            let n = self.duplicates.to_review_among(&files);
            if n > 0 {
                out.problems.push(AlbumProblem {
                    kind: Kind::Duplicates,
                    count: n,
                    target: id.to_string(),
                    words: songs_with_copies(n),
                });
            }
        } else {
            out.unchecked.push(Unchecked {
                kind: Kind::Duplicates,
                why: "the library has not been looked through yet".to_owned(),
            });
        }
        Some(out)
    }
}

/// The counts, for the socket sessions.
#[derive(Clone)]
pub struct Fixes {
    /// Shared, so that a copy of this handle is not one more listener.
    rx: Arc<watch::Receiver<FixCounts>>,
    listening: Arc<Notify>,
}

impl Fixes {
    /// The counts as they are and as they change. Counting waits for the first listener.
    pub fn subscribe(&self) -> watch::Receiver<FixCounts> {
        let rx = watch::Receiver::clone(&self.rx);
        self.listening.notify_one();
        rx
    }
}

/// `rev` moves on only when `changed`: the first count after a start is no change.
async fn recount(src: &Sources, was: FixCounts, changed: bool) -> FixCounts {
    let started = std::time::Instant::now();
    let (tags, names) = src.tidy.to_fix().await.unwrap_or((was.tags, was.names));
    tracing::debug!(
        ms = started.elapsed().as_millis(),
        "fix counts: tags and names counted"
    );
    FixCounts {
        covers: src.covers.subscribe_status().borrow().counts.to_fix(),
        tags,
        names,
        duplicates: src.duplicates.to_review(),
        rev: was.rev.wrapping_add(u32::from(changed)),
    }
}

/// Counts when the first socket listens, then again whenever the library is rebuilt or a
/// fixing module rings; with no socket open the count waits for the next one. A cover count
/// alone changes without a new `rev`.
pub fn spawn(src: Sources) -> Fixes {
    let (tx, rx) = watch::channel(FixCounts::default());
    let listening = Arc::new(Notify::new());
    let fixes = Fixes {
        rx: Arc::new(rx),
        listening: listening.clone(),
    };
    tokio::spawn(async move {
        let mut covers = src.covers.subscribe_status();
        let mut tidy = src.tidy.changes();
        let mut duplicates = src.duplicates.changes();
        let mut lib = src.library.as_ref().map(library::Handle::subscribe);
        let mut built = lib.as_mut().map(|l| l.borrow_and_update().built_ms);
        let mut changed = false;
        loop {
            while tx.receiver_count() <= 1 {
                if tx.is_closed() {
                    return;
                }
                listening.notified().await;
            }
            let was = *tx.borrow();
            let now = recount(&src, was, changed).await;
            changed = true;
            tx.send_if_modified(|c| std::mem::replace(c, now) != now);
            loop {
                let rebuilt = async {
                    match lib.as_mut() {
                        Some(l) => l.changed().await.is_ok(),
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    r = covers.changed() => {
                        if r.is_err() {
                            return;
                        }
                        let n = covers.borrow_and_update().counts.to_fix();
                        tx.send_if_modified(|c| std::mem::replace(&mut c.covers, n) != n);
                    }
                    ok = rebuilt => {
                        if !ok {
                            return;
                        }
                        let at = lib.as_mut().map(|l| l.borrow_and_update().built_ms);
                        if at != built {
                            built = at;
                            break;
                        }
                    }
                    r = tidy.changed() => {
                        if r.is_err() {
                            return;
                        }
                        break;
                    }
                    r = duplicates.changed() => {
                        if r.is_err() {
                            return;
                        }
                        break;
                    }
                }
            }
            tokio::time::sleep(SETTLE).await;
            tidy.borrow_and_update();
            duplicates.borrow_and_update();
        }
    });
    fixes
}
