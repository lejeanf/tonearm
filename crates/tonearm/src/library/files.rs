use std::path::Path;

const AUDIO: [&str; 19] = [
    "flac", "mp3", "m4a", "mp4", "aac", "ogg", "oga", "opus", "wav", "wave", "wv", "ape", "aif",
    "aiff", "dsf", "dff", "mpc", "wma", "tta",
];

pub fn is_audio(path: &Path) -> bool {
    path.extension()
        .and_then(|x| x.to_str())
        .is_some_and(|x| AUDIO.contains(&x.to_ascii_lowercase().as_str()))
}
