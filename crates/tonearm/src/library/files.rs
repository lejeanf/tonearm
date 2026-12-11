//! Which files are music, by extension (docs/ARCHITECTURE.md, "Library").

use std::path::Path;

/// The music files the server knows: the cover finder, tidying, the trash and the setup's
/// folder probe use this list. `lidarr::unzip::AUDIO` (what a download may hold) and
/// `waveform::EXTENSIONS` (what the decoder opens) are narrower on purpose.
const AUDIO: [&str; 19] = [
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "wave", "wv", "ape", "aif",
    "aiff", "dsf", "dff", "mpc", "wma", "tta",
];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| AUDIO.contains(&x.to_ascii_lowercase().as_str()))
}
