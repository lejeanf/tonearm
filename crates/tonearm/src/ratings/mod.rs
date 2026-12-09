//! Likes and dislikes, end to end. See docs/ARCHITECTURE.md, "Ratings".

mod resolve;
mod skip;
mod store;
mod taste;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use tokio::sync::watch;
use tonearm_proto::Rating;
use tonearm_proto::library::{LibItem, fold};
use tonearm_proto::ratings::{RatedItem, RatedList};

pub use self::skip::spawn as spawn_skip;
pub use self::store::FILE_NAME;
use self::store::{AlbumKey, Data, MAX_ENTRIES, Saved, TrackKey};
pub use self::taste::Taste;
use crate::library;
use crate::library::model::Index;

#[derive(Default)]
struct Inner {
    data: Data,
    found: resolve::Found,
    taste: Arc<Taste>,
    /// The index `found` and `taste` were made from.
    index: Arc<Index>,
}

pub struct Ratings {
    library: Option<library::Handle>,
    path: Option<PathBuf>,
    inner: Mutex<Inner>,
    view: watch::Sender<tonearm_proto::Ratings>,
    chosen: Mutex<Option<skip::Chosen>>,
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

impl Ratings {
    /// Loads the ratings and follows the library. Needs a Tokio runtime.
    pub fn start(library: Option<library::Handle>, state_dir: Option<PathBuf>) -> Arc<Self> {
        let me = Self::new(library, state_dir);
        if let Some(mut rx) = me.library.as_ref().map(library::Handle::subscribe) {
            let weak = Arc::downgrade(&me);
            tokio::spawn(async move {
                loop {
                    let Some(me) = weak.upgrade() else { return };
                    let _ = tokio::task::spawn_blocking(move || me.refresh()).await;
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
            });
        }
        me
    }

    fn new(library: Option<library::Handle>, state_dir: Option<PathBuf>) -> Arc<Self> {
        let path = state_dir.map(|d| d.join(FILE_NAME));
        let data = path.as_deref().map(store::load).unwrap_or_default();
        Arc::new(Self {
            library,
            path,
            inner: Mutex::new(Inner {
                data,
                ..Inner::default()
            }),
            view: watch::channel(tonearm_proto::Ratings::default()).0,
            chosen: Mutex::new(None),
        })
    }

    pub fn subscribe(&self) -> watch::Receiver<tonearm_proto::Ratings> {
        self.view.subscribe()
    }

    /// The lock, with everything matched against the library as it is now.
    fn current(&self) -> std::sync::MutexGuard<'_, Inner> {
        let mut inner = self.inner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(index) = self.library.as_ref().map(library::Handle::raw_index)
            && index.built_ms > 0
            && !Arc::ptr_eq(&index, &inner.index)
        {
            inner.index = index;
            self.rematch(&mut inner);
        }
        inner
    }

    fn rematch(&self, inner: &mut Inner) {
        let index = inner.index.clone();
        let (found, changed) = resolve::resolve(&mut inner.data, &index);
        inner.taste = Arc::new(Taste::new(&inner.data, &found, &index));
        inner.found = found;
        if changed && let Err(e) = store::save(self.path.as_ref(), &inner.data) {
            tracing::warn!(error = %e, "cannot save ratings.json");
        }
        let mut view = tonearm_proto::Ratings::default();
        for (uri, &i) in &inner.found.tracks {
            match inner.data.tracks[i].rating {
                Rating::Like => view.liked_tracks.push(uri.clone()),
                Rating::Dislike => view.disliked_tracks.push(uri.clone()),
            }
        }
        for (&id, &i) in &inner.found.albums {
            match inner.data.albums[i].rating {
                Rating::Like => view.liked_albums.push(id),
                Rating::Dislike => view.disliked_albums.push(id),
            }
        }
        view.liked_tracks.sort();
        view.disliked_tracks.sort();
        view.liked_albums.sort_unstable();
        view.disliked_albums.sort_unstable();
        self.view.send_if_modified(|old| {
            let differs = *old != view;
            if differs {
                *old = view;
            }
            differs
        });
    }

    pub fn refresh(&self) {
        drop(self.current());
    }

    pub fn taste(&self) -> Arc<Taste> {
        self.current().taste.clone()
    }

    pub fn album(&self, id: u32) -> Option<Rating> {
        let inner = self.current();
        inner
            .found
            .albums
            .get(&id)
            .map(|&i| inner.data.albums[i].rating)
    }

    /// Rates a track or an album; `None` clears it.
    pub fn rate(&self, item: &LibItem, rating: Option<Rating>) -> Result<(), String> {
        let mut inner = self.current();
        let index = inner.index.clone();
        let mut data = inner.data.clone();
        let at_ms = now_ms();
        match item {
            LibItem::Track { uri } => {
                let (al, t) = index
                    .track(uri)
                    .ok_or("That track is not in the library any more")?;
                if let Some(&i) = inner.found.tracks.get(uri) {
                    data.tracks.remove(i);
                }
                if let Some(rating) = rating {
                    if data.tracks.len() >= MAX_ENTRIES {
                        return Err("Too many rated tracks".into());
                    }
                    data.tracks.push(Saved {
                        rating,
                        at_ms,
                        key: TrackKey::of(al, t),
                    });
                }
            }
            LibItem::Album { id } => {
                let al = index
                    .album(*id)
                    .ok_or("That album is not in the library any more")?;
                if let Some(&i) = inner.found.albums.get(id) {
                    data.albums.remove(i);
                }
                if let Some(rating) = rating {
                    if data.albums.len() >= MAX_ENTRIES {
                        return Err("Too many rated albums".into());
                    }
                    data.albums.push(Saved {
                        rating,
                        at_ms,
                        key: AlbumKey::of(al),
                    });
                }
            }
            LibItem::Artist { .. } => return Err("Rate albums or tracks".into()),
        }
        store::save(self.path.as_ref(), &data).map_err(|e| format!("Cannot save: {e}"))?;
        inner.data = data;
        self.rematch(&mut inner);
        Ok(())
    }

    /// Sets the rating of an album that is not in the library any more (a restore from the
    /// trash puts back what it had).
    pub fn set_gone_album(&self, artist: &str, title: &str, rating: Option<Rating>) {
        let mut inner = self.current();
        let wanted = (fold(artist), fold(title));
        let same = |k: &AlbumKey| (fold(&k.artist), fold(&k.title)) == wanted;
        let Some(i) = inner.data.albums.iter().position(|a| same(&a.key)) else {
            return;
        };
        match rating {
            Some(r) => inner.data.albums[i].rating = r,
            None => {
                inner.data.albums.remove(i);
            }
        }
        if let Err(e) = store::save(self.path.as_ref(), &inner.data) {
            tracing::warn!(error = %e, "cannot save ratings.json");
        }
        self.rematch(&mut inner);
    }

    /// What is rated and in the library, newest first.
    pub fn list(&self) -> RatedList {
        let inner = self.current();
        let index = &inner.index;
        let mut albums: Vec<(u64, RatedItem)> = inner
            .found
            .albums
            .iter()
            .map(|(&id, &i)| {
                let e = &inner.data.albums[i];
                let item = RatedItem {
                    item: LibItem::Album { id },
                    title: e.key.title.clone(),
                    artist: e.key.artist.clone(),
                    album: String::new(),
                    rating: e.rating,
                };
                (e.at_ms, item)
            })
            .collect();
        let mut tracks: Vec<(u64, RatedItem)> = inner
            .found
            .tracks
            .iter()
            .filter(|(uri, _)| index.track(uri).is_some())
            .map(|(uri, &i)| {
                let e = &inner.data.tracks[i];
                let item = RatedItem {
                    item: LibItem::Track { uri: uri.clone() },
                    title: e.key.title.clone(),
                    artist: e.key.artist.clone(),
                    album: e.key.album.clone(),
                    rating: e.rating,
                };
                (e.at_ms, item)
            })
            .collect();
        let newest = |v: &mut Vec<(u64, RatedItem)>| {
            v.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
            v.drain(..).map(|(_, i)| i).collect()
        };
        RatedList {
            albums: newest(&mut albums),
            tracks: newest(&mut tracks),
        }
    }

    /// The whole of `ratings.json`, for the download in the interface.
    pub fn export(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(&self.current().data).unwrap_or_default()
    }

    /// The user picked this one: it plays even if disliked.
    pub fn chose_id(&self, id: u32) {
        *self.chosen.lock().unwrap_or_else(|p| p.into_inner()) = Some(skip::Chosen::Id(id));
    }

    pub fn chose_uri(&self, uri: &str) {
        *self.chosen.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(skip::Chosen::Uri(uri.to_owned()));
    }

    fn chosen(&self) -> Option<skip::Chosen> {
        self.chosen
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }
}
