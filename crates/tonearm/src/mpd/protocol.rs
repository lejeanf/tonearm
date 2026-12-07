//! The MPD text protocol: lines, replies, errors and the typed views the engine needs.
//!
//! Everything here is pure (no I/O) so it can be unit-tested with recorded replies and fuzzed.
//! The parser is strict about the framing (a line that is not `key: value`, `OK`, `list_OK` or
//! `ACK ...` is an error, as are control characters, invalid UTF-8, over-long lines and
//! over-large replies) and tolerant about content (unknown keys are ignored, because MPD adds
//! them in new versions). A known key with a malformed value is an error, never a guess.

use std::fmt;

use tonearm_proto::{PlayState, Single, Track};

/// Longest line accepted from MPD (tags can be long; 64 KiB is far beyond any real one).
pub const MAX_LINE: usize = 64 * 1024;
/// Most bytes in one reply (`playlistinfo` of a big queue is a few MiB).
pub const MAX_RESPONSE_BYTES: usize = 32 * 1024 * 1024;
/// Most `key: value` pairs in one reply.
pub const MAX_PAIRS: usize = 1_000_000;
/// Once a song's joined `Artist` tags reach this many bytes, further tags are dropped. Each new
/// tag is checked against the joined ones, so without the cap a song with many `Artist` lines
/// costs quadratic time.
pub const MAX_ARTISTS_LEN: usize = 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ProtoError {
    InvalidUtf8,
    /// A NUL or CR byte in a line.
    ControlChar,
    LineTooLong,
    ResponseTooLarge,
    /// The line is not a pair, `OK`, `list_OK` or `ACK`.
    BadLine(String),
    BadAck(String),
    BadGreeting(String),
    /// MPD sent binary data, which this client never asks for.
    Binary,
    /// A known key has a value that does not parse.
    BadValue {
        key: &'static str,
        value: String,
    },
    /// A reply lacks a key it must have.
    Missing(&'static str),
    /// A song's keys came before its `file` line, or similar structural problems.
    Unexpected(String),
}

impl fmt::Display for ProtoError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidUtf8 => f.write_str("a line is not valid UTF-8"),
            Self::ControlChar => f.write_str("a line contains a control character"),
            Self::LineTooLong => write!(f, "a line is longer than {MAX_LINE} bytes"),
            Self::ResponseTooLarge => f.write_str("the reply is too large"),
            Self::BadLine(l) => write!(f, "unexpected line: {}", shorten(l)),
            Self::BadAck(l) => write!(f, "malformed error line: {}", shorten(l)),
            Self::BadGreeting(l) => write!(f, "not an MPD greeting: {}", shorten(l)),
            Self::Binary => f.write_str("unexpected binary data"),
            Self::BadValue { key, value } => {
                write!(f, "bad value for {key}: {}", shorten(value))
            }
            Self::Missing(k) => write!(f, "the reply has no {k}"),
            Self::Unexpected(s) => write!(f, "unexpected reply: {}", shorten(s)),
        }
    }
}

impl std::error::Error for ProtoError {}

/// A value in an error message: bounded, so a hostile reply cannot flood the log.
fn shorten(s: &str) -> String {
    const MAX: usize = 80;
    if s.chars().count() <= MAX {
        s.to_owned()
    } else {
        let cut: String = s.chars().take(MAX).collect();
        format!("{cut}...")
    }
}

/// `ACK [error@command_listNum] {current_command} message_text`
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AckError {
    pub code: u32,
    pub list_num: u32,
    pub command: String,
    pub message: String,
}

impl fmt::Display for AckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The message comes from MPD: bounded like every other value in an error.
        write!(f, "{} (MPD error {})", shorten(&self.message), self.code)
    }
}

impl std::error::Error for AckError {}

/// MPD's `ACK_ERROR_PASSWORD` and `ACK_ERROR_PERMISSION`.
pub const ACK_PASSWORD: u32 = 3;
pub const ACK_PERMISSION: u32 = 4;

/// One classified line of a reply.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Line<'a> {
    Ok,
    ListOk,
    Ack(AckError),
    Pair(&'a str, &'a str),
}

/// Keys are ASCII letters, digits, `_` and `-` (`Title`, `Last-Modified`, `MUSICBRAINZ_TRACKID`).
fn valid_key(key: &str) -> bool {
    !key.is_empty()
        && key.len() <= 64
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

/// Classify one line (without its `\n`).
pub fn parse_line(raw: &[u8]) -> Result<Line<'_>, ProtoError> {
    if raw.len() > MAX_LINE {
        return Err(ProtoError::LineTooLong);
    }
    if raw.iter().any(|&b| b == 0 || b == b'\r') {
        return Err(ProtoError::ControlChar);
    }
    let line = std::str::from_utf8(raw).map_err(|_| ProtoError::InvalidUtf8)?;
    if line == "OK" {
        return Ok(Line::Ok);
    }
    if line == "list_OK" {
        return Ok(Line::ListOk);
    }
    if let Some(rest) = line.strip_prefix("ACK ") {
        return parse_ack(rest).map(Line::Ack);
    }
    match line.split_once(": ") {
        Some((key, value)) if valid_key(key) => {
            if key == "binary" {
                return Err(ProtoError::Binary);
            }
            Ok(Line::Pair(key, value))
        }
        // `Title:` with an empty value is sent without the space by no known version, but a
        // trailing colon is unambiguous.
        None if line.ends_with(':') && valid_key(&line[..line.len() - 1]) => {
            Ok(Line::Pair(&line[..line.len() - 1], ""))
        }
        _ => Err(ProtoError::BadLine(line.to_owned())),
    }
}

/// `[5@0] {play} No such song` (the part after `ACK `).
fn parse_ack(rest: &str) -> Result<AckError, ProtoError> {
    let bad = || ProtoError::BadAck(format!("ACK {rest}"));
    let rest = rest.strip_prefix('[').ok_or_else(bad)?;
    let (nums, rest) = rest.split_once("] {").ok_or_else(bad)?;
    let (code, list_num) = nums.split_once('@').ok_or_else(bad)?;
    let (command, message) = rest.split_once('}').ok_or_else(bad)?;
    let message = message.strip_prefix(' ').unwrap_or(message);
    Ok(AckError {
        code: code.parse().map_err(|_| bad())?,
        list_num: list_num.parse().map_err(|_| bad())?,
        command: command.to_owned(),
        message: message.to_owned(),
    })
}

/// `OK MPD 0.23.5` -> `(0, 23, 5)`.
pub fn parse_greeting(raw: &[u8]) -> Result<(u32, u32, u32), ProtoError> {
    let line = std::str::from_utf8(raw).map_err(|_| ProtoError::InvalidUtf8)?;
    let bad = || ProtoError::BadGreeting(line.to_owned());
    let version = line.strip_prefix("OK MPD ").ok_or_else(bad)?;
    let mut parts = version.split('.');
    let mut num = || -> Result<u32, ProtoError> {
        parts
            .next()
            .ok_or_else(bad)?
            .parse::<u32>()
            .map_err(|_| bad())
    };
    Ok((num()?, num()?, num()?))
}

/// The `key: value` pairs of one reply, in order.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Response {
    pub pairs: Vec<(String, String)>,
}

impl Response {
    /// First value of `key` (keys compare case-insensitively: MPD's tag case is not fixed).
    pub fn get(&self, key: &str) -> Option<&str> {
        self.pairs
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

/// What feeding one line to a [`ResponseBuilder`] led to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    More,
    /// `OK`: the reply is complete.
    Done(Response),
    /// `list_OK`: one command of a command list is complete.
    ListOk(Response),
    /// `ACK`: the command failed (the reply so far is dropped).
    Failed(AckError),
}

/// Collects the lines of one reply.
#[derive(Debug, Default)]
pub struct ResponseBuilder {
    pairs: Vec<(String, String)>,
    bytes: usize,
}

impl ResponseBuilder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed one line (without its `\n`). After `Done` or `Failed` start a new builder.
    pub fn push_line(&mut self, raw: &[u8]) -> Result<Step, ProtoError> {
        match parse_line(raw)? {
            Line::Ok => Ok(Step::Done(self.take())),
            Line::ListOk => Ok(Step::ListOk(self.take())),
            Line::Ack(a) => Ok(Step::Failed(a)),
            Line::Pair(k, v) => {
                self.bytes = self.bytes.saturating_add(raw.len() + 1);
                if self.bytes > MAX_RESPONSE_BYTES || self.pairs.len() >= MAX_PAIRS {
                    return Err(ProtoError::ResponseTooLarge);
                }
                self.pairs.push((k.to_owned(), v.to_owned()));
                Ok(Step::More)
            }
        }
    }

    fn take(&mut self) -> Response {
        self.bytes = 0;
        Response {
            pairs: std::mem::take(&mut self.pairs),
        }
    }
}

/// Quote one command argument: `"..."` with `\` and `"` escaped. Line breaks and NUL cannot be
/// carried by the protocol and are refused (they would let an argument start a new command).
pub fn quote(arg: &str) -> Result<String, ProtoError> {
    if arg.contains(['\n', '\r', '\0']) {
        return Err(ProtoError::ControlChar);
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    for c in arg.chars() {
        if c == '"' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    Ok(out)
}

// ------------------------------------------------------------------- typed views ---

fn bad(key: &'static str, value: &str) -> ProtoError {
    ProtoError::BadValue {
        key,
        value: value.to_owned(),
    }
}

fn parse_u32(key: &'static str, v: &str) -> Result<u32, ProtoError> {
    v.parse().map_err(|_| bad(key, v))
}

fn parse_flag(key: &'static str, v: &str) -> Result<bool, ProtoError> {
    match v {
        "0" => Ok(false),
        "1" => Ok(true),
        _ => Err(bad(key, v)),
    }
}

/// Seconds as MPD writes them (`12.345`) to milliseconds.
fn parse_secs_ms(key: &'static str, v: &str) -> Result<u32, ProtoError> {
    let secs: f64 = v.parse().map_err(|_| bad(key, v))?;
    if !secs.is_finite() || secs < 0.0 {
        return Err(bad(key, v));
    }
    // 4.29 million seconds is far beyond any track; clamp instead of failing.
    Ok((secs * 1000.0).round().min(f64::from(u32::MAX)) as u32)
}

/// What `status` tells.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Status {
    pub state: PlayState,
    pub repeat: bool,
    pub random: bool,
    pub single: Single,
    pub consume: bool,
    pub crossfade_s: u32,
    /// The queue's version.
    pub playlist: u32,
    pub playlist_length: u32,
    /// Position and id of the current song.
    pub song: Option<u32>,
    pub song_id: Option<u32>,
    pub elapsed_ms: Option<u32>,
    pub duration_ms: Option<u32>,
    pub audio: Option<String>,
    /// MPD's last playback error, when it has one (cleared by the next successful play).
    pub error: Option<String>,
}

impl Status {
    pub fn parse(r: &Response) -> Result<Self, ProtoError> {
        let mut s = Status {
            state: PlayState::Stop,
            repeat: false,
            random: false,
            single: Single::Off,
            consume: false,
            crossfade_s: 0,
            playlist: 0,
            playlist_length: 0,
            song: None,
            song_id: None,
            elapsed_ms: None,
            duration_ms: None,
            audio: None,
            error: None,
        };
        let mut state_seen = false;
        for (k, v) in &r.pairs {
            match k.as_str() {
                "state" => {
                    state_seen = true;
                    s.state = match v.as_str() {
                        "play" => PlayState::Play,
                        "pause" => PlayState::Pause,
                        "stop" => PlayState::Stop,
                        _ => return Err(bad("state", v)),
                    }
                }
                "repeat" => s.repeat = parse_flag("repeat", v)?,
                "random" => s.random = parse_flag("random", v)?,
                "consume" => s.consume = parse_flag("consume", v)?,
                "single" => {
                    s.single = match v.as_str() {
                        "0" => Single::Off,
                        "1" => Single::On,
                        "oneshot" => Single::Oneshot,
                        _ => return Err(bad("single", v)),
                    }
                }
                "xfade" => s.crossfade_s = parse_u32("xfade", v)?,
                "playlist" => s.playlist = parse_u32("playlist", v)?,
                "playlistlength" => s.playlist_length = parse_u32("playlistlength", v)?,
                "song" => s.song = Some(parse_u32("song", v)?),
                "songid" => s.song_id = Some(parse_u32("songid", v)?),
                "elapsed" => s.elapsed_ms = Some(parse_secs_ms("elapsed", v)?),
                "duration" => s.duration_ms = Some(parse_secs_ms("duration", v)?),
                "audio" => s.audio = Some(v.clone()),
                "error" => s.error = Some(v.clone()),
                _ => {}
            }
        }
        if !state_seen {
            return Err(ProtoError::Missing("state"));
        }
        Ok(s)
    }
}

/// One song of `playlistinfo`, `plchanges` or `currentsong`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Song {
    pub uri: String,
    pub title: Option<String>,
    pub artist: Option<String>,
    pub album: Option<String>,
    /// The `Name` tag (a stream's station name).
    pub name: Option<String>,
    pub duration_ms: Option<u32>,
    /// Queue position (`Pos`).
    pub pos: Option<u32>,
    /// Song id (`Id`).
    pub id: Option<u32>,
}

impl Song {
    /// The queue entry the interface shows; `None` without an id (not a queue song).
    pub fn to_track(&self) -> Option<Track> {
        Some(Track {
            id: self.id?,
            uri: self.uri.clone(),
            title: self
                .title
                .clone()
                .unwrap_or_else(|| title_from_uri(&self.uri)),
            artist: self.artist.clone().unwrap_or_default(),
            album: self.album.clone().unwrap_or_default(),
            name: self.name.clone().unwrap_or_default(),
            duration_ms: self.duration_ms,
        })
    }
}

/// File name without folders and extension; a stream URL stays whole.
pub fn title_from_uri(uri: &str) -> String {
    if uri.contains("://") {
        return uri.to_owned();
    }
    let name = uri.rsplit('/').next().unwrap_or(uri);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() && ext.len() <= 5 => stem.to_owned(),
        _ => name.to_owned(),
    }
}

/// Split a reply into songs: each starts at a `file` pair. Pairs before the first `file` (or a
/// reply with other structure) are an error.
pub fn parse_songs(r: &Response) -> Result<Vec<Song>, ProtoError> {
    let mut songs: Vec<Song> = Vec::new();
    for (k, v) in &r.pairs {
        if k.eq_ignore_ascii_case("file") {
            songs.push(Song {
                uri: v.clone(),
                ..Song::default()
            });
            continue;
        }
        let Some(song) = songs.last_mut() else {
            return Err(ProtoError::Unexpected(format!("{k} before file")));
        };
        match k.to_ascii_lowercase().as_str() {
            "title" => keep_first(&mut song.title, v),
            "album" => keep_first(&mut song.album, v),
            "name" => keep_first(&mut song.name, v),
            "artist" => match &mut song.artist {
                // Several Artist tags: show them all, once each (up to a bound).
                Some(a) if a.len() >= MAX_ARTISTS_LEN => {}
                Some(a) if !a.split(", ").any(|x| x == v) => {
                    a.push_str(", ");
                    a.push_str(v);
                }
                Some(_) => {}
                None => song.artist = Some(v.clone()),
            },
            "duration" => song.duration_ms = Some(parse_secs_ms("duration", v)?),
            // Older MPD only: whole seconds, used when `duration` is absent.
            "time" if song.duration_ms.is_none() => {
                song.duration_ms = Some(parse_u32("Time", v)?.saturating_mul(1000));
            }
            "pos" => song.pos = Some(parse_u32("Pos", v)?),
            "id" => song.id = Some(parse_u32("Id", v)?),
            _ => {}
        }
    }
    Ok(songs)
}

fn keep_first(slot: &mut Option<String>, v: &str) {
    if slot.is_none() {
        *slot = Some(v.to_owned());
    }
}

/// One stored playlist of `listplaylists`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPlaylist {
    pub name: String,
    /// `Last-Modified` as Unix seconds, when MPD sent one that could be read.
    pub modified: Option<u64>,
}

/// The reply of `listplaylists`: `playlist: name` lines, each maybe followed by `Last-Modified`.
pub fn parse_playlists(r: &Response) -> Result<Vec<StoredPlaylist>, ProtoError> {
    let mut out: Vec<StoredPlaylist> = Vec::new();
    for (k, v) in &r.pairs {
        if k.eq_ignore_ascii_case("playlist") {
            out.push(StoredPlaylist {
                name: v.clone(),
                modified: None,
            });
        } else if k.eq_ignore_ascii_case("last-modified") {
            match out.last_mut() {
                Some(p) => p.modified = parse_iso_secs(v),
                None => return Err(ProtoError::Unexpected(format!("{k} before playlist"))),
            }
        } else {
            return Err(ProtoError::Unexpected(format!("{k} in a playlist list")));
        }
    }
    Ok(out)
}

/// The `file` paths of `listplaylist`, in order.
pub fn parse_files(r: &Response) -> Vec<String> {
    r.pairs
        .iter()
        .filter(|(k, _)| k.eq_ignore_ascii_case("file"))
        .map(|(_, v)| v.clone())
        .collect()
}

/// `2020-01-02T03:04:05Z` (fractions of a second allowed) to Unix seconds.
pub fn parse_iso_secs(s: &str) -> Option<u64> {
    let (date, time) = s.trim_end_matches('Z').split_once('T')?;
    let mut d = date.split('-').map(|n| n.parse::<i64>().ok());
    let (y, m, day) = (d.next()??, d.next()??, d.next()??);
    let mut t = time.split(':');
    let hh: i64 = t.next()?.parse().ok()?;
    let mm: i64 = t.next()?.parse().ok()?;
    let ss: i64 = t.next()?.split('.').next()?.parse().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&day) || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    // Days since 1970-01-01 (Howard Hinnant's civil-date algorithm).
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    u64::try_from(days * 86_400 + hh * 3600 + mm * 60 + ss).ok()
}

/// An MPD subsystem named by `idle`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Subsystem {
    Database,
    Update,
    StoredPlaylist,
    Playlist,
    Player,
    Mixer,
    Output,
    Options,
    Partition,
    Sticker,
    Subscription,
    Message,
    Neighbor,
    Mount,
    Other(String),
}

impl Subsystem {
    fn from_name(n: &str) -> Self {
        match n {
            "database" => Self::Database,
            "update" => Self::Update,
            "stored_playlist" => Self::StoredPlaylist,
            "playlist" => Self::Playlist,
            "player" => Self::Player,
            "mixer" => Self::Mixer,
            "output" => Self::Output,
            "options" => Self::Options,
            "partition" => Self::Partition,
            "sticker" => Self::Sticker,
            "subscription" => Self::Subscription,
            "message" => Self::Message,
            "neighbor" => Self::Neighbor,
            "mount" => Self::Mount,
            other => Self::Other(other.to_owned()),
        }
    }
}

/// The reply of `idle`: `changed: player` lines.
pub fn parse_idle(r: &Response) -> Result<Vec<Subsystem>, ProtoError> {
    r.pairs
        .iter()
        .map(|(k, v)| {
            if k == "changed" {
                Ok(Subsystem::from_name(v))
            } else {
                Err(ProtoError::Unexpected(format!("{k} in an idle reply")))
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(text: &str) -> Result<Vec<Step>, ProtoError> {
        let mut b = ResponseBuilder::new();
        let mut steps = Vec::new();
        for line in text.split_terminator('\n') {
            steps.push(b.push_line(line.as_bytes())?);
        }
        Ok(steps)
    }

    fn reply(text: &str) -> Response {
        match feed(text).ok().and_then(|mut s| s.pop()) {
            Some(Step::Done(r)) => r,
            other => panic!("not a complete reply: {other:?}"),
        }
    }

    // Recorded from MPD 0.23.5 (a FLAC album playing), trimmed to the keys that matter.
    const STATUS_PLAYING: &str = "volume: -1\nrepeat: 0\nrandom: 0\nsingle: 0\nconsume: 0\n\
playlist: 52\nplaylistlength: 12\nmixrandomdb: 0\nstate: play\nsong: 3\nsongid: 17\n\
nextsong: 4\nnextsongid: 18\ntime: 41:301\nelapsed: 41.352\nbitrate: 912\nduration: 301.200\n\
audio: 44100:16:2\nOK\n";

    #[test]
    fn status_of_a_playing_album() {
        let s = Status::parse(&reply(STATUS_PLAYING)).unwrap();
        assert_eq!(s.state, PlayState::Play);
        assert_eq!((s.playlist, s.playlist_length), (52, 12));
        assert_eq!((s.song, s.song_id), (Some(3), Some(17)));
        assert_eq!(s.elapsed_ms, Some(41_352));
        assert_eq!(s.duration_ms, Some(301_200));
        assert_eq!(s.audio.as_deref(), Some("44100:16:2"));
        assert!(!s.repeat && !s.random && !s.consume);
        assert_eq!(s.single, Single::Off);
        assert_eq!(s.error, None);
    }

    #[test]
    fn status_when_stopped_has_no_song() {
        let s = Status::parse(&reply(
            "repeat: 1\nrandom: 1\nsingle: oneshot\nconsume: 1\nxfade: 5\nplaylist: 2\n\
playlistlength: 0\nstate: stop\nOK\n",
        ))
        .unwrap();
        assert_eq!(s.state, PlayState::Stop);
        assert_eq!(s.song, None);
        assert_eq!(s.single, Single::Oneshot);
        assert_eq!(s.crossfade_s, 5);
        assert!(s.repeat && s.random && s.consume);
    }

    #[test]
    fn status_error_and_unknown_keys() {
        let s = Status::parse(&reply(
            "state: stop\nerror: Failed to open \"x\" [alsa]: No such device\nnewkey: 1\nOK\n",
        ))
        .unwrap();
        assert!(s.error.is_some_and(|e| e.contains("No such device")));
    }

    #[test]
    fn status_rejects_malformed_values() {
        for text in [
            "state: dancing\nOK\n",
            "state: play\nrepeat: yes\nOK\n",
            "state: play\nsong: -1\nOK\n",
            "state: play\nelapsed: NaN\nOK\n",
            "state: play\nelapsed: inf\nOK\n",
            "state: play\nelapsed: -3\nOK\n",
            "state: play\nsingle: 2\nOK\n",
            "state: play\nplaylist: 4294967296\nOK\n",
            "volume: 1\nOK\n", // no state at all
        ] {
            assert!(Status::parse(&reply(text)).is_err(), "{text:?}");
        }
    }

    const PLAYLISTINFO: &str = "file: Artist/Album/01 Opening.flac\nLast-Modified: 2020-01-02T03:04:05Z\n\
Format: 44100:16:2\nArtist: The Band\nAlbumArtist: The Band\nTitle: Opening\nAlbum: First\n\
Track: 1\nDate: 2019\nTime: 301\nduration: 301.200\nPos: 0\nId: 15\n\
file: Artist/Album/02 Second.flac\nArtist: The Band\nArtist: A Guest\nArtist: The Band\n\
Album: First\nTime: 200\nPos: 1\nId: 16\n\
file: http://radio.example.com/stream\nPos: 2\nId: 17\nOK\n";

    #[test]
    fn songs_are_split_at_file_lines() {
        let songs = parse_songs(&reply(PLAYLISTINFO)).unwrap();
        assert_eq!(songs.len(), 3);
        assert_eq!(songs[0].title.as_deref(), Some("Opening"));
        assert_eq!(songs[0].duration_ms, Some(301_200));
        assert_eq!((songs[0].pos, songs[0].id), (Some(0), Some(15)));
        // Several artists are shown once each; `Time` (whole seconds) is the fallback.
        assert_eq!(songs[1].artist.as_deref(), Some("The Band, A Guest"));
        assert_eq!(songs[1].duration_ms, Some(200_000));
    }

    #[test]
    fn tracks_get_a_title_from_the_file_name() {
        let songs = parse_songs(&reply(PLAYLISTINFO)).unwrap();
        let t: Vec<_> = songs.iter().filter_map(Song::to_track).collect();
        assert_eq!(t[1].title, "02 Second");
        assert_eq!(t[2].title, "http://radio.example.com/stream");
        assert_eq!(t[1].album, "First");
        // Not a queue song: no id.
        let plain = Song {
            uri: "a.flac".into(),
            ..Song::default()
        };
        assert_eq!(plain.to_track(), None);
    }

    #[test]
    fn song_keys_before_a_file_line_are_an_error() {
        assert!(parse_songs(&reply("Title: x\nfile: a\nOK\n")).is_err());
        assert!(parse_songs(&reply("file: a\nId: x\nOK\n")).is_err());
        assert_eq!(parse_songs(&reply("OK\n")).unwrap(), vec![]);
    }

    #[test]
    fn stored_playlists_are_listed_with_their_dates() {
        let r = reply(
            "playlist: Morning\nLast-Modified: 2020-01-02T03:04:05Z\nplaylist: Radio: all\n\
playlist: Old\nLast-Modified: not a date\nOK\n",
        );
        let p = parse_playlists(&r).unwrap();
        assert_eq!(p.len(), 3);
        assert_eq!(p[0].name, "Morning");
        assert_eq!(p[0].modified, Some(1_577_934_245));
        assert_eq!((p[1].name.as_str(), p[1].modified), ("Radio: all", None));
        assert_eq!(p[2].modified, None);
        assert!(parse_playlists(&reply("Last-Modified: 2020-01-02T03:04:05Z\nOK\n")).is_err());
        assert!(parse_playlists(&reply("file: a\nOK\n")).is_err());
        assert_eq!(parse_playlists(&reply("OK\n")).unwrap(), vec![]);
    }

    #[test]
    fn iso_dates_become_unix_seconds() {
        assert_eq!(parse_iso_secs("1970-01-01T00:00:00Z"), Some(0));
        assert_eq!(parse_iso_secs("2000-03-01T00:00:00Z"), Some(951_868_800));
        assert_eq!(
            parse_iso_secs("2024-02-29T12:00:00.250Z"),
            Some(1_709_208_000)
        );
        for bad in [
            "",
            "2020-01-02",
            "2020-13-02T00:00:00Z",
            "x-y-zT0:0:0Z",
            "2020-01-02T25:00:00Z",
        ] {
            assert_eq!(parse_iso_secs(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn playlist_files_are_listed_in_order_and_streams_stay_whole() {
        let r = reply("file: a/b.flac\nfile: http://radio.example/s\nfile: gone.mp3\nOK\n");
        assert_eq!(
            parse_files(&r),
            ["a/b.flac", "http://radio.example/s", "gone.mp3"]
        );
        // Files MPD no longer knows come back without tags, and still parse as songs.
        let songs = parse_songs(&r).unwrap();
        assert_eq!(songs.len(), 3);
        assert_eq!(songs[2].title, None);
    }

    #[test]
    fn lines_are_classified() {
        assert_eq!(parse_line(b"OK"), Ok(Line::Ok));
        assert_eq!(parse_line(b"list_OK"), Ok(Line::ListOk));
        assert_eq!(parse_line(b"Title: A: B"), Ok(Line::Pair("Title", "A: B")));
        assert_eq!(parse_line(b"Title: "), Ok(Line::Pair("Title", "")));
        assert_eq!(parse_line(b"Title:"), Ok(Line::Pair("Title", "")));
        assert_eq!(
            parse_line(b"Last-Modified: x"),
            Ok(Line::Pair("Last-Modified", "x"))
        );
    }

    #[test]
    fn bad_lines_are_refused() {
        for raw in [
            &b""[..],
            b"OK ",
            b"ok",
            b"just text",
            b": value",
            b"bad key: v",
            b"key:value",
            b"a\rb: c",
            b"k: a\0b",
            b"k: \xff\xfe",
            b"binary: 12",
        ] {
            assert!(parse_line(raw).is_err(), "{raw:?}");
        }
        let long = vec![b'a'; MAX_LINE + 1];
        assert_eq!(parse_line(&long), Err(ProtoError::LineTooLong));
    }

    #[test]
    fn ack_lines_are_parsed() {
        assert_eq!(
            parse_line(b"ACK [50@0] {play} No such song"),
            Ok(Line::Ack(AckError {
                code: 50,
                list_num: 0,
                command: "play".into(),
                message: "No such song".into()
            }))
        );
        // A message with braces and an empty command.
        let Ok(Line::Ack(a)) = parse_line(b"ACK [5@2] {} unknown command \"{x}\"") else {
            panic!("not an ack")
        };
        assert_eq!((a.code, a.list_num, a.command.as_str()), (5, 2, ""));
        assert_eq!(a.message, "unknown command \"{x}\"");
        for bad in [
            "ACK [x@0] {a} m",
            "ACK [1@] {a} m",
            "ACK [1@0 {a} m",
            "ACK [1@0] a m",
            "ACK 1@0 {a} m",
        ] {
            assert!(
                matches!(parse_line(bad.as_bytes()), Err(ProtoError::BadAck(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn greeting_versions() {
        assert_eq!(parse_greeting(b"OK MPD 0.23.5"), Ok((0, 23, 5)));
        assert_eq!(parse_greeting(b"OK MPD 0.24.0"), Ok((0, 24, 0)));
        for bad in [
            "OK",
            "OK MPD",
            "OK MPD 0.23",
            "OK MPD a.b.c",
            "HTTP/1.1 200",
            "ACK x",
        ] {
            assert!(parse_greeting(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_reply_ends_at_ok_or_ack() {
        let steps = feed("a: 1\nb: 2\nOK\n").unwrap();
        assert_eq!(
            steps.last(),
            Some(&Step::Done(Response {
                pairs: vec![("a".into(), "1".into()), ("b".into(), "2".into())]
            }))
        );
        let steps = feed("a: 1\nACK [2@0] {x} nope\n").unwrap();
        assert!(matches!(steps.last(), Some(Step::Failed(a)) if a.code == 2));
    }

    #[test]
    fn command_lists_split_at_list_ok() {
        let steps = feed("state: stop\nlist_OK\nfile: a\nId: 1\nlist_OK\nOK\n").unwrap();
        assert!(matches!(&steps[1], Step::ListOk(r) if r.pairs.len() == 1));
        assert!(matches!(&steps[4], Step::ListOk(r) if r.pairs.len() == 2));
        assert!(matches!(&steps[5], Step::Done(r) if r.pairs.is_empty()));
    }

    #[test]
    fn replies_are_bounded() {
        let mut b = ResponseBuilder::new();
        let line = format!("Comment: {}", "x".repeat(60_000));
        let mut hit = false;
        for _ in 0..1000 {
            if b.push_line(line.as_bytes()) == Err(ProtoError::ResponseTooLarge) {
                hit = true;
                break;
            }
        }
        assert!(hit, "a reply of tens of MiB must be refused");
    }

    #[test]
    fn idle_replies() {
        let subs = parse_idle(&reply(
            "changed: player\nchanged: mixer\nchanged: weird\nOK\n",
        ))
        .unwrap();
        assert_eq!(
            subs,
            vec![
                Subsystem::Player,
                Subsystem::Mixer,
                Subsystem::Other("weird".into())
            ]
        );
        assert!(parse_idle(&reply("state: play\nOK\n")).is_err());
        assert_eq!(parse_idle(&reply("OK\n")).unwrap(), vec![]);
    }

    #[test]
    fn quoting_escapes_and_refuses_line_breaks() {
        assert_eq!(quote("plain").as_deref(), Ok("\"plain\""));
        assert_eq!(quote("a\"b\\c").as_deref(), Ok("\"a\\\"b\\\\c\""));
        assert!(quote("two\nlines").is_err());
        assert!(quote("cr\r").is_err());
        assert!(quote("nul\0").is_err());
        // An attempt to smuggle a second command stays inside the quotes or is refused.
        assert!(quote("x\"\nclear").is_err());
    }

    #[test]
    fn titles_from_uris() {
        assert_eq!(title_from_uri("A/B/03 Song.flac"), "03 Song");
        assert_eq!(title_from_uri("noext"), "noext");
        assert_eq!(title_from_uri(".hidden"), ".hidden");
        assert_eq!(title_from_uri("a/b.c.mp3"), "b.c");
        assert_eq!(title_from_uri("https://x.example/s"), "https://x.example/s");
    }

    #[test]
    fn errors_never_print_a_whole_hostile_line() {
        let long = "x".repeat(10_000);
        let e = ProtoError::BadLine(long);
        assert!(e.to_string().len() < 200);
    }

    // Found by the `mpd_line` fuzz target: an `ACK` line with a long message was displayed
    // whole.
    #[test]
    fn ack_messages_are_shortened_when_displayed() {
        let line = format!("ACK [5@2] {{}} {}", "\u{1e}x".repeat(5_000));
        let Ok(Line::Ack(a)) = parse_line(line.as_bytes()) else {
            panic!("not an ack")
        };
        assert_eq!(a.message.chars().count(), 10_000);
        assert!(a.to_string().chars().count() < 200, "{a}");
    }

    // Found by review while fuzzing: each `Artist` tag was compared with every one joined
    // before it, so a song with N tags took O(N^2).
    #[test]
    fn many_artist_tags_stay_bounded() {
        let mut text = String::from("file: a.flac\n");
        for i in 0..200_000 {
            text.push_str(&format!("Artist: Guest {i}\n"));
        }
        text.push_str("OK\n");
        let songs = parse_songs(&reply(&text)).unwrap();
        let artist = songs[0].artist.as_deref().unwrap_or_default();
        assert!(artist.starts_with("Guest 0, Guest 1, "));
        assert!(artist.len() < MAX_ARTISTS_LEN + 32, "{}", artist.len());
        // One long tag is kept whole; the next one is dropped.
        let long = "x".repeat(4 * MAX_ARTISTS_LEN);
        let songs = parse_songs(&reply(&format!(
            "file: a\nArtist: {long}\nArtist: Guest\nOK\n"
        )))
        .unwrap();
        assert_eq!(songs[0].artist.as_deref(), Some(long.as_str()));
    }

    /// A stand-in for the fuzz target on stable: mangled recordings and pseudo-random bytes go
    /// through the same path and must never panic.
    #[test]
    fn mangled_replies_never_panic() {
        let seeds = [
            STATUS_PLAYING,
            PLAYLISTINFO,
            "changed: player\nOK\n",
            "ACK [5@0] {x} y\n",
        ];
        let mut x: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move || {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            x
        };
        for _ in 0..3000 {
            let mut data = seeds[(next() % 4) as usize].as_bytes().to_vec();
            for _ in 0..(next() % 6) {
                if data.is_empty() {
                    break;
                }
                let i = (next() as usize) % data.len();
                match next() % 3 {
                    0 => data[i] = next() as u8,
                    1 => {
                        data.remove(i);
                    }
                    _ => data.insert(i, next() as u8),
                }
            }
            let mut b = ResponseBuilder::new();
            for line in data.split(|&c| c == b'\n') {
                match b.push_line(line) {
                    Ok(Step::Done(r)) | Ok(Step::ListOk(r)) => {
                        let _ = Status::parse(&r);
                        let _ = parse_songs(&r);
                        let _ = parse_idle(&r);
                        b = ResponseBuilder::new();
                    }
                    Ok(Step::Failed(_)) => b = ResponseBuilder::new(),
                    Ok(Step::More) => {}
                    Err(_) => break,
                }
            }
        }
    }
}
