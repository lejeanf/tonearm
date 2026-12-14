//! Stateful stand-in MPD for tests and demos; only the commands Tonearm uses exist.

use std::collections::{HashMap, HashSet};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, oneshot};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FakeArt {
    pub side: u32,
    pub embedded: bool,
}

#[derive(Debug, Clone, Default)]
pub struct FakeSong {
    pub uri: String,
    pub title: String,
    pub artist: String,
    pub album: String,
    pub duration_ms: u32,
    pub album_artist: String,
    pub track: u16,
    pub disc: u16,
    pub date: String,
    pub mb_album: String,
    pub art: Option<FakeArt>,
}

impl FakeSong {
    pub fn new(uri: &str, title: &str, artist: &str, album: &str, secs: u32) -> Self {
        Self {
            uri: uri.to_owned(),
            title: title.to_owned(),
            artist: artist.to_owned(),
            album: album.to_owned(),
            duration_ms: secs * 1000,
            ..Self::default()
        }
    }

    pub fn album_artist(mut self, a: &str) -> Self {
        a.clone_into(&mut self.album_artist);
        self
    }

    pub fn track(mut self, no: u16) -> Self {
        self.track = no;
        self
    }

    pub fn disc(mut self, no: u16) -> Self {
        self.disc = no;
        self
    }

    pub fn date(mut self, d: &str) -> Self {
        d.clone_into(&mut self.date);
        self
    }

    pub fn mb_album(mut self, id: &str) -> Self {
        id.clone_into(&mut self.mb_album);
        self
    }

    pub fn art(mut self, side: u32, embedded: bool) -> Self {
        self.art = Some(FakeArt { side, embedded });
        self
    }

    fn db_lines(&self, out: &mut String) {
        let _ = writeln!(out, "file: {}", self.uri);
        let _ = writeln!(out, "Last-Modified: 2020-01-02T03:04:05Z");
        if self.uri.ends_with(".flac") {
            let _ = writeln!(out, "Format: 44100:16:2");
        }
        for (tag, value) in [
            ("Artist", &self.artist),
            ("AlbumArtist", &self.album_artist),
            ("Title", &self.title),
            ("Album", &self.album),
            ("Date", &self.date),
            ("MUSICBRAINZ_ALBUMID", &self.mb_album),
        ] {
            if !value.is_empty() {
                let _ = writeln!(out, "{tag}: {value}");
            }
        }
        if self.track > 0 {
            let _ = writeln!(out, "Track: {}", self.track);
        }
        if self.disc > 0 {
            let _ = writeln!(out, "Disc: {}", self.disc);
        }
        if self.duration_ms > 0 {
            let _ = writeln!(
                out,
                "duration: {}.{:03}",
                self.duration_ms / 1000,
                self.duration_ms % 1000
            );
        }
    }
}

/// Two five-track albums (folder picture, none), then a two-disc set with a small embedded one.
pub fn demo_library() -> Vec<FakeSong> {
    let mut out = Vec::new();
    for (album, artist, titles) in [
        (
            "First Light",
            "The Example Band",
            [
                "Opening",
                "Harbour",
                "Paper Moon",
                "Long Way Round",
                "Closing",
            ],
        ),
        (
            "Night Trains",
            "Sample Quartet",
            [
                "Platform",
                "Signal",
                "Midnight Express",
                "Siding",
                "Terminus",
            ],
        ),
    ] {
        for (i, title) in titles.iter().enumerate() {
            let mut song = FakeSong::new(
                &format!("{artist}/{album}/{:02} {title}.flac", i + 1),
                title,
                artist,
                album,
                200 + (i as u32) * 17,
            )
            .track(i as u16 + 1)
            .date(if album == "First Light" {
                "2001"
            } else {
                "1998-03-01"
            });
            if album == "First Light" {
                song = song.art(600, false);
            }
            out.push(song);
        }
    }
    for (disc, no, title, artist) in [
        (1, 1, "Arrivals", "Glass Wave"),
        (1, 2, "Overpass", "Lumen Park"),
        (2, 1, "Departures", "Orla Keene"),
    ] {
        out.push(
            FakeSong::new(
                &format!("Compilations/Station Mix/CD{disc}/{no:02} {title}.flac"),
                title,
                artist,
                "Station Mix",
                180,
            )
            .track(no)
            .disc(disc)
            .date("2010")
            .art(300, true),
        );
    }
    out
}

/// [`demo_library`] with duplicates: a second copy of one song in a downloads folder (the
/// same file, for the duplicate finder), and a remastered MP3 of another on a compilation.
pub fn duplicate_library() -> Vec<FakeSong> {
    let mut out = demo_library();
    out.push(
        FakeSong::new(
            "Downloads/The Example Band/First Light/01 Opening.flac",
            "Opening",
            "The Example Band",
            "First Light",
            200,
        )
        .track(1)
        .date("2001"),
    );
    out.push(
        FakeSong::new(
            "The Example Band/Best Of/03 Paper Moon.mp3",
            "Paper Moon (Remastered 2011)",
            "The Example Band",
            "Best Of",
            235,
        )
        .track(3)
        .date("2011"),
    );
    out
}

/// [`demo_library`] with a folder of files that have no album tag.
pub fn untagged_library() -> Vec<FakeSong> {
    let mut out = demo_library();
    for (no, title) in [(1, "Statued"), (2, "Launch Yourself")] {
        out.push(
            FakeSong::new(
                &format!("Loose/Home Recordings/{no:02} {title}.flac"),
                title,
                "Ada Mono",
                "",
                216,
            )
            .track(no),
        );
    }
    out
}

/// An artist folder to be renamed (tagged "Renamed Artist") that holds a track without a
/// number, beside an album that only needs its files renamed.
pub fn managed_library() -> Vec<FakeSong> {
    let song = |uri: &str, title: &str, artist: &str, album: &str| {
        FakeSong::new(uri, title, artist, album, 200).date("2001")
    };
    vec![
        song(
            "Old Name/Winter Songs/01 Frost.flac",
            "Frost",
            "Renamed Artist",
            "Winter Songs",
        )
        .track(1),
        song(
            "Old Name/Loose Tracks/Thaw.flac",
            "Thaw",
            "Renamed Artist",
            "Loose Tracks",
        ),
        song(
            "Sample Quartet/Night Trains/01 Platform.flac",
            "Platform",
            "Sample Quartet",
            "Night Trains",
        )
        .track(1),
    ]
}

/// A download whose titles repeat the number and artist, with no album name.
pub fn titles_library() -> Vec<FakeSong> {
    ["Warning Call", "Statued"]
        .iter()
        .enumerate()
        .map(|(i, title)| {
            let n = i + 1;
            FakeSong::new(
                &format!("Adem/Unknown Album/{n:02}.flac"),
                &format!("{n:02} - ADEM - {title}"),
                "Adem",
                "Unknown Album",
                200,
            )
        })
        .collect()
}

pub fn numbered_titles_library(albums: usize, tracks: usize) -> Vec<FakeSong> {
    (1..=albums)
        .flat_map(|a| {
            (1..=tracks / albums).map(move |n| {
                FakeSong::new(
                    &format!("Adem/Set {a:02}/{n:02}.flac"),
                    &format!("{n:02} - ADEM - Song {n}"),
                    "Adem",
                    &format!("Set {a:02}"),
                    200,
                )
            })
        })
        .collect()
}

/// `s` as a tagger shows it when UTF-16 text is read in the wrong byte order; a swap that is not
/// a character becomes U+FFFD.
pub fn wrong_byte_order(s: &str) -> String {
    s.encode_utf16()
        .map(|u| char::from_u32(u32::from(u.swap_bytes())).unwrap_or('\u{fffd}'))
        .collect()
}

/// Tags that are UTF-16 read in the wrong byte order: one album that reads back, one that does not.
pub fn garbled_library() -> Vec<FakeSong> {
    let (artist, album) = (
        wrong_byte_order("Piet Stevens"),
        wrong_byte_order("Warm Rooms"),
    );
    let lost =
        "\u{7dcb}\u{6978}\u{7400}\u{2000}\u{5300}\u{7400}\u{6500}\u{7600}\u{6500}\u{6e00}\u{7300}";
    let mut out = Vec::new();
    for (dir, artist, album) in [
        ("Piet Stevens/Warm Rooms", artist.as_str(), album.as_str()),
        ("Unknown/Half Gone", lost, "Half Gone"),
    ] {
        for (i, title) in ["First", "Second"].iter().enumerate() {
            let n = i + 1;
            out.push(
                FakeSong::new(&format!("{dir}/{n:02}.flac"), title, artist, album, 200)
                    .album_artist(artist),
            );
        }
    }
    out
}

/// Albums named with an email address and a telephone number instead of a name.
pub fn contact_library() -> Vec<FakeSong> {
    let mut out = Vec::new();
    for (dir, artist, album) in [
        (
            "Sample Quartet/Night Train",
            "Sample Quartet",
            "booking@example.com",
        ),
        (
            "Sample Band/Station Mix",
            "Sample Band",
            "Booking: +1 555 0100",
        ),
    ] {
        for (i, title) in ["First", "Second"].iter().enumerate() {
            let n = i + 1;
            out.push(
                FakeSong::new(&format!("{dir}/{n:02}.flac"), title, artist, album, 200)
                    .album_artist(artist),
            );
        }
    }
    out
}

/// Made-up library for scale tests; few albums have a picture, so the cover pass stays cheap.
pub fn generated_library(albums: usize, tracks: usize) -> Vec<FakeSong> {
    const A: [&str; 16] = [
        "Amber", "Blue", "Cedar", "Distant", "Ember", "Fable", "Glass", "Hollow", "Ivory",
        "Juniper", "Kestrel", "Lumen", "Marlowe", "Northern", "Orchard", "Pale",
    ];
    const B: [&str; 16] = [
        "Atlas",
        "Choir",
        "Drift",
        "Fields",
        "Harbour",
        "Lanterns",
        "Meadow",
        "Orchestra",
        "Quartet",
        "Rooms",
        "Signals",
        "Station",
        "Tides",
        "Trio",
        "Wells",
        "Weather",
    ];
    let artists = (albums / 3).max(1);
    let mut out = Vec::with_capacity(tracks);
    for al in 0..albums {
        let ar = al % artists;
        let artist = format!("{} {} {}", A[ar % 16], B[(ar / 16) % 16], ar / 256 + 1);
        let album = format!("{} {} {al}", B[(al * 7) % 16], A[(al * 3) % 16]);
        let n = tracks / albums + usize::from(al < tracks % albums);
        for t in 0..n {
            let title = format!(
                "{} {} {}",
                A[(al + t * 5) % 16],
                B[(al * 3 + t) % 16],
                t + 1
            );
            let mut s = FakeSong::new(
                &format!("{artist}/{album}/{:02} {title}.flac", t + 1),
                &title,
                &artist,
                &album,
                150 + ((al * 37 + t * 53) % 210) as u32,
            )
            .track(t as u16 + 1)
            .date(&(1960 + (al % 60)).to_string());
            if al % 25 == 0 {
                s = s.art(600, false);
            }
            out.push(s);
        }
    }
    out
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum State {
    Stop,
    Play,
    Pause,
}

#[derive(Debug, Clone)]
struct Entry {
    id: u32,
    song: usize,
    /// Queue version at which this entry last changed (what `plchanges` compares).
    version: u32,
}

/// A stored playlist: its entries are paths, whether or not the library has them.
#[derive(Debug, Clone)]
struct StoredPl {
    name: String,
    uris: Vec<String>,
    stamp: u32,
}

#[derive(Debug)]
struct Model {
    library: Vec<FakeSong>,
    queue: Vec<Entry>,
    version: u32,
    next_id: u32,
    state: State,
    current: Option<usize>,
    base_ms: u32,
    started: Option<Instant>,
    repeat: bool,
    random: bool,
    consume: bool,
    single: &'static str,
    xfade: u32,
    /// `None`: no output has a mixer.
    volume: Option<u8>,
    password: Option<String>,
    playlists: Vec<StoredPl>,
    /// Ticks once per playlist change: the fake's clock for `Last-Modified`.
    pl_clock: u32,
    error: Option<String>,
    holds_updates: bool,
    updating: bool,
    seen: Vec<String>,
    db_update: u64,
    pictures: HashMap<(String, bool), std::sync::Arc<Vec<u8>>>,
}

impl Model {
    fn elapsed_ms(&self) -> u32 {
        match (self.state, self.started) {
            (State::Play, Some(t)) => self
                .base_ms
                .saturating_add(u32::try_from(t.elapsed().as_millis()).unwrap_or(u32::MAX)),
            _ => self.base_ms,
        }
    }

    fn duration_of(&self, pos: usize) -> u32 {
        self.queue
            .get(pos)
            .and_then(|e| self.library.get(e.song))
            .map_or(0, |s| s.duration_ms)
    }

    fn bump(&mut self) -> u32 {
        self.version += 1;
        self.version
    }

    fn start_at(&mut self, pos: usize) {
        self.current = Some(pos);
        self.state = State::Play;
        self.base_ms = 0;
        self.started = Some(Instant::now());
        self.error = None;
    }

    fn stop(&mut self) {
        self.state = State::Stop;
        self.current = None;
        self.base_ms = 0;
        self.started = None;
    }

    fn advance(&mut self, ended: bool) -> Vec<&'static str> {
        let Some(cur) = self.current else {
            return vec![];
        };
        let mut events = vec!["player"];
        if ended && (self.single == "1" || self.single == "oneshot") {
            let oneshot = self.single == "oneshot";
            if oneshot {
                self.single = "0";
                events.push("options");
            }
            if self.repeat && !oneshot {
                self.start_at(cur);
            } else {
                self.stop();
            }
            return events;
        }
        let mut next = cur + 1;
        if ended && self.consume {
            self.remove_pos(cur);
            events.push("playlist");
            next = cur;
        }
        if next >= self.queue.len() {
            if self.repeat && !self.queue.is_empty() {
                next = 0;
            } else {
                self.stop();
                return events;
            }
        }
        self.start_at(next);
        events
    }

    fn remove_pos(&mut self, pos: usize) {
        if pos >= self.queue.len() {
            return;
        }
        self.queue.remove(pos);
        let v = self.bump();
        for e in self.queue.iter_mut().skip(pos) {
            e.version = v;
        }
        match self.current {
            Some(c) if c == pos => self.stop(),
            Some(c) if c > pos => self.current = Some(c - 1),
            _ => {}
        }
    }

    fn add(&mut self, song: usize, at: Option<usize>) -> u32 {
        let id = self.next_id;
        self.next_id += 1;
        let v = self.bump();
        let at = at.map_or(self.queue.len(), |p| p.min(self.queue.len()));
        self.queue.insert(
            at,
            Entry {
                id,
                song,
                version: v,
            },
        );
        for e in self.queue.iter_mut().skip(at) {
            e.version = v;
        }
        if let Some(c) = self.current
            && at <= c
        {
            self.current = Some(c + 1);
        }
        id
    }

    fn pl_find(&self, name: &str) -> Result<usize, Failure> {
        self.playlists
            .iter()
            .position(|p| p.name == name)
            .ok_or((50, "No such playlist".to_owned()))
    }

    fn pl_touch(&mut self, i: usize) {
        self.pl_clock += 1;
        let stamp = self.pl_clock;
        if let Some(p) = self.playlists.get_mut(i) {
            p.stamp = stamp;
        }
    }

    /// `Last-Modified` of a playlist: a made-up clock, one second per change.
    fn pl_modified(stamp: u32) -> String {
        format!(
            "2021-01-01T{:02}:{:02}:{:02}Z",
            (stamp / 3600) % 24,
            (stamp / 60) % 60,
            stamp % 60
        )
    }

    fn song_for(&mut self, uri: &str) -> Option<usize> {
        if let Some(i) = self.library.iter().position(|s| s.uri == uri) {
            return Some(i);
        }
        if uri.contains("://") {
            self.library.push(FakeSong::new(uri, "", "", "", 0));
            return Some(self.library.len() - 1);
        }
        None
    }

    fn pl_entry_lines(&self, uri: &str, out: &mut String) {
        match self.library.iter().find(|s| s.uri == uri) {
            Some(s) if !uri.contains("://") => s.db_lines(out),
            _ => {
                let _ = writeln!(out, "file: {uri}");
            }
        }
    }

    fn move_entry(&mut self, from: usize, to: usize) {
        if from >= self.queue.len() || to >= self.queue.len() || from == to {
            return;
        }
        let e = self.queue.remove(from);
        self.queue.insert(to, e);
        let v = self.bump();
        for e in &mut self.queue[from.min(to)..=from.max(to)] {
            e.version = v;
        }
        if let Some(c) = self.current {
            self.current = Some(if c == from {
                to
            } else if from < c && c <= to {
                c - 1
            } else if to <= c && c < from {
                c + 1
            } else {
                c
            });
        }
    }

    fn song_lines(&self, pos: usize, out: &mut String) {
        let Some(e) = self.queue.get(pos) else { return };
        let Some(s) = self.library.get(e.song) else {
            return;
        };
        let _ = writeln!(out, "file: {}", s.uri);
        let _ = writeln!(out, "Last-Modified: 2020-01-02T03:04:05Z");
        // A stream (added by address) has no tags until the station sends some, and no length.
        for (tag, value) in [
            ("Artist", &s.artist),
            ("Title", &s.title),
            ("Album", &s.album),
        ] {
            if !value.is_empty() {
                let _ = writeln!(out, "{tag}: {value}");
            }
        }
        if s.duration_ms > 0 {
            let _ = writeln!(
                out,
                "duration: {}.{:03}",
                s.duration_ms / 1000,
                s.duration_ms % 1000
            );
        }
        let _ = writeln!(out, "Pos: {pos}");
        let _ = writeln!(out, "Id: {}", e.id);
    }

    fn status(&self) -> String {
        let mut o = String::new();
        if self.updating {
            let _ = writeln!(o, "updating_db: 1");
        }
        if let Some(v) = self.volume {
            let _ = writeln!(o, "volume: {v}");
        }
        let _ = writeln!(o, "repeat: {}", u8::from(self.repeat));
        let _ = writeln!(o, "random: {}", u8::from(self.random));
        let _ = writeln!(o, "single: {}", self.single);
        let _ = writeln!(o, "consume: {}", u8::from(self.consume));
        let _ = writeln!(o, "playlist: {}", self.version);
        let _ = writeln!(o, "playlistlength: {}", self.queue.len());
        if self.xfade > 0 {
            let _ = writeln!(o, "xfade: {}", self.xfade);
        }
        let state = match self.state {
            State::Stop => "stop",
            State::Play => "play",
            State::Pause => "pause",
        };
        let _ = writeln!(o, "state: {state}");
        if let (Some(c), true) = (self.current, self.state != State::Stop)
            && let Some(e) = self.queue.get(c)
        {
            let el = self.elapsed_ms();
            let dur = self.duration_of(c);
            let _ = writeln!(o, "song: {c}");
            let _ = writeln!(o, "songid: {}", e.id);
            let _ = writeln!(o, "time: {}:{}", el / 1000, dur / 1000);
            let _ = writeln!(o, "elapsed: {}.{:03}", el / 1000, el % 1000);
            let _ = writeln!(o, "bitrate: 905");
            if dur > 0 {
                let _ = writeln!(o, "duration: {}.{:03}", dur / 1000, dur % 1000);
            }
            let _ = writeln!(o, "audio: 44100:16:2");
        }
        if let Some(err) = &self.error {
            let _ = writeln!(o, "error: {err}");
        }
        o
    }
}

type Failure = (u32, String);

#[derive(Clone)]
pub struct FakeMpd {
    model: Arc<Mutex<Model>>,
    events: broadcast::Sender<&'static str>,
}

impl FakeMpd {
    pub fn new(library: Vec<FakeSong>) -> Self {
        let (events, _) = broadcast::channel(256);
        Self {
            model: Arc::new(Mutex::new(Model {
                library,
                queue: Vec::new(),
                version: 1,
                next_id: 1,
                state: State::Stop,
                current: None,
                base_ms: 0,
                started: None,
                repeat: false,
                random: false,
                consume: false,
                single: "0",
                xfade: 0,
                volume: Some(100),
                password: None,
                playlists: Vec::new(),
                pl_clock: 0,
                error: None,
                holds_updates: false,
                updating: false,
                seen: Vec::new(),
                db_update: 1_600_000_000,
                pictures: HashMap::new(),
            })),
            events,
        }
    }

    pub fn with_password(self, pw: &str) -> Self {
        self.lock().password = Some(pw.to_owned());
        self
    }

    /// As with `mixer_type "none"`.
    pub fn without_mixer(self) -> Self {
        self.lock().volume = None;
        self
    }

    fn lock(&self) -> MutexGuard<'_, Model> {
        self.model.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn emit(&self, subsystems: &[&'static str]) {
        for s in subsystems {
            let _ = self.events.send(s);
        }
    }

    /// Put the first `n` library songs into the queue (no events: a starting state).
    pub fn preload(&self, n: usize) {
        let mut m = self.lock();
        for i in 0..n.min(m.library.len()) {
            m.add(i, None);
        }
    }

    pub fn commands_seen(&self) -> Vec<String> {
        self.lock().seen.clone()
    }

    pub fn queue_uris(&self) -> Vec<String> {
        let m = self.lock();
        m.queue
            .iter()
            .filter_map(|e| m.library.get(e.song).map(|s| s.uri.clone()))
            .collect()
    }

    pub fn queue_version(&self) -> u32 {
        self.lock().version
    }

    pub fn is_playing(&self) -> bool {
        self.lock().state == State::Play
    }

    pub fn saved_playlists(&self) -> Vec<(String, Vec<String>)> {
        self.lock()
            .playlists
            .iter()
            .map(|p| (p.name.clone(), p.uris.clone()))
            .collect()
    }

    /// Entries may name files the library does not have.
    pub fn add_stored_playlist(&self, name: &str, uris: &[&str]) {
        {
            let mut m = self.lock();
            m.pl_clock += 1;
            let stamp = m.pl_clock;
            m.playlists.retain(|p| p.name != name);
            m.playlists.push(StoredPl {
                name: name.to_owned(),
                uris: uris.iter().map(|u| (*u).to_owned()).collect(),
                stamp,
            });
        }
        self.emit(&["stored_playlist"]);
    }

    pub fn hold_updates(&self, hold: bool) {
        let mut m = self.lock();
        m.holds_updates = hold;
        m.updating &= hold;
    }

    pub fn set_error(&self, err: Option<&str>) {
        self.lock().error = err.map(str::to_owned);
        self.emit(&["player"]);
    }

    pub fn set_library(&self, library: Vec<FakeSong>) {
        {
            let mut m = self.lock();
            // Queue entries point into the library: keep the songs they use reachable.
            let queued: Vec<FakeSong> = m
                .queue
                .iter()
                .filter_map(|e| m.library.get(e.song).cloned())
                .collect();
            let mut lib = library;
            let base = lib.len();
            lib.extend(queued);
            for (i, e) in m.queue.iter_mut().enumerate() {
                e.song = base + i;
            }
            m.library = lib;
            m.db_update += 1;
            m.pictures.clear();
        }
        self.emit(&["database"]);
    }

    /// Songs in the database (streams added to the queue excluded).
    pub fn library_len(&self) -> usize {
        self.lock()
            .library
            .iter()
            .filter(|s| !s.uri.contains("://"))
            .count()
    }

    fn picture(&self, uri: &str, embedded: bool) -> Option<std::sync::Arc<Vec<u8>>> {
        let mut m = self.lock();
        let song = m.library.iter().find(|s| s.uri == uri)?;
        let art = song.art.filter(|a| a.embedded == embedded)?;
        let dir = uri.rsplit_once('/').map_or("", |(d, _)| d).to_owned();
        let key = (
            if embedded {
                uri.to_owned()
            } else {
                dir.clone()
            },
            embedded,
        );
        if let Some(p) = m.pictures.get(&key) {
            return Some(p.clone());
        }
        let h = crate::library::model::fnv(&dir);
        let rgb = [
            (h & 0xff) as u8,
            ((h >> 8) & 0xff) as u8,
            ((h >> 16) & 0xff) as u8,
        ];
        let png = std::sync::Arc::new(crate::library::art::test_png(art.side, rgb));
        m.pictures.insert(key, png.clone());
        Some(png)
    }

    /// `albumart` / `readpicture` as MPD answers them: 8 KiB chunks of binary data.
    fn binary_reply(&self, name: &str, args: &[String]) -> Vec<u8> {
        const CHUNK: usize = 8192;
        let (Some(uri), Some(offset)) = (
            args.first(),
            args.get(1).and_then(|o| o.parse::<usize>().ok()),
        ) else {
            return format!("ACK [2@0] {{{name}}} too few arguments\n").into_bytes();
        };
        let embedded = name == "readpicture";
        match self.picture(uri, embedded) {
            None if embedded => b"OK\n".to_vec(),
            None => format!("ACK [50@0] {{{name}}} No file exists\n").into_bytes(),
            Some(p) => {
                let start = offset.min(p.len());
                let end = (start + CHUNK).min(p.len());
                let mut out = Vec::with_capacity(end - start + 64);
                out.extend_from_slice(format!("size: {}\n", p.len()).as_bytes());
                if embedded {
                    out.extend_from_slice(b"type: image/png\n");
                }
                out.extend_from_slice(format!("binary: {}\n", end - start).as_bytes());
                out.extend_from_slice(&p[start..end]);
                out.extend_from_slice(b"\nOK\n");
                out
            }
        }
    }

    pub fn add_from_outside(&self, uri: &str) -> bool {
        let added = {
            let mut m = self.lock();
            match m.library.iter().position(|s| s.uri == uri) {
                Some(i) => {
                    m.add(i, None);
                    true
                }
                None => false,
            }
        };
        if added {
            self.emit(&["playlist"]);
        }
        added
    }

    /// Stopping closes the socket and connections but keeps the state, like a daemon restart.
    #[cfg(unix)]
    pub fn serve_unix(&self, path: &Path) -> std::io::Result<Server> {
        let _ = std::fs::remove_file(path);
        let listener = tokio::net::UnixListener::bind(path)?;
        let me = self.clone();
        let sock = path.to_owned();
        Ok(Server::spawn(move |mut stop_rx, kill| async move {
            let ticker = tokio::spawn(me.clone().clock(kill.subscribe()));
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        let (r, w) = stream.into_split();
                        tokio::spawn(me.clone().client(r, w, kill.subscribe()));
                    }
                }
            }
            let _ = kill.send(());
            ticker.abort();
            let _ = std::fs::remove_file(&sock);
        }))
    }

    pub async fn serve_tcp(&self, addr: &str) -> std::io::Result<(Server, std::net::SocketAddr)> {
        let listener = TcpListener::bind(addr).await?;
        let local = listener.local_addr()?;
        let me = self.clone();
        let server = Server::spawn(move |mut stop_rx, kill| async move {
            let ticker = tokio::spawn(me.clone().clock(kill.subscribe()));
            loop {
                tokio::select! {
                    _ = &mut stop_rx => break,
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else { continue };
                        let (r, w) = stream.into_split();
                        tokio::spawn(me.clone().client(r, w, kill.subscribe()));
                    }
                }
            }
            let _ = kill.send(());
            ticker.abort();
        });
        Ok((server, local))
    }

    async fn clock(self, mut kill: broadcast::Receiver<()>) {
        let mut tick = tokio::time::interval(Duration::from_millis(50));
        loop {
            tokio::select! {
                _ = kill.recv() => return,
                _ = tick.tick() => {}
            }
            let events = {
                let mut m = self.lock();
                match (m.state, m.current) {
                    (State::Play, Some(c)) => {
                        let dur = m.duration_of(c);
                        if dur > 0 && m.elapsed_ms() >= dur {
                            m.advance(true)
                        } else {
                            vec![]
                        }
                    }
                    _ => vec![],
                }
            };
            self.emit(&events);
        }
    }

    async fn client<R, W>(self, r: R, mut w: W, mut kill: broadcast::Receiver<()>)
    where
        R: AsyncRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let mut rd = BufReader::new(r);
        // Events are collected from the moment the connection exists, as in MPD.
        let mut sub = self.events.subscribe();
        let mut pending: HashSet<&'static str> = HashSet::new();
        let mut authed = self.lock().password.is_none();
        if w.write_all(b"OK MPD 0.23.5\n").await.is_err() {
            return;
        }
        let mut list: Option<(bool, Vec<String>)> = None;
        let mut line = String::new();
        loop {
            line.clear();
            tokio::select! {
                _ = kill.recv() => return,
                n = rd.read_line(&mut line) => match n {
                    Ok(0) | Err(_) => return,
                    Ok(_) => {}
                },
            }
            let cmd = line.trim_end_matches(['\r', '\n']).to_owned();
            self.lock().seen.push(cmd.clone());
            while let Ok(e) = sub.try_recv() {
                pending.insert(e);
            }
            let name = split_args(&cmd)
                .ok()
                .and_then(|w| w.into_iter().next())
                .unwrap_or_default();
            if name.is_empty() {
                if w.write_all(b"ACK [5@0] {} No command given\n")
                    .await
                    .is_err()
                {
                    return;
                }
                continue;
            }
            match name.as_str() {
                "command_list_begin" | "command_list_ok_begin" => {
                    list = Some((name == "command_list_ok_begin", Vec::new()));
                    continue;
                }
                "command_list_end" => {
                    let out = match list.take() {
                        Some((ok, cmds)) => self.run_list(&cmds, ok, &mut authed),
                        None => "ACK [5@0] {command_list_end} not in a list\n".to_owned(),
                    };
                    if w.write_all(out.as_bytes()).await.is_err() {
                        return;
                    }
                    continue;
                }
                "close" => return,
                _ => {}
            }
            if let Some((_, cmds)) = list.as_mut() {
                cmds.push(cmd);
                continue;
            }
            if name == "idle" {
                let reply = loop {
                    if !pending.is_empty() {
                        break Some(std::mem::take(&mut pending));
                    }
                    let mut next = String::new();
                    tokio::select! {
                        _ = kill.recv() => return,
                        e = sub.recv() => match e {
                            Ok(e) => { pending.insert(e); }
                            Err(broadcast::error::RecvError::Lagged(_)) => {
                                pending.insert("player");
                            }
                            Err(_) => return,
                        },
                        n = rd.read_line(&mut next) => match n {
                            Ok(0) | Err(_) => return,
                            Ok(_) => {
                                self.lock().seen.push(next.trim_end().to_owned());
                                if next.trim_end() == "noidle" { break None; }
                            }
                        },
                    }
                };
                let mut out = String::new();
                if let Some(set) = reply {
                    let mut names: Vec<_> = set.into_iter().collect();
                    names.sort_unstable();
                    for n in names {
                        let _ = writeln!(out, "changed: {n}");
                    }
                }
                out.push_str("OK\n");
                if w.write_all(out.as_bytes()).await.is_err() {
                    return;
                }
                continue;
            }
            if (name == "albumart" || name == "readpicture") && authed {
                let args = split_args(&cmd).unwrap_or_default();
                let reply = self.binary_reply(&name, &args[1.min(args.len())..]);
                if w.write_all(&reply).await.is_err() {
                    return;
                }
                continue;
            }
            let out = match self.execute(&cmd, &mut authed) {
                Ok(text) => format!("{text}OK\n"),
                Err((code, msg)) => format!("ACK [{code}@0] {{{name}}} {msg}\n"),
            };
            if w.write_all(out.as_bytes()).await.is_err() {
                return;
            }
        }
    }

    fn run_list(&self, cmds: &[String], with_ok: bool, authed: &mut bool) -> String {
        let mut out = String::new();
        for (i, c) in cmds.iter().enumerate() {
            match self.execute(c, authed) {
                Ok(text) => {
                    out.push_str(&text);
                    if with_ok {
                        out.push_str("list_OK\n");
                    }
                }
                Err((code, msg)) => {
                    let first = c.split_whitespace().next().unwrap_or("");
                    return format!("ACK [{code}@{i}] {{{first}}} {msg}\n");
                }
            }
        }
        out.push_str("OK\n");
        out
    }

    /// Run one command; `Err((code, message))` becomes an `ACK`.
    fn execute(&self, cmd: &str, authed: &mut bool) -> Result<String, Failure> {
        let words = split_args(cmd).map_err(|e| (5, e))?;
        let name = words.first().map_or("", String::as_str);
        let args = &words[1.min(words.len())..];
        let mut m = self.lock();
        if name == "password" {
            return match (&m.password, args.first()) {
                (Some(p), Some(given)) if p == given => {
                    *authed = true;
                    Ok(String::new())
                }
                _ => Err((3, "incorrect password".into())),
            };
        }
        if !*authed {
            return Err((4, format!("you don't have permission for \"{name}\"")));
        }
        let num = |i: usize| -> Result<usize, Failure> {
            args.get(i)
                .and_then(|a| a.parse::<usize>().ok())
                .ok_or((2, "Integer expected".to_owned()))
        };
        let flag = |i: usize| -> Result<bool, Failure> {
            match args.get(i).map(String::as_str) {
                Some("0") => Ok(false),
                Some("1") => Ok(true),
                _ => Err((2, "Boolean (0/1) expected".to_owned())),
            }
        };
        let no_song = || (50, "No such song".to_owned());
        let mut events: Vec<&'static str> = Vec::new();
        let mut out = String::new();
        match name {
            "ping" => {}
            "status" => out = m.status(),
            "stats" => {
                let songs = m.library.iter().filter(|s| !s.uri.contains("://")).count();
                let _ = writeln!(out, "songs: {songs}");
                let _ = writeln!(out, "db_update: {}", m.db_update);
            }
            "update" | "rescan" => {
                m.updating = m.holds_updates;
                let _ = writeln!(out, "updating_db: 1");
                events.push("update");
            }
            "find" | "search" | "listallinfo" => {
                let (from, to) = match args.iter().position(|a| a == "window") {
                    Some(i) => parse_range(args.get(i + 1).map_or("", String::as_str), usize::MAX)?,
                    None => (0, usize::MAX),
                };
                for s in m
                    .library
                    .iter()
                    .filter(|s| !s.uri.contains("://"))
                    .skip(from)
                    .take(to.saturating_sub(from))
                {
                    s.db_lines(&mut out);
                }
            }
            "currentsong" => {
                if let Some(c) = m.current {
                    m.song_lines(c, &mut out);
                }
            }
            "playlistid" => {
                let id = num(0)?;
                let p = m
                    .queue
                    .iter()
                    .position(|e| e.id as usize == id)
                    .ok_or((50, "No such song".to_owned()))?;
                m.song_lines(p, &mut out);
            }
            "playlistinfo" => {
                let (from, to) = match args.first() {
                    None => (0, m.queue.len()),
                    Some(a) => parse_range(a, m.queue.len())?,
                };
                for p in from..to.min(m.queue.len()) {
                    m.song_lines(p, &mut out);
                }
            }
            "plchanges" => {
                let since = u32::try_from(num(0)?).map_err(|_| (2, "bad version".to_owned()))?;
                for p in 0..m.queue.len() {
                    if m.queue[p].version > since {
                        m.song_lines(p, &mut out);
                    }
                }
            }
            "play" | "playid" => {
                let pos = match (name, args.first()) {
                    (_, None) => match (m.state, m.current) {
                        (State::Pause, Some(_)) => {
                            m.state = State::Play;
                            m.started = Some(Instant::now());
                            drop(m);
                            self.emit(&["player"]);
                            return Ok(out);
                        }
                        (State::Play, _) => return Ok(out),
                        _ => 0,
                    },
                    ("play", Some(_)) => num(0)?,
                    (_, Some(_)) => {
                        let id = num(0)?;
                        m.queue
                            .iter()
                            .position(|e| e.id as usize == id)
                            .ok_or_else(no_song)?
                    }
                };
                if pos >= m.queue.len() {
                    return Err((50, "Bad song index".into()));
                }
                m.start_at(pos);
                events.push("player");
            }
            "pause" => {
                let want_pause = match args.first() {
                    Some(_) => flag(0)?,
                    None => m.state == State::Play,
                };
                match (m.state, want_pause) {
                    (State::Play, true) => {
                        m.base_ms = m.elapsed_ms();
                        m.started = None;
                        m.state = State::Pause;
                        events.push("player");
                    }
                    (State::Pause, false) => {
                        m.started = Some(Instant::now());
                        m.state = State::Play;
                        events.push("player");
                    }
                    _ => {}
                }
            }
            "stop" => {
                m.stop();
                events.push("player");
            }
            "next" => events.extend(m.advance(false)),
            "previous" => {
                if let Some(c) = m.current {
                    let p = if c > 0 {
                        c - 1
                    } else if m.repeat {
                        m.queue.len().saturating_sub(1)
                    } else {
                        0
                    };
                    m.start_at(p);
                    events.push("player");
                }
            }
            "seekcur" | "seekid" | "seek" => {
                let (target, time) = match name {
                    "seekcur" => (m.current, args.first()),
                    "seekid" => {
                        let id = num(0)?;
                        (
                            m.queue.iter().position(|e| e.id as usize == id),
                            args.get(1),
                        )
                    }
                    _ => (Some(num(0)?), args.get(1)),
                };
                let target = target.ok_or_else(no_song)?;
                let secs: f64 = time
                    .and_then(|t| t.trim_start_matches(['+', '-']).parse().ok())
                    .ok_or((2, "Float expected".to_owned()))?;
                let mut ms = (secs * 1000.0) as u32;
                if time.is_some_and(|t| t.starts_with('+')) {
                    ms = m.elapsed_ms().saturating_add(ms);
                } else if time.is_some_and(|t| t.starts_with('-')) {
                    ms = m.elapsed_ms().saturating_sub(ms);
                }
                if m.current != Some(target) {
                    m.start_at(target);
                }
                m.base_ms = ms;
                if m.state == State::Play {
                    m.started = Some(Instant::now());
                }
                events.push("player");
            }
            "add" | "addid" => {
                let uri = args.first().ok_or((2, "URI expected".to_owned()))?;
                let mut matches: Vec<usize> = m
                    .library
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| s.uri == *uri || s.uri.starts_with(&format!("{uri}/")))
                    .map(|(i, _)| i)
                    .collect();
                if matches.is_empty() && uri.contains("://") {
                    // A stream address: MPD queues it as is.
                    m.library.push(FakeSong::new(uri, "", "", "", 0));
                    matches.push(m.library.len() - 1);
                }
                if matches.is_empty() {
                    return Err((50, "No such directory".into()));
                }
                // A position, or one relative to the current song (`+0` = right after it).
                let at: Option<usize> = match args.get(1).map(String::as_str) {
                    Some(p) if p.starts_with('+') || p.starts_with('-') => {
                        let cur = m.current.ok_or((2, "No current song".to_owned()))?;
                        let n: usize = p[1..]
                            .parse()
                            .map_err(|_| (2, "Integer expected".to_owned()))?;
                        Some(if p.starts_with('+') {
                            cur + 1 + n
                        } else {
                            cur.saturating_sub(n)
                        })
                    }
                    Some(p) => Some(p.parse().map_err(|_| (2, "Integer expected".to_owned()))?),
                    None => None,
                };
                let mut last = 0;
                for (k, i) in matches.into_iter().enumerate() {
                    last = m.add(i, at.map(|a| a + k));
                }
                if name == "addid" {
                    let _ = writeln!(out, "Id: {last}");
                }
                events.push("playlist");
            }
            "deleteid" | "delete" => {
                let pos = if name == "delete" {
                    num(0)?
                } else {
                    let id = num(0)?;
                    m.queue
                        .iter()
                        .position(|e| e.id as usize == id)
                        .ok_or_else(no_song)?
                };
                if pos >= m.queue.len() {
                    return Err((50, "Bad song index".into()));
                }
                let was_current = m.current == Some(pos);
                m.remove_pos(pos);
                events.push("playlist");
                if was_current {
                    events.push("player");
                }
            }
            "move" | "moveid" => {
                let from = if name == "move" {
                    num(0)?
                } else {
                    let id = num(0)?;
                    m.queue
                        .iter()
                        .position(|e| e.id as usize == id)
                        .ok_or_else(no_song)?
                };
                let to = num(1)?;
                if from >= m.queue.len() || to >= m.queue.len() {
                    return Err((50, "Bad song index".into()));
                }
                m.move_entry(from, to);
                events.push("playlist");
            }
            "clear" => {
                m.queue.clear();
                m.bump();
                m.stop();
                events.extend(["playlist", "player"]);
            }
            "repeat" => {
                m.repeat = flag(0)?;
                events.push("options");
            }
            "random" => {
                m.random = flag(0)?;
                events.push("options");
            }
            "consume" => {
                m.consume = flag(0)?;
                events.push("options");
            }
            "single" => {
                m.single = match args.first().map(String::as_str) {
                    Some("0") => "0",
                    Some("1") => "1",
                    Some("oneshot") => "oneshot",
                    _ => return Err((2, "Boolean (0/1) or \"oneshot\" expected".into())),
                };
                events.push("options");
            }
            "replay_gain_mode" => {
                if !matches!(
                    args.first().map(String::as_str),
                    Some("off" | "track" | "album" | "auto")
                ) {
                    return Err((2, "Unrecognized replay gain mode".into()));
                }
                events.push("options");
            }
            "outputs" => {
                out = "outputid: 0\noutputname: Fake output\nplugin: null\noutputenabled: 1\n"
                    .to_owned()
            }
            "setvol" => {
                let v = u8::try_from(num(0)?).ok().filter(|v| *v <= 100);
                let v = v.ok_or((2, "Invalid volume value".to_owned()))?;
                if m.volume.is_none() {
                    return Err((52, "problems setting volume".into()));
                }
                m.volume = Some(v);
                events.push("mixer");
            }
            "crossfade" => {
                m.xfade = u32::try_from(num(0)?).map_err(|_| (2, "too large".to_owned()))?;
                events.push("options");
            }
            "save" => {
                let n = args.first().ok_or((2, "Name expected".to_owned()))?.clone();
                if m.playlists.iter().any(|p| p.name == n) {
                    return Err((56, "Playlist already exists".into()));
                }
                let uris: Vec<String> = m
                    .queue
                    .iter()
                    .filter_map(|e| m.library.get(e.song).map(|s| s.uri.clone()))
                    .collect();
                m.playlists.push(StoredPl {
                    name: n,
                    uris,
                    stamp: 0,
                });
                let i = m.playlists.len() - 1;
                m.pl_touch(i);
                events.push("stored_playlist");
            }
            "listplaylists" => {
                for p in &m.playlists {
                    let _ = writeln!(out, "playlist: {}", p.name);
                    let _ = writeln!(out, "Last-Modified: {}", Model::pl_modified(p.stamp));
                }
            }
            "listplaylist" | "listplaylistinfo" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                for u in &m.playlists[i].uris {
                    if name == "listplaylist" {
                        let _ = writeln!(out, "file: {u}");
                    } else {
                        m.pl_entry_lines(u, &mut out);
                    }
                }
            }
            "playlistadd" => {
                let n = args.first().map_or("", String::as_str);
                let uri = args.get(1).ok_or((2, "URI expected".to_owned()))?.clone();
                // A file must be in the database; a stream is taken as it is.
                if !uri.contains("://") && !m.library.iter().any(|s| s.uri == uri) {
                    return Err((50, "No such song".into()));
                }
                let i = match m.pl_find(n) {
                    Ok(i) => i,
                    // MPD makes the playlist when it does not exist.
                    Err(_) => {
                        m.playlists.push(StoredPl {
                            name: n.to_owned(),
                            uris: Vec::new(),
                            stamp: 0,
                        });
                        m.playlists.len() - 1
                    }
                };
                let len = m.playlists[i].uris.len();
                let pos = match args.get(2) {
                    Some(_) => num(2)?,
                    None => len,
                };
                if pos > len {
                    return Err((2, "Bad position".into()));
                }
                m.playlists[i].uris.insert(pos, uri);
                m.pl_touch(i);
                events.push("stored_playlist");
            }
            "playlistdelete" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                let pos = num(1)?;
                if pos >= m.playlists[i].uris.len() {
                    return Err((2, "Bad song index".into()));
                }
                m.playlists[i].uris.remove(pos);
                m.pl_touch(i);
                events.push("stored_playlist");
            }
            "playlistmove" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                let (from, to) = (num(1)?, num(2)?);
                let len = m.playlists[i].uris.len();
                if from >= len || to >= len {
                    return Err((2, "Bad song index".into()));
                }
                let u = m.playlists[i].uris.remove(from);
                m.playlists[i].uris.insert(to, u);
                m.pl_touch(i);
                events.push("stored_playlist");
            }
            "playlistclear" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                m.playlists[i].uris.clear();
                m.pl_touch(i);
                events.push("stored_playlist");
            }
            "rename" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                let to = args.get(1).ok_or((2, "Name expected".to_owned()))?.clone();
                if m.playlists.iter().any(|p| p.name == to) {
                    return Err((56, "Playlist already exists".into()));
                }
                m.playlists[i].name = to;
                m.pl_touch(i);
                events.push("stored_playlist");
            }
            "rm" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                m.playlists.remove(i);
                events.push("stored_playlist");
            }
            "load" => {
                let i = m.pl_find(args.first().map_or("", String::as_str))?;
                let uris = m.playlists[i].uris.clone();
                // Like MPD, one file it does not have stops the load (earlier ones stay).
                for u in uris {
                    let song = m.song_for(&u).ok_or((50, "No such song".to_owned()))?;
                    m.add(song, None);
                    events.push("playlist");
                }
            }
            _ => return Err((5, format!("unknown command \"{name}\""))),
        }
        drop(m);
        self.emit(&events);
        Ok(out)
    }
}

/// `3`, `2:5` (end exclusive) or `2:` to the end.
fn parse_range(a: &str, len: usize) -> Result<(usize, usize), Failure> {
    let bad = || (2, "Integer or range expected".to_owned());
    match a.split_once(':') {
        None => {
            let p: usize = a.parse().map_err(|_| bad())?;
            Ok((p, p + 1))
        }
        Some((s, e)) => {
            let s: usize = s.parse().map_err(|_| bad())?;
            let e: usize = if e.is_empty() {
                len
            } else {
                e.parse().map_err(|_| bad())?
            };
            Ok((s, e))
        }
    }
}

/// Split a command line into words, with MPD's quoting (`"..."`, `\"` and `\\`).
pub fn split_args(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut chars = line.chars().peekable();
    loop {
        while chars.next_if(|c| *c == ' ' || *c == '\t').is_some() {}
        let Some(&c) = chars.peek() else { break };
        let mut word = String::new();
        if c == '"' {
            chars.next();
            loop {
                match chars.next() {
                    None => return Err("missing closing '\"'".into()),
                    Some('"') => break,
                    Some('\\') => match chars.next() {
                        Some(e) => word.push(e),
                        None => return Err("bad escape".into()),
                    },
                    Some(o) => word.push(o),
                }
            }
        } else {
            while let Some(o) = chars.next_if(|c| *c != ' ' && *c != '\t') {
                word.push(o);
            }
        }
        out.push(word);
    }
    Ok(out)
}

pub struct Server {
    stop: Option<oneshot::Sender<()>>,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl Server {
    fn spawn<F, Fut>(run: F) -> Self
    where
        F: FnOnce(oneshot::Receiver<()>, broadcast::Sender<()>) -> Fut,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let (stop_tx, stop_rx) = oneshot::channel();
        let (kill_tx, _) = broadcast::channel::<()>(1);
        let task = tokio::spawn(run(stop_rx, kill_tx));
        Self {
            stop: Some(stop_tx),
            task: Some(task),
        }
    }

    pub async fn stop(mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.task.take() {
            let _ = t.await;
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        if let Some(s) = self.stop.take() {
            let _ = s.send(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn arguments_are_split_like_mpd_does() {
        assert_eq!(
            split_args(r#"add "a b/c \"q\" \\ d.flac""#).unwrap(),
            vec!["add", r#"a b/c "q" \ d.flac"#]
        );
        assert_eq!(split_args("seekcur +5").unwrap(), vec!["seekcur", "+5"]);
        assert!(split_args(r#"add "open"#).is_err());
        assert_eq!(split_args("   ").unwrap(), Vec::<String>::new());
    }

    #[test]
    fn plchanges_names_what_changed_since_a_version() {
        let f = FakeMpd::new(demo_library());
        f.preload(4);
        let v = f.queue_version();
        let mut authed = true;
        f.execute("deleteid 2", &mut authed).unwrap();
        let text = f.execute(&format!("plchanges {v}"), &mut authed).unwrap();
        assert_eq!(text.matches("file: ").count(), 2, "{text}");
        assert!(text.contains("Pos: 1\n") && text.contains("Pos: 2\n"));
    }

    #[test]
    fn songs_end_and_the_queue_moves_on() {
        let f = FakeMpd::new(vec![FakeSong::new("a.flac", "A", "X", "Y", 1)]);
        f.preload(1);
        let mut authed = true;
        f.execute("play", &mut authed).unwrap();
        assert!(f.is_playing());
        f.lock().advance(true);
        assert!(!f.is_playing());
    }
}
