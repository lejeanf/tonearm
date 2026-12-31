use std::collections::HashMap;
use std::sync::Arc;

use leptos::prelude::*;
use tonearm_proto::library::{
    AlbumTracks, IndexAlbum, IndexArtist, LETTERS, Letters, LibraryIndex, Query, TrackHits, bucket,
    fold, letter_rank, search_key,
};
use web_sys::RequestInit;

use crate::app::storage;
use crate::http;
use crate::ws::Conn;

const HASH_KEY: &str = "ta:lib";

pub struct Catalog {
    pub idx: LibraryIndex,
    artist_at: HashMap<u32, usize>,
    album_at: HashMap<u32, usize>,
    artist_fold: Vec<String>,
    album_fold: Vec<String>,
    artist_key: Vec<String>,
    album_key: Vec<String>,
    album_by: Vec<String>,
    artist_letters: Vec<Letters>,
    album_letters: Vec<Letters>,
}

fn letters(name: &str, about: &str) -> Letters {
    let mut l = Letters::default();
    l.add(name);
    l.add(about);
    l
}

impl Catalog {
    pub fn new(idx: LibraryIndex) -> Self {
        let artist_key: Vec<String> = idx.artists.iter().map(|a| search_key(&a.name)).collect();
        let key_of: HashMap<u32, &String> =
            idx.artists.iter().map(|a| a.id).zip(&artist_key).collect();
        let album_by: Vec<String> = idx
            .albums
            .iter()
            .map(|a| {
                key_of
                    .get(&a.artist)
                    .map_or_else(String::new, |k| (*k).clone())
            })
            .collect();
        let album_key: Vec<String> = idx.albums.iter().map(|a| search_key(&a.title)).collect();
        Self {
            artist_letters: artist_key.iter().map(|k| letters(k, "")).collect(),
            album_letters: album_key
                .iter()
                .zip(&album_by)
                .map(|(k, by)| letters(k, by))
                .collect(),
            album_by,
            album_key,
            artist_key,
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

    pub fn artist_pic(&self, a: &IndexArtist, size: u32) -> String {
        if !a.photo.is_empty() {
            return format!("/api/artist/{}/{size}/{}", a.id, a.photo);
        }
        a.fallback
            .and_then(|id| self.album(id))
            .map(|al| cover_url(al, size))
            .unwrap_or_default()
    }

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

    pub fn row_from(&self, letter_idx: usize) -> Option<usize> {
        self.idx
            .artists
            .iter()
            .position(|a| letter_rank(bucket(a.sort_key())) >= letter_idx)
    }

    pub fn row_of(&self, id: u32) -> Option<usize> {
        self.artist_at.get(&id).copied()
    }

    pub fn letter_at(&self, row: usize) -> Option<usize> {
        self.idx
            .artists
            .get(row)
            .map(|a| letter_rank(bucket(a.sort_key())))
    }

    pub fn search(&self, q: &str, limit: usize) -> (Vec<&IndexArtist>, Vec<&IndexAlbum>) {
        let Some(q) = Query::new(q) else {
            return (Vec::new(), Vec::new());
        };
        (
            best(&self.idx.artists, limit, |i| {
                q.may_match(self.artist_letters[i])
                    .then(|| q.rank(&self.artist_key[i], "", ""))
                    .flatten()
            }),
            best(&self.idx.albums, limit, |i| {
                q.may_match(self.album_letters[i])
                    .then(|| q.rank(&self.album_key[i], "", &self.album_by[i]))
                    .flatten()
            }),
        )
    }
}

fn best<T>(items: &[T], limit: usize, rank: impl Fn(usize) -> Option<u8>) -> Vec<&T> {
    let mut tiers: [Vec<&T>; 4] = Default::default();
    for (i, item) in items.iter().enumerate() {
        if let Some(tier) = rank(i) {
            tiers[usize::from(tier)].push(item);
        }
    }
    tiers.into_iter().flatten().take(limit).collect()
}

#[derive(Clone, Copy)]
pub struct Lib {
    pub catalog: RwSignal<Option<Arc<Catalog>>>,
    pub playing: Memo<Option<(u32, u32)>>,
    loading: StoredValue<String>,
}

pub fn lib() -> Lib {
    expect_context::<Lib>()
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
        catalog.track();
        let Some(uri) = uri.get() else {
            return;
        };
        leptos::task::spawn_local(async move {
            let q: String = js_sys::encode_uri_component(&uri).into();
            let url = format!("/api/library/track?uri={q}");
            if let Ok(text) = http::fetch(&url, &RequestInit::new()).await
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
        let url = format!("/api/library/index/{hash}");
        let result = http::fetch(&url, &RequestInit::new()).await;
        if lib.loading.get_value() == hash {
            lib.loading.set_value(String::new());
        }
        let Ok(text) = result else {
            if cached_only && let Some(s) = storage() {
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

pub async fn album_tracks(id: u32, hash: &str) -> Result<AlbumTracks, String> {
    Ok(http::get(&format!("/api/library/album/{id}?v={hash}")).await?)
}

pub async fn search_tracks(q: &str) -> Result<TrackHits, String> {
    let q: String = js_sys::encode_uri_component(q).into();
    Ok(http::get(&format!("/api/library/search?q={q}")).await?)
}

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

pub fn fmt_total(secs: u32) -> String {
    let m = secs.saturating_add(30) / 60;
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
            added: 0,
        }
    }

    fn catalog() -> Catalog {
        Catalog::new(LibraryIndex {
            hash: "ab".into(),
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

    fn found(q: &str) -> (Vec<u32>, Vec<u32>) {
        let c = Catalog::new(LibraryIndex {
            hash: "ab".into(),
            artists: vec![
                artist(1, "Zo\u{eb} L\u{e9}v\u{ea}que", ""),
                artist(2, "The Paper Lanterns", "paper lanterns"),
                artist(3, "Caf\u{e9} M\u{fc}ller & S\u{f8}n", ""),
                artist(4, "Sigr\u{fa}n \u{de}\u{f3}rsd\u{f3}ttir Trio", ""),
                artist(5, "DJ \u{d1}and\u{fa}", ""),
            ],
            albums: vec![
                album(10, "\u{c9}t\u{e9} Indien", 1),
                album(20, "Glass Orchard", 2),
                album(30, "Rock 'n' Roll #1 [Live]", 3),
                album(40, "Nor\u{f0}ur", 4),
                album(50, "Se\u{f1}ales", 5),
            ],
        });
        let (ar, al) = c.search(q, 5);
        (
            ar.iter().map(|a| a.id).collect(),
            al.iter().map(|a| a.id).collect(),
        )
    }

    #[test]
    fn an_artist_and_an_album_are_searched_together_in_any_order() {
        assert_eq!(found("leveque ete indien").1, [10]);
        assert_eq!(found("lanterns glass").1, [20]);
        assert_eq!(found("indien  zoe").1, [10]);
        assert_eq!(found("lanterns").1, Vec::<u32>::new());
    }

    #[test]
    fn punctuation_ampersands_and_thorn_do_not_hide_a_name() {
        assert_eq!(found("rock n roll").1, [30]);
        assert_eq!(found("muller and son").0, [3]);
        assert_eq!(found("m\u{fc}ller & s\u{f8}n").0, [3]);
        assert_eq!(found("thorsdottir").0, [4]);
    }

    #[test]
    fn accents_typed_as_separate_marks_are_found() {
        assert_eq!(found("Sen\u{303}ales").1, [50]);
        assert_eq!(found("Nan\u{303}du\u{301}").0, [5]);
    }

    #[test]
    fn exact_then_prefix_then_the_rest_and_every_match_on_request() {
        let titles = [
            "Blue Road",
            "Roadside",
            "Road",
            "A Road",
            "Road Songs",
            "Abroad",
            "Roads",
        ];
        let c = Catalog::new(LibraryIndex {
            hash: "ab".into(),
            artists: vec![artist(1, "X", "")],
            albums: titles
                .iter()
                .enumerate()
                .map(|(i, t)| album(i as u32, t, 1))
                .collect(),
        });
        let ids = |n| {
            c.search("road", n)
                .1
                .iter()
                .map(|a| a.id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(usize::MAX), [2, 1, 4, 6, 0, 3, 5]);
        assert_eq!(ids(2), [2, 1]);
    }

    #[test]
    fn the_letter_filter_gives_the_same_results_as_ranking_every_name() {
        const WORDS: [&str; 16] = [
            "Amber",
            "Harbour",
            "Glass",
            "Orchard",
            "\u{c9}t\u{e9}",
            "Zo\u{eb}",
            "S\u{f8}n",
            "\u{de}\u{f3}r",
            "Se\u{f1}ales",
            "Don\u{2019}t",
            "R&B",
            "#1",
            "[Live]",
            "\u{6771}\u{4eac}",
            "A",
            "The",
        ];
        let word = |n: usize| WORDS[n % WORDS.len()];
        let name = |n: usize| {
            format!(
                "{} {} {}",
                word(n),
                word(n / 16 + 3),
                word(n / 256 + 7 * n + 5)
            )
        };
        let c = Catalog::new(LibraryIndex {
            hash: "ab".into(),
            artists: (0..1000).map(|i| artist(i as u32, &name(i), "")).collect(),
            albums: (0..3000)
                .map(|i| album(i as u32, &name(i * 7 + 1), (i % 1000) as u32))
                .collect(),
        });
        let mut queries: Vec<String> = Vec::new();
        for (i, w) in WORDS.iter().enumerate() {
            let cut: String = w.chars().skip(1).take(3).collect();
            queries.extend([
                (*w).to_owned(),
                cut,
                format!("{w} {}", word(i + 3)),
                format!("{} {w}", word(i * 5 + 1)),
                name(i * 61),
            ]);
        }
        queries.push("zzzz qqqq".into());
        let mut matched = 0;
        for text in &queries {
            let (artists, albums) = c.search(text, usize::MAX);
            let Some(q) = Query::new(text) else {
                assert!(artists.is_empty() && albums.is_empty(), "{text:?}");
                continue;
            };
            let every_artist = best(&c.idx.artists, usize::MAX, |i| {
                q.rank(&c.artist_key[i], "", "")
            });
            let every_album = best(&c.idx.albums, usize::MAX, |i| {
                q.rank(&c.album_key[i], "", &c.album_by[i])
            });
            let ids = |a: &[&IndexArtist]| a.iter().map(|a| a.id).collect::<Vec<_>>();
            let album_ids = |a: &[&IndexAlbum]| a.iter().map(|a| a.id).collect::<Vec<_>>();
            assert_eq!(
                ids(&artists),
                ids(&every_artist),
                "filtered differs: {text:?}"
            );
            assert_eq!(
                album_ids(&albums),
                album_ids(&every_album),
                "filtered differs: {text:?}"
            );
            matched += artists.len() + albums.len();
        }
        assert!(matched > 10_000, "only {matched} matches were compared");
    }

    #[test]
    fn times_and_urls() {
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
