//! Writing tags into a file.

use std::fs::{File, OpenOptions};
use std::io::{Cursor, Seek as _, Write as _};
use std::path::{Path, PathBuf};

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::{Id3v2Tag, Id3v2Version};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, MergeTag, SplitTag, Tag, TagItem};
use serde::{Deserialize, Serialize};

use super::{files, id3};

const UNREADABLE: &str = "its tags have a field that cannot be read";
const UNSAVED: &str = "its layout cannot be rewritten";
const NO_ROOM: &str = "there is no room left for a copy of the file";
const FRAMES_LOST: &str = "rewriting it would lose other tag fields";
const SOUND_CHANGED: &str = "rewriting it would change the sound";
const NOT_BACK: &str = "the new value did not read back";
const TOO_SMALL: &str = "the rewritten file came out too small";
const TOO_LARGE: &str = "it is too large to rewrite safely";
/// A write holds the file about three times over in memory, on a server that may have little.
const LARGEST: u64 = 256 << 20;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum Field {
    Title,
    Artist,
    AlbumArtist,
    Album,
    Track,
    Disc,
    Year,
    Genre,
    MbTrack,
    MbAlbum,
    MbArtist,
}

impl Field {
    /// From the words of a suggested [`tonearm_proto::tidy::Change`].
    pub fn from_words(words: &str) -> Option<Self> {
        Some(match words {
            "Title" => Self::Title,
            "Artist" => Self::Artist,
            "Album artist" => Self::AlbumArtist,
            "Album" => Self::Album,
            "Track" => Self::Track,
            "Disc" => Self::Disc,
            "Year" => Self::Year,
            "Genre" => Self::Genre,
            "MusicBrainz track id" => Self::MbTrack,
            "MusicBrainz album id" => Self::MbAlbum,
            "MusicBrainz artist id" => Self::MbArtist,
            _ => return None,
        })
    }

    fn key(self) -> ItemKey {
        match self {
            Self::Title => ItemKey::TrackTitle,
            Self::Artist => ItemKey::TrackArtist,
            Self::AlbumArtist => ItemKey::AlbumArtist,
            Self::Album => ItemKey::AlbumTitle,
            Self::Track => ItemKey::TrackNumber,
            Self::Disc => ItemKey::DiscNumber,
            Self::Year => ItemKey::RecordingDate,
            Self::Genre => ItemKey::Genre,
            Self::MbTrack => ItemKey::MusicBrainzRecordingId,
            Self::MbAlbum => ItemKey::MusicBrainzReleaseId,
            Self::MbArtist => ItemKey::MusicBrainzReleaseArtistId,
        }
    }
}

pub type Values = Vec<(Field, Vec<String>)>;

fn values(tag: &Tag, fields: &[Field]) -> Values {
    fields
        .iter()
        .map(|f| (*f, tag.get_strings(f.key()).map(str::to_owned).collect()))
        .collect()
}

fn set(tag: &mut Tag, edits: &Values) {
    for (field, new) in edits {
        tag.remove_key(field.key());
        for v in new {
            tag.push_unchecked(TagItem::new(field.key(), ItemValue::Text(v.clone())));
        }
    }
}

/// Edits one format's tag through the generic form, keeping what that form cannot hold.
fn edit<T>(tag: T, edits: &Values, before: &mut Values) -> T
where
    T: SplitTag,
    T::Remainder: MergeTag<Merged = T>,
{
    let (rest, mut generic) = tag.split_tag();
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    *before = values(&generic, &fields);
    set(&mut generic, edits);
    rest.merge_tag(generic)
}

/// lofty reads the release id from ID3v2 but does not write it back from its generic form.
fn release_id(mut tag: Id3v2Tag, edits: &Values) -> Id3v2Tag {
    const NAME: &str = "MusicBrainz Album Id";
    if let Some((_, new)) = edits.iter().find(|e| e.0 == Field::MbAlbum) {
        let _ = tag.remove_user_text(NAME);
        if !new.is_empty() {
            tag.insert_user_text(NAME.into(), new.join("\0"));
        }
    }
    tag
}

fn io_words(e: std::io::Error) -> String {
    match e.kind() {
        std::io::ErrorKind::StorageFull | std::io::ErrorKind::QuotaExceeded => NO_ROOM.into(),
        _ => files::words(e),
    }
}

/// Lofty's errors in plain words; the system's own only when the system failed.
fn plain(e: impl std::error::Error + 'static, otherwise: &str) -> String {
    let mut at: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    while let Some(e) = at {
        if let Some(io) = e.downcast_ref::<std::io::Error>()
            && matches!(
                io.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::ReadOnlyFilesystem
            )
        {
            return files::READ_ONLY.into();
        }
        at = e.source();
    }
    let mut why = e.to_string();
    let mut under = e.source();
    while let Some(cause) = under {
        why.push_str(&format!(": {cause}"));
        under = cause.source();
    }
    tracing::info!("{otherwise}: {why}");
    otherwise.into()
}

#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
}

/// Lets a test make one step of [`write`] fail.
fn step(_name: &'static str) -> Result<(), String> {
    #[cfg(test)]
    if FAULT.get() == Some(_name) {
        return Err(format!("{_name} failed"));
    }
    Ok(())
}

fn id3_options(tag: Option<&Id3v2Tag>) -> WriteOptions {
    let mut o = WriteOptions::default();
    if tag.is_some_and(|t| t.original_version() == Id3v2Version::V3) {
        o.use_id3v23(true);
    }
    o
}

/// Applies `edits` to the file in memory and returns the values that were there.
fn rewrite(
    file: &mut Cursor<Vec<u8>>,
    kind: FileType,
    edits: &Values,
    save: bool,
) -> Result<Values, String> {
    let parse = ParseOptions::new()
        .read_properties(false)
        .max_junk_bytes(id3::junk_window(file.get_ref()));
    file.rewind().map_err(io_words)?;
    let mut before = Values::new();
    macro_rules! optional {
        ($ty:ty, $get:ident, $set:ident, $options:expr, $finish:expr) => {{
            let mut audio = <$ty>::read_from(file, parse).map_err(|e| plain(e, UNREADABLE))?;
            let mut options = $options(&audio);
            let tag = audio.$get().cloned().unwrap_or_default();
            audio.$set($finish(edit(tag, edits, &mut before), edits));
            if save {
                file.rewind().map_err(io_words)?;
                audio
                    .save_to(file, options.parse_options(parse))
                    .map_err(|e| plain(e, UNSAVED))?;
            }
        }};
    }
    macro_rules! always {
        ($ty:ty) => {{
            let mut audio = <$ty>::read_from(file, parse).map_err(|e| plain(e, UNREADABLE))?;
            let tag = std::mem::take(audio.vorbis_comments_mut());
            *audio.vorbis_comments_mut() = edit(tag, edits, &mut before);
            if save {
                file.rewind().map_err(io_words)?;
                audio
                    .save_to(file, WriteOptions::default())
                    .map_err(|e| plain(e, UNSAVED))?;
            }
        }};
    }
    match kind {
        FileType::Flac => optional!(
            lofty::flac::FlacFile,
            vorbis_comments,
            set_vorbis_comments,
            |_| WriteOptions::default(),
            |t, _| t
        ),
        FileType::Mpeg => optional!(
            lofty::mpeg::MpegFile,
            id3v2,
            set_id3v2,
            |a: &lofty::mpeg::MpegFile| id3_options(a.id3v2()),
            release_id
        ),
        FileType::Wav => optional!(
            lofty::iff::wav::WavFile,
            id3v2,
            set_id3v2,
            |a: &lofty::iff::wav::WavFile| id3_options(a.id3v2()),
            release_id
        ),
        FileType::Aiff => optional!(
            lofty::iff::aiff::AiffFile,
            id3v2,
            set_id3v2,
            |a: &lofty::iff::aiff::AiffFile| id3_options(a.id3v2()),
            release_id
        ),
        FileType::Mp4 => optional!(
            lofty::mp4::Mp4File,
            ilst,
            set_ilst,
            |_| WriteOptions::default(),
            |t, _| t
        ),
        FileType::Ape => optional!(
            lofty::ape::ApeFile,
            ape,
            set_ape,
            |_| WriteOptions::default(),
            |t, _| t
        ),
        FileType::WavPack => optional!(
            lofty::wavpack::WavPackFile,
            ape,
            set_ape,
            |_| WriteOptions::default(),
            |t, _| t
        ),
        FileType::Vorbis => always!(lofty::ogg::VorbisFile),
        FileType::Opus => always!(lofty::ogg::OpusFile),
        _ => return Err("this file type cannot be tagged".into()),
    }
    Ok(before)
}

fn kind_of(path: &Path) -> Result<FileType, String> {
    Probe::open(path)
        .map_err(|e| plain(e, UNREADABLE))?
        .guess_file_type()
        .map_err(io_words)?
        .file_type()
        .ok_or_else(|| "this file type cannot be tagged".into())
}

/// The file as lofty can read it.
fn readable(kind: FileType, bytes: Vec<u8>) -> Cursor<Vec<u8>> {
    let repaired = (kind == FileType::Mpeg)
        .then(|| id3::repaired(&bytes))
        .flatten();
    Cursor::new(repaired.unwrap_or(bytes))
}

/// The whole file, unless it is too large to hold in memory.
fn load(path: &Path) -> Result<Vec<u8>, String> {
    if std::fs::metadata(path).map_err(io_words)?.len() > LARGEST {
        return Err(TOO_LARGE.into());
    }
    std::fs::read(path).map_err(io_words)
}

/// Names the file in what is logged about it.
fn about(path: &Path) -> tracing::span::EnteredSpan {
    tracing::info_span!("tags", file = %path.display()).entered()
}

/// A private copy next to the file, removed when it is not kept.
struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

/// Writes `bytes` next to `path` and hands back what the disk then holds.
fn copy_beside(path: &Path, bytes: &[u8]) -> Result<(Copy, File, Vec<u8>), String> {
    let temp = files::temp_copy(path);
    let mut to = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(io_words)?;
    let guard = Copy(temp);
    to.write_all(bytes).map_err(io_words)?;
    step("copy")?;
    to.sync_all().map_err(io_words)?;
    let written = std::fs::read(&guard.0).map_err(io_words)?;
    Ok((guard, to, written))
}

fn nothing(fields: &[Field]) -> Values {
    fields.iter().map(|f| (*f, Vec::new())).collect()
}

pub fn read(path: &Path, fields: &[Field]) -> Result<Values, String> {
    let _span = about(path);
    let bytes = load(path)?;
    let kind = kind_of(path)?;
    rewrite(&mut readable(kind, bytes), kind, &nothing(fields), false)
}

/// Formats join and split several values in their own ways.
fn same_values(a: &Values, b: &Values) -> bool {
    let parts = |v: &[String]| -> Vec<String> {
        v.iter()
            .flat_map(|s| s.split(['/', '\0', ';']))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect()
    };
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(a, b)| a.0 == b.0 && parts(&a.1) == parts(&b.1))
}

/// Refuses a rewritten file that is not `original` with `edits` in it.
fn check(kind: FileType, original: &[u8], new: Vec<u8>, edits: &Values) -> Result<(), String> {
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    if kind == FileType::Mpeg {
        if !id3::same_sound(original, &new) {
            return Err(SOUND_CHANGED.into());
        }
        if !id3::keeps_frames(original, &new, &fields) {
            return Err(FRAMES_LOST.into());
        }
    } else if new.len() < original.len() / 2 {
        return Err(TOO_SMALL.into());
    }
    let mut again = Cursor::new(new);
    let now = rewrite(&mut again, kind, &nothing(&fields), false).map_err(|_| NOT_BACK)?;
    if !same_values(&now, edits) {
        return Err(NOT_BACK.into());
    }
    Ok(())
}

/// MPD re-reads a file only when its time in whole seconds changed.
fn mark_changed(file: &File, original: &std::fs::Metadata) {
    let seconds = |t: std::time::SystemTime| {
        t.duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_secs())
    };
    if let (Ok(was), Ok(now)) = (
        original.modified(),
        file.metadata().and_then(|m| m.modified()),
    ) && seconds(now) <= seconds(was)
    {
        let _ = file.set_modified(was + std::time::Duration::from_secs(1));
    }
}

pub fn write(path: &Path, edits: &Values) -> Result<(), String> {
    let _span = about(path);
    let original = load(path)?;
    let kind = kind_of(path)?;
    let mut work = readable(kind, original.clone());
    step("save")?;
    rewrite(&mut work, kind, edits, true)?;
    let new = work.into_inner();
    let (guard, file, written) = copy_beside(path, &new)?;
    if written != new {
        return Err(NOT_BACK.into());
    }
    drop(new);
    check(kind, &original, written, edits)?;
    let like = std::fs::metadata(path).map_err(io_words)?;
    mark_changed(&file, &like);
    drop(file);
    files::same_owner(&like, &guard.0);
    step("rename")?;
    std::fs::rename(&guard.0, path).map_err(io_words)
}

#[cfg(test)]
mod tests {
    use lofty::id3::v2::{Frame, FrameId};

    use super::*;

    fn flac() -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x80, 0, 0, 34]);
        v.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
        // 8 kHz, mono, 16 bits, no samples.
        v.extend([0x01, 0xF4, 0x00, 0xF0, 0, 0, 0, 0]);
        v.extend([0; 16]);
        v.extend([0xFF, 0xF8, 0xC4, 0x08]);
        v.extend([0; 64]);
        v
    }

    fn mp3() -> Vec<u8> {
        let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
        frame.resize(417, 0);
        frame.repeat(4)
    }

    fn dir(name: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("tidy-tags-{name}-{}", files::unique()));
        std::fs::create_dir_all(&d).expect("dir");
        d
    }

    fn round_trip(file: &str, bytes: Vec<u8>) {
        let d = dir("rt");
        let path = d.join(file);
        std::fs::write(&path, bytes).expect("write");
        let fields = [
            Field::Title,
            Field::Track,
            Field::Year,
            Field::AlbumArtist,
            Field::MbTrack,
            Field::MbAlbum,
        ];
        let one = |f: Field, v: &str| (f, vec![v.to_owned()]);
        let new: Values = vec![
            one(Field::Title, "Þögn"),
            one(Field::Track, "3"),
            one(Field::Year, "1999"),
            one(Field::AlbumArtist, "Band"),
            one(Field::MbTrack, "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"),
            one(Field::MbAlbum, "1f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"),
        ];
        let before = read(&path, &fields).expect("read");
        assert!(before.iter().all(|(_, v)| v.is_empty()), "{before:?}");
        let seconds = || {
            let t = std::fs::metadata(&path).and_then(|m| m.modified());
            t.expect("time")
                .duration_since(std::time::UNIX_EPOCH)
                .expect("epoch")
                .as_secs()
        };
        let was = seconds();
        write(&path, &new).expect("tags");
        assert!(seconds() > was, "MPD would not see the change");
        assert_eq!(read(&path, &fields).expect("again"), new);
        write(&path, &before).expect("back");
        assert_eq!(read(&path, &fields).expect("after"), before);
        assert_eq!(
            std::fs::read_dir(&d).expect("list").count(),
            1,
            "no leftovers"
        );
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn flac_tags_round_trip() {
        round_trip("a.flac", flac());
    }

    #[test]
    fn mp3_tags_round_trip() {
        round_trip("a.mp3", mp3());
    }

    /// An ID3v2.3 tag of the given frames, padded.
    fn tag(frames: &[(&str, Vec<u8>)]) -> Vec<u8> {
        let mut body = Vec::new();
        for (id, content) in frames {
            body.extend(id.as_bytes());
            body.extend(u32::try_from(content.len()).expect("size").to_be_bytes());
            body.extend([0, 0]);
            body.extend(content);
        }
        body.extend([0; 64]);
        let size = body.len();
        let mut out = b"ID3\x03\x00\x00".to_vec();
        out.extend([21, 14, 7, 0].map(|s| ((size >> s) & 0x7F) as u8));
        out.extend(body);
        out
    }

    fn latin(text: &str) -> Vec<u8> {
        [&[0], text.as_bytes()].concat()
    }

    /// UTF-16 as a writer that forgot the byte order mark leaves it.
    fn unmarked(text: &str) -> Vec<u8> {
        let units = text.encode_utf16().flat_map(u16::to_le_bytes);
        std::iter::once(1).chain(units).collect()
    }

    fn comment(text: &str) -> Vec<u8> {
        let mut c = b"\x01\x00\x00\x00\x00\x00".to_vec();
        c.extend(&unmarked(text)[1..]);
        c
    }

    fn private() -> Vec<u8> {
        b"example.owner\x00\x01\x02\x03".to_vec()
    }

    fn without_bom() -> Vec<u8> {
        let mut file = tag(&[
            ("TALB", unmarked("Café del Mar")),
            ("TPE1", unmarked("Sigur Rós")),
            ("TPE2", unmarked("Кино")),
            ("COMM", comment("a note")),
            ("PRIV", private()),
        ]);
        file.extend(mp3());
        file
    }

    fn stacked() -> Vec<u8> {
        let mut file = tag(&[
            ("TIT2", latin("First")),
            ("TPE1", latin("Band")),
            ("PRIV", private()),
        ]);
        file.extend(tag(&[
            ("TIT2", latin("Second")),
            ("TSSE", latin("an encoder")),
            ("TXXX", latin("MY RATING\x00five")),
        ]));
        file.extend(std::iter::repeat_n(0, 1500));
        file.extend(mp3());
        file
    }

    fn put(name: &str, bytes: &[u8]) -> (std::path::PathBuf, std::path::PathBuf) {
        let d = dir(name);
        let path = d.join("a.mp3");
        std::fs::write(&path, bytes).expect("write");
        (d, path)
    }

    fn one(field: Field, v: &str) -> (Field, Vec<String>) {
        (field, vec![v.to_owned()])
    }

    #[test]
    fn utf16_without_a_byte_order_mark_is_read_and_repaired() {
        let (d, path) = put("bom", &without_bom());
        let fields = [Field::Album, Field::Artist, Field::AlbumArtist];
        let before = read(&path, &fields).expect("read");
        let expected = vec![
            one(Field::Album, "Café del Mar"),
            one(Field::Artist, "Sigur Rós"),
            one(Field::AlbumArtist, "Кино"),
        ];
        assert_eq!(before, expected);
        write(&path, &vec![one(Field::Album, "Fixed")]).expect("tags");
        let now = std::fs::read(&path).expect("read");
        assert!(id3::repaired(&now).is_none(), "every string has its mark");
        assert!(id3::same_sound(&without_bom(), &now));
        assert!(id3::keeps_frames(&without_bom(), &now, &[Field::Album]));
        assert_eq!(read(&path, &fields).expect("again")[1..], expected[1..]);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn stacked_tags_become_one_where_the_first_wins() {
        let (d, path) = put("stack", &stacked());
        write(&path, &vec![one(Field::Album, "Record")]).expect("tags");
        let now = std::fs::read(&path).expect("read");
        assert!(id3::repaired(&now).is_none(), "one tag is left");
        assert!(id3::same_sound(&stacked(), &now));
        assert!(id3::keeps_frames(&stacked(), &now, &[Field::Album]));
        let fields = [Field::Title, Field::Artist, Field::Album];
        assert_eq!(
            read(&path, &fields).expect("read"),
            vec![
                one(Field::Title, "First"),
                one(Field::Artist, "Band"),
                one(Field::Album, "Record"),
            ]
        );
        let mut f = Cursor::new(now);
        let audio = lofty::mpeg::MpegFile::read_from(&mut f, ParseOptions::new()).expect("read");
        let tag = audio.id3v2().expect("tag");
        assert_eq!(tag.get_user_text("MY RATING"), Some("five"));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_failed_step_leaves_the_original_as_it_was() {
        for step in ["save", "copy", "rename"] {
            let (d, path) = put(step, &stacked());
            FAULT.set(Some(step));
            let done = write(&path, &vec![one(Field::Album, "Record")]);
            FAULT.set(None);
            assert_eq!(done, Err(format!("{step} failed")));
            assert_eq!(std::fs::read(&path).expect("read"), stacked(), "{step}");
            assert_eq!(std::fs::read_dir(&d).expect("list").count(), 1, "{step}");
            let _ = std::fs::remove_dir_all(d);
        }
    }

    #[test]
    fn a_rewrite_that_lost_something_is_refused() {
        let old = stacked();
        let edits = vec![one(Field::Album, "Record")];
        let mut no_private = tag(&[("TALB", latin("Record"))]);
        no_private.extend(mp3());
        assert_eq!(
            check(FileType::Mpeg, &old, no_private.clone(), &edits),
            Err(FRAMES_LOST.into())
        );
        let mut cut = old.clone();
        cut.truncate(old.len() - 100);
        assert_eq!(
            check(FileType::Mpeg, &old, cut, &edits),
            Err(SOUND_CHANGED.into())
        );
        assert_eq!(
            check(
                FileType::Mpeg,
                &no_private,
                no_private.clone(),
                &[one(Field::Album, "Other")].to_vec()
            ),
            Err(NOT_BACK.into())
        );
    }

    #[test]
    fn a_tag_that_cannot_be_read_is_skipped_in_plain_words() {
        let mut file = tag(&[("TALB", vec![1, 0x4E, 0x2D, 0x65, 0x87])]);
        file.extend(mp3());
        let (d, path) = put("order", &file);
        let done = write(&path, &vec![one(Field::Title, "X")]);
        assert_eq!(done, Err(UNREADABLE.into()));
        assert_eq!(std::fs::read(&path).expect("read"), file);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_file_too_large_to_hold_is_left_alone() {
        let (d, path) = put("large", &mp3());
        let file = OpenOptions::new().write(true).open(&path).expect("open");
        file.set_len(LARGEST + 1).expect("grow");
        let done = write(&path, &vec![one(Field::Title, "X")]);
        assert_eq!(done, Err(TOO_LARGE.into()));
        assert_eq!(read(&path, &[Field::Title]), Err(TOO_LARGE.into()));
        assert_eq!(file.metadata().expect("size").len(), LARGEST + 1);
        assert_eq!(std::fs::read_dir(&d).expect("list").count(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn every_field_reads_back() {
        let (d, path) = put("all", &mp3());
        let all: Values = vec![
            one(Field::Title, "T"),
            one(Field::Artist, "A"),
            one(Field::AlbumArtist, "AA"),
            one(Field::Album, "L"),
            one(Field::Track, "3"),
            one(Field::Disc, "2"),
            one(Field::Year, "1999"),
            one(Field::Genre, "Folk"),
            one(Field::MbTrack, "0f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"),
            one(Field::MbAlbum, "1f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"),
            one(Field::MbArtist, "2f5a2f3c-1b2a-4c3d-9e8f-0123456789ab"),
        ];
        write(&path, &all).expect("tags");
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn frames_the_edit_does_not_name_are_kept() {
        let d = dir("keep");
        let path = d.join("a.mp3");
        std::fs::write(&path, mp3()).expect("write");
        let mut tag = Id3v2Tag::new();
        tag.insert_user_text("MY RATING".into(), "five".into());
        use lofty::tag::TagExt as _;
        tag.save_to_path(&path, WriteOptions::default())
            .expect("seed");
        write(&path, &vec![(Field::Title, vec!["X".into()])]).expect("tags");
        let mut f = File::open(&path).expect("open");
        let audio = lofty::mpeg::MpegFile::read_from(&mut f, ParseOptions::new()).expect("read");
        let kept = audio.id3v2().expect("tag").get_user_text("MY RATING");
        assert_eq!(kept, Some("five"));
        let id = FrameId::new("TIT2").expect("id");
        assert!(matches!(
            audio.id3v2().expect("tag").get(&id),
            Some(Frame::Text(_))
        ));
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn a_file_that_is_not_music_is_left_alone() {
        let d = dir("bad");
        let path = d.join("a.flac");
        std::fs::write(&path, b"not audio at all").expect("write");
        assert!(write(&path, &vec![(Field::Title, vec!["X".into()])]).is_err());
        assert_eq!(std::fs::read(&path).expect("read"), b"not audio at all");
        assert_eq!(std::fs::read_dir(&d).expect("list").count(), 1);
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn clearing_a_tag_removes_it_and_the_old_value_writes_it_back() {
        let path = dir("clear").join("a.flac");
        std::fs::write(&path, flac()).expect("write");
        let genre = |v: &[&str]| -> Values {
            vec![(Field::Genre, v.iter().map(|s| (*s).to_owned()).collect())]
        };
        write(&path, &genre(&["Folk"])).expect("set");
        let before = read(&path, &[Field::Genre]).expect("read");
        assert_eq!(before, genre(&["Folk"]));
        write(&path, &genre(&[])).expect("clear");
        assert_eq!(read(&path, &[Field::Genre]).expect("read"), genre(&[]));
        write(&path, &before).expect("undo");
        assert_eq!(
            read(&path, &[Field::Genre]).expect("read"),
            genre(&["Folk"])
        );
    }
}
