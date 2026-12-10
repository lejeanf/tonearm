//! The browser copy of the library (docs/ARCHITECTURE.md, "Library"); tracks stay on the server.

use std::collections::HashMap;
use std::sync::Arc;

use leptos::prelude::*;
use tonearm_proto::library::{
    AlbumTracks, IndexAlbum, IndexArtist, LETTERS, LibraryIndex, TrackHits, bucket, fold,
    letter_rank,
};
use wasm_bindgen::JsCast;
use wasm_bindgen_futures::JsFuture;
use web_sys::Response;

use crate::ws::Conn;

const HASH_KEY: &str = "ta:lib";

pub struct Catalog {
    pub idx: LibraryIndex,
    artist_at: HashMap<u32, usize>,
    album_at: HashMap<u32, usize>,
    artist_fold: Vec<String>,
    album_fold: Vec<String>,
}

impl Catalog {
    pub fn new(idx: LibraryIndex) -> Self {
        Self {
            artist_at: idx
                .artists
                .iter()
                .enumerate()
                .map(|(i, a)| (a.id, i))
                .collect(),
            album_at: idx
                .albums
                .iter()
                .enumerate()
                .map(|(i, a)| (a.id, i))
                .collect(),
            artist_fold: idx.artists.iter().map(|a| fold(&a.name)).collect(),
            album_fold: idx.albums.iter().map(|a| fold(&a.title)).collect(),
            idx,
        }
    }

    pub fn artist(&self, id: u32) -> Option<&IndexArtist> {
        self.artist_at.get(&id).map(|&i| &self.idx.artists[i])
    }

    pub fn album(&self, id: u32) -> Option<&IndexAlbum> {
        self.album_at.get(&id).map(|&i| &self.idx.albums[i])
    }

    /// The album a playing track belongs to: same album title, preferring the same artist.
    pub fn album_of_track(&self, album: &str, artist: &str) -> Option<&IndexAlbum> {
        if album.is_empty() {
            return None;
        }
        let (album, artist) = (fold(album), fold(artist));
        let mut first = None;
        for (i, a) in self.idx.albums.iter().enumerate() {
            if self.album_fold[i] != album {
                continue;
            }
            if fold(self.artist_name(a.artist)) == artist {
                return Some(a);
            }
            first.get_or_insert(a);
        }
        first
    }

    pub fn artist_named(&self, name: &str) -> Option<u32> {
        let name = fold(name);
        let i = self.artist_fold.iter().position(|a| *a == name)?;
        Some(self.idx.artists[i].id)
    }

    pub fn artist_name(&self, id: u32) -> &str {
        self.artist(id)
            .map_or("Unknown artist", |a| a.name.as_str())
    }

    /// The picture of an artist at one size: its photo, else the cover of the album the
    /// server named; empty when there is none (the initials show).
    pub fn artist_pic(&self, a: &IndexArtist, size: u32) -> String {
        if !a.photo.is_empty() {
            return format!("/api/artist/{}/{size}/{}", a.id, a.photo);
        }
        a.fallback
            .and_then(|id| self.album(id))
            .map(|al| cover_url(al, size))
            .unwrap_or_default()
    }

    /// An artist's albums, oldest first (the server's order).
    pub fn albums_of(&self, artist: u32) -> Vec<&IndexAlbum> {
        self.artist(artist)
            .map(|a| a.albums.iter().filter_map(|id| self.album(*id)).collect())
            .unwrap_or_default()
    }

    pub fn letters(&self) -> [bool; 27] {
        let mut out = [false; 27];
        for a in &self.idx.artists {
            out[letter_rank(bucket(a.sort_key()))] = true;
        }
        out
    }

    /// The list position of the first artist at or after a rail letter, so a dimmed letter
    /// still jumps somewhere.
    pub fn row_from(&self, letter_idx: usize) -> Option<usize> {
        self.idx
            .artists
            .iter()
            .position(|a| letter_rank(bucket(a.sort_key())) >= letter_idx)
    }

    /// An artist's position in the A-Z list.
    pub fn row_of(&self, id: u32) -> Option<usize> {
        self.artist_at.get(&id).copied()
    }

    /// The rail letter of the artist at a list position.
    pub fn letter_at(&self, row: usize) -> Option<usize> {
        self.idx
            .artists
            .get(row)
            .map(|a| letter_rank(bucket(a.sort_key())))
    }

    /// Artists and albums whose folded name contains the folded query, `limit` of each;
    /// names that start with it come first.
    pub fn search(&self, q: &str, limit: usize) -> (Vec<&IndexArtist>, Vec<&IndexAlbum>) {
        let q = fold(q.trim());
        if q.is_empty() {
            return (Vec::new(), Vec::new());
        }
        fn pick<'a, T>(items: &'a [T], folded: &[String], q: &str, limit: usize) -> Vec<&'a T> {
            let mut first: Vec<&T> = Vec::new();
            let mut rest: Vec<&T> = Vec::new();
            for (item, f) in items.iter().zip(folded) {
                if f.starts_with(q) {
                    first.push(item);
                    if first.len() == limit {
                        break;
                    }
                } else if rest.len() < limit && f.contains(q) {
                    rest.push(item);
                }
            }
            first.extend(rest);
            first.truncate(limit);
            first
        }
        (
            pick(&self.idx.artists, &self.artist_fold, &q, limit),
            pick(&self.idx.albums, &self.album_fold, &q, limit),
        )
    }
}

#[derive(Clone, Copy)]
pub struct Lib {
    pub catalog: RwSignal<Option<Arc<Catalog>>>,
    /// (album, artist) of the playing library track, as the server finds it by path.
    pub playing: Memo<Option<(u32, u32)>>,
    /// The hash being fetched (so it is asked for once).
    loading: StoredValue<String>,
}

pub fn lib() -> Lib {
    expect_context::<Lib>()
}

fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

pub fn install(conn: Conn) -> Lib {
    let catalog = RwSignal::new(None::<Arc<Catalog>>);
    let player = conn.live.player;
    let uri = Memo::new(move |_| {
        player.with(|p| {
            let t = p.current.as_ref().filter(|t| !t.uri.contains("://"))?;
            Some(t.uri.clone())
        })
    });
    let found = RwSignal::new(None::<(String, u32)>);
    Effect::new(move |_| {
        // Asked again after a rescan.
        catalog.track();
        let Some(uri) = uri.get() else {
            return;
        };
        leptos::task::spawn_local(async move {
            let q: String = js_sys::encode_uri_component(&uri).into();
            if let Ok(text) = fetch_text(&format!("/api/library/track?uri={q}")).await
                && let Ok(id) = text.parse()
            {
                found.set(Some((uri, id)));
            }
        });
    });
    let playing = Memo::new(move |_| {
        let (at, id) = found.get()?;
        if uri.get() != Some(at) {
            return None;
        }
        catalog.with(|c| c.as_ref()?.album(id).map(|al| (al.id, al.artist)))
    });
    let lib = Lib {
        catalog,
        playing,
        loading: StoredValue::new(String::new()),
    };
    provide_context(lib);
    // A repeat visit: the last copy, from the HTTP cache, before the server has spoken.
    if let Some(h) = storage().and_then(|s| s.get_item(HASH_KEY).ok().flatten()) {
        load(lib, h, true);
    }
    Effect::new(move |_| {
        let Some(hash) = conn.library.with(|l| l.as_ref().map(|l| l.hash.clone())) else {
            return;
        };
        let have = lib
            .catalog
            .with_untracked(|c| c.as_ref().map(|c| c.idx.hash.clone()));
        if !hash.is_empty() && have.as_deref() != Some(hash.as_str()) {
            load(lib, hash, false);
        }
    });
    lib
}

fn valid_hash(h: &str) -> bool {
    !h.is_empty() && h.len() <= 64 && h.bytes().all(|b| b.is_ascii_hexdigit())
}

fn load(lib: Lib, hash: String, cached_only: bool) {
    if !valid_hash(&hash) || lib.loading.get_value() == hash {
        return;
    }
    lib.loading.set_value(hash.clone());
    leptos::task::spawn_local(async move {
        let result = fetch_text(&format!("/api/library/index/{hash}")).await;
        if lib.loading.get_value() == hash {
            lib.loading.set_value(String::new());
        }
        let Ok(text) = result else {
            if cached_only && let Some(s) = storage() {
                // That copy is gone: wait for the server's hash.
                let _ = s.remove_item(HASH_KEY);
            }
            return;
        };
        let Ok(idx) = serde_json::from_str::<LibraryIndex>(&text) else {
            return;
        };
        if idx.hash != hash {
            return;
        }
        if let Some(s) = storage() {
            let _ = s.set_item(HASH_KEY, &hash);
        }
        lib.catalog.set(Some(Arc::new(Catalog::new(idx))));
        crate::perf::mark("ta:library");
    });
}

pub async fn fetch_text(url: &str) -> Result<String, String> {
    let window = web_sys::window().ok_or("no window")?;
    let resp = JsFuture::from(window.fetch_with_str(url))
        .await
        .map_err(|_| "Tonearm could not be reached".to_owned())?
        .dyn_into::<Response>()
        .map_err(|_| "unexpected answer".to_owned())?;
    if !resp.ok() {
        return Err(format!("the server answered {}", resp.status()));
    }
    JsFuture::from(resp.text().map_err(|_| "unreadable answer".to_owned())?)
        .await
        .ok()
        .and_then(|v| v.as_string())
        .ok_or_else(|| "unreadable answer".to_owned())
}

pub async fn album_tracks(id: u32, hash: &str) -> Result<AlbumTracks, String> {
    let text = fetch_text(&format!("/api/library/album/{id}?v={hash}")).await?;
    serde_json::from_str(&text).map_err(|_| "unreadable answer".to_owned())
}

pub async fn search_tracks(q: &str) -> Result<TrackHits, String> {
    let q: String = js_sys::encode_uri_component(q).into();
    let text = fetch_text(&format!("/api/library/search?q={q}")).await?;
    serde_json::from_str(&text).map_err(|_| "unreadable answer".to_owned())
}

/// The cover of the library album a playing track belongs to; `None` for a stream or an album
/// without one. Reactive on the library copy.
pub fn track_cover(t: &tonearm_proto::Track, size: u32) -> Option<String> {
    lib().catalog.with(|c| {
        c.as_ref()
            .and_then(|c| c.album_of_track(&t.album, &t.artist))
            .map(|al| cover_url(al, size))
            .filter(|u| !u.is_empty())
    })
}

pub fn cover_url(al: &IndexAlbum, size: u32) -> String {
    if al.cover_v.is_empty() {
        String::new()
    } else {
        format!("/api/cover/{}/{size}/{}", al.id, al.cover_v)
    }
}

pub use crate::live::fmt_ms;

/// "1 h 12 min" / "42 min".
pub fn fmt_total(secs: u32) -> String {
    let m = (secs + 30) / 60;
    if m >= 60 {
        format!("{} h {:02} min", m / 60, m % 60)
    } else {
        format!("{m} min")
    }
}

pub const RAIL: [char; 27] = LETTERS;

#[cfg(test)]
mod tests {
    use super::*;
    use tonearm_proto::library::CoverFlag;

    fn artist(id: u32, name: &str, sort: &str) -> IndexArtist {
        IndexArtist {
            id,
            name: name.into(),
            sort: sort.into(),
            albums: vec![id * 10],
            photo: String::new(),
            fallback: None,
        }
    }

    #[test]
    fn an_artist_picture_is_its_photo_then_an_album_cover_then_nothing() {
        let mut covered = album(20, "Cover", 2);
        covered.cover_v = "abc".into();
        let mut c = Catalog::new(LibraryIndex {
            hash: "h".into(),
            artists: vec![artist(2, "A", ""), artist(3, "B", "")],
            albums: vec![covered, album(30, "Bare", 3)],
        });
        assert_eq!(c.artist_pic(&c.idx.artists[0], 96), "");
        c.idx.artists[0].fallback = Some(20);
        assert_eq!(c.artist_pic(&c.idx.artists[0], 96), "/api/cover/20/96/abc");
        c.idx.artists[0].photo = "0123".into();
        assert_eq!(
            c.artist_pic(&c.idx.artists[0], 360),
            "/api/artist/2/360/0123"
        );
        c.idx.artists[1].fallback = Some(30);
        assert_eq!(c.artist_pic(&c.idx.artists[1], 96), "");
    }

    fn album(id: u32, title: &str, artist: u32) -> IndexAlbum {
        IndexAlbum {
            id,
            title: title.into(),
            artist,
            year: None,
            tracks: 1,
            multi_disc: false,
            compilation: false,
            secs: 60,
            format: String::new(),
            cover: CoverFlag::Unchecked,
            cover_v: String::new(),
        }
    }

    fn catalog() -> Catalog {
        Catalog::new(LibraryIndex {
            hash: "ab".into(),
            // The server's order: the rail's, `#` last.
            artists: vec![
                artist(2, "The Beatles", "beatles"),
                artist(3, "Björk", ""),
                artist(4, "Zola", ""),
                artist(1, "10cc", ""),
            ],
            albums: vec![
                album(10, "Sheet Music", 1),
                album(20, "Abbey Road", 2),
                album(30, "Post", 3),
                album(40, "Road Songs", 4),
            ],
        })
    }

    #[test]
    fn letters_and_jumps_follow_sort_names() {
        let c = catalog();
        let l = c.letters();
        assert!(l[letter_rank('B')] && l[letter_rank('Z')] && l[letter_rank('#')]);
        assert!(!l[letter_rank('T')], "The Beatles files under B");
        let id_from = |l: char| c.row_from(letter_rank(l)).map(|r| c.idx.artists[r].id);
        assert_eq!(id_from('C'), Some(4));
        assert_eq!(id_from('B'), Some(2));
        assert_eq!(id_from('#'), Some(1));
        let row = c.row_from(letter_rank('B')).unwrap();
        assert_eq!(c.letter_at(row), Some(letter_rank('B')));
        let after_c = c.row_from(letter_rank('C')).unwrap();
        assert!(c.letter_at(after_c) > Some(letter_rank('C')));
        assert_eq!(c.letter_at(c.idx.artists.len()), None);
    }

    #[test]
    fn search_folds_and_puts_prefixes_first() {
        let c = catalog();
        let (ar, al) = c.search("BJORK", 5);
        assert_eq!(ar.iter().map(|a| a.id).collect::<Vec<_>>(), [3]);
        assert!(al.is_empty());
        let (_, al) = c.search("road", 5);
        assert_eq!(al.iter().map(|a| a.id).collect::<Vec<_>>(), [40, 20]);
        assert!(c.search("  ", 5).0.is_empty());
        assert_eq!(c.albums_of(2)[0].title, "Abbey Road");
        assert_eq!(c.artist_name(99), "Unknown artist");
    }

    #[test]
    fn times_and_urls() {
        assert_eq!(fmt_ms(187_400), "3:07");
        assert_eq!(fmt_ms(4_323_000), "1:12:03");
        assert_eq!(fmt_total(4320), "1 h 12 min");
        assert_eq!(fmt_total(2500), "42 min");
        let mut a = album(5, "X", 1);
        assert_eq!(cover_url(&a, 96), "");
        a.cover_v = "abc".into();
        assert_eq!(cover_url(&a, 96), "/api/cover/5/96/abc");
        assert!(valid_hash("0a1b"));
        assert!(!valid_hash("../x"));
    }
}
