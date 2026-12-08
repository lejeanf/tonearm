//! `GET /api/waveform`: the envelope of a track under the music root, cached, and nothing
//! outside it.

mod support;

use std::path::PathBuf;
use std::time::{Duration, Instant};

use support::*;

type TestResult = Result<(), Box<dyn std::error::Error>>;

fn wav(rate: u32, n: u32, f: impl Fn(u32) -> i16) -> Vec<u8> {
    let mut v = b"RIFF".to_vec();
    v.extend_from_slice(&(36 + n * 2).to_le_bytes());
    v.extend_from_slice(b"WAVEfmt ");
    v.extend_from_slice(&16u32.to_le_bytes());
    v.extend_from_slice(&[1, 0, 1, 0]);
    v.extend_from_slice(&rate.to_le_bytes());
    v.extend_from_slice(&(rate * 2).to_le_bytes());
    v.extend_from_slice(&[2, 0, 16, 0]);
    v.extend_from_slice(b"data");
    v.extend_from_slice(&(n * 2).to_le_bytes());
    for i in 0..n {
        v.extend_from_slice(&f(i).to_le_bytes());
    }
    v
}

struct Rig {
    web: Harness,
    dir: PathBuf,
}

impl Drop for Rig {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

async fn rig() -> Result<Rig, Box<dyn std::error::Error>> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!("tonearm-wave-{}-{n}", std::process::id()));
    std::fs::create_dir_all(dir.join("music/Artist/Album"))?;
    // A file next to the music folder: what a traversal would reach.
    std::fs::write(dir.join("secret.wav"), wav(8000, 800, |_| 9))?;
    std::fs::write(
        dir.join("music/Artist/Album/01 Tone.wav"),
        wav(8000, 32_000, |i| if i > 16_000 { 20_000 } else { 2_000 }),
    )?;
    std::fs::write(dir.join("music/Artist/Album/02 Opus.opus"), b"OggSOpusHead")?;
    std::fs::write(
        dir.join("music/Artist/Album/03 Broken.ogg"),
        b"OggS not audio",
    )?;
    std::fs::write(dir.join("music/Artist/Album/notes.txt"), b"hello")?;
    let (music, state) = (dir.join("music"), dir.join("state"));
    let web = harness_tuned(None, fixture_assets(), move |cfg| {
        cfg.music_root = music;
        cfg.state_dir = Some(state);
    })
    .await?;
    Ok(Rig { web, dir })
}

/// GET until the answer is not 202.
async fn ready(r: &Rig, uri: &str) -> Result<HttpResp, Box<dyn std::error::Error>> {
    let t0 = Instant::now();
    loop {
        let resp = http_get(r.web.addr, &format!("/api/waveform?uri={uri}")).await?;
        if resp.status != 202 {
            return Ok(resp);
        }
        assert!(resp.header("retry-after").is_some());
        if t0.elapsed() > Duration::from_secs(5) {
            return Err("still computing after 5 s".into());
        }
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
}

#[tokio::test]
async fn an_envelope_is_computed_served_and_revalidated() -> TestResult {
    let r = rig().await?;
    let uri = "Artist/Album/01%20Tone.wav";
    let first = http_get(r.web.addr, &format!("/api/waveform?uri={uri}")).await?;
    assert!(matches!(first.status, 200 | 202), "{}", first.status);
    let resp = ready(&r, uri).await?;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body.len(), tonearm::waveform::BUCKETS);
    // The second half is the louder one.
    assert!(resp.body[10] < 30, "{}", resp.body[10]);
    assert_eq!(resp.body[590], 255);
    assert_eq!(
        resp.header("content-type").as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(
        resp.header("x-content-type-options").as_deref(),
        Some("nosniff")
    );
    assert!(
        resp.header("cache-control")
            .is_some_and(|c| c.contains("max-age"))
    );

    // Cached on disk under the state folder; a repeat is a cache hit with the same tag.
    let cached = std::fs::read_dir(r.dir.join("state/waveform"))?.count();
    assert_eq!(cached, 1);
    let again = http_get(r.web.addr, &format!("/api/waveform?uri={uri}")).await?;
    assert_eq!(again.status, 200);
    assert_eq!(again.body, resp.body);
    let etag = again.header("etag").ok_or("no etag")?;
    let cond = http_request(
        r.web.addr,
        "GET",
        &format!("/api/waveform?uri={uri}"),
        &[("If-None-Match", &etag)],
        None,
    )
    .await?;
    assert_eq!(cond.status, 304);
    assert!(cond.body.is_empty());
    Ok(())
}

#[tokio::test]
async fn nothing_outside_the_music_root_or_audio_is_served() -> TestResult {
    let r = rig().await?;
    for uri in [
        "..%2Fsecret.wav",
        "../secret.wav",
        "Artist/../../secret.wav",
        "Artist/Album/../../../secret.wav",
        "%2e%2e/secret.wav",
        "%2Fetc%2Fpasswd",
        "/etc/passwd",
        &format!("{}/secret.wav", r.dir.display()),
        "Artist/Album/notes.txt",
        "Artist/Album",
        "Artist/Album/missing.wav",
        "http://example.com/stream.wav",
        "Artist/Album/01%20Tone.wav%00.txt",
        "",
    ] {
        let resp = http_get(r.web.addr, &format!("/api/waveform?uri={uri}")).await?;
        assert_eq!(resp.status, 404, "{uri}");
        assert!(resp.body.is_empty(), "{uri}");
    }
    assert_eq!(http_get(r.web.addr, "/api/waveform").await?.status, 404);
    // None of the refusals started any work.
    assert!(!r.dir.join("state/waveform").exists());
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
async fn a_link_that_leaves_the_root_is_refused() -> TestResult {
    let r = rig().await?;
    std::os::unix::fs::symlink(r.dir.join("secret.wav"), r.dir.join("music/Artist/out.wav"))?;
    let resp = http_get(r.web.addr, "/api/waveform?uri=Artist/out.wav").await?;
    assert_eq!(resp.status, 404);
    Ok(())
}

#[tokio::test]
async fn a_format_that_cannot_be_decoded_is_a_plain_404() -> TestResult {
    let r = rig().await?;
    // Opus has no decoder here (and its extension is not tried); a broken Ogg is tried, fails
    // and is remembered.
    let opus = http_get(r.web.addr, "/api/waveform?uri=Artist/Album/02%20Opus.opus").await?;
    assert_eq!(opus.status, 404);
    let broken = ready(&r, "Artist/Album/03%20Broken.ogg").await?;
    assert_eq!(broken.status, 404);
    let again = http_get(r.web.addr, "/api/waveform?uri=Artist/Album/03%20Broken.ogg").await?;
    assert_eq!(again.status, 404);
    Ok(())
}
