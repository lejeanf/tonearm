//! Requests search beyond what Lidarr finds, from MusicBrainz (see [`super::mb`]): the bands,
//! duos and aliases of an artist hit, labels whose name matches the search, and a label's
//! artists. Lidarr adds artists, not labels: a label is a way to find artists to request.
//! Each answer says which artists the user already has (in the library by name, in Lidarr by
//! MusicBrainz id).

use std::collections::{HashMap, HashSet};

use tonearm_proto::library::fold;
use tonearm_proto::lidarr::{
    AlbumHit, LabelDetail, LabelReleases, LabelResults, LinkedArtist, Presence, Projects,
    ReleaseKind, valid_mbid,
};

use super::discover::library_artists;
use super::mb::{self, Budget};
use super::{Lidarr, LidarrError, clip};

/// Projects listed under an artist hit, at most.
const PROJECTS: usize = 12;
/// Artists listed for a label, at most.
const LABEL_ARTISTS: usize = 60;
/// Browses of 100 releases read for a label page.
const LABEL_PAGES: u8 = 3;
/// Albums and EPs per page of a label's releases.
const PER_PAGE: usize = 25;

fn no_answer() -> LidarrError {
    LidarrError::Failed("MusicBrainz did not answer; try again in a moment".into())
}

/// The artists the user has: the library's by folded name, Lidarr's by MusicBrainz id.
struct Owned {
    library: HashSet<String>,
    lidarr: HashSet<String>,
}

impl Owned {
    fn artist(&self, id: &str, name: &str, note: String) -> LinkedArtist {
        LinkedArtist {
            id: id.to_ascii_lowercase(),
            name: clip(name, 120),
            note,
            in_library: self.library.contains(&fold(name)),
            in_lidarr: self.lidarr.contains(&id.to_ascii_lowercase()),
        }
    }
}

impl Lidarr {
    async fn owned(&self) -> Owned {
        let library = self
            .inner
            .library
            .as_ref()
            .map(crate::library::Handle::index)
            .map(|i| library_artists(&i).into_keys().collect())
            .unwrap_or_default();
        let lidarr = match self.inner.client() {
            Ok(c) => self
                .inner
                .snapshot(&c, false)
                .await
                .map(|s| {
                    s.artists
                        .iter()
                        .map(|a| a.foreign_artist_id.to_ascii_lowercase())
                        .collect()
                })
                .unwrap_or_default(),
            Err(_) => HashSet::new(),
        };
        Owned { library, lidarr }
    }

    /// The bands, duos and aliases of an artist.
    pub async fn projects(&self, id: &str) -> Result<Projects, LidarrError> {
        if !valid_mbid(id) {
            return Err(LidarrError::Invalid("not a MusicBrainz artist id".into()));
        }
        let d = &self.inner.discover;
        let mut budget = Budget::new(1);
        let links = d.links(id, &mut budget).await.ok_or_else(no_answer)?;
        d.keep_cache(&mut budget);
        let owned = self.owned().await;
        Ok(Projects {
            projects: mb::projects(&links)
                .into_iter()
                .take(PROJECTS)
                .map(|(l, what)| owned.artist(&l.id, &l.name, what.to_owned()))
                .collect(),
        })
    }

    /// Labels named like `q` (case, spaces and punctuation aside).
    pub async fn labels(&self, q: &str) -> Result<LabelResults, LidarrError> {
        let q = q.trim();
        if q.chars().count() < 2 || q.len() > 200 {
            return Err(LidarrError::Invalid("type at least two letters".into()));
        }
        let mut budget = Budget::new(1);
        let labels = self
            .inner
            .discover
            .search_labels(q, &mut budget)
            .await
            .ok_or_else(no_answer)?;
        Ok(LabelResults { labels })
    }

    /// A label and the artists of its releases, most releases first.
    pub async fn label(&self, id: &str) -> Result<LabelDetail, LidarrError> {
        if !valid_mbid(id) {
            return Err(LidarrError::Invalid("not a MusicBrainz label id".into()));
        }
        let d = &self.inner.discover;
        let mut budget = Budget::new(usize::from(LABEL_PAGES));
        let label = d
            .label(id, LABEL_PAGES, &mut budget)
            .await
            .ok_or_else(no_answer)?;
        d.keep_cache(&mut budget);
        let owned = self.owned().await;
        Ok(LabelDetail {
            id: id.to_ascii_lowercase(),
            name: label.name.clone(),
            artist_count: u32::try_from(label.artists.len()).unwrap_or(u32::MAX),
            releases: label.releases,
            artists: label
                .artists
                .iter()
                .take(LABEL_ARTISTS)
                .map(|a| {
                    let note = if a.releases == 1 {
                        "1 release".to_owned()
                    } else {
                        format!("{} releases", a.releases)
                    };
                    owned.artist(&a.id, &a.name, note)
                })
                .collect(),
        })
    }

    /// A page of a label's albums and EPs, newest first, each saying whether the user has
    /// it (in Lidarr by MusicBrainz id, in the library by artist and title) or asked for it.
    pub async fn label_releases(&self, id: &str, page: u32) -> Result<LabelReleases, LidarrError> {
        if !valid_mbid(id) {
            return Err(LidarrError::Invalid("not a MusicBrainz label id".into()));
        }
        let d = &self.inner.discover;
        let mut budget = Budget::new(usize::from(LABEL_PAGES));
        let label = d
            .label(id, LABEL_PAGES, &mut budget)
            .await
            .ok_or_else(no_answer)?;
        d.keep_cache(&mut budget);
        let total = label.groups.len();
        let pages = total.div_ceil(PER_PAGE).max(1);
        let page = (page as usize).min(pages - 1);
        let snap = match self.inner.client() {
            Ok(c) => self.inner.snapshot(&c, false).await.ok(),
            Err(_) => None,
        };
        let lidarr: HashMap<String, &super::model::Album> = snap
            .iter()
            .flat_map(|s| s.albums.iter())
            .map(|a| (a.foreign_album_id.to_ascii_lowercase(), a))
            .collect();
        let have: HashSet<(String, String)> = self
            .inner
            .library
            .as_ref()
            .map(crate::library::Handle::index)
            .iter()
            .flat_map(|i| i.albums.iter())
            .map(|a| (fold(&a.artist_name), fold(&a.title)))
            .collect();
        let tracked = self.inner.tracked();
        let releases = label
            .groups
            .iter()
            .skip(page * PER_PAGE)
            .take(PER_PAGE)
            .map(|g| {
                let known = lidarr.get(&g.id);
                let presence = match known {
                    Some(a) if a.complete() => Presence::InLibrary,
                    _ if have.contains(&(fold(&g.artist), fold(&g.title))) => Presence::InLibrary,
                    Some(a) if a.id > 0 && a.monitored => Presence::Requested,
                    _ if tracked.contains(&g.id) => Presence::Requested,
                    Some(a) if a.id > 0 => Presence::InLidarr,
                    _ => Presence::New,
                };
                AlbumHit {
                    id: g.id.clone(),
                    title: g.title.clone(),
                    artist: g.artist.clone(),
                    artist_id: g.artist_id.clone(),
                    year: g.date.get(..4).and_then(|y| y.parse().ok()),
                    kind: if g.kind == "EP" {
                        ReleaseKind::Ep
                    } else {
                        ReleaseKind::Album
                    },
                    tracks: 0,
                    presence,
                    cover: known.is_some_and(|a| a.cover_url().is_some()),
                }
            })
            .collect();
        Ok(LabelReleases {
            releases,
            page: u32::try_from(page).unwrap_or(0),
            pages: u32::try_from(pages).unwrap_or(1),
            total: u32::try_from(total).unwrap_or(u32::MAX),
        })
    }
}
