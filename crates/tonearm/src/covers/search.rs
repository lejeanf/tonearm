//! One album's search: asking the sources, keeping what they find, picking the best.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use futures_util::StreamExt as _;
use futures_util::stream::FuturesUnordered;
use tonearm_proto::covers::{Candidate, CoverSearch, LOW_RES_PX, SearchRequest};

use super::sources::{self, Found, Query};
use super::{AlbumInfo, CoverError, CoverFlag, Covers, URL_TIMEOUT, hex16, image};

/// Latest search results kept (one per album).
const MAX_SEARCHES: usize = 64;
/// Covers offered for one album when they look different (the best one included).
const MAX_CHOICES: usize = 4;

impl Covers {
    pub(super) fn query_of(a: &AlbumInfo, req: &SearchRequest) -> Query {
        let pick = |given: &Option<String>, default: &str| {
            given
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(default)
                .chars()
                .filter(|c| !c.is_control())
                .take(200)
                .collect::<String>()
        };
        let mbid = req
            .mbid
            .as_deref()
            .map(|m| m.trim().to_ascii_lowercase())
            .filter(|m| sources::is_mbid(m));
        // Typed words are searched as typed; the library's names without "CD1", "[FLAC]"...
        let (artist, album) = sources::search_names(&a.artist, &a.title);
        Query {
            artist: pick(&req.artist, &artist),
            album: pick(&req.album, &album),
            // A release id typed in wins; edited words drop the tags' ids (the user is
            // searching for something else).
            mb_release_id: mbid.clone().or_else(|| {
                (req.artist.is_none() && req.album.is_none())
                    .then(|| a.mb_release_id.clone())
                    .flatten()
            }),
            mb_release_group_id: if mbid.is_some() || req.artist.is_some() || req.album.is_some() {
                None
            } else {
                a.mb_release_group_id.clone()
            },
        }
    }

    /// Starts a search for album `id`; the results are pushed as they come. Returns the
    /// search number.
    pub fn start_search(self: &Arc<Self>, id: &str, req: SearchRequest) -> Result<u32, CoverError> {
        let album = self
            .library
            .album(id)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        if req.mbid.as_deref().is_some_and(|m| {
            !m.trim().is_empty() && !sources::is_mbid(&m.trim().to_ascii_lowercase())
        }) {
            return Err(CoverError::Invalid(
                "a MusicBrainz release id looks like 0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab".into(),
            ));
        }
        let permit = self
            .running_searches
            .clone()
            .try_acquire_owned()
            .map_err(|_| CoverError::Busy("too many searches at once: try again shortly".into()))?;
        let search = self.search_seq.fetch_add(1, Ordering::Relaxed) + 1;
        let query = Self::query_of(&album, &req);
        let me = self.clone();
        let current = CoverSearch {
            album: album.id.clone(),
            search,
            running: true,
            candidates: Vec::new(),
            notes: Vec::new(),
        };
        self.remember(current.clone());
        tokio::spawn(async move {
            let floor = match album.cover {
                CoverFlag::Present { px } => px,
                CoverFlag::Missing => 0,
            };
            let mut state = current;
            let (cands, notes) = me
                .find(&album.id, &query, floor, |cands, notes| {
                    state.candidates = cands.to_vec();
                    state.notes = notes.to_vec();
                    me.remember(state.clone());
                })
                .await;
            state.candidates = cands;
            state.notes = notes;
            state.running = false;
            me.remember(state);
            drop(permit);
        });
        Ok(search)
    }

    /// Keeps the latest result of an album and pushes it to the subscribers.
    fn remember(&self, s: CoverSearch) {
        {
            let mut guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
            let (map, order) = &mut *guard;
            let newer = map.get(&s.album).is_none_or(|old| old.search <= s.search);
            if !newer {
                return;
            }
            if map.insert(s.album.clone(), s.clone()).is_none() {
                order.push_back(s.album.clone());
            }
            while order.len() > MAX_SEARCHES {
                if let Some(old) = order.pop_front() {
                    map.remove(&old);
                }
            }
        }
        let _ = self.searches.send(s);
    }

    pub fn latest_search(&self, id: &str) -> Option<CoverSearch> {
        self.latest
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .0
            .get(id)
            .cloned()
    }

    /// The finder's steps for one album: by id, then by name, then the keyed sources, each
    /// only when the steps before found nothing usable. `progress` sees the candidates so far.
    pub(super) async fn find(
        &self,
        album: &str,
        q: &Query,
        floor_px: u32,
        mut progress: impl FnMut(&[Candidate], &[String]),
    ) -> (Vec<Candidate>, Vec<String>) {
        let mut cands: Vec<Candidate> = Vec::new();
        let mut notes: Vec<String> = Vec::new();
        if !self.online {
            notes.push(
                "Online sources are turned off on this server: upload a photo instead.".to_owned(),
            );
            return (cands, notes);
        }
        let usable = |cands: &[Candidate]| {
            cands.iter().any(|c| {
                let px = c.source_width.min(c.source_height);
                px >= LOW_RES_PX && px > floor_px
            })
        };
        let step1 = self.sources.by_id(q).await;
        notes.extend(step1.notes);
        let mut group = step1.release_group;
        self.collect(
            album,
            &q.album,
            step1.found,
            &mut cands,
            &mut notes,
            &mut progress,
        )
        .await;
        if !usable(&cands) {
            let step2 = self.sources.by_name(q).await;
            notes.extend(step2.notes);
            group = group.or(step2.release_group);
            self.collect(
                album,
                &q.album,
                step2.found,
                &mut cands,
                &mut notes,
                &mut progress,
            )
            .await;
        }
        let keys = self.keys();
        let any_key = keys.fanart_tv.is_some() || keys.discogs.is_some() || keys.lastfm.is_some();
        if !usable(&cands) && any_key {
            let step3 = self.sources.keyed(q, &keys, group.as_deref()).await;
            notes.extend(step3.notes);
            self.collect(
                album,
                &q.album,
                step3.found,
                &mut cands,
                &mut notes,
                &mut progress,
            )
            .await;
        }
        if !usable(&cands) && !self.sources.custom.is_empty() {
            let step4 = self.sources.custom(q, LOW_RES_PX).await;
            notes.extend(step4.notes);
            self.collect(
                album,
                &q.album,
                step4.found,
                &mut cands,
                &mut notes,
                &mut progress,
            )
            .await;
        }
        if cands.is_empty() && notes.is_empty() {
            notes.push("No source knows this album".into());
        }
        (cands, notes)
    }

    /// Fetches and re-encodes every found image (in parallel; each host is paced), adding
    /// the good ones to `cands` best first.
    pub(super) async fn collect(
        &self,
        album: &str,
        title: &str,
        found: Vec<Found>,
        cands: &mut Vec<Candidate>,
        notes: &mut Vec<String>,
        progress: &mut impl FnMut(&[Candidate], &[String]),
    ) {
        let mut pending: FuturesUnordered<_> = found
            .into_iter()
            .filter(|f| {
                let id = hex16(&[album.as_bytes(), f.url.as_bytes()]);
                !cands.iter().any(|c| c.id == id)
            })
            .map(|f| async move {
                let result = self.materialize(album, &f).await;
                (f, result)
            })
            .collect();
        while let Some((f, result)) = pending.next().await {
            match result {
                Ok(mut c) => {
                    c.exact = f.by_id || label_names(&f.label, title);
                    if !cands.iter().any(|x| x.id == c.id) {
                        cands.push(c);
                        sort(cands);
                    }
                }
                // A release without a front image is the common case: not worth a note.
                Err(e) if f.by_id || f.source == sources::CAA => {
                    tracing::debug!(error = %e, "no Cover Art Archive image");
                }
                Err(e) => {
                    let note = crate::net::fetch::plain(&f.source, &e);
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
            }
            progress(cands, notes);
        }
    }

    async fn materialize(&self, album: &str, f: &Found) -> Result<Candidate, String> {
        let fetched = self.sources.fetch_image(&f.url).await?;
        let id = hex16(&[album.as_bytes(), f.url.as_bytes()]);
        self.keep(
            album,
            id,
            &f.source,
            f.by_id,
            &f.label,
            fetched.body,
            None,
            Some(&f.url),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn keep(
        &self,
        album: &str,
        id: String,
        source: &str,
        by_id: bool,
        label: &str,
        bytes: Vec<u8>,
        crop: Option<image::Crop>,
        url: Option<&str>,
    ) -> Result<Candidate, String> {
        let _turn = self
            .decoding
            .acquire()
            .await
            .map_err(|_| "shutting down".to_owned())?;
        let made = tokio::task::spawn_blocking(move || image::make(&bytes, crop))
            .await
            .map_err(|_| "the image could not be processed".to_owned())??;
        let cand = Candidate {
            id,
            source: source.to_owned(),
            width: made.width,
            height: made.height,
            source_width: made.source_width,
            source_height: made.source_height,
            by_id,
            exact: by_id,
            label: label.chars().take(120).collect(),
        };
        let album_owned = album.to_owned();
        let kept = cand.clone();
        let store = self.candidates.clone();
        let url = url.map(str::to_owned);
        tokio::task::spawn_blocking(move || store.put(&album_owned, kept, &made, url))
            .await
            .map_err(|_| "the image could not be kept".to_owned())?;
        Ok(cand)
    }

    /// Adds a candidate (from a URL or an upload) to the album's latest search.
    fn add_to_search(&self, album: &str, cand: &Candidate) {
        let mut s = self.latest_search(album).unwrap_or(CoverSearch {
            album: album.to_owned(),
            search: self.search_seq.fetch_add(1, Ordering::Relaxed) + 1,
            running: false,
            candidates: Vec::new(),
            notes: Vec::new(),
        });
        s.candidates.retain(|c| c.id != cand.id);
        s.candidates.insert(0, cand.clone());
        self.remember(s);
    }

    /// Fetches a pasted image address (through the same guard as every other fetch).
    pub async fn add_url(&self, album: &str, url: &str) -> Result<Candidate, CoverError> {
        self.library
            .album(album)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        crate::radio::ssrf::check_url(url).map_err(CoverError::Invalid)?;
        let url = url.trim();
        let fetched = tokio::time::timeout(URL_TIMEOUT, self.sources.fetch_image(url))
            .await
            .map_err(|_| CoverError::Failed("the image took too long to download".into()))?
            .map_err(|e| CoverError::Failed(format!("the image could not be used: {e}")))?;
        let id = hex16(&[album.as_bytes(), url.as_bytes()]);
        let cand = self
            .keep(album, id, "Your link", false, "", fetched.body, None, None)
            .await
            .map_err(|e| CoverError::Invalid(format!("the image could not be used: {e}")))?;
        self.add_to_search(album, &cand);
        Ok(cand)
    }

    /// An uploaded picture, cropped to a square.
    pub async fn add_upload(
        &self,
        album: &str,
        bytes: Vec<u8>,
        crop: Option<image::Crop>,
    ) -> Result<Candidate, CoverError> {
        self.library
            .album(album)
            .ok_or_else(|| CoverError::NotFound("that album is not in the library".into()))?;
        let crop_text = crop
            .map(|c| format!("{}:{}:{}", c.x, c.y, c.zoom))
            .unwrap_or_default();
        let id = hex16(&[album.as_bytes(), b"upload", &bytes, crop_text.as_bytes()]);
        let cand = self
            .keep(album, id, "Your upload", false, "", bytes, crop, None)
            .await
            .map_err(CoverError::Invalid)?;
        self.add_to_search(album, &cand);
        Ok(cand)
    }

    /// Keeps only `best` of the album's candidates (background jobs), and the thumbnails of
    /// `others`, and forgets its last search, whose other candidates are gone.
    pub(super) async fn forget_others(
        &self,
        album: &str,
        best: Option<&Candidate>,
        others: &[Candidate],
    ) {
        let store = self.candidates.clone();
        let (album_id, keep) = (album.to_owned(), best.map(|c| c.id.clone()));
        let slim: Vec<String> = others.iter().map(|c| c.id.clone()).collect();
        let _ = tokio::task::spawn_blocking(move || {
            store.keep_only(&album_id, keep.as_deref(), &slim);
        })
        .await;
        let mut guard = self.latest.lock().unwrap_or_else(|e| e.into_inner());
        let (map, order) = &mut *guard;
        if map.remove(album).is_some() {
            order.retain(|a| a != album);
        }
    }

    /// The suggestion of a background search: the best suitable cover, and the suitable ones
    /// that look different from it and from each other. When the best names the album
    /// exactly, only exact ones are offered beside it.
    pub(super) fn pick(
        &self,
        cands: Vec<Candidate>,
        floor_px: u32,
    ) -> Option<(Candidate, Vec<Candidate>)> {
        let mut suitable = cands
            .into_iter()
            .filter(|c| c.source_width.min(c.source_height) >= LOW_RES_PX.max(floor_px + 1));
        let best = suitable.next()?;
        let mut looks = vec![self.candidates.look(&best.id)];
        let mut others = Vec::new();
        for c in suitable {
            if others.len() >= MAX_CHOICES - 1 || (best.exact && !c.exact) {
                continue;
            }
            let look = self.candidates.look(&c.id);
            if looks.iter().all(|l| !image::same_look(*l, look)) {
                looks.push(look);
                others.push(c);
            }
        }
        Some((best, others))
    }
}

/// Whether a source's label ("Artist – Album (1997)", "Artist - Album", "Album") names
/// exactly `title`.
pub(super) fn label_names(label: &str, title: &str) -> bool {
    let mut l = label.trim();
    if let Some(open) = l.rfind(" (")
        && l.ends_with(')')
        && l[open + 2..l.len() - 1].bytes().all(|b| b.is_ascii_digit())
    {
        l = &l[..open];
    }
    let album = l
        .split_once(" – ")
        .or_else(|| l.split_once(" - "))
        .map_or(l, |(_, a)| a);
    let (a, t) = (sources::fold(album), sources::fold(title));
    !t.is_empty() && a == t
}

/// The order sources are preferred in when all else is equal.
fn source_rank(source: &str) -> u8 {
    match source {
        sources::CAA => 0,
        _ => 1,
    }
}

/// Best first: matches by MusicBrainz id, then exact titles, then the biggest, then the
/// preferred source.
pub(super) fn sort(cands: &mut [Candidate]) {
    cands.sort_by_key(|c| {
        (
            std::cmp::Reverse(c.by_id),
            std::cmp::Reverse(c.exact),
            std::cmp::Reverse(c.source_width.min(c.source_height)),
            source_rank(&c.source),
        )
    });
}
