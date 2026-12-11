//! The search of many albums at once, the approval of its suggestions and the weekly
//! re-check of the Wanted list.

use std::collections::VecDeque;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tonearm_proto::Severity;
use tonearm_proto::covers::{BulkJob, BulkRequest, CoverState, SearchRequest, Suggestion};

use super::{AlbumInfo, CoverError, CoverFlag, Covers, JOB_FILE, now_ms, valid_album_id};

const RECHECK_AFTER: Duration = Duration::from_secs(7 * 24 * 3600);
pub(super) const RECHECK_BATCH: usize = 50;
/// Reasons kept for approved covers that could not be written.
const MAX_FAILED_SHOWN: usize = 5;
const MAX_JOB_FILE: u64 = 8 * 1024 * 1024;
/// Albums one request may name (far more than any library here has).
const MAX_JOB_ALBUMS: usize = 100_000;

impl Covers {
    pub async fn bulk(self: &Arc<Self>, req: BulkRequest) -> Result<(), CoverError> {
        match req {
            BulkRequest::Start {
                low_res,
                states,
                albums,
            } => {
                if albums.len() > MAX_JOB_ALBUMS || !albums.iter().all(|a| valid_album_id(a)) {
                    return Err(CoverError::Invalid("not a list of albums".into()));
                }
                let cancel = self.claim_bulk()?;
                let queue = self.job_albums(low_res, &states, &albums);
                let me = self.clone();
                tokio::spawn(async move { me.run_bulk(queue, false, cancel).await });
                Ok(())
            }
            BulkRequest::Cancel => {
                if let Some(c) = &*self.bulk_cancel.lock().unwrap_or_else(|e| e.into_inner()) {
                    c.store(true, Ordering::Relaxed);
                }
                Ok(())
            }
            BulkRequest::Dismiss { albums } => {
                self.publish(|s| s.bulk.suggestions.retain(|x| !albums.contains(&x.album.id)));
                Ok(())
            }
            BulkRequest::Approve { albums } => self.approve(|s| albums.contains(&s.album.id)).await,
            BulkRequest::ApproveById => self.approve(|s| s.candidate.by_id).await,
        }
    }

    /// Writes the chosen suggestions in the background, one after the other; the status
    /// counts them down (`bulk.writing`) and keeps the reasons of those that fail.
    async fn approve(
        self: &Arc<Self>,
        pick: impl Fn(&Suggestion) -> bool,
    ) -> Result<(), CoverError> {
        let chosen: Vec<Suggestion> = self
            .status
            .borrow()
            .bulk
            .suggestions
            .iter()
            .filter(|s| pick(s))
            .cloned()
            .collect();
        if chosen.is_empty() {
            return Ok(());
        }
        if self.approving.swap(true, Ordering::AcqRel) {
            return Err(CoverError::Busy(
                "covers are being written: wait until it is done".into(),
            ));
        }
        let n = u32::try_from(chosen.len()).unwrap_or(u32::MAX);
        self.publish(|st| {
            st.bulk.writing = n;
            st.bulk.failed.clear();
            st.bulk.errors.clear();
        });
        let me = self.clone();
        tokio::spawn(async move {
            let (mut written, mut failed) = (0u32, 0u32);
            for s in chosen {
                // Approving a low-res album's suggestion is the confirmation to replace it.
                let replace = s.album.state == CoverState::LowRes;
                let result = me.save(&s.album.id, &s.candidate.id, replace).await;
                if matches!(result, Err(CoverError::ReadOnly)) {
                    failed += 1;
                    me.publish(|st| {
                        st.bulk.failed =
                            vec![format!("{}: nothing was written", CoverError::ReadOnly)];
                    });
                    break;
                }
                let reason = result.err().map(|e| e.to_string());
                let why = reason
                    .as_ref()
                    .map(|e| format!("{} – {}: {e}", s.album.artist, s.album.title));
                match &why {
                    None => written += 1,
                    Some(w) => {
                        failed += 1;
                        tracing::warn!(album = %s.album.id, why = %w, "approved cover not written");
                    }
                }
                me.publish(|st| {
                    st.bulk.writing = st.bulk.writing.saturating_sub(1);
                    if why.is_none() {
                        st.bulk.written += 1;
                    }
                    if let Some(r) = reason {
                        st.bulk.errors.insert(s.album.id.clone(), r);
                    }
                    if let Some(w) = why {
                        st.bulk.failed.push(w);
                        let extra = st.bulk.failed.len().saturating_sub(MAX_FAILED_SHOWN);
                        st.bulk.failed.drain(..extra);
                    }
                });
            }
            me.approving.store(false, Ordering::Release);
            me.publish(|st| st.bulk.writing = 0);
            let (severity, text) = if failed == 0 {
                (Severity::Info, format!("{written} approved covers written"))
            } else {
                (
                    Severity::Warn,
                    format!("{written} approved covers written, {failed} not (see Music › Covers)"),
                )
            };
            me.log(severity, "cover.approved", &text).await;
        });
        Ok(())
    }

    pub(super) fn claim_bulk(&self) -> Result<Arc<AtomicBool>, CoverError> {
        let cancel = Arc::new(AtomicBool::new(false));
        let mut slot = self.bulk_cancel.lock().unwrap_or_else(|e| e.into_inner());
        if slot.is_some() {
            return Err(CoverError::Busy("the bulk job is already running".into()));
        }
        *slot = Some(cancel.clone());
        Ok(cancel)
    }

    /// The albums a bulk search covers, in the order given (or the library's).
    pub(super) fn job_albums(
        &self,
        low_res: bool,
        states: &[CoverState],
        albums: &[String],
    ) -> Vec<String> {
        let marks = self.marks.get();
        let take = |st: CoverState| {
            if !albums.is_empty() {
                !matches!(st, CoverState::NoCover | CoverState::Ok)
            } else if !states.is_empty() {
                states.contains(&st)
            } else {
                match st {
                    CoverState::Missing | CoverState::Wanted => true,
                    CoverState::LowRes => low_res,
                    CoverState::NoCover | CoverState::Ok => false,
                }
            }
        };
        let list: Vec<AlbumInfo> = if albums.is_empty() {
            self.library.albums_missing_covers()
        } else {
            albums
                .iter()
                .filter_map(|id| self.library.album(id))
                .collect()
        };
        let mut seen = std::collections::HashSet::new();
        list.into_iter()
            .filter(|a| {
                !super::junk_name(a) && take(self.state_of(a, &marks)) && seen.insert(a.id.clone())
            })
            .map(|a| a.id)
            .collect()
    }

    fn save_job(&self, queue: &VecDeque<String>) {
        let Some(file) = self.state_dir.as_ref().map(|d| d.join(JOB_FILE)) else {
            return;
        };
        let job = {
            let st = self.status.borrow();
            JobFile {
                queue: queue.iter().cloned().collect(),
                total: st.bulk.total,
                done: st.bulk.done,
                found: st.bulk.found,
                not_found: st.bulk.not_found,
                nothing: st.bulk.nothing.clone(),
            }
        };
        let written = serde_json::to_vec(&job)
            .map_err(|e| e.to_string())
            .and_then(|j| crate::secrets::write_private(&file, &j).map_err(|e| e.to_string()));
        if let Err(e) = written {
            tracing::warn!(error = %e, "cannot save {JOB_FILE}");
        }
    }

    /// Searches the albums of `queue` one after the other; `resumed` carries on a job a restart
    /// interrupted, keeping its counts.
    pub(super) async fn run_bulk(
        self: Arc<Self>,
        queue: Vec<String>,
        resumed: bool,
        cancel: Arc<AtomicBool>,
    ) {
        let mut queue = VecDeque::from(queue);
        let left = u32::try_from(queue.len()).unwrap_or(u32::MAX);
        let mut total = left;
        self.publish(|s| {
            if resumed {
                s.bulk.running = true;
                total = s.bulk.total;
            } else {
                s.bulk = BulkJob {
                    running: true,
                    total,
                    suggestions: std::mem::take(&mut s.bulk.suggestions),
                    writing: s.bulk.writing,
                    ..BulkJob::default()
                };
            }
        });
        self.save_job(&queue);
        let what = if resumed {
            format!("Cover search resumed: {left} of {total} albums left")
        } else {
            format!("Cover search started for {total} albums")
        };
        self.log(Severity::Info, "cover.bulk_started", &what).await;
        while let Some(id) = queue.front().cloned() {
            if cancel.load(Ordering::Relaxed) {
                break;
            }
            let Some(a) = self.library.album(&id).filter(|a| a.cover.needs_cover()) else {
                queue.pop_front();
                self.publish(|s| s.bulk.done += 1);
                continue;
            };
            let title = format!("{} – {}", a.artist, a.title);
            self.publish(|s| {
                s.bulk.current = Some(title);
                s.bulk.current_id = Some(id.clone());
            });
            let floor = match a.cover {
                CoverFlag::Present { px } => px,
                CoverFlag::Missing => 0,
            };
            let q = Self::query_of(&a, &SearchRequest::default());
            let (cands, notes) = self.find(&a.id, &q, floor, |_, _| {}).await;
            // A busy source says nothing about the album: once more at the end of the job.
            if cands.is_empty() && notes.iter().any(|n| n.contains(crate::net::fetch::BUSY)) {
                if self.status.borrow().bulk.busy.contains(&id) {
                    self.publish(|s| {
                        s.bulk.done += 1;
                        s.bulk.busy.retain(|x| *x != id);
                    });
                    queue.pop_front();
                } else {
                    self.publish(|s| s.bulk.busy.push(id.clone()));
                    queue.rotate_left(1);
                }
                self.save_job(&queue);
                continue;
            }
            self.publish(|s| s.bulk.busy.retain(|x| *x != id));
            let picked = self.pick(cands, floor);
            let (best, others) = match &picked {
                Some((b, o)) => (Some(b), o.as_slice()),
                None => (None, &[][..]),
            };
            self.forget_others(&a.id, best, others).await;
            let view = self.view(&a, &self.marks.get());
            match picked {
                Some((candidate, others)) => self.publish(|s| {
                    s.bulk.done += 1;
                    s.bulk.found += 1;
                    s.bulk.nothing.retain(|x| *x != view.id);
                    s.bulk.suggestions.retain(|x| x.album.id != view.id);
                    s.bulk.suggestions.push(Suggestion {
                        album: view,
                        candidate,
                        others,
                    });
                }),
                None => {
                    if a.cover == CoverFlag::Missing {
                        self.marks.set_wanted(&a.id, now_ms());
                        // Searched just now: the weekly re-check counts from here.
                        self.marks.checked(&a.id, now_ms());
                    }
                    self.publish(|s| {
                        s.bulk.done += 1;
                        s.bulk.not_found += 1;
                        if !s.bulk.nothing.contains(&a.id) {
                            s.bulk.nothing.push(a.id.clone());
                        }
                    });
                }
            }
            queue.pop_front();
            self.save_job(&queue);
        }
        let cancelled = cancel.load(Ordering::Relaxed);
        queue.clear();
        *self.bulk_cancel.lock().unwrap_or_else(|e| e.into_inner()) = None;
        let mut summary = (0, 0, 0);
        self.publish(|s| {
            s.bulk.running = false;
            s.bulk.current = None;
            s.bulk.current_id = None;
            s.bulk.busy.clear();
            summary = (s.bulk.done, s.bulk.found, s.bulk.not_found);
        });
        self.save_job(&queue);
        let (done, found, wanted) = summary;
        self.log(
            Severity::Info,
            "cover.bulk_done",
            &format!(
                "Cover search {}: {done} albums searched, {found} suggestions to review, {wanted} not found",
                if cancelled { "stopped" } else { "finished" }
            ),
        )
        .await;
    }

    /// The weekly re-check: Wanted albums not searched for a week are searched again; what is
    /// found becomes a suggestion (nothing is written).
    pub(super) async fn recheck_wanted(&self) {
        if self
            .bulk_cancel
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .is_some()
        {
            return;
        }
        let now = now_ms();
        let mut due: Vec<(String, u64)> = self
            .marks
            .get()
            .wanted
            .iter()
            .filter(|(_, w)| now.saturating_sub(w.checked_ms) >= RECHECK_AFTER.as_millis() as u64)
            .map(|(id, w)| (id.clone(), w.checked_ms))
            .collect();
        due.sort_by_key(|(_, checked)| *checked);
        let ready = self.library.ready();
        let mut searched = 0usize;
        let mut found = 0;
        for (id, _) in &due {
            if searched >= RECHECK_BATCH {
                break;
            }
            let Some(a) = self.library.album(id) else {
                // Gone from the library (once it is read): nothing to look for any more.
                if ready {
                    self.marks.clear(id);
                }
                continue;
            };
            if super::junk_name(&a) {
                // Nothing to ask for until the tag is fixed.
                self.marks.checked(id, now_ms());
                continue;
            }
            if !a.cover.needs_cover() {
                // It got a cover some other way: off the Wanted list. (Left there, it would
                // stay due and take a place in every batch.)
                self.marks.clear(id);
                continue;
            }
            searched += 1;
            let q = Self::query_of(&a, &SearchRequest::default());
            let (cands, _) = self.find(&a.id, &q, 0, |_, _| {}).await;
            self.marks.checked(id, now_ms());
            let picked = self.pick(cands, 0);
            let (best, others) = match &picked {
                Some((b, o)) => (Some(b), o.as_slice()),
                None => (None, &[][..]),
            };
            self.forget_others(&a.id, best, others).await;
            if let Some((candidate, others)) = picked {
                found += 1;
                let view = self.view(&a, &self.marks.get());
                self.publish(|s| {
                    s.bulk.suggestions.retain(|x| x.album.id != view.id);
                    s.bulk.suggestions.push(Suggestion {
                        album: view,
                        candidate,
                        others,
                    });
                });
            }
        }
        if due.is_empty() {
            return;
        }
        self.publish(|_| {});
        if searched > 0 {
            self.log(
                Severity::Info,
                "cover.recheck",
                &format!("Weekly cover re-check: {searched} wanted albums, {found} found"),
            )
            .await;
        }
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
pub(super) struct JobFile {
    #[serde(default)]
    pub(super) queue: Vec<String>,
    #[serde(default)]
    pub(super) total: u32,
    #[serde(default)]
    pub(super) done: u32,
    #[serde(default)]
    pub(super) found: u32,
    #[serde(default)]
    pub(super) not_found: u32,
    #[serde(default)]
    pub(super) nothing: Vec<String>,
}

/// A missing or damaged file is no job (logged).
pub(super) fn load_job(state_dir: Option<&Path>) -> JobFile {
    let Some(file) = state_dir.map(|d| d.join(JOB_FILE)) else {
        return JobFile::default();
    };
    match std::fs::metadata(&file) {
        Err(_) => return JobFile::default(),
        Ok(m) if m.len() > MAX_JOB_FILE => {
            tracing::warn!("{JOB_FILE} is too large: ignored");
            return JobFile::default();
        }
        Ok(_) => {}
    }
    match std::fs::read(&file)
        .map_err(|e| e.to_string())
        .and_then(|b| serde_json::from_slice::<JobFile>(&b).map_err(|e| e.to_string()))
    {
        Ok(mut j) => {
            j.queue.retain(|id| valid_album_id(id));
            j.nothing.retain(|id| valid_album_id(id));
            j
        }
        Err(e) => {
            tracing::warn!(error = %e, "cannot read {JOB_FILE}");
            JobFile::default()
        }
    }
}
