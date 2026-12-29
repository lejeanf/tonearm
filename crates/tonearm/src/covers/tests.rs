use super::bulk::RECHECK_BATCH;
use super::search::{label_names, sort};
use super::*;
use crate::testing::TempDir;
use tonearm_proto::covers::{BulkRequest, Candidate};

#[test]
fn a_damaged_suggestions_file_is_kept_aside() {
    let dir = TempDir::new("cover-suggestions-damaged");
    std::fs::write(dir.join(SUGGESTIONS_FILE), "{broken").unwrap();
    assert!(load_suggestions(Some(&dir)).is_empty());
    assert!(dir.join("cover-suggestions.json.damaged").exists());
}

#[test]
fn ids_are_checked() {
    assert!(valid_album_id("a1b2c3d4e5f60708"));
    assert!(valid_album_id("mbid:0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"));
    assert!(!valid_album_id(""));
    assert!(!valid_album_id("../etc"));
    assert!(!valid_album_id("a/b"));
    assert!(!valid_album_id(&"a".repeat(129)));
    assert!(valid_candidate_id("0123456789abcdef"));
    assert!(!valid_candidate_id("0123456789ABCDEF"));
    assert!(!valid_candidate_id("../../../../etc/"));
}

#[test]
fn labels_name_the_exact_album_or_not() {
    assert!(label_names("Daft Punk – Discovery (2001)", "Discovery"));
    assert!(label_names("Artist - Album (1999)", "album"));
    assert!(label_names("Homogenic", "Homogenic"));
    assert!(!label_names("Björk – Homogenic (Live) (1997)", "Homogenic"));
    assert!(!label_names(
        "Daft Punk – Discovery Remixed (2012)",
        "Discovery"
    ));
    assert!(!label_names("", "Discovery"));
}

struct Listed(Vec<AlbumInfo>);

impl AlbumSource for Listed {
    fn album(&self, id: &str) -> Option<AlbumInfo> {
        self.0.iter().find(|a| a.id == id).cloned()
    }
    fn albums_missing_covers(&self) -> Vec<AlbumInfo> {
        self.0
            .iter()
            .filter(|a| a.cover.needs_cover())
            .cloned()
            .collect()
    }
    fn cover_changed(&self, _: &str) {}
}

fn listed(id: &str, cover: CoverFlag) -> AlbumInfo {
    AlbumInfo {
        id: id.into(),
        artist: "Artist".into(),
        title: format!("Album {id}"),
        dir: PathBuf::from(id),
        mb_release_id: None,
        mb_release_group_id: None,
        cover,
    }
}

#[tokio::test]
async fn the_weekly_recheck_drops_albums_that_got_a_cover_and_reaches_the_others() {
    let mut albums: Vec<AlbumInfo> = (0..RECHECK_BATCH + 10)
        .map(|i| listed(&format!("c{i}"), CoverFlag::Present { px: 600 }))
        .collect();
    albums.push(listed("missing", CoverFlag::Missing));
    let ids: Vec<String> = albums.iter().map(|a| a.id.clone()).collect();
    let covers = Covers::new(CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: None,
        library: Arc::new(Listed(albums)),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: None,
        activity: None,
    });
    for id in ids.iter().map(String::as_str).chain(["gone"]) {
        covers.marks.set_wanted(id, 0);
    }
    covers.recheck_wanted().await;
    let marks = covers.marks.get();
    let left: Vec<&String> = marks.wanted.keys().collect();
    assert_eq!(left, ["missing"]);
    assert!(marks.wanted["missing"].checked_ms > 0, "it was searched");
}

#[test]
fn the_overview_gives_the_names_searched_for_when_they_differ() {
    let mut folder = listed("f", CoverFlag::Missing);
    folder.artist = "Unknown artist".into();
    folder.title = "Nicolas Jaar - Space Is Only Noise (2011) [FLAC]".into();
    let covers = Covers::new(CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: None,
        library: Arc::new(Listed(vec![listed("a", CoverFlag::Missing), folder])),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: None,
        activity: None,
    });
    let albums = covers.overview().albums;
    let search = |id: &str| albums.iter().find(|a| a.id == id).unwrap().search.clone();
    assert_eq!(search("a"), None);
    assert_eq!(
        search("f"),
        Some(("Nicolas Jaar".to_owned(), "Space Is Only Noise".to_owned()))
    );
}

fn cand(id: &str, source: &str) -> Candidate {
    Candidate {
        id: id.into(),
        source: source.into(),
        width: 1200,
        height: 1200,
        source_width: 1200,
        source_height: 1200,
        by_id: false,
        exact: false,
        label: String::new(),
    }
}

#[test]
fn an_artist_named_with_marks_only_is_searched_for() {
    let names = |artist: &str| sources::search_names(artist, "Louden").0;
    for artist in ["!!!", "+/-", "\u{2020}\u{2020}\u{2020}"] {
        assert_eq!(names(artist), artist);
    }
    for nobody in ["", " ", "?", "???", "-", "Unknown Artist"] {
        assert_eq!(names(nobody), "", "{nobody:?}");
    }
}

#[test]
fn candidates_of_dropped_sources_are_forgotten() {
    let album = |id: &str| CoverAlbum {
        id: id.into(),
        artist: "!!!".into(),
        title: "For A Dream".into(),
        state: CoverState::Missing,
        px: None,
        has_mbid: false,
        search: None,
        contact: false,
    };
    let s = |c: Candidate, others: Vec<Candidate>| Suggestion {
        album: album("a"),
        candidate: c,
        others,
    };
    assert_eq!(
        without_dropped_sources(s(cand("1", "iTunes"), vec![]), &[]),
        None
    );
    let kept = without_dropped_sources(
        s(
            cand("1", "Deezer"),
            vec![cand("2", "iTunes"), cand("3", sources::CAA)],
        ),
        &[],
    )
    .expect("one candidate left");
    assert_eq!((kept.candidate.id.as_str(), kept.others.len()), ("3", 0));
    let same = s(cand("1", sources::CAA), vec![cand("2", sources::FANART)]);
    assert_eq!(without_dropped_sources(same.clone(), &[]), Some(same));
    let mine: custom::CustomSource = serde_json::from_value(serde_json::json!({
        "name": "iTunes", "search": "https://images.example.com/?q={album}", "image": "/u"
    }))
    .unwrap();
    let theirs = s(cand("1", "iTunes"), vec![]);
    assert_eq!(
        without_dropped_sources(theirs.clone(), &[mine]),
        Some(theirs)
    );
}

#[tokio::test]
async fn suggestions_for_albums_that_have_a_cover_now_are_stale() {
    let covers = Covers::new(CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: None,
        library: Arc::new(Listed(vec![
            listed("has", CoverFlag::Present { px: 1200 }),
            listed("small", CoverFlag::Present { px: 200 }),
            listed("missing", CoverFlag::Missing),
        ])),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: None,
        activity: None,
    });
    let marks = covers.marks.get();
    let suggestions: Vec<Suggestion> = ["has", "small", "missing"]
        .iter()
        .map(|id| Suggestion {
            album: covers.album(id).expect("listed"),
            candidate: cand("0123456789abcdef", sources::CAA),
            others: Vec::new(),
        })
        .chain(std::iter::once(Suggestion {
            album: CoverAlbum {
                id: "gone".into(),
                ..covers.view(&listed("gone", CoverFlag::Missing), &marks)
            },
            candidate: cand("0123456789abcdef", sources::CAA),
            others: Vec::new(),
        }))
        .collect();
    covers.publish(|st| st.bulk.suggestions = suggestions);
    let mut stale = covers.stale_suggestions().await;
    stale.sort();
    assert_eq!(stale, ["gone", "has"]);
}

#[tokio::test]
async fn a_bulk_search_takes_the_albums_asked_for_and_resumes_after_a_restart() {
    let dir = TempDir::new("job");
    let cfg = || CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: Some(dir.to_path_buf()),
        library: Arc::new(Listed(vec![
            listed("a", CoverFlag::Missing),
            listed("b", CoverFlag::Missing),
            listed("c", CoverFlag::Present { px: 300 }),
            listed("d", CoverFlag::Present { px: 1200 }),
        ])),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: None,
        activity: None,
    };
    let c = Covers::new(cfg());
    let ids = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
    assert_eq!(
        c.job_albums(false, &[], &ids(&["c", "a", "d", "zz", "a"])),
        ["c", "a"]
    );
    assert_eq!(c.job_albums(false, &[CoverState::LowRes], &[]), ["c"]);
    assert_eq!(c.job_albums(false, &[], &[]), ["a", "b"]);
    assert_eq!(c.job_albums(true, &[], &[]), ["a", "b", "c"]);
    drop(c);

    std::fs::write(
        dir.join(JOB_FILE),
        r#"{"queue":["b","c"],"total":3,"done":1,"found":0,"not_found":1,"nothing":["a"]}"#,
    )
    .unwrap();
    let again = Covers::start(cfg());
    let mut rx = again.subscribe_status();
    let job = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let b = rx.borrow_and_update().bulk.clone();
            if !b.running && b.done == 3 {
                return b;
            }
            rx.changed().await.unwrap();
        }
    })
    .await
    .expect("the job was resumed and finished");
    assert_eq!((job.total, job.not_found), (3, 3));
    assert_eq!(job.nothing, ["a", "b", "c"]);
    assert!(load_job(Some(&dir)).queue.is_empty());
    assert_eq!(load_job(Some(&dir)).nothing, ["a", "b", "c"]);
}

#[tokio::test]
async fn suggestions_and_their_pictures_survive_a_restart() {
    let dir = TempDir::new("sugg");
    let cfg = || CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: Some(dir.to_path_buf()),
        library: Arc::new(Listed(vec![listed("a", CoverFlag::Missing)])),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: None,
        activity: None,
    };
    let png = crate::library::art::test_png(600, [10, 20, 30]);
    let c = Covers::new(cfg());
    let kept = |id: &str| {
        let (c, png) = (c.clone(), png.clone());
        let id = id.to_owned();
        async move {
            c.keep("a", id, sources::FANART, false, "", png, None, None)
                .await
        }
    };
    let best = kept("0123456789abcdef").await.expect("kept");
    let other = kept("fedcba9876543210").await.expect("kept");
    c.forget_others("a", Some(&best), &[]).await;
    assert!(c.candidates.has(&best.id) && !c.candidates.has(&other.id));
    let album = c.album("a").expect("album");
    save_suggestions(
        &dir.join(SUGGESTIONS_FILE),
        &c.to_save(&[Suggestion {
            album,
            candidate: best.clone(),
            others: Vec::new(),
        }]),
    )
    .await;
    drop(c);

    let again = Covers::new(cfg());
    let restored = again.subscribe_status().borrow().bulk.suggestions.clone();
    assert_eq!(restored.len(), 1);
    assert_eq!(restored[0].candidate.id, best.id);
    assert!(
        again.thumb(&best.id).await.is_some(),
        "its picture is still there"
    );
    assert!(
        !dir.join(CANDIDATE_DIR)
            .join(format!("{}.jpg", other.id))
            .exists()
    );
}

#[tokio::test]
async fn the_same_artwork_from_two_sources_is_one_choice() {
    let c = Covers::new(CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: None,
        library: Arc::new(Listed(vec![listed("a", CoverFlag::Missing)])),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: None,
        activity: None,
    });
    let checks = {
        let img = ::image::RgbImage::from_fn(800, 800, |x, y| {
            let v = if (x / 100 + y / 100) % 2 == 0 {
                230
            } else {
                20
            };
            ::image::Rgb([v, v, v])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        ::image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, ::image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    let keep = |id: &str, source: &'static str, bytes: Vec<u8>| {
        let (c, id) = (c.clone(), id.to_owned());
        async move {
            let mut cand = c
                .keep(
                    "a",
                    id,
                    source,
                    false,
                    "",
                    bytes,
                    None,
                    Some("https://example.org/x.jpg"),
                )
                .await
                .expect("kept");
            cand.exact = true;
            cand
        }
    };
    let art = |side: u32| {
        let img = ::image::RgbImage::from_fn(side, side, |x, y| {
            let (fx, fy) = (x as f32 / side as f32, y as f32 / side as f32);
            let v = (255.0 * (1.0 - (fx * fx + fy) / 2.0)) as u8;
            ::image::Rgb([v, v / 2, 255 - v])
        });
        let mut out = std::io::Cursor::new(Vec::new());
        ::image::DynamicImage::ImageRgb8(img)
            .write_to(&mut out, ::image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    };
    let caa = keep("0000000000000001", sources::CAA, art(1200)).await;
    let fanart = keep("0000000000000002", sources::FANART, art(1000)).await;
    let other = keep("0000000000000003", sources::DISCOGS, checks).await;
    let small = keep("0000000000000004", sources::DISCOGS, art(300)).await;
    let (best, others) = c
        .pick(vec![caa.clone(), fanart, other.clone(), small], 0)
        .expect("a suggestion");
    assert_eq!(best.id, caa.id);
    assert_eq!(
        others.iter().map(|o| o.id.as_str()).collect::<Vec<_>>(),
        [other.id.as_str()],
        "fanart.tv's copy of the same artwork is not a choice; a picture under 500 px is not suitable"
    );
    c.forget_others("a", Some(&best), &others).await;
    assert!(c.thumb(&other.id).await.is_some());
    assert_eq!(
        c.candidates.url(&other.id).as_deref(),
        Some("https://example.org/x.jpg")
    );
    let store = c.candidates.clone();
    let id = other.id.clone();
    assert!(
        tokio::task::spawn_blocking(move || store.bytes(&id, false))
            .await
            .unwrap()
            .is_none()
    );
    assert!(!c.candidates.has("0000000000000002"));
}

#[test]
fn candidates_sort_by_id_match_then_size() {
    let c = |id: &str, by_id, px| Candidate {
        id: id.into(),
        source: String::new(),
        width: px,
        height: px,
        source_width: px,
        source_height: px,
        by_id,
        exact: false,
        label: String::new(),
    };
    let mut v = vec![c("a", false, 600), c("b", true, 500), c("c", false, 1200)];
    sort(&mut v);
    let ids: Vec<&str> = v.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["b", "c", "a"]);
}

#[test]
fn keys_are_saved_together_or_not_at_all() {
    let dir = TempDir::new("cover-keys");
    let creds = dir.join("credentials");
    std::fs::create_dir_all(&creds).unwrap();
    std::fs::write(creds.join(KEY_DISCOGS), "from-systemd").unwrap();
    let (secrets, _) = Secrets::load(&dir, Some(&creds)).unwrap();
    let covers = Covers::new(CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: None,
        library: Arc::new(Listed(Vec::new())),
        http: Fetcher::new(None),
        urls: SourceUrls::default(),
        custom: Vec::new(),
        online: false,
        secrets: Some(Arc::new(Mutex::new(secrets))),
        activity: None,
    });
    let both = KeysRequest {
        fanart_tv: Some("fanart-key".into()),
        discogs: Some("other".into()),
        lastfm: None,
    };
    assert!(covers.set_keys(both).is_err());
    let (on_disk, _) = Secrets::load(&dir, None).unwrap();
    assert!(on_disk.get(KEY_FANART).is_none());
    assert!(!covers.keys_status().fanart_tv);
    let long = KeysRequest {
        lastfm: Some("k".repeat(crate::secrets::MAX_KEY_LEN + 1)),
        ..KeysRequest::default()
    };
    assert!(covers.set_keys(long).is_err());
    let fanart = KeysRequest {
        fanart_tv: Some(" fanart-key ".into()),
        ..KeysRequest::default()
    };
    assert!(covers.set_keys(fanart).unwrap().fanart_tv);
    let (on_disk, _) = Secrets::load(&dir, None).unwrap();
    assert_eq!(
        on_disk.get(KEY_FANART).map(Secret::expose),
        Some("fanart-key")
    );
}

#[tokio::test]
async fn stop_gives_up_a_search_whose_source_does_not_answer() {
    let dir = TempDir::new("stop");
    let deaf = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = deaf.local_addr().unwrap().port();
    let c = Covers::new(CoversConfig {
        music_root: std::env::temp_dir(),
        state_dir: Some(dir.to_path_buf()),
        library: Arc::new(Listed(vec![
            listed("a", CoverFlag::Missing),
            listed("b", CoverFlag::Missing),
        ])),
        http: Fetcher::new(Some(deaf.local_addr().unwrap())),
        urls: SourceUrls {
            musicbrainz: format!("http://musicbrainz.example.com:{port}"),
            caa: format!("http://caa.example.com:{port}"),
            fanart: format!("http://fanart.example.com:{port}"),
            discogs: format!("http://discogs.example.com:{port}"),
            lastfm: format!("http://lastfm.example.com:{port}"),
        },
        custom: Vec::new(),
        online: true,
        secrets: None,
        activity: None,
    });
    let start = || BulkRequest::Start {
        low_res: false,
        states: Vec::new(),
        albums: Vec::new(),
    };
    c.bulk(start()).await.expect("starts");
    let mut rx = c.subscribe_status();
    let job = |rx: &tokio::sync::watch::Receiver<CoverStatus>| rx.borrow().bulk.clone();
    let searching = async {
        while job(&rx).current_id.is_none() {
            rx.changed().await.unwrap();
        }
    };
    tokio::time::timeout(Duration::from_secs(10), searching)
        .await
        .expect("the search reaches its first album");
    tokio::time::sleep(Duration::from_millis(100)).await;

    let asked = std::time::Instant::now();
    c.bulk(BulkRequest::Cancel).await.expect("stops");
    let at_once = job(&rx);
    assert!(
        at_once.stopping || !at_once.running,
        "Stop is shown as soon as it is asked"
    );
    let ended = async {
        while job(&rx).running {
            rx.changed().await.unwrap();
        }
    };
    let ended = tokio::time::timeout(Duration::from_secs(1), ended).await;
    assert!(
        ended.is_ok(),
        "the search in progress is given up, not waited for: still running after {:?}",
        asked.elapsed()
    );
    let after = job(&rx);
    assert!(!after.stopping, "a search that ended is not stopping");
    assert_eq!(
        (after.done, after.found, after.not_found),
        (0, 0, 0),
        "the album given up counts as not searched"
    );
    assert_eq!(after.nothing, Vec::<String>::new());
    assert_eq!(after.suggestions, Vec::new());
    assert!(load_job(Some(&dir)).queue.is_empty());
    assert_eq!(
        c.bulk(start()).await,
        Ok(()),
        "a new search starts right after"
    );
    c.bulk(BulkRequest::Cancel).await.expect("stops");
}
