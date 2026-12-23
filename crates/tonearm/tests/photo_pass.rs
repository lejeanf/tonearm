use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tonearm::library::art::Store;
use tonearm::library::photos::{
    ArtistImages, PhotoInfo, PhotoMsg, PhotosConfig, Poster, Query, Todo, run_pass,
};
use tonearm::settings::Settings;

fn picture(shade: u8) -> Vec<u8> {
    let mut out = std::io::Cursor::new(Vec::new());
    image::RgbImage::from_pixel(300, 300, image::Rgb([shade, 0, 0]))
        .write_to(&mut out, image::ImageFormat::Png)
        .expect("png");
    out.into_inner()
}

struct Posters;

impl ArtistImages for Posters {
    fn poster<'a>(&'a self, name: &'a str, _mb: &'a str) -> Poster<'a> {
        let posters = match name {
            "one" => vec![(String::new(), picture(10))],
            "two" => vec![
                ("first".to_owned(), picture(20)),
                ("second".to_owned(), picture(30)),
            ],
            _ => Vec::new(),
        };
        Box::pin(async move { Ok(posters) })
    }
}

#[derive(Clone, Default)]
struct Said(Arc<Mutex<Vec<u8>>>);

impl Write for Said {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("log").extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn a_pass_writes_what_it_found_for_every_artist_and_counts_it() {
    let said = Said::default();
    let to = said.clone();
    let _guard = tracing::subscriber::set_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || to.clone())
            .finish(),
    );
    let dir = std::env::temp_dir().join(format!("tonearm-photo-pass-{}", std::process::id()));
    let settings = Settings::in_memory(Default::default());
    settings
        .set(tonearm_proto::setting::ARTIST_PHOTOS, "on")
        .expect("setting");
    let cfg = PhotosConfig::new(
        tonearm::net::Fetcher::new(None),
        Default::default(),
        settings,
    );
    assert!(cfg.lidarr.set(Arc::new(Posters)).is_ok());
    let todo = ["one", "two", "none", "nobody"]
        .into_iter()
        .zip(1..)
        .map(|(name, id)| Todo {
            id,
            query: Query {
                name: name.to_owned(),
                mb: String::new(),
            },
            key: format!("{name}|"),
        })
        .collect();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let before = now_ms();
    run_pass(cfg, Store::new(&dir), todo, Duration::ZERO, tx).await;
    let mut found: Vec<(u32, PhotoInfo)> = Vec::new();
    let mut done = false;
    while let Some(message) = rx.recv().await {
        match message {
            PhotoMsg::Found(id, info) => found.push((id, info)),
            PhotoMsg::Done => done = true,
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert!(done);
    assert_eq!(found.iter().map(|f| f.0).collect::<Vec<_>>(), [1, 2, 3, 4]);
    for ((_, info), key) in found.iter().zip(["one|", "two|", "none|", "nobody|"]) {
        assert_eq!(info.key, key);
        assert!(info.checked_ms >= before, "{info:?}");
    }
    let (one, two, none) = (&found[0].1, &found[1].1, &found[2].1);
    assert!(!one.v.is_empty() && !one.source.is_empty() && one.choices.is_empty());
    assert!(two.v.is_empty() && two.source.is_empty());
    assert_eq!(
        two.choices
            .iter()
            .map(|c| c.label.as_str())
            .collect::<Vec<_>>(),
        ["first", "second"]
    );
    assert!(none.v.is_empty() && none.choices.is_empty());
    let log = String::from_utf8_lossy(&said.0.lock().expect("log")).into_owned();
    assert!(log.contains("hits=1 misses=3"), "{log}");
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}
