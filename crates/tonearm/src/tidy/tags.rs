//! Writing tags into a file.

use std::fs::{File, OpenOptions};
use std::io::Seek as _;
use std::path::Path;

use lofty::config::{ParseOptions, WriteOptions};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::{Id3v2Tag, Id3v2Version};
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, MergeTag, SplitTag, Tag, TagItem};
use serde::{Deserialize, Serialize};

use super::files;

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

fn fail(e: impl std::fmt::Display) -> String {
    format!("the tags cannot be written: {e}")
}

fn id3_options(tag: Option<&Id3v2Tag>) -> WriteOptions {
    let mut o = WriteOptions::default();
    if tag.is_some_and(|t| t.original_version() == Id3v2Version::V3) {
        o.use_id3v23(true);
    }
    o
}

/// Applies `edits` to the open file and returns the values that were there.
fn rewrite(file: &mut File, kind: FileType, edits: &Values, save: bool) -> Result<Values, String> {
    let parse = ParseOptions::new().read_properties(false);
    let mut before = Values::new();
    macro_rules! optional {
        ($ty:ty, $get:ident, $set:ident, $options:expr, $finish:expr) => {{
            let mut audio = <$ty>::read_from(file, parse).map_err(fail)?;
            let options = $options(&audio);
            let tag = audio.$get().cloned().unwrap_or_default();
            audio.$set($finish(edit(tag, edits, &mut before), edits));
            if save {
                file.rewind().map_err(fail)?;
                audio.save_to(file, options).map_err(fail)?;
            }
        }};
    }
    macro_rules! always {
        ($ty:ty) => {{
            let mut audio = <$ty>::read_from(file, parse).map_err(fail)?;
            let tag = std::mem::take(audio.vorbis_comments_mut());
            *audio.vorbis_comments_mut() = edit(tag, edits, &mut before);
            if save {
                file.rewind().map_err(fail)?;
                audio.save_to(file, WriteOptions::default()).map_err(fail)?;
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
        .and_then(|p| p.guess_file_type().map_err(Into::into))
        .map_err(fail)?
        .file_type()
        .ok_or_else(|| "this file type cannot be tagged".into())
}

/// A private copy of `path` next to it, removed when it is not kept.
struct Copy(std::path::PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn copy_of(path: &Path) -> Result<(Copy, File), String> {
    let temp = files::temp_beside(path);
    let mut from = File::open(path).map_err(files::words)?;
    let mut to = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&temp)
        .map_err(files::words)?;
    let guard = Copy(temp);
    std::io::copy(&mut from, &mut to).map_err(files::words)?;
    to.rewind().map_err(files::words)?;
    Ok((guard, to))
}

pub fn read(path: &Path, fields: &[Field]) -> Result<Values, String> {
    let kind = kind_of(path)?;
    let mut file = File::open(path).map_err(files::words)?;
    let nothing: Values = fields.iter().map(|f| (*f, Vec::new())).collect();
    rewrite(&mut file, kind, &nothing, false)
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
    let kind = kind_of(path)?;
    let (guard, mut file) = copy_of(path)?;
    rewrite(&mut file, kind, edits, true)?;
    file.sync_all().map_err(files::words)?;
    file.rewind().map_err(files::words)?;
    let length = file.metadata().map_err(files::words)?.len();
    let original = std::fs::metadata(path).map_err(files::words)?;
    if length < original.len() / 2 {
        return Err("the rewritten file came out too small; the original is kept".into());
    }
    mark_changed(&file, &original);
    drop(file);
    files::same_owner(&original, &guard.0);
    std::fs::rename(&guard.0, path).map_err(files::words)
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
