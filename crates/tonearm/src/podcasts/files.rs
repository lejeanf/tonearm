use tonearm_proto::podcasts::PODCASTS_DIR;

const SLUG_MAX: usize = 60;
const EXTENSIONS: [&str; 7] = ["mp3", "m4a", "aac", "ogg", "opus", "flac", "wav"];

pub fn slug(s: &str, fallback: &str) -> String {
    let mut out = String::new();
    let mut gap = false;
    for c in s.chars() {
        if c.is_alphanumeric() {
            if gap && !out.is_empty() {
                out.push('-');
            }
            gap = false;
            out.extend(c.to_lowercase());
        } else {
            gap = true;
        }
        if out.chars().count() >= SLUG_MAX {
            break;
        }
    }
    if out.is_empty() {
        fallback.to_owned()
    } else {
        out
    }
}

pub fn extension(url: &str) -> &'static str {
    let path = url
        .split_once("://")
        .map_or(url, |(_, rest)| rest)
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    let ext = path.rsplit_once('.').map_or("", |(_, e)| e);
    EXTENSIONS
        .iter()
        .find(|x| ext.eq_ignore_ascii_case(x))
        .copied()
        .unwrap_or("mp3")
}

pub fn show_dir(show_title: &str, feed_id: u64) -> String {
    format!(
        "{PODCASTS_DIR}/{}",
        slug(show_title, &format!("show-{feed_id}"))
    )
}

pub fn episode_file(show_title: &str, feed_id: u64, title: &str, id: &str, url: &str) -> String {
    format!(
        "{}/{}-{}.{}",
        show_dir(show_title, feed_id),
        slug(title, "episode"),
        &id[..id.len().min(8)],
        extension(url)
    )
}

pub fn looks_like_audio(head: &[u8]) -> bool {
    head.starts_with(b"ID3")
        || head.starts_with(b"OggS")
        || head.starts_with(b"fLaC")
        || head.starts_with(b"RIFF")
        || (head.len() >= 8 && &head[4..8] == b"ftyp")
        || (head.len() >= 2 && head[0] == 0xff && head[1] & 0xe0 == 0xe0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_plain_and_cannot_climb_out() {
        assert_eq!(slug("  ../../Etc/Passwd  ", "x"), "etc-passwd");
        assert_eq!(slug("Épisode 12 : Ça va ?", "x"), "épisode-12-ça-va");
        assert_eq!(slug("///", "fallback"), "fallback");
        assert!(slug(&"a".repeat(500), "x").len() <= SLUG_MAX);
        let f = episode_file(
            "../Show",
            7,
            "A/B\\C",
            "0123456789abcdef",
            "https://c.example.com/x.OGG?t=1",
        );
        assert_eq!(f, "Podcasts/show/a-b-c-01234567.ogg");
        assert!(!f.contains(".."));
    }

    #[test]
    fn unknown_extensions_become_mp3() {
        assert_eq!(extension("https://c.example.com/a.exe"), "mp3");
        assert_eq!(extension("https://c.example.com/a.m4a?x=1.zip"), "m4a");
        assert_eq!(extension("https://c.example.com/dl"), "mp3");
    }

    #[test]
    fn each_audio_container_is_recognised_by_its_first_bytes() {
        for head in [
            &b"ID3\x04rest"[..],
            b"OggSxxxxxxxx",
            b"fLaCxxxxxxxx",
            b"RIFFxxxxWAVE",
            b"\x00\x00\x00\x18ftypM4A ",
            b"\xff\xfbxxxxxxxx",
        ] {
            assert!(looks_like_audio(head), "{head:?}");
        }
        for head in [
            &b"<!DOCTYPE html>"[..],
            b"{\"a\":1}",
            b"",
            b"\xff",
            b"\x00\x00\x00\x18ftyp"[..7].as_ref(),
        ] {
            assert!(!looks_like_audio(head), "{head:?}");
        }
    }

    #[test]
    fn audio_is_told_from_an_error_page() {
        assert!(looks_like_audio(b"ID3\x04\0\0"));
        assert!(looks_like_audio(&[0xff, 0xfb, 0x90, 0x00]));
        assert!(looks_like_audio(b"\0\0\0\x20ftypM4A "));
        assert!(looks_like_audio(b"OggS\0\x02"));
        assert!(!looks_like_audio(b"<!DOCTYPE html>"));
        assert!(!looks_like_audio(b""));
    }
}
