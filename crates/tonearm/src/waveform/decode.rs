//! Decode a track into a peak envelope: [`BUCKETS`] values, each the loudest sample of its
//! slice of the track, scaled so the loudest slice is 255.
//!
//! The file is opened read-only and decoded with symphonia. The track length need not be
//! known: peaks are collected in fine slots that are merged pairwise whenever there are too
//! many, and resampled to the buckets at the end. Limits on decoded frames and on wall time
//! stop a file that decodes forever (or a hostile one) from holding the worker.

use std::fs::File;
use std::path::Path;
use std::time::{Duration, Instant};

use symphonia::core::audio::SampleBuffer;
use symphonia::core::codecs::{CODEC_TYPE_NULL, DecoderOptions};
use symphonia::core::errors::Error;
use symphonia::core::formats::FormatOptions;
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;

/// Values in an envelope.
pub const BUCKETS: usize = 600;
/// Fine slots kept while decoding (even, so pairs merge cleanly).
const MAX_SLOTS: usize = 2 * BUCKETS;
/// Consecutive undecodable packets after which the file is given up on.
const MAX_BAD_PACKETS: u32 = 200;

/// What stops a decode.
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    /// Frames (samples per channel) decoded at most: 2 hours at 48 kHz.
    pub max_frames: u64,
    /// Wall time for one file.
    pub max_time: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_frames: 2 * 3600 * 48_000,
            max_time: Duration::from_secs(60),
        }
    }
}

/// Why there is no envelope.
#[derive(Debug, PartialEq, Eq)]
pub enum DecodeError {
    /// No decoder for this container or codec (Opus, DSD, ...): permanent for this file.
    Unsupported,
    /// Damaged, empty, or unreadable.
    Failed,
    /// A limit was hit before the end.
    Limit,
}

/// Peaks per slot, merged as the track gets longer.
struct Slots {
    peaks: Vec<f32>,
    per_slot: u64,
    /// Frames in the last slot.
    fill: u64,
}

impl Slots {
    fn new(sample_rate: u32) -> Self {
        Self {
            peaks: Vec::with_capacity(MAX_SLOTS),
            per_slot: u64::from((sample_rate / 20).max(1)),
            fill: 0,
        }
    }

    fn add(&mut self, peak: f32) {
        if self.peaks.is_empty() || self.fill == self.per_slot {
            if self.peaks.len() == MAX_SLOTS {
                self.peaks = self
                    .peaks
                    .chunks(2)
                    .map(|c| c.iter().copied().fold(0.0, f32::max))
                    .collect();
                self.per_slot *= 2;
            }
            self.peaks.push(0.0);
            self.fill = 0;
        }
        if let Some(last) = self.peaks.last_mut() {
            *last = last.max(peak);
        }
        self.fill += 1;
    }

    fn frames(&self) -> u64 {
        match self.peaks.len() {
            0 => 0,
            n => (n as u64 - 1) * self.per_slot + self.fill,
        }
    }

    /// The buckets, loudest scaled to 255; `None` for no audio at all.
    fn finish(&self) -> Option<Vec<u8>> {
        let total = self.frames();
        if total == 0 {
            return None;
        }
        let last = self.peaks.len() - 1;
        let mut out = vec![0f32; BUCKETS];
        for (b, v) in out.iter_mut().enumerate() {
            let lo = total * b as u64 / BUCKETS as u64;
            let hi = (total * (b as u64 + 1) / BUCKETS as u64).max(lo + 1);
            let first = ((lo / self.per_slot) as usize).min(last);
            let end = (((hi - 1) / self.per_slot) as usize).min(last);
            *v = self.peaks[first..=end].iter().copied().fold(0.0, f32::max);
        }
        let top = out.iter().copied().fold(0.0, f32::max);
        Some(
            out.iter()
                .map(|v| {
                    if top > 0.0 {
                        (v / top * 255.0).round().clamp(0.0, 255.0) as u8
                    } else {
                        0
                    }
                })
                .collect(),
        )
    }
}

fn unsupported_or_failed(e: &Error) -> DecodeError {
    match e {
        Error::Unsupported(_) => DecodeError::Unsupported,
        _ => DecodeError::Failed,
    }
}

/// The envelope of the audio file at `path`.
pub fn envelope(path: &Path, limits: &Limits) -> Result<Vec<u8>, DecodeError> {
    let started = Instant::now();
    let file = File::open(path).map_err(|_| DecodeError::Failed)?;
    let mss = MediaSourceStream::new(Box::new(file), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let probed = symphonia::default::get_probe()
        .format(
            &hint,
            mss,
            &FormatOptions::default(),
            &MetadataOptions::default(),
        )
        .map_err(|e| unsupported_or_failed(&e))?;
    let mut format = probed.format;
    let (track_id, params) = {
        let track = format
            .tracks()
            .iter()
            .find(|t| t.codec_params.codec != CODEC_TYPE_NULL)
            .ok_or(DecodeError::Unsupported)?;
        (track.id, track.codec_params.clone())
    };
    let mut decoder = symphonia::default::get_codecs()
        .make(&params, &DecoderOptions::default())
        .map_err(|e| unsupported_or_failed(&e))?;

    let mut slots = Slots::new(params.sample_rate.unwrap_or(44_100));
    let mut bad = 0u32;
    let mut samples: Option<SampleBuffer<f32>> = None;
    loop {
        if started.elapsed() >= limits.max_time || slots.frames() > limits.max_frames {
            return Err(DecodeError::Limit);
        }
        let packet = match format.next_packet() {
            Ok(p) => p,
            // The end of a file is an end-of-stream error.
            Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
            Err(Error::ResetRequired) => break,
            Err(_) => return Err(DecodeError::Failed),
        };
        if packet.track_id() != track_id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => {
                bad = 0;
                d
            }
            Err(Error::DecodeError(_) | Error::IoError(_)) => {
                bad += 1;
                if bad > MAX_BAD_PACKETS {
                    return Err(DecodeError::Failed);
                }
                continue;
            }
            Err(_) => return Err(DecodeError::Failed),
        };
        let channels = decoded.spec().channels.count().max(1);
        let needed = decoded.capacity() as u64 * channels as u64;
        if samples
            .as_ref()
            .is_none_or(|s| (s.capacity() as u64) < needed)
        {
            samples = Some(SampleBuffer::new(
                decoded.capacity() as u64,
                *decoded.spec(),
            ));
        }
        let Some(buf) = samples.as_mut() else {
            continue;
        };
        buf.copy_interleaved_ref(decoded);
        for frame in buf.samples().chunks_exact(channels) {
            let peak = frame
                .iter()
                .map(|s| if s.is_finite() { s.abs() } else { 0.0 })
                .fold(0.0, f32::max);
            slots.add(peak);
        }
    }
    slots.finish().ok_or(DecodeError::Failed)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A 16-bit mono WAV with `n` samples from `f`.
    pub(crate) fn wav(rate: u32, n: usize, f: impl Fn(usize) -> i16) -> Vec<u8> {
        let data = (n * 2) as u32;
        let mut v = Vec::with_capacity(44 + n * 2);
        v.extend_from_slice(b"RIFF");
        v.extend_from_slice(&(36 + data).to_le_bytes());
        v.extend_from_slice(b"WAVEfmt ");
        v.extend_from_slice(&16u32.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&1u16.to_le_bytes());
        v.extend_from_slice(&rate.to_le_bytes());
        v.extend_from_slice(&(rate * 2).to_le_bytes());
        v.extend_from_slice(&2u16.to_le_bytes());
        v.extend_from_slice(&16u16.to_le_bytes());
        v.extend_from_slice(b"data");
        v.extend_from_slice(&data.to_le_bytes());
        for i in 0..n {
            v.extend_from_slice(&f(i).to_le_bytes());
        }
        v
    }

    pub(crate) fn temp(name: &str, bytes: &[u8]) -> std::path::PathBuf {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-wf-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join(name);
        std::fs::write(&p, bytes).unwrap();
        p
    }

    #[test]
    fn a_ramp_gives_a_rising_envelope() {
        // 10 s at 8 kHz, amplitude rising linearly from silence to full scale.
        let n = 80_000;
        let p = temp(
            "ramp.wav",
            &wav(8000, n, |i| (i as f64 / n as f64 * 30_000.0) as i16),
        );
        let env = envelope(&p, &Limits::default()).unwrap();
        assert_eq!(env.len(), BUCKETS);
        assert!(env[0] < 5, "{}", env[0]);
        assert_eq!(env[BUCKETS - 1], 255);
        assert!(
            env.windows(2)
                .all(|w| u16::from(w[0]) <= u16::from(w[1]) + 1),
            "monotonic"
        );
        let mid = i32::from(env[BUCKETS / 2]);
        assert!((mid - 128).abs() < 8, "{mid}");
    }

    #[test]
    fn silence_then_a_burst_is_located() {
        // 2 s silent, then 1 s loud, then 1 s silent.
        let p = temp(
            "burst.wav",
            &wav(8000, 32_000, |i| {
                if (16_000..24_000).contains(&i) {
                    20_000
                } else {
                    0
                }
            }),
        );
        let env = envelope(&p, &Limits::default()).unwrap();
        assert!(env[..BUCKETS / 2 - 2].iter().all(|&v| v == 0));
        assert!(
            env[BUCKETS / 2 + 2..BUCKETS * 3 / 4 - 2]
                .iter()
                .all(|&v| v == 255)
        );
        assert!(env[BUCKETS * 3 / 4 + 2..].iter().all(|&v| v == 0));
    }

    #[test]
    fn a_long_file_is_merged_into_the_same_buckets() {
        // 20 minutes at 2 kHz: far more slots than MAX_SLOTS, so the merge path runs.
        let n = 2000 * 1200;
        let p = temp(
            "long.wav",
            &wav(2000, n, |i| if i > n / 2 { 10_000 } else { 100 }),
        );
        let env = envelope(&p, &Limits::default()).unwrap();
        assert!(env[10] < 5);
        assert_eq!(env[BUCKETS - 10], 255);
    }

    fn crc8(data: &[u8]) -> u8 {
        data.iter().fold(0u8, |mut c, &b| {
            c ^= b;
            for _ in 0..8 {
                c = if c & 0x80 != 0 {
                    (c << 1) ^ 0x07
                } else {
                    c << 1
                };
            }
            c
        })
    }

    fn crc16(data: &[u8]) -> u16 {
        data.iter().fold(0u16, |mut c, &b| {
            c ^= u16::from(b) << 8;
            for _ in 0..8 {
                c = if c & 0x8000 != 0 {
                    (c << 1) ^ 0x8005
                } else {
                    c << 1
                };
            }
            c
        })
    }

    /// A mono 16-bit FLAC made of verbatim (uncompressed) frames of 4096 samples.
    pub(crate) fn flac(rate: u32, n: usize, f: impl Fn(usize) -> i16) -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend_from_slice(&[0x80, 0, 0, 34]);
        v.extend_from_slice(&4096u16.to_be_bytes());
        v.extend_from_slice(&4096u16.to_be_bytes());
        v.extend_from_slice(&[0; 6]);
        // Rate (20 bits), channels - 1 (3), bits - 1 (5), total samples (36).
        let packed = (u64::from(rate) << 44) | (15 << 36) | n as u64;
        v.extend_from_slice(&packed.to_be_bytes());
        v.extend_from_slice(&[0; 16]);
        let mut pos = 0;
        let mut frame_no = 0u32;
        while pos < n {
            let len = (n - pos).min(4096);
            let mut fr = vec![0xFF, 0xF8, 0x70, 0x08];
            match frame_no {
                0..=0x7F => fr.push(frame_no as u8),
                0x80..=0x7FF => fr.extend_from_slice(&[
                    0xC0 | (frame_no >> 6) as u8,
                    0x80 | (frame_no & 0x3F) as u8,
                ]),
                _ => fr.extend_from_slice(&[
                    0xE0 | (frame_no >> 12) as u8,
                    0x80 | ((frame_no >> 6) & 0x3F) as u8,
                    0x80 | (frame_no & 0x3F) as u8,
                ]),
            }
            fr.extend_from_slice(&((len - 1) as u16).to_be_bytes());
            fr.push(crc8(&fr));
            fr.push(0x02);
            for i in 0..len {
                fr.extend_from_slice(&f(pos + i).to_be_bytes());
            }
            fr.extend_from_slice(&crc16(&fr).to_be_bytes());
            v.extend_from_slice(&fr);
            pos += len;
            frame_no += 1;
        }
        v
    }

    #[test]
    fn a_flac_file_gives_the_same_shape() {
        // 20 s at 8 kHz: quiet, then a loud third in the middle, then quiet.
        let n = 160_000;
        let loud = |i: usize| (n / 3..2 * n / 3).contains(&i);
        let p = temp(
            "shape.flac",
            &flac(8000, n, |i| if loud(i) { 12_000 } else { 300 }),
        );
        let env = envelope(&p, &Limits::default()).unwrap();
        assert_eq!(env.len(), BUCKETS);
        assert!(env[..BUCKETS / 3 - 3].iter().all(|&v| v < 10));
        assert!(
            env[BUCKETS / 3 + 3..2 * BUCKETS / 3 - 3]
                .iter()
                .all(|&v| v == 255)
        );
        assert!(env[2 * BUCKETS / 3 + 3..].iter().all(|&v| v < 10));
    }

    /// Timing on real files: `TONEARM_WF_BENCH=a.flac:b.mp3 cargo test --release -- --ignored
    /// --nocapture bench`.
    #[test]
    #[ignore = "needs files of your own"]
    fn bench_real_files() {
        for f in std::env::var("TONEARM_WF_BENCH")
            .unwrap_or_default()
            .split(':')
        {
            if f.is_empty() {
                continue;
            }
            let t = Instant::now();
            let r = envelope(Path::new(f), &Limits::default());
            println!("{f}: {:?} in {:?}", r.as_ref().map(Vec::len), t.elapsed());
        }
    }

    #[test]
    fn silence_is_flat_and_garbage_is_refused() {
        let p = temp("quiet.wav", &wav(8000, 8000, |_| 0));
        assert_eq!(envelope(&p, &Limits::default()).unwrap(), vec![0; BUCKETS]);
        let p = temp("junk.flac", b"this is not audio at all, just words");
        assert!(envelope(&p, &Limits::default()).is_err());
        let p = temp("empty.mp3", b"");
        assert!(envelope(&p, &Limits::default()).is_err());
    }

    #[test]
    fn the_frame_and_time_caps_stop_a_decode_bomb() {
        let p = temp("bomb.wav", &wav(8000, 80_000, |_| 1000));
        let tight = Limits {
            max_frames: 4000,
            ..Limits::default()
        };
        assert_eq!(envelope(&p, &tight), Err(DecodeError::Limit));
        let none = Limits {
            max_time: Duration::ZERO,
            ..Limits::default()
        };
        assert_eq!(envelope(&p, &none), Err(DecodeError::Limit));
    }
}
