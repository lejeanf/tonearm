//! The text of the files the installer and the helper write: one source for both, so a change
//! from Settings and a re-run of the installer produce the same thing.

use tonearm_proto::host::{Output, OutputKind};

/// The first line of the `mpd.conf` the installer writes.
pub const MPD_MARKER: &str = "# Written by Tonearm";

const DROPIN_HEADER: &str =
    "# Written by Tonearm (the installer and Settings > Library). The music folder.\n[Service]\n";

/// Whether this `mpd.conf` is Tonearm's own (and may be edited).
pub fn is_bundled(mpd_conf: &str) -> bool {
    mpd_conf.contains(MPD_MARKER)
}

/// `config.toml` with `[library] music_root` set to `path`; everything else is kept.
pub fn set_music_root(config: &str, path: &str) -> String {
    let line = format!("music_root = \"{path}\"");
    let mut out: Vec<String> = Vec::new();
    let mut section = String::new();
    let mut done = false;
    for l in config.lines() {
        let t = l.trim();
        if t.starts_with('[') {
            section = t.to_owned();
        }
        let key = t.split('=').next().unwrap_or_default().trim();
        if section == "[library]" && key == "music_root" && t.contains('=') {
            if !done {
                out.push(line.clone());
                done = true;
            }
            continue;
        }
        out.push(l.to_owned());
    }
    if !done {
        match out.iter().position(|l| l.trim() == "[library]") {
            Some(i) => out.insert(i + 1, line),
            None => out.extend([String::new(), "[library]".to_owned(), line]),
        }
    }
    out.join("\n") + "\n"
}

/// `mpd.conf` with `music_directory` set to `path`.
pub fn set_music_directory(conf: &str, path: &str) -> String {
    let line = format!("music_directory       \"{path}\"");
    let mut done = false;
    let mut out: Vec<String> = conf
        .lines()
        .map(|l| {
            if l.split_whitespace().next() == Some("music_directory") {
                done = true;
                line.clone()
            } else {
                l.to_owned()
            }
        })
        .collect();
    if !done {
        out.push(line);
    }
    out.join("\n") + "\n"
}

/// How MPD sets the level of an output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mixer {
    /// Not at all: cuemix-web has the volume.
    Fixed,
    Software,
    /// The card's own control, on the control device `device`.
    Card {
        device: String,
        control: String,
    },
}

impl Mixer {
    fn lines(&self) -> String {
        match self {
            Self::Fixed => "  mixer_type \"none\"\n".to_owned(),
            Self::Software => "  mixer_type \"software\"\n".to_owned(),
            Self::Card { device, control } => format!(
                "  mixer_type \"hardware\"\n  mixer_device \"{device}\"\n  mixer_control \"{control}\"\n"
            ),
        }
    }
}

/// The `audio_output` block. `release_card`: MPD gives the sound card back when playback stops.
pub fn render_output(output: &Output, release_card: bool, mixer: &Mixer) -> String {
    let mixer = mixer.lines();
    let body = match output.kind {
        OutputKind::Alsa => {
            let release = if release_card {
                "  # Closed when playback stops, so another player can take the card.\n  always_on \"no\"\n"
            } else {
                ""
            };
            format!(
                "  type \"alsa\"\n  name \"Tonearm\"\n  device \"{}\"\n{mixer}{release}",
                output.device
            )
        }
        OutputKind::Httpd => format!(
            "  type \"httpd\"\n  name \"Tonearm (HTTP stream)\"\n  encoder \"lame\"\n  bitrate \"320\"\n  format \"44100:16:2\"\n  port \"{}\"\n  bind_to_address \"0.0.0.0\"\n{mixer}  # Listeners come and go: the stream stays up while MPD plays.\n  always_on \"yes\"\n  tags \"yes\"\n",
            output.port
        ),
        OutputKind::Null => format!(
            "  type \"null\"\n  name \"Tonearm (no sound)\"\n{mixer}  # Plays in real time without a sound card.\n  sync \"yes\"\n"
        ),
    };
    format!("audio_output {{\n{body}}}\n")
}

fn value_of<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let rest = line.trim().strip_prefix(key)?;
    rest.starts_with(char::is_whitespace)
        .then(|| rest.trim().trim_matches('"'))
}

/// The first `audio_output` of `mpd.conf` and whether it releases the card.
pub fn read_output(conf: &str) -> Option<(Output, bool)> {
    let mut inside = false;
    let mut kind = None;
    let mut output = Output::default();
    let mut release = false;
    for l in conf.lines() {
        let t = l.trim();
        if !inside {
            inside = t.starts_with("audio_output") && t.ends_with('{');
            continue;
        }
        if t == "}" {
            break;
        }
        if let Some(v) = value_of(t, "type") {
            kind = match v {
                "alsa" => Some(OutputKind::Alsa),
                "httpd" => Some(OutputKind::Httpd),
                "null" => Some(OutputKind::Null),
                _ => None,
            };
        } else if let Some(v) = value_of(t, "device") {
            output.device = v.to_owned();
        } else if let Some(v) = value_of(t, "port") {
            output.port = v.parse().unwrap_or_default();
        } else if let Some(v) = value_of(t, "always_on") {
            release = v == "no";
        }
    }
    output.kind = kind?;
    // A card is released only with `always_on "no"`; the other outputs have none to hold.
    if output.kind != OutputKind::Alsa {
        release = true;
    }
    Some((output, release))
}

/// `mpd.conf` with its `audio_output` blocks replaced by `block`.
pub fn replace_output(conf: &str, block: &str) -> String {
    let mut out = String::new();
    let mut inside = false;
    for l in conf.lines() {
        let t = l.trim();
        if inside {
            inside = t != "}";
        } else if t.starts_with("audio_output") && t.ends_with('{') {
            inside = true;
        } else {
            out.push_str(l);
            out.push('\n');
        }
    }
    format!("{}\n\n{block}", out.trim_end())
}

/// A path under `/home`, which the units hide (`ProtectHome=yes`) unless it is bound back.
fn in_home(path: &str) -> bool {
    path.starts_with("/home/")
}

/// The drop-in of `tonearm.service`: the one folder besides its state that it may write.
pub fn unit_dropin(path: &str) -> String {
    let mut s = format!("{DROPIN_HEADER}ReadWritePaths=\nReadWritePaths=\"-{path}\"\n");
    if in_home(path) {
        s.push_str(&format!("ProtectHome=tmpfs\nBindPaths=\"-{path}\"\n"));
    }
    s
}

/// The drop-in of `mpd.service`: MPD only reads the music.
pub fn mpd_dropin(path: &str) -> String {
    let mut s = format!("{DROPIN_HEADER}ReadOnlyPaths=\nReadOnlyPaths=\"-{path}\"\n");
    if in_home(path) {
        s.push_str(&format!(
            "ProtectHome=tmpfs\nBindReadOnlyPaths=\"-{path}\"\n"
        ));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_music_root_is_replaced_in_its_section_and_the_rest_is_kept() {
        let config = include_str!("../../../../config.example.toml").replace('\r', "");
        let next = set_music_root(&config, "/mnt/My Music");
        let (parsed, unknown) = crate::config::Config::parse_with_warnings(&next).unwrap();
        assert!(unknown.is_empty());
        assert_eq!(
            parsed.library.music_root,
            std::path::PathBuf::from("/mnt/My Music")
        );
        assert_eq!(next.lines().count(), config.lines().count());
        let added = set_music_root("[library]\ncover_sources = false\n", "/srv/a");
        assert_eq!(
            added,
            "[library]\nmusic_root = \"/srv/a\"\ncover_sources = false\n"
        );
        assert!(set_music_root("", "/srv/a").contains("[library]\nmusic_root = \"/srv/a\"\n"));
    }

    #[test]
    fn mpd_conf_edits_touch_only_the_folder_and_the_output() {
        let conf = format!(
            "{MPD_MARKER}'s installer.\nmusic_directory       \"/mnt/music\"\nrestore_paused \"yes\"\n\n{}",
            render_output(
                &Output {
                    kind: OutputKind::Alsa,
                    device: "hw:1,0".into(),
                    port: 0
                },
                false,
                &Mixer::Card {
                    device: "hw:1".into(),
                    control: "PCM".into()
                }
            )
        );
        assert!(conf.contains("mixer_type \"hardware\"\n  mixer_device \"hw:1\""));
        assert!(is_bundled(&conf));
        let (out, release) = read_output(&conf).unwrap();
        assert_eq!(
            (out.kind, out.device.as_str(), release),
            (OutputKind::Alsa, "hw:1,0", false)
        );
        let moved = set_music_directory(&conf, "/srv/other");
        assert!(moved.contains("music_directory       \"/srv/other\""));
        assert!(!moved.contains("/mnt/music"));
        let stream = Output {
            kind: OutputKind::Httpd,
            device: String::new(),
            port: 8000,
        };
        let next = replace_output(&moved, &render_output(&stream, true, &Mixer::Fixed));
        assert_eq!(next.matches("audio_output").count(), 1);
        assert!(next.contains("restore_paused \"yes\""));
        assert_eq!(read_output(&next).unwrap().0, stream);
        assert_eq!(
            replace_output(&next, &render_output(&stream, true, &Mixer::Fixed)),
            next
        );
    }

    #[test]
    fn a_folder_under_home_is_bound_back_into_the_sandbox() {
        let home = unit_dropin("/home/user/My Music");
        assert!(home.contains("ProtectHome=tmpfs\nBindPaths=\"-/home/user/My Music\""));
        assert!(mpd_dropin("/home/user/Music").contains("BindReadOnlyPaths="));
        assert!(!unit_dropin("/mnt/music").contains("ProtectHome"));
        assert!(mpd_dropin("/mnt/music").contains("ReadOnlyPaths=\"-/mnt/music\""));
    }
}
