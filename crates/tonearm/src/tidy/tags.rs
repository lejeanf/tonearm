use std::borrow::Cow;
use std::fs::{File, OpenOptions};
use std::hash::{Hash as _, Hasher as _};
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};

use lofty::config::{ParseOptions, ParsingMode, WriteOptions};
use lofty::file::{AudioFile, FileType};
use lofty::id3::v2::{Frame, FrameId, Id3v2Tag, Id3v2Version, TextInformationFrame};
use lofty::io::{FileLike, Length, Truncate};
use lofty::ogg::OggPictureStorage as _;
use lofty::ogg::tag::VorbisComments;
use lofty::probe::Probe;
use lofty::tag::{ItemKey, ItemValue, MergeTag, SplitTag, TagItem, TagType};
use serde::{Deserialize, Serialize};

use super::{atoms, behind, files, id3, sound};
use crate::fileerror::FileError;
use crate::fsutil::{PIECE, Pace, copy_paced, forget, must_be_off};

const STREAMED: u64 = 4 << 30;
const BUFFERED: u64 = 64 << 20;
const READ_AHEAD: usize = 2 << 20;
const PICTURE: &str = "a picture";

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

    pub(super) fn atoms(self) -> &'static [&'static [u8]] {
        match self {
            Self::Title => &[b"\xA9nam"],
            Self::Artist => &[b"\xA9ART"],
            Self::AlbumArtist => &[b"aART"],
            Self::Album => &[b"\xA9alb"],
            Self::Track => &[b"trkn"],
            Self::Disc => &[b"disk"],
            Self::Year => &[b"\xA9day"],
            Self::Genre => &[b"\xA9gen", b"gnre"],
            Self::MbTrack | Self::MbAlbum | Self::MbArtist => &[b"----"],
        }
    }

    fn total(self) -> Option<ItemKey> {
        match self {
            Self::Track => Some(ItemKey::TrackTotal),
            Self::Disc => Some(ItemKey::DiscTotal),
            _ => None,
        }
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

fn print(item: &impl std::fmt::Debug) -> u64 {
    struct Feed(std::collections::hash_map::DefaultHasher);
    impl std::fmt::Write for Feed {
        fn write_str(&mut self, s: &str) -> std::fmt::Result {
            s.hash(&mut self.0);
            Ok(())
        }
    }
    let mut feed = Feed(std::collections::hash_map::DefaultHasher::new());
    let _ = std::fmt::write(&mut feed, format_args!("{item:?}"));
    feed.0.finish()
}

type Print = (u64, String);

trait Format: SplitTag + Default + Clone {
    const TYPE: TagType;
    const TOTAL_IN_NUMBER: bool = false;

    fn prints(&self) -> Vec<Print>;

    fn finish(self, _edits: &Values) -> Self {
        self
    }

    fn edited(&self, _edits: &Values) -> Option<Self> {
        None
    }

    fn odd_number(&self, _field: Field) -> Option<(String, Option<String>)> {
        None
    }

    fn options(&self) -> WriteOptions {
        WriteOptions::default()
    }
}

fn number_frame(field: Field) -> Option<FrameId<'static>> {
    match field {
        Field::Track => Some(FrameId::Valid(Cow::Borrowed("TRCK"))),
        Field::Disc => Some(FrameId::Valid(Cow::Borrowed("TPOS"))),
        _ => None,
    }
}

fn bracketed(genre: &str) -> Option<String> {
    let number = genre.strip_prefix('(')?.strip_suffix(')')?;
    number.parse::<u8>().ok().map(|n| n.to_string())
}

fn stands_in(name: &str, field: Field) -> bool {
    match field {
        Field::Track => name.eq_ignore_ascii_case("TRACK"),
        Field::Disc => name.eq_ignore_ascii_case("DISC"),
        _ => false,
    }
}

impl Format for Id3v2Tag {
    const TYPE: TagType = TagType::Id3v2;
    const TOTAL_IN_NUMBER: bool = true;

    fn prints(&self) -> Vec<Print> {
        self.into_iter()
            .map(|f| (print(f), f.id_str().to_owned()))
            .collect()
    }

    fn finish(mut self, edits: &Values) -> Self {
        const NAME: &str = "MusicBrainz Album Id";
        if let Some((_, new)) = edits.iter().find(|e| e.0 == Field::MbAlbum) {
            let _ = self.remove_user_text(NAME);
            if !new.is_empty() {
                self.insert_user_text(NAME.into(), new.join("\0"));
            }
        }
        if let Some((_, genres)) = edits.iter().find(|e| e.0 == Field::Genre)
            && genres.len() > 1
            && self.original_version() == Id3v2Version::V3
        {
            self.insert(lofty::id3::v2::Frame::Text(
                lofty::id3::v2::TextInformationFrame::new(
                    lofty::id3::v2::FrameId::Valid(std::borrow::Cow::Borrowed("TCON")),
                    lofty::TextEncoding::UTF8,
                    genres.join("/"),
                ),
            ));
        }
        let genre = FrameId::Valid(Cow::Borrowed("TCON"));
        if self.original_version() == Id3v2Version::V2
            && let Some(number) = self.get_text(&genre).and_then(bracketed)
        {
            self.insert(Frame::Text(TextInformationFrame::new(
                genre,
                lofty::TextEncoding::Latin1,
                number,
            )));
        }
        self
    }

    fn edited(&self, edits: &Values) -> Option<Self> {
        let holds = |frame: &Frame<'static>| {
            let mut alone = Self::default();
            alone.insert(frame.clone());
            let (_, generic) = alone.split_tag();
            edits.iter().any(|(field, _)| {
                generic.items().any(|i| {
                    i.key() == field.key() || field.total().is_some_and(|total| i.key() == total)
                })
            })
        };
        let (mut kept, mut named) = (self.clone(), self.clone());
        kept.retain(|f| !holds(f));
        named.retain(|f| holds(f));
        let (rest, mut generic) = named.split_tag();
        for (field, new) in edits {
            generic.remove_key(field.key());
            if let Some(total) = field.total().filter(|_| new.is_empty()) {
                generic.remove_key(total);
            }
            for v in new {
                generic.push_unchecked(TagItem::new(field.key(), ItemValue::Text(v.clone())));
            }
        }
        for frame in rest.merge_tag(generic) {
            kept.insert(frame);
        }
        for (field, new) in edits {
            let (Some(id), [new]) = (number_frame(*field), new.as_slice()) else {
                continue;
            };
            let total = self
                .get_text(&id)
                .and_then(|t| Some(t.split_once('/')?.1))
                .filter(|total| total.trim().parse::<u32>().is_ok());
            let text = match total {
                Some(total) => format!("{new}/{total}"),
                None => new.clone(),
            };
            kept.insert(Frame::Text(TextInformationFrame::new(
                id,
                lofty::TextEncoding::UTF8,
                text,
            )));
        }
        Some(kept.finish(edits))
    }

    fn odd_number(&self, field: Field) -> Option<(String, Option<String>)> {
        let text = self.get_text(&number_frame(field)?)?;
        let (number, total) = text.split_once('/').unwrap_or((text, ""));
        let total = total.trim().parse::<u32>().ok();
        let number = number.trim().to_owned();
        (!number.is_empty()).then(|| (number, total.map(|t| t.to_string())))
    }

    fn options(&self) -> WriteOptions {
        let mut o = WriteOptions::default();
        if self.original_version() == Id3v2Version::V3 {
            o.use_id3v23(true);
        }
        o
    }
}

impl Format for VorbisComments {
    const TYPE: TagType = TagType::VorbisComments;

    fn prints(&self) -> Vec<Print> {
        let pictures = self
            .pictures()
            .iter()
            .map(|p| (print(&p.0), PICTURE.to_owned()));
        self.items()
            .filter(|i| !i.1.is_empty())
            .map(|i| (print(&i), i.0.to_owned()))
            .chain(pictures)
            .collect()
    }

    fn odd_number(&self, field: Field) -> Option<(String, Option<String>)> {
        let text = self.items().find(|(k, _)| stands_in(k, field))?.1;
        let (number, total) = text.split_once('/').unwrap_or((text, ""));
        let total = total.trim().parse::<u32>().ok();
        let number = number.trim().to_owned();
        (!number.is_empty()).then(|| (number, total.map(|t| t.to_string())))
    }

    fn edited(&self, edits: &Values) -> Option<Self> {
        let mut tag = self.clone();
        for (field, new) in edits {
            let key = field.key().map_key(TagType::VorbisComments)?;
            let named = |k: &str| {
                ItemKey::from_key(TagType::VorbisComments, &k.to_ascii_uppercase())
                    == Some(field.key())
            };
            let spelled: Vec<String> = tag
                .items()
                .filter(|(k, _)| k.eq_ignore_ascii_case(key) || named(k) || stands_in(k, *field))
                .map(|(k, _)| k.to_owned())
                .collect();
            let total = field.total().filter(|_| !new.is_empty()).and_then(|total| {
                let known = tag.items().any(|(k, _)| {
                    ItemKey::from_key(TagType::VorbisComments, &k.to_ascii_uppercase())
                        == Some(total)
                });
                let said = tag
                    .items()
                    .filter(|(k, _)| k.eq_ignore_ascii_case(key) || stands_in(k, *field))
                    .find_map(|(_, v)| v.split_once('/')?.1.parse::<u32>().ok())?;
                (!known).then_some((total.map_key(TagType::VorbisComments)?, said))
            });
            for old in spelled {
                let _ = tag.remove(&old).count();
            }
            if let Some((total, said)) = total {
                tag.push(total.to_owned(), said.to_string());
            }
            for value in new {
                tag.push(key.to_owned(), value.clone());
            }
        }
        Some(tag)
    }
}

impl Format for lofty::mp4::Ilst {
    const TYPE: TagType = TagType::Mp4Ilst;

    fn prints(&self) -> Vec<Print> {
        self.into_iter()
            .map(|a| {
                let name = match a.ident() {
                    lofty::mp4::AtomIdent::Fourcc(code) => {
                        code.iter().map(|&c| char::from(c)).collect()
                    }
                    lofty::mp4::AtomIdent::Freeform { name, .. } => name.to_string(),
                };
                (print(a), name)
            })
            .collect()
    }
}

impl Format for lofty::ape::ApeTag {
    const TYPE: TagType = TagType::Ape;
    const TOTAL_IN_NUMBER: bool = true;

    fn prints(&self) -> Vec<Print> {
        self.into_iter()
            .map(|i| (print(i), i.key().to_owned()))
            .collect()
    }
}

trait Kind: AudioFile {
    type Tag: Format;
    fn tag(&self) -> Option<&Self::Tag>;
    fn put(&mut self, tag: Self::Tag);

    fn loose(&self) -> Vec<Print> {
        Vec::new()
    }
}

impl Kind for lofty::flac::FlacFile {
    type Tag = VorbisComments;

    fn tag(&self) -> Option<&VorbisComments> {
        self.vorbis_comments()
    }

    fn put(&mut self, tag: VorbisComments) {
        self.set_vorbis_comments(tag);
    }

    fn loose(&self) -> Vec<Print> {
        self.pictures()
            .iter()
            .map(|p| (print(&p.0), PICTURE.to_owned()))
            .collect()
    }
}

struct Behind<'a> {
    file: &'a mut File,
    lead: u64,
    pace: Pace,
}

impl<'a> Behind<'a> {
    fn new(file: &'a mut File, lead: u64) -> Self {
        Self {
            file,
            lead,
            pace: Pace::default(),
        }
    }
}

impl Read for Behind<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.file.read(buf)
    }
}

impl Write for Behind<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        for piece in buf.chunks(PIECE) {
            self.file.write_all(piece)?;
            self.pace.wrote(self.file, piece.len())?;
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.file.flush()
    }
}

impl Seek for Behind<'_> {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        let to = match to {
            SeekFrom::Start(at) => SeekFrom::Start(at + self.lead),
            other => other,
        };
        let at = self.file.seek(to)?;
        match at.checked_sub(self.lead) {
            Some(at) => Ok(at),
            None => {
                self.file.seek(SeekFrom::Start(self.lead))?;
                Ok(0)
            }
        }
    }
}

impl Truncate for Behind<'_> {
    fn truncate(&mut self, len: u64) -> std::io::Result<()> {
        self.file.set_len(len + self.lead)
    }
}

impl Length for Behind<'_> {
    fn len(&self) -> std::io::Result<u64> {
        Ok(self.file.metadata()?.len().saturating_sub(self.lead))
    }
}

macro_rules! kind {
    ($file:ty, $tag:ty, $get:ident, $set:ident) => {
        impl Kind for $file {
            type Tag = $tag;

            fn tag(&self) -> Option<&$tag> {
                self.$get()
            }

            fn put(&mut self, tag: $tag) {
                self.$set(tag);
            }
        }
    };
    ($file:ty) => {
        impl Kind for $file {
            type Tag = VorbisComments;

            fn tag(&self) -> Option<&VorbisComments> {
                Some(self.vorbis_comments())
            }

            fn put(&mut self, tag: VorbisComments) {
                *self.vorbis_comments_mut() = tag;
            }
        }
    };
}

kind!(lofty::mpeg::MpegFile, Id3v2Tag, id3v2, set_id3v2);
kind!(lofty::iff::wav::WavFile, Id3v2Tag, id3v2, set_id3v2);
kind!(lofty::iff::aiff::AiffFile, Id3v2Tag, id3v2, set_id3v2);
kind!(lofty::mp4::Mp4File, lofty::mp4::Ilst, ilst, set_ilst);
kind!(lofty::ape::ApeFile, lofty::ape::ApeTag, ape, set_ape);
kind!(
    lofty::wavpack::WavPackFile,
    lofty::ape::ApeTag,
    ape,
    set_ape
);
kind!(lofty::ogg::VorbisFile);
kind!(lofty::ogg::OpusFile);

#[derive(Debug)]
struct Seen {
    values: Values,
    others: Vec<Print>,
}

impl Seen {
    fn pictures(&self) -> usize {
        self.others.iter().filter(|o| o.1 == PICTURE).count()
    }

    fn lost(&self, before: &Seen, fields: &[Field]) -> Option<String> {
        let mut left: Vec<u64> = self.others.iter().map(|o| o.0).collect();
        before
            .others
            .iter()
            .filter(|o| !id3::replaced(o.1.as_bytes(), fields))
            .filter(|o| !fields.iter().any(|f| stands_in(&o.1, *f)))
            .find(|o| {
                left.iter()
                    .position(|l| *l == o.0)
                    .map(|at| left.swap_remove(at))
                    .is_none()
            })
            .map(|o| o.1.clone())
    }
}

fn plain(e: impl std::error::Error + 'static, otherwise: FileError) -> FileError {
    let mut at: Option<&(dyn std::error::Error + 'static)> = Some(&e);
    let mut why = String::new();
    while let Some(e) = at {
        if let Some(io) = e.downcast_ref::<std::io::Error>()
            && !matches!(
                io.kind(),
                std::io::ErrorKind::UnexpectedEof
                    | std::io::ErrorKind::InvalidData
                    | std::io::ErrorKind::InvalidInput
                    | std::io::ErrorKind::Other
            )
        {
            return FileError::from(std::io::Error::from(io.kind()));
        }
        why.push_str(&format!("{e}: "));
        at = e.source();
    }
    tracing::info!("{otherwise}: {}", why.trim_end_matches(": "));
    otherwise
}

fn pass<A, F>(
    file: &mut F,
    parse: ParseOptions,
    fields: &[Field],
    edits: Option<&Values>,
) -> Result<Seen, FileError>
where
    A: Kind,
    F: FileLike,
    <A::Tag as SplitTag>::Remainder: MergeTag<Merged = A::Tag> + Deref<Target = A::Tag>,
{
    let mut audio = A::read_from(file, parse).map_err(|e| plain(e, FileError::Unreadable))?;
    let original = audio.tag().cloned().unwrap_or_default();
    let (rest, mut generic) = original.clone().split_tag();
    let mut keys: Vec<ItemKey> = fields.iter().map(|f| f.key()).collect();
    let cleared: Vec<ItemKey> = edits
        .into_iter()
        .flatten()
        .filter(|e| A::Tag::TOTAL_IN_NUMBER && e.1.is_empty())
        .filter_map(|e| e.0.total())
        .collect();
    keys.extend(&cleared);
    let mut others = rest.prints();
    others.extend(audio.loose());
    let mut totals: Vec<(ItemKey, u32)> = Vec::new();
    others.extend(
        generic
            .items()
            .filter(|i| !keys.contains(&i.key()))
            .filter(|i| i.value().text().is_none_or(|t| !t.is_empty()))
            .filter(|i| {
                let total = fields.iter().any(|f| f.total() == Some(i.key()));
                !total
                    || i.value()
                        .text()
                        .and_then(|t| t.trim().parse::<u32>().ok())
                        .is_some_and(|n| {
                            let said = (i.key(), n);
                            let new = !totals.contains(&said);
                            totals.push(said);
                            new
                        })
            })
            .map(|i| {
                let name = i.key().map_key(A::Tag::TYPE);
                (
                    print(i),
                    name.map_or_else(|| format!("{:?}", i.key()), str::to_owned),
                )
            }),
    );
    others.extend(
        generic
            .pictures()
            .iter()
            .map(|p| (print(p), PICTURE.to_owned())),
    );
    let seen = Seen {
        values: fields
            .iter()
            .map(|f| {
                let mut said: Vec<String> =
                    generic.get_strings(f.key()).map(str::to_owned).collect();
                if said.is_empty()
                    && let Some((number, total)) = original.odd_number(*f)
                {
                    said.push(number);
                    if let (Some(key), Some(total)) = (f.total(), total)
                        && !cleared.contains(&key)
                    {
                        let item = TagItem::new(key, ItemValue::Text(total));
                        let name = key.map_key(A::Tag::TYPE).unwrap_or_default();
                        others.push((print(&item), name.to_owned()));
                    }
                }
                (*f, said)
            })
            .collect(),
        others,
    };
    let Some(edits) = edits else {
        return Ok(seen);
    };
    let tag = original.edited(edits).unwrap_or_else(|| {
        for key in &cleared {
            generic.remove_key(*key);
        }
        for (field, new) in edits {
            generic.remove_key(field.key());
            for v in new {
                generic.push_unchecked(TagItem::new(field.key(), ItemValue::Text(v.clone())));
            }
        }
        rest.merge_tag(generic).finish(edits)
    });
    let mut options = tag.options().lossy_text_encoding(false);
    audio.put(tag);
    file.rewind().map_err(FileError::from)?;
    audio
        .save_to(file, options.parse_options(parse))
        .map_err(|e| plain(e, FileError::Unsaved))?;
    Ok(seen)
}

fn commented(kind: FileType) -> bool {
    matches!(kind, FileType::Flac | FileType::Vorbis | FileType::Opus)
}

fn saved(
    kind: FileType,
    copy: &mut File,
    lead: u64,
    junk: bool,
    fields: &[Field],
    edits: &Values,
) -> Result<Seen, FileError> {
    if !commented(kind) {
        return pass_any(
            kind,
            &mut Behind::new(copy, lead),
            junk,
            fields,
            Some(edits),
        );
    }
    let seen = pass_in(
        kind,
        &mut Behind::new(copy, lead),
        junk,
        fields,
        None,
        ParsingMode::Strict,
    )?;
    let covers = match kind {
        FileType::Flac => sound::hide_covers(copy, lead)?,
        _ => None,
    };
    pass_any(
        kind,
        &mut Behind::new(copy, lead),
        junk,
        fields,
        Some(edits),
    )?;
    if let Some(hidden) = covers {
        sound::show_covers(copy, lead, hidden)?;
    }
    Ok(seen)
}

fn pass_any<F: FileLike>(
    kind: FileType,
    file: &mut F,
    junk: bool,
    fields: &[Field],
    edits: Option<&Values>,
) -> Result<Seen, FileError> {
    let mode = match edits.is_some() && kind != FileType::Mpeg {
        true => ParsingMode::Strict,
        false => ParsingMode::BestAttempt,
    };
    pass_in(kind, file, junk, fields, edits, mode)
}

fn pass_in<F: FileLike>(
    kind: FileType,
    file: &mut F,
    junk: bool,
    fields: &[Field],
    edits: Option<&Values>,
    mode: ParsingMode,
) -> Result<Seen, FileError> {
    let as_spelled = edits.is_some() && commented(kind);
    let parse = ParseOptions::new()
        .read_properties(false)
        .implicit_conversions(!as_spelled)
        .parsing_mode(mode)
        .max_junk_bytes(if junk {
            id3::JUNK_WINDOW
        } else {
            ParseOptions::DEFAULT_MAX_JUNK_BYTES
        });
    file.rewind().map_err(FileError::from)?;
    match kind {
        FileType::Flac => pass::<lofty::flac::FlacFile, F>(file, parse, fields, edits),
        FileType::Mpeg => pass::<lofty::mpeg::MpegFile, F>(file, parse, fields, edits),
        FileType::Wav => pass::<lofty::iff::wav::WavFile, F>(file, parse, fields, edits),
        FileType::Aiff => pass::<lofty::iff::aiff::AiffFile, F>(file, parse, fields, edits),
        FileType::Mp4 => pass::<lofty::mp4::Mp4File, F>(file, parse, fields, edits),
        FileType::Ape => pass::<lofty::ape::ApeFile, F>(file, parse, fields, edits),
        FileType::WavPack => pass::<lofty::wavpack::WavPackFile, F>(file, parse, fields, edits),
        FileType::Vorbis => pass::<lofty::ogg::VorbisFile, F>(file, parse, fields, edits),
        FileType::Opus => pass::<lofty::ogg::OpusFile, F>(file, parse, fields, edits),
        _ => Err(FileError::Unsupported),
    }
}

#[cfg(test)]
thread_local! {
    static FAULT: std::cell::Cell<Option<&'static str>> = const { std::cell::Cell::new(None) };
    static MEANWHILE: std::cell::Cell<Option<fn(&Path)>> = const { std::cell::Cell::new(None) };
}

fn step(_name: &'static str) -> Result<(), FileError> {
    #[cfg(test)]
    if FAULT.get() == Some(_name) {
        return Err(FileError::Other(format!("{_name} failed")));
    }
    Ok(())
}

struct Source {
    file: File,
    kind: FileType,
    like: std::fs::Metadata,
    head: Option<id3::Head>,
    chunk: Option<(u64, id3::Head)>,
    lead: u64,
}

fn strict(kind: FileType) -> bool {
    kind != FileType::Mpeg
}

struct Tagged<'a> {
    kind: FileType,
    lead: u64,
    head: Option<&'a id3::Head>,
    chunk: Option<&'a id3::Head>,
}

fn look<F: FileLike>(
    kind: FileType,
    file: &mut F,
    junk: bool,
    fields: &[Field],
    forgiving: bool,
) -> Result<Seen, FileError> {
    match pass_any(kind, file, junk, fields, None) {
        Err(FileError::Unreadable) if forgiving => {
            pass_in(kind, file, junk, fields, None, ParsingMode::Relaxed)
        }
        seen => seen,
    }
}

fn through(
    file: &mut File,
    tagged: &Tagged<'_>,
    strict: bool,
    fields: &[Field],
    forgiving: bool,
) -> Result<Seen, FileError> {
    let junk = tagged.head.is_some();
    if let Some(head) = tagged.head
        && let Some(mut bytes) = id3::repaired(head, strict)
    {
        let tag = bytes.len();
        bytes.resize(tag + READ_AHEAD, 0);
        let got = sound::read_at(file, head.bytes.len() as u64, &mut bytes[tag..])?;
        bytes.truncate(tag + got);
        return look(
            tagged.kind,
            &mut Cursor::new(bytes),
            junk,
            fields,
            forgiving,
        );
    }
    if let Some(mended) = tagged.chunk.and_then(|c| id3::repaired(c, strict)) {
        let alone = id3::before_sound(&mended);
        return look(
            FileType::Mpeg,
            &mut Cursor::new(alone),
            false,
            fields,
            forgiving,
        );
    }
    if tagged.kind == FileType::Mp4
        && forgiving
        && let Some(beside) = sound::mp4_tags_beside(file)?
    {
        return look(tagged.kind, &mut Cursor::new(beside), junk, fields, true);
    }
    let mut behind = Behind::new(file, tagged.lead);
    look(tagged.kind, &mut behind, junk, fields, forgiving)
}

fn open(path: &Path) -> Result<Source, FileError> {
    open_as(path, FileType::from_path(path))
}

fn open_as(path: &Path, named: Option<FileType>) -> Result<Source, FileError> {
    let mut file = File::open(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => FileError::NoAccess,
        _ => e.into(),
    })?;
    let like = file.metadata()?;
    let head = id3::head(&mut file).map_err(|e| match e.kind() {
        std::io::ErrorKind::Other => FileError::TooLarge,
        _ => e.into(),
    })?;
    let lead = sound::flac_after(&mut file, head.as_ref().map_or(0, |h| h.bytes.len() as u64))?;
    file.rewind()?;
    let told = match lead {
        Some(_) => Some(FileType::Flac),
        None => Probe::new(std::io::BufReader::new(&mut file))
            .guess_file_type()?
            .file_type(),
    };
    let told = match &head {
        Some(head) if named == Some(FileType::Mpeg) && id3::sound_follows(&mut file, head)? => {
            named
        }
        _ => told,
    };
    let kind = told.or(named).ok_or(FileError::Unsupported)?;
    if told.is_none() && kind != FileType::Mpeg {
        return Err(FileError::Unsupported);
    }
    if kind == FileType::Mpeg && (told.is_none() || named.is_some_and(|n| n != kind)) {
        let mut start = [0; 3];
        let got = sound::read_at(&mut file, 0, &mut start)?;
        let mpeg = matches!(start[..got], [b'I', b'D', b'3'] | [0xFF, 0xE0..=0xFF, ..]);
        if !mpeg && told.is_none() {
            return Err(FileError::Unsupported);
        }
        if !mpeg {
            return Err(FileError::Unreadable);
        }
    }
    let streamed = matches!(kind, FileType::Mpeg | FileType::Flac);
    if like.len() > if streamed { STREAMED } else { BUFFERED } {
        return Err(FileError::TooLarge);
    }
    let chunk = match kind {
        FileType::Wav | FileType::Aiff => id3::held(&mut file, kind)?,
        _ => None,
    };
    Ok(Source {
        file,
        kind,
        like,
        chunk,
        head: head.filter(|_| kind == FileType::Mpeg),
        lead: lead.unwrap_or(0),
    })
}

fn about(path: &Path) -> tracing::span::EnteredSpan {
    tracing::info_span!("tags", file = %path.display()).entered()
}

pub fn read(path: &Path, fields: &[Field]) -> Result<Values, FileError> {
    must_be_off();
    let _span = about(path);
    let mut source = open(path)?;
    let mut values = said(&mut source, fields)?;
    if matches!(source.kind, FileType::Mpeg | FileType::Wav | FileType::Aiff) {
        for (field, held) in &mut values {
            match field {
                Field::Genre => held.dedup(),
                Field::Year => held.truncate(1),
                _ => {}
            }
        }
    }
    Ok(values)
}

fn said(source: &mut Source, fields: &[Field]) -> Result<Values, FileError> {
    let alone = match apart(source, fields) {
        Ok(Some(tags)) => tags.values(fields).ok(),
        _ => None,
    };
    if let Some(values) = &alone
        && values.iter().all(|v| !v.1.is_empty())
    {
        return Ok(values.clone());
    }
    let tagged = Tagged {
        kind: source.kind,
        lead: source.lead,
        head: source.head.as_ref(),
        chunk: source.chunk.as_ref().map(|c| &c.1),
    };
    let alone = match source.head {
        None if source.kind == FileType::Mpeg => {
            let old = behind::first_version(&mut source.file)?;
            let said = |f: &Field| old.iter().find(|o| o.0 == *f).map(|o| o.1.clone());
            let old = fields.iter().map(|f| (*f, said(f).unwrap_or_default()));
            Some(old.collect())
        }
        _ => alone,
    };
    match (
        through(&mut source.file, &tagged, false, fields, true),
        alone,
    ) {
        (Ok(seen), Some(alone)) => Ok(alone
            .into_iter()
            .zip(seen.values)
            .map(|(one, other)| if one.1.is_empty() { other } else { one })
            .collect()),
        (Err(FileError::Unreadable), Some(alone)) => Ok(alone),
        (seen, _) => Ok(seen?.values),
    }
}

enum Apart {
    Frames(id3::Split),
    Atoms(atoms::Tags, Vec<u8>),
}

impl Apart {
    fn alone(&self) -> (FileType, Cursor<Vec<u8>>) {
        match self {
            Self::Frames(s) => (FileType::Mpeg, Cursor::new(id3::before_sound(&s.edited))),
            Self::Atoms(_, edited) => (FileType::Mp4, Cursor::new(edited.clone())),
        }
    }

    fn values(&self, fields: &[Field]) -> Result<Values, FileError> {
        let (kind, mut file) = self.alone();
        Ok(look(kind, &mut file, false, fields, true)?.values)
    }
}

fn apart(source: &mut Source, fields: &[Field]) -> Result<Option<Apart>, FileError> {
    if source.kind == FileType::Mp4 {
        let readable = |b: &[u8]| {
            pass_any(
                FileType::Mp4,
                &mut Cursor::new(b.to_vec()),
                false,
                fields,
                None,
            )
            .is_ok()
        };
        return Ok(atoms::tags(&mut source.file)?.map(|t| {
            let edited = t.edited(fields, readable);
            Apart::Atoms(t, edited)
        }));
    }
    let head = source.head.as_ref().or(source.chunk.as_ref().map(|c| &c.1));
    Ok(head.map(|h| Apart::Frames(id3::split(h, fields))))
}

fn spliced(
    path: &Path,
    source: &mut Source,
    edits: &Values,
) -> Result<Option<(Copy, std::fs::Metadata)>, FileError> {
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    let Some(apart) = apart(source, &fields)? else {
        return Ok(None);
    };
    let (kind, mut alone) = apart.alone();
    pass_any(kind, &mut alone, false, &fields, Some(edits))?;
    let written = alone.into_inner();
    let size = source.file.metadata()?.len();
    crate::space::room_for_copy(path.parent().unwrap_or(path), size)?;
    let temp = files::temp_copy(path);
    let mut to = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let guard = Copy(temp);
    match apart {
        Apart::Atoms(tags, _) => {
            let Some(moov) = tags.joined(&written, &fields) else {
                return Ok(None);
            };
            tags.copied(&mut source.file, &mut to, &moov)?;
        }
        Apart::Frames(split) => {
            let Some(tag) = split.joined(&written) else {
                return Ok(None);
            };
            if let Some((at, _)) = &source.chunk {
                let big = source.kind == FileType::Aiff;
                id3::rechunked(&mut source.file, &mut to, *at, &tag, big)?;
            } else {
                let from = source.head.as_ref().map_or(0, |h| h.bytes.len() as u64);
                to.write_all(&tag)?;
                source.file.seek(SeekFrom::Start(from))?;
                copy_paced(&mut source.file, None, &mut to)?;
            }
        }
    }
    mark_changed(&to, &source.like);
    to.sync_all()?;
    let stamp = to.metadata()?;
    drop(to);
    check_spliced(source, &guard.0, edits)?;
    files::same_owner(&source.like, &guard.0);
    Ok(Some((guard, stamp)))
}

fn check_spliced(source: &mut Source, copy: &Path, edits: &Values) -> Result<(), FileError> {
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    let mut again = open_as(copy, Some(source.kind)).map_err(|_| FileError::NotBack)?;
    let now = apart(&mut again, &fields)?.ok_or(FileError::NotBack)?;
    if again.kind != source.kind || !same_values(&now.values(&fields)?, edits) {
        return Err(FileError::NotBack);
    }
    let same = match &now {
        Apart::Atoms(after, _) => {
            let before = atoms::tags(&mut source.file)?.ok_or(FileError::NotBack)?;
            atoms::others_kept(
                (&mut source.file, &before),
                (&mut again.file, after),
                &fields,
            )?
        }
        Apart::Frames(_) => {
            let (was, is) = (
                source.head.as_ref().or(source.chunk.as_ref().map(|c| &c.1)),
                again.head.as_ref().or(again.chunk.as_ref().map(|c| &c.1)),
            );
            was.zip(is)
                .is_some_and(|(was, is)| id3::others_kept(was, is, &fields))
                && match (&source.head, &again.head) {
                    (Some(a), Some(b)) => {
                        let ends = (source.like.len(), again.like.len());
                        let (a, b) = (a.bytes.len() as u64, b.bytes.len() as u64);
                        sound::equal(&mut source.file, a..ends.0, &mut again.file, b..ends.1)?
                    }
                    _ => sound::same(source.kind, &mut source.file, &mut again.file)?,
                }
        }
    };
    forget(&again.file);
    forget(&source.file);
    if same {
        Ok(())
    } else {
        Err(FileError::OthersLost("an entry of its tag".to_owned()))
    }
}

fn may_splice(kind: FileType, e: &FileError) -> bool {
    matches!(
        kind,
        FileType::Mpeg | FileType::Mp4 | FileType::Wav | FileType::Aiff
    ) && matches!(
        e,
        FileError::OthersLost(_)
            | FileError::Damaged
            | FileError::Unreadable
            | FileError::Unsaved
            | FileError::NotBack
            | FileError::SoundChanged
    )
}

struct Copy(PathBuf);

impl Drop for Copy {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

fn copy_beside(path: &Path, source: &mut Source) -> Result<(Copy, File), FileError> {
    let size = source.file.metadata()?.len();
    crate::space::room_for_copy(path.parent().unwrap_or(path), size)?;
    let temp = files::temp_copy(path);
    let mut to = OpenOptions::new()
        .read(true)
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let guard = Copy(temp);
    let mut from = 0;
    if let Some((at, head)) = &source.chunk
        && let Some(mended) = id3::repaired(head, true)
    {
        let big = source.kind == FileType::Aiff;
        id3::rechunked(&mut source.file, &mut to, *at, &mended, big)?;
        step("copy")?;
        return Ok((guard, to));
    }
    if let Some(head) = &source.head
        && let Some(mended) = id3::repaired(head, false)
    {
        std::io::Write::write_all(&mut to, &mended)?;
        from = head.bytes.len() as u64;
    }
    source.file.seek(SeekFrom::Start(from))?;
    copy_paced(&mut source.file, None, &mut to)?;
    step("copy")?;
    Ok((guard, to))
}

pub(super) fn same_values(a: &Values, b: &Values) -> bool {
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

fn check(source: &mut Source, copy: &Path, before: &Seen, edits: &Values) -> Result<(), FileError> {
    let mut again = File::open(copy)?;
    let held = holds(source, &mut again, before, edits);
    forget(&again);
    forget(&source.file);
    held
}

fn holds(
    source: &mut Source,
    again: &mut File,
    before: &Seen,
    edits: &Values,
) -> Result<(), FileError> {
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    let after = match source.kind {
        FileType::Mpeg => id3::head(again).map_err(|_| FileError::NotBack)?,
        _ => None,
    };
    let chunk = match source.kind {
        FileType::Wav | FileType::Aiff => {
            id3::held(again, source.kind).map_err(|_| FileError::NotBack)?
        }
        _ => None,
    };
    let tagged = Tagged {
        kind: source.kind,
        lead: source.lead,
        head: after.as_ref(),
        chunk: chunk.as_ref().map(|c| &c.1),
    };
    let now = through(again, &tagged, strict(source.kind), &fields, false)
        .map_err(|_| FileError::NotBack)?;
    if !same_values(&now.values, edits) {
        return Err(FileError::NotBack);
    }
    let held = source.head.as_ref().or(source.chunk.as_ref().map(|c| &c.1));
    if held.is_some_and(id3::damaged) {
        return Err(FileError::Damaged);
    }
    if let Some(what) = now.lost(before, &fields) {
        return Err(FileError::OthersLost(what));
    }
    if now.pictures() != before.pictures() {
        return Err(FileError::Unsaved);
    }
    if !sound::same_start(&mut source.file, again, source.lead)? {
        return Err(FileError::OthersLost(
            "the ID3 tag before the sound".to_owned(),
        ));
    }
    if source.kind == FileType::Mpeg && !sound::same_lyrics3(&mut source.file, again)? {
        return Err(FileError::OthersLost("its Lyrics3 block".to_owned()));
    }
    if source.kind == FileType::Mpeg
        && let Some(what) = id3::lost_frame(source.head.as_ref(), after.as_ref(), &fields)
    {
        return Err(FileError::OthersLost(what));
    }
    if matches!(source.kind, FileType::Wav | FileType::Aiff) {
        let (was, now) = (source.chunk.as_ref().map(|h| &h.1), tagged.chunk);
        if let Some(what) = id3::lost_frame(was, now, &fields) {
            return Err(FileError::OthersLost(what));
        }
    }
    if source.kind == FileType::Mp4 {
        let edited: Vec<&[u8]> = fields.iter().flat_map(|f| f.atoms()).copied().collect();
        if !sound::keeps_atoms(&mut source.file, again, &edited)? {
            return Err(FileError::OthersLost("an item of the tag list".to_owned()));
        }
    }
    if matches!(source.kind, FileType::Ape | FileType::WavPack) {
        let edited: Vec<&str> = fields
            .iter()
            .flat_map(|f| [Some(f.key()), f.total()])
            .flatten()
            .filter_map(|k| k.map_key(TagType::Ape))
            .collect();
        if !sound::keeps_ape(&mut source.file, again, &edited)? {
            return Err(FileError::OthersLost("an item of the APE tag".to_owned()));
        }
    }
    if source.kind == FileType::Flac
        && let Some(what) = sound::changed_block(&mut source.file, again)?
    {
        return Err(FileError::Changes(what));
    }
    if !sound::same(source.kind, &mut source.file, again)? {
        return Err(FileError::SoundChanged);
    }
    Ok(())
}

#[cfg(test)]
fn check_files(old: &Path, new: &Path, edits: &Values) -> Result<(), FileError> {
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    let mut source = open(old)?;
    let (_guard, mut copy) = copy_beside(old, &mut source)?;
    let mut behind = Behind::new(&mut copy, source.lead);
    let before = pass_any(
        source.kind,
        &mut behind,
        source.head.is_some(),
        &fields,
        None,
    )?;
    check(&mut source, new, &before, edits)
}

fn seconds(t: std::time::SystemTime) -> u64 {
    t.duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

fn mark_changed(file: &File, original: &std::fs::Metadata) {
    if let (Ok(was), Ok(now)) = (
        original.modified(),
        file.metadata().and_then(|m| m.modified()),
    ) && seconds(now) <= seconds(was)
    {
        let _ = file.set_modified(was + std::time::Duration::from_secs(1));
    }
}

pub type Stamp = (u64, u64, u32, u64);

pub fn stamp(path: &Path) -> Option<Stamp> {
    let now = std::fs::symlink_metadata(path).ok()?;
    let at = now
        .modified()
        .ok()?
        .duration_since(std::time::UNIX_EPOCH)
        .ok()?;
    #[cfg(unix)]
    let inode = std::os::unix::fs::MetadataExt::ino(&now);
    #[cfg(not(unix))]
    let inode = 0;
    Some((now.len(), at.as_secs(), at.subsec_nanos(), inode))
}

fn unchanged(path: &Path, like: &std::fs::Metadata) -> Result<(), FileError> {
    let now = std::fs::symlink_metadata(path)?;
    let same =
        now.is_file() && now.len() == like.len() && now.modified().ok() == like.modified().ok();
    #[cfg(unix)]
    let same = same && {
        use std::os::unix::fs::MetadataExt as _;
        now.ino() == like.ino()
    };
    if same {
        Ok(())
    } else {
        Err(FileError::Changed)
    }
}

fn replace(copy: &Path, path: &Path, stamp: &std::fs::Metadata) -> Result<(), FileError> {
    if let Err(e) = std::fs::rename(copy, path) {
        let landed = !copy.exists()
            && std::fs::metadata(path).is_ok_and(|now| {
                now.len() == stamp.len() && now.modified().ok() == stamp.modified().ok()
            });
        if !landed {
            return Err(e.into());
        }
    }
    if let Some(folder) = path.parent()
        && let Ok(folder) = File::open(folder)
    {
        let _ = folder.sync_all();
    }
    Ok(())
}

fn rewritten(
    path: &Path,
    source: &mut Source,
    edits: &Values,
) -> Result<(Copy, std::fs::Metadata), FileError> {
    let fields: Vec<Field> = edits.iter().map(|e| e.0).collect();
    let (guard, mut copy) = copy_beside(path, source)?;
    step("save")?;
    let held = id3::held(&mut copy, source.kind)?;
    let lyrics = match source.kind {
        FileType::Mpeg => sound::cut_lyrics3(&mut copy)?,
        _ => None,
    };
    let before = saved(
        source.kind,
        &mut copy,
        source.lead,
        source.head.is_some(),
        &fields,
        edits,
    )?;
    let original = source.head.as_ref().or(source.chunk.as_ref().map(|c| &c.1));
    id3::put_back(
        &mut copy,
        source.kind,
        held.as_ref(),
        original,
        strict(source.kind),
        &fields,
    )?;
    if let Some(block) = &lyrics {
        sound::paste_lyrics3(&mut copy, block)?;
    }
    mark_changed(&copy, &source.like);
    copy.sync_all()?;
    let stamp = copy.metadata()?;
    drop(copy);
    step("check")?;
    check(source, &guard.0, &before, edits)?;
    files::same_owner(&source.like, &guard.0);
    Ok((guard, stamp))
}

fn followed(
    source: &mut Source,
    copy: &Path,
    edits: &Values,
) -> Result<std::fs::Metadata, FileError> {
    let mut file = OpenOptions::new().read(true).write(true).open(copy)?;
    if behind::follow(&mut file, edits)? {
        if !sound::same(source.kind, &mut source.file, &mut file)? {
            return Err(FileError::SoundChanged);
        }
        mark_changed(&file, &source.like);
        file.sync_all()?;
    }
    Ok(file.metadata()?)
}

pub fn write(path: &Path, edits: &Values) -> Result<(), FileError> {
    must_be_off();
    let _span = about(path);
    let reached = std::fs::symlink_metadata(path).map_err(|e| match e.kind() {
        std::io::ErrorKind::PermissionDenied => FileError::NoAccess,
        _ => e.into(),
    })?;
    if reached.is_symlink() {
        return Err(FileError::Link);
    }
    let mut source = open(path)?;
    if source.like.permissions().readonly() {
        return Err(FileError::ReadOnly);
    }
    let mut all = edits.clone();
    if source.kind == FileType::Mpeg && source.head.is_none() {
        let mut old = behind::first_version(&mut source.file)?;
        old.retain(|(field, _)| edits.iter().all(|e| e.0 != *field));
        all.extend(old);
    }
    let mut made = rewritten(path, &mut source, &all);
    if let Err(e) = &made
        && may_splice(source.kind, e)
        && let Ok(Some(done)) = spliced(path, &mut source, &all)
    {
        made = Ok(done);
    }
    if source.kind == FileType::Mpeg
        && let Ok((guard, stamp)) = &mut made
    {
        *stamp = followed(&mut source, &guard.0, edits)?;
    }
    #[cfg(test)]
    if let Some(meanwhile) = MEANWHILE.take() {
        meanwhile(path);
    }
    unchanged(path, &source.like)?;
    let (guard, stamp) = made?;
    step("rename")?;
    replace(&guard.0, path, &stamp)
}

#[cfg(test)]
mod tests {
    use lofty::id3::v2::{Frame, FrameId};

    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn what_the_tag_library_writes_is_paced() {
        const BIG: usize = 40 << 20;
        let d = TempDir::new("paced-write");
        let path = d.join("a.bin");
        let mut file = File::create(&path).expect("create");
        let bytes: Vec<u8> = (0..BIG).map(|i| (i % 249) as u8).collect();
        let mut behind = Behind::new(&mut file, 0);
        behind.write_all(&bytes).expect("write");
        let held = crate::testing::resident(&path);
        println!("of {BIG} bytes written, {held:?} are in memory");
        assert!(
            held.is_none_or(|h| h <= 12 << 20),
            "left in memory: {held:?}"
        );
        drop(file);
        assert!(std::fs::read(&path).expect("read") == bytes);
    }

    #[test]
    fn the_copy_a_write_makes_and_what_is_spliced_into_it_are_both_paced() {
        let d = TempDir::new("paced-tags");
        let path = d.join("a.flac");
        let mut big = flac();
        big.resize(20 << 20, 0x55);
        std::fs::write(&path, &big).expect("write");
        let before = crate::fsutil::flushes();
        write(&path, &vec![(Field::Title, vec!["Paced".to_owned()])]).expect("written");
        let flushes = crate::fsutil::flushes() - before;
        println!("a 20 MiB file written with {flushes} flushes on the way");
        assert_eq!(
            flushes, 4,
            "flushes on the way: two for the copy, two for the splice"
        );
        let held = crate::testing::resident(&path);
        println!("after the write {held:?} of it are in memory");
        assert!(
            held.is_none_or(|h| h <= 2 << 20),
            "left in memory: {held:?}"
        );
    }

    fn flac() -> Vec<u8> {
        let mut v = b"fLaC".to_vec();
        v.extend([0x80, 0, 0, 34]);
        v.extend([0x10, 0, 0x10, 0, 0, 0, 0, 0, 0, 0]);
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

    fn put(name: &str, bytes: &[u8]) -> (TempDir, std::path::PathBuf) {
        let d = TempDir::new(&format!("tags-{name}"));
        let path = d.join("a.mp3");
        std::fs::write(&path, bytes).expect("write");
        (d, path)
    }

    fn sound_and_frames_kept(before: &[u8], written: &Path, edited: Field) -> bool {
        let old = written.with_file_name("before.mp3");
        std::fs::write(&old, before).expect("before");
        let (mut a, mut b) = (
            File::open(&old).expect("old"),
            File::open(written).expect("new"),
        );
        let (was, now) = (
            id3::head(&mut a).expect("head"),
            id3::head(&mut b).expect("head"),
        );
        let kept = now
            .as_ref()
            .is_some_and(|h| id3::repaired(h, false).is_none())
            && id3::lost_frame(was.as_ref(), now.as_ref(), &[edited]).is_none()
            && sound::same(FileType::Mpeg, &mut a, &mut b).expect("sound");
        std::fs::remove_file(old).expect("tidy");
        kept
    }

    fn one(field: Field, v: &str) -> (Field, Vec<String>) {
        (field, vec![v.to_owned()])
    }

    #[test]
    fn a_file_that_is_only_a_tag_to_repair_is_read() {
        let (_d, path) = put("only", &tag(&[("TALB", unmarked("Old album"))]));
        assert_eq!(
            read(&path, &[Field::Album]),
            Ok(vec![one(Field::Album, "Old album")])
        );
    }

    #[test]
    fn a_read_takes_no_more_than_the_start_of_the_sound() {
        let mut bytes = tag(&[("TALB", unmarked("Old album"))]);
        let head = bytes.len();
        bytes.extend(mp3().repeat(1500));
        assert!(bytes.len() > head + READ_AHEAD + 4096, "fixture");
        let (_d, path) = put("ahead", &bytes);
        let mut source = open(&path).expect("open");
        let tagged = Tagged {
            kind: source.kind,
            lead: source.lead,
            head: source.head.as_ref(),
            chunk: None,
        };
        let seen = through(&mut source.file, &tagged, false, &[Field::Album], true);
        assert_eq!(
            seen.map(|s| s.values),
            Ok(vec![one(Field::Album, "Old album")])
        );
        let reached = source.file.stream_position().expect("position");
        assert_eq!(reached, (head + READ_AHEAD) as u64, "bytes read");
    }

    #[test]
    fn the_check_after_a_write_does_not_forgive_what_a_read_forgives() {
        let frames = b"TT2\x00\x00\x0A\x00Old titleTYE\x00\x00\x08\x00unknown";
        let mut file = [&[b'I', b'D', b'3', 2, 0, 0, 0, 0, 0, 30][..], frames].concat();
        file.extend(mp3());
        let seen = |forgiving| {
            let mut bytes = Cursor::new(file.clone());
            look(FileType::Mpeg, &mut bytes, true, &[Field::Title], forgiving).map(|s| s.values)
        };
        assert_eq!(seen(true), Ok(vec![one(Field::Title, "Old title")]));
        assert_eq!(seen(false), Err(FileError::Unreadable));
    }

    #[test]
    fn utf16_without_a_byte_order_mark_is_read_and_repaired() {
        let (_d, path) = put("bom", &without_bom());
        let fields = [Field::Album, Field::Artist, Field::AlbumArtist];
        let before = read(&path, &fields).expect("read");
        let expected = vec![
            one(Field::Album, "Café del Mar"),
            one(Field::Artist, "Sigur Rós"),
            one(Field::AlbumArtist, "Кино"),
        ];
        assert_eq!(before, expected);
        write(&path, &vec![one(Field::Album, "Fixed")]).expect("tags");
        assert!(sound_and_frames_kept(&without_bom(), &path, Field::Album));
        assert_eq!(read(&path, &fields).expect("again")[1..], expected[1..]);
    }

    #[test]
    fn a_tag_with_leftovers_in_its_padding_is_not_repaired() {
        let dir = TempDir::new("tags-leftovers");
        for (name, leftover, mended) in [("zeros", 0, true), ("leftovers", 7, false)] {
            let mut bytes = tag(&[("TALB", unmarked("Old album"))]);
            let last = bytes.len() - 1;
            bytes[last] = leftover;
            bytes.extend(mp3());
            let path = dir.join("a.mp3");
            std::fs::write(&path, &bytes).expect("write");
            let mut file = File::open(&path).expect("open");
            let head = id3::head(&mut file).expect("head").expect("a tag");
            assert_eq!(id3::repaired(&head, false).is_some(), mended, "{name}");
        }
    }

    #[test]
    fn a_tag_that_cannot_be_walked_to_its_end_is_not_repaired() {
        let twice = b"\x002013\x002013".to_vec();
        let whole = tag(&[("TYER", twice.clone())]);
        let cut = tag(&[("TYER", twice), ("TT2!", latin("keep me"))]);
        for (name, tag, mended) in [("whole", whole, true), ("cut", cut, false)] {
            let (_d, path) = put("walk", &[tag, mp3()].concat());
            let mut file = File::open(&path).expect("open");
            let head = id3::head(&mut file).expect("head").expect("a tag");
            assert_eq!(id3::repaired(&head, false).is_some(), mended, "{name}");
        }
    }

    #[test]
    fn a_failed_step_leaves_the_original_as_it_was() {
        for step in ["save", "copy", "check", "rename"] {
            let (d, path) = put(step, &stacked());
            FAULT.set(Some(step));
            let done = write(&path, &vec![one(Field::Album, "Record")]);
            FAULT.set(None);
            assert_eq!(done, Err(FileError::Other(format!("{step} failed"))));
            assert_eq!(std::fs::read(&path).expect("read"), stacked(), "{step}");
            assert_eq!(std::fs::read_dir(&d).expect("list").count(), 1, "{step}");
        }
    }

    #[test]
    fn a_tag_write_uses_the_reserve_down_to_a_floor() {
        use crate::space::{Disk, pretend};
        let (d, path) = put("room", &stacked());
        let size = stacked().len() as u64;
        let with = |free| Disk {
            free,
            total: 4000 << 30,
            out_of_files: false,
        };
        let edit = vec![one(Field::Album, "Record")];
        let tight = pretend(with(size + (64 << 20) - 1), || write(&path, &edit));
        assert_eq!(tight, Err(FileError::NoRoom));
        assert_eq!(std::fs::read(&path).expect("read"), stacked());
        assert_eq!(std::fs::read_dir(&d).expect("list").count(), 1);
        let under_the_reserve = pretend(with(size + (64 << 20)), || write(&path, &edit));
        assert_eq!(under_the_reserve, Ok(()));
        assert_eq!(read(&path, &[Field::Album]), Ok(edit));
    }

    #[test]
    fn a_rewrite_that_lost_something_is_refused() {
        let old = stacked();
        let edits = vec![one(Field::Album, "Record")];
        let mut no_private = tag(&[("TALB", latin("Record"))]);
        no_private.extend(mp3());
        let lost = checked("a.mp3", &old, &no_private, &edits);
        assert!(matches!(lost, Err(FileError::OthersLost(_))), "{lost:?}");
        let mut kept = tag(&[
            ("TIT2", latin("First")),
            ("TPE1", latin("Band")),
            ("PRIV", private()),
            ("TSSE", latin("an encoder")),
            ("TXXX", latin("MY RATING\x00five")),
            ("TALB", latin("Record")),
        ]);
        kept.extend(mp3());
        assert_eq!(checked("a.mp3", &old, &kept, &edits), Ok(()));
        let mut cut = kept.clone();
        cut.truncate(kept.len() - 100);
        assert_eq!(
            checked("a.mp3", &old, &cut, &edits),
            Err(FileError::SoundChanged)
        );
        assert_eq!(
            checked(
                "a.mp3",
                &kept,
                &kept,
                &[one(Field::Album, "Other")].to_vec()
            ),
            Err(FileError::NotBack)
        );
    }

    #[test]
    fn a_text_no_reader_takes_does_not_stop_a_write() {
        let album = vec![1, 0x4E, 0x2D, 0x65, 0x87];
        let mut file = tag(&[("TALB", album.clone())]);
        file.extend(mp3());
        let (_d, path) = put("order", &file);
        assert_eq!(write(&path, &vec![one(Field::Title, "X")]), Ok(()));
        let after = std::fs::read(&path).expect("read");
        assert!(after.windows(album.len()).any(|w| w == album), "the album");
    }

    #[test]
    fn frames_the_edit_does_not_name_are_kept() {
        let d = TempDir::new("tags-keep");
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
    }

    #[test]
    fn clearing_a_tag_removes_it_and_the_old_value_writes_it_back() {
        let d = TempDir::new("tags-clear");
        let path = d.join("a.flac");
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

    fn block(kind: u8, last: bool, body: &[u8]) -> Vec<u8> {
        let mut v = vec![kind | if last { 0x80 } else { 0 }];
        v.extend(&u32::try_from(body.len()).expect("size").to_be_bytes()[1..]);
        v.extend(body);
        v
    }

    fn comments(list: &[&str]) -> Vec<u8> {
        let mut v = 4u32.to_le_bytes().to_vec();
        v.extend(b"test");
        v.extend(u32::try_from(list.len()).expect("count").to_le_bytes());
        for c in list {
            v.extend(u32::try_from(c.len()).expect("size").to_le_bytes());
            v.extend(c.as_bytes());
        }
        v
    }

    fn picture() -> Vec<u8> {
        let mut v = 3u32.to_be_bytes().to_vec();
        v.extend(9u32.to_be_bytes());
        v.extend(b"image/png");
        v.extend([0; 20]);
        v.extend(8u32.to_be_bytes());
        v.extend(b"\x89PNG\r\n\x1a\n");
        v
    }

    fn rich_flac(list: &[&str], with_picture: bool) -> Vec<u8> {
        let plain = flac();
        let mut v = b"fLaC".to_vec();
        v.extend(block(0, false, &plain[8..42]));
        v.extend(block(4, !with_picture, &comments(list)));
        if with_picture {
            v.extend(block(6, true, &picture()));
        }
        v.extend(&plain[42..]);
        v
    }

    fn checked(name: &str, old: &[u8], new: &[u8], edits: &Values) -> Result<(), FileError> {
        let d = TempDir::new("tags-check");
        let (a, b) = (d.join(format!("old-{name}")), d.join(format!("new-{name}")));
        std::fs::write(&a, old).expect("old");
        std::fs::write(&b, new).expect("new");
        check_files(&a, &b, edits)
    }

    #[test]
    fn a_flac_copy_that_lost_a_picture_or_another_comment_is_refused() {
        let edits = vec![one(Field::Title, "New")];
        let old = rich_flac(&["TITLE=Old", "MYTAG=keep"], true);
        let good = rich_flac(&["TITLE=New", "MYTAG=keep"], true);
        assert_eq!(checked("a.flac", &old, &good, &edits), Ok(()));
        let no_picture = rich_flac(&["TITLE=New", "MYTAG=keep"], false);
        assert!(
            checked("a.flac", &old, &no_picture, &edits).is_err(),
            "picture"
        );
        let no_comment = rich_flac(&["TITLE=New"], true);
        assert!(
            checked("a.flac", &old, &no_comment, &edits).is_err(),
            "comment"
        );
        let mut other_sound = good.clone();
        *other_sound.last_mut().expect("byte") ^= 1;
        assert!(
            checked("a.flac", &old, &other_sound, &edits).is_err(),
            "sound"
        );
    }

    #[test]
    fn a_copy_that_changed_what_is_carried_around_the_library_is_refused() {
        let lyrics = |words: &str| {
            let mut block = format!("LYRICSBEGINLYR{:05}{words}", words.len()).into_bytes();
            block.extend(format!("{:06}LYRICS200", block.len()).bytes());
            block
        };
        let v1 = [b"TAG".as_slice(), &[0; 125]].concat();
        let song = |album: &str, words: Option<&str>| {
            let mut v = tag(&[("TIT2", latin("First")), ("TALB", latin(album))]);
            v.extend(mp3());
            v.extend(words.map(lyrics).unwrap_or_default());
            v.extend(&v1);
            v
        };
        let edits = vec![one(Field::Album, "Record")];
        let old = song("Old", Some("la la"));
        assert_eq!(
            checked("a.mp3", &old, &song("Record", Some("la la")), &edits),
            Ok(())
        );
        for (what, copy) in [("another", Some("lo lo")), ("no", None)] {
            assert_eq!(
                checked("a.mp3", &old, &song("Record", copy), &edits),
                Err(FileError::OthersLost("its Lyrics3 block".to_owned())),
                "{what} Lyrics3 block"
            );
        }

        let edits = vec![one(Field::Title, "New")];
        let behind = |name: &str, title: &str, with_picture: bool| {
            let mut v = tag(&[("TIT2", latin(name))]);
            v.extend(rich_flac(&[title, "MYTAG=keep"], with_picture));
            v
        };
        let old = behind("before", "TITLE=Old", false);
        assert_eq!(
            checked(
                "a.flac",
                &old,
                &behind("before", "TITLE=New", false),
                &edits
            ),
            Ok(())
        );
        assert_eq!(
            checked(
                "a.flac",
                &old,
                &behind("change", "TITLE=New", false),
                &edits
            ),
            Err(FileError::OthersLost(
                "the ID3 tag before the sound".to_owned()
            )),
            "another tag before the FLAC"
        );
        assert_eq!(
            checked("a.flac", &old, &behind("before", "TITLE=New", true), &edits),
            Err(FileError::Unsaved),
            "one picture more"
        );
    }

    #[test]
    fn a_file_that_cannot_be_read_is_not_called_too_large() {
        let d = TempDir::new("tags-folder");
        for name in ["a.flac", "a.mp3", "a.m4a"] {
            let path = d.join(name);
            std::fs::create_dir(&path).expect("folder");
            let seen = read(&path, &[Field::Title]);
            assert!(
                seen.is_err() && seen != Err(FileError::TooLarge),
                "{name}: a folder is reported as {seen:?}"
            );
        }
    }

    #[test]
    fn a_flac_keeps_its_picture_and_unknown_comments() {
        let d = TempDir::new("tags-rich");
        let path = d.join("a.flac");
        std::fs::write(&path, rich_flac(&["TITLE=Old", "MYTAG=keep"], true)).expect("write");
        write(&path, &vec![one(Field::Title, "New")]).expect("tags");
        let mut f = File::open(&path).expect("open");
        let audio = lofty::flac::FlacFile::read_from(&mut f, ParseOptions::new()).expect("read");
        assert_eq!(lofty::ogg::OggPictureStorage::pictures(&audio).len(), 1);
        let tag = audio.vorbis_comments().expect("comments");
        assert_eq!(tag.get("MYTAG"), Some("keep"));
        assert_eq!(tag.get("TITLE"), Some("New"));
    }

    #[test]
    fn a_file_that_changed_during_the_write_is_left_alone() {
        let (d, path) = put("meanwhile", &mp3());
        MEANWHILE.set(Some(|p| {
            let mut other = mp3();
            other.extend(mp3());
            std::fs::write(p, other).expect("someone else writes");
        }));
        let done = write(&path, &vec![one(Field::Title, "X")]);
        assert_eq!(done, Err(FileError::Changed));
        assert_eq!(std::fs::read(&path).expect("read").len(), mp3().len() * 2);
        assert_eq!(std::fs::read_dir(&d).expect("list").count(), 1);
    }
}
