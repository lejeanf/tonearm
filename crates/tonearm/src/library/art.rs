use crate::util::hex;
use std::collections::{HashMap, VecDeque};
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tonearm_proto::library::{CoverFlag, LOW_RES_PX, THUMB_LARGE, THUMB_SMALL};

use super::model::Album;
use crate::mpd::protocol::quote;
use crate::mpd::{Conn, MpdError};

pub const MAX_PICTURE_BYTES: usize = 24 * 1024 * 1024;
const MAX_SIDE: u32 = 12_000;
const MAX_DECODE_ALLOC: u64 = 300 * 1024 * 1024;
const JPEG_QUALITY: u8 = 82;
pub(crate) const NAMES: [&str; 3] = ["cover", "folder", "front"];
pub(crate) const EXTS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];
pub const SIZES: [u32; 2] = [THUMB_SMALL, THUMB_LARGE];
const MEMORY_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CoverSource {
    #[default]
    None,
    Folder,
    Albumart,
    Embedded,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct CoverInfo {
    pub flag: CoverFlag,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub v: String,
    #[serde(default)]
    pub width: u32,
    #[serde(default)]
    pub height: u32,
    #[serde(default)]
    pub source: CoverSource,
    #[serde(default)]
    pub key: String,
}

pub fn album_key(al: &Album) -> String {
    let first = al.tracks.first().map_or("", |t| t.uri.as_str());
    format!("{}|{}", al.modified, first)
}

pub fn under_root(root: &Path, rel: &str) -> Option<PathBuf> {
    let rel = Path::new(rel);
    if rel
        .components()
        .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        return None;
    }
    Some(root.join(rel))
}

fn folder_image(dir: &Path) -> Option<Vec<u8>> {
    let entries = std::fs::read_dir(dir).ok()?;
    let mut found: Vec<(usize, usize, bool, PathBuf)> = Vec::new();
    for e in entries.flatten() {
        let name = e.file_name();
        let Some(name) = name.to_str() else { continue };
        let lower = name.to_ascii_lowercase();
        let Some((stem, ext)) = lower.rsplit_once('.') else {
            continue;
        };
        let (Some(n), Some(x)) = (
            NAMES.iter().position(|s| *s == stem),
            EXTS.iter().position(|s| *s == ext),
        ) else {
            continue;
        };
        if e.file_type().is_ok_and(|t| t.is_file()) {
            found.push((n, x, name != lower, e.path()));
        }
    }
    found.sort();
    for (_, _, _, path) in found {
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() as usize > MAX_PICTURE_BYTES {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            return Some(bytes);
        }
    }
    None
}

pub async fn read_binary(
    conn: &mut Conn,
    command: &str,
    uri: &str,
) -> Result<Option<Vec<u8>>, MpdError> {
    let Ok(arg) = quote(uri) else { return Ok(None) };
    let mut out: Vec<u8> = Vec::new();
    loop {
        let line = format!("{command} {arg} {}", out.len());
        let chunk = match conn.binary_command(&line).await {
            Ok(Some(c)) => c,
            Ok(None) => return Ok(None),
            Err(MpdError::Ack(_)) => return Ok(None),
            Err(e) => return Err(e),
        };
        if chunk.size as usize > MAX_PICTURE_BYTES {
            return Ok(None);
        }
        if chunk.data.is_empty() {
            break;
        }
        out.extend_from_slice(&chunk.data);
        if out.len() as u64 >= chunk.size || out.len() > MAX_PICTURE_BYTES {
            break;
        }
    }
    Ok((!out.is_empty()).then_some(out))
}

const VERSION_BYTES: usize = 8;

pub fn version_of(bytes: &[u8]) -> String {
    let d = Sha256::digest(bytes);
    hex(&d[..VERSION_BYTES])
}

fn parse_version(v: &str) -> Option<[u8; VERSION_BYTES]> {
    let b = v.as_bytes();
    if b.len() != VERSION_BYTES * 2 {
        return None;
    }
    let mut out = [0u8; VERSION_BYTES];
    let (pairs, _) = b.as_chunks::<2>();
    for (o, &[h, l]) in out.iter_mut().zip(pairs) {
        let hi = char::from(h).to_digit(16)?;
        let lo = char::from(l).to_digit(16)?;
        *o = u8::try_from(hi * 16 + lo).ok()?;
    }
    Some(out)
}

#[derive(Clone)]
pub struct Thumbs {
    pub width: u32,
    pub height: u32,
    pub jpegs: Vec<(u32, Vec<u8>)>,
}

pub fn make_thumbs(bytes: &[u8]) -> Result<Thumbs, String> {
    let mut reader = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| e.to_string())?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_ALLOC);
    reader.limits(limits);
    let img = reader.decode().map_err(|e| e.to_string())?;
    thumbs_of(&img)
}

pub fn thumbs_of(img: &image::DynamicImage) -> Result<Thumbs, String> {
    let (width, height) = (img.width(), img.height());
    let mut jpegs = Vec::new();
    for size in SIZES {
        let thumb = img
            .resize_to_fill(size, size, image::imageops::FilterType::Triangle)
            .to_rgb8();
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY)
            .encode_image(&thumb)
            .map_err(|e| e.to_string())?;
        jpegs.push((size, out));
    }
    Ok(Thumbs {
        width,
        height,
        jpegs,
    })
}

pub fn flag_for(width: u32, height: u32) -> CoverFlag {
    if width.min(height) < LOW_RES_PX {
        CoverFlag::LowRes
    } else {
        CoverFlag::Ok
    }
}

#[derive(Debug, Clone)]
pub struct Store {
    dir: PathBuf,
    memory: Arc<Mutex<Memory>>,
}

#[derive(Debug, Default)]
struct Memory {
    map: HashMap<(String, u32), Bytes>,
    order: VecDeque<(String, u32)>,
    bytes: usize,
}

impl Memory {
    fn get(&self, key: &(String, u32)) -> Option<Bytes> {
        self.map.get(key).cloned()
    }

    fn put(&mut self, key: (String, u32), bytes: Bytes, cap: usize) {
        if bytes.len() > cap || self.map.contains_key(&key) {
            return;
        }
        self.bytes += bytes.len();
        self.order.push_back(key.clone());
        self.map.insert(key, bytes);
        while self.bytes > cap {
            let Some(old) = self.order.pop_front() else {
                break;
            };
            if let Some(b) = self.map.remove(&old) {
                self.bytes -= b.len();
            }
        }
    }
}

impl Store {
    pub fn new(state_dir: &Path) -> Self {
        Self {
            dir: state_dir.join("thumbs"),
            memory: Arc::default(),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, v: &str, size: u32) -> Option<PathBuf> {
        let v = parse_version(v)?;
        let size = SIZES.into_iter().find(|&s| s == size)?;
        Some(self.dir.join(format!("{}-{size}.jpg", hex(&v))))
    }

    pub fn has(&self, v: &str) -> bool {
        SIZES
            .iter()
            .all(|&s| self.path(v, s).is_some_and(|p| p.is_file()))
    }

    pub fn save(&self, v: &str, thumbs: &Thumbs) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let bytes = thumbs.jpegs.iter().map(|t| t.1.len()).sum();
        if !crate::space::cache_room(&self.dir, bytes) {
            return Err(std::io::ErrorKind::StorageFull.into());
        }
        for (size, bytes) in &thumbs.jpegs {
            let path = self.path(v, *size).ok_or_else(|| {
                std::io::Error::new(std::io::ErrorKind::InvalidInput, "not a picture version")
            })?;
            crate::fsutil::write_atomic(&path, bytes, 0o640)?;
        }
        Ok(())
    }

    pub fn remove(&self, v: &str) {
        for size in SIZES {
            if let Some(p) = self.path(v, size) {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    pub fn read(&self, v: &str, size: u32) -> Option<(Bytes, bool)> {
        let path = self.path(v, size)?;
        let key = (v.to_owned(), size);
        if let Some(b) = self.memory.lock().ok()?.get(&key) {
            return Some((b, true));
        }
        let bytes: Bytes = std::fs::read(path).ok()?.into();
        if let Ok(mut m) = self.memory.lock() {
            m.put(key, bytes.clone(), MEMORY_BYTES);
        }
        Some((bytes, false))
    }

    pub fn load_index(&self) -> HashMap<u32, CoverInfo> {
        crate::fsutil::load_json(&self.dir.join("covers.json"))
    }

    pub fn save_index(&self, covers: &HashMap<u32, CoverInfo>) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.dir)?;
        let json = serde_json::to_vec(covers).map_err(std::io::Error::other)?;
        crate::fsutil::write_atomic(&self.dir.join("covers.json"), &json, 0o640)
    }
}

pub async fn check_album(
    conn: &mut Conn,
    store: &Store,
    music_root: Option<&Path>,
    al: &Album,
) -> Result<CoverInfo, MpdError> {
    let key = album_key(al);
    let mut found: Option<(CoverSource, Vec<u8>)> = None;
    if let Some(root) = music_root {
        let dirs: Vec<PathBuf> = [al.dir.as_str(), al.first_dir.as_str()]
            .iter()
            .filter_map(|d| under_root(root, d))
            .collect();
        found = tokio::task::spawn_blocking(move || {
            dirs.iter()
                .find_map(|d| folder_image(d))
                .map(|b| (CoverSource::Folder, b))
        })
        .await
        .ok()
        .flatten();
    }
    if let Some(first) = al.tracks.first() {
        for (cmd, source) in [
            ("albumart", CoverSource::Albumart),
            ("readpicture", CoverSource::Embedded),
        ] {
            if found.is_some() {
                break;
            }
            match read_binary(conn, cmd, &first.uri).await {
                Ok(Some(bytes)) => found = Some((source, bytes)),
                Ok(None) => {}
                Err(MpdError::Ack(_)) => {}
                Err(e) => return Err(e),
            }
        }
    }
    let Some((source, bytes)) = found else {
        return Ok(CoverInfo {
            flag: CoverFlag::Missing,
            key,
            ..CoverInfo::default()
        });
    };
    let v = version_of(&bytes);
    let store2 = store.clone();
    let v2 = v.clone();
    let made = tokio::task::spawn_blocking(move || -> Result<(u32, u32), String> {
        let t = make_thumbs(&bytes)?;
        store2.save(&v2, &t).map_err(|e| e.to_string())?;
        Ok((t.width, t.height))
    })
    .await;
    match made {
        Ok(Ok((width, height))) => Ok(CoverInfo {
            flag: flag_for(width, height),
            v,
            width,
            height,
            source,
            key,
        }),
        Ok(Err(why)) => {
            tracing::debug!(album = %al.title, %why, "cover picture could not be used");
            Ok(CoverInfo {
                flag: CoverFlag::Missing,
                key,
                ..CoverInfo::default()
            })
        }
        Err(_) => Ok(CoverInfo {
            flag: CoverFlag::Missing,
            key,
            ..CoverInfo::default()
        }),
    }
}

pub fn test_png(side: u32, rgb: [u8; 3]) -> Vec<u8> {
    let img = image::RgbImage::from_pixel(side, side, image::Rgb(rgb));
    let mut out = Vec::new();
    let _ = image::DynamicImage::ImageRgb8(img)
        .write_to(&mut Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::TempDir;

    #[test]
    fn memory_keeps_the_newest_within_its_size() {
        let mut m = Memory::default();
        let b = |n: usize| -> Bytes { vec![0; n].into() };
        m.put(("a".into(), 96), b(40), 100);
        m.put(("b".into(), 96), b(40), 100);
        m.put(("a".into(), 96), b(40), 100);
        assert_eq!(m.bytes, 80);
        m.put(("c".into(), 96), b(40), 100);
        assert!(m.get(&("a".into(), 96)).is_none());
        assert!(m.get(&("b".into(), 96)).is_some() && m.get(&("c".into(), 96)).is_some());
        assert_eq!(m.bytes, 80);
        m.put(("big".into(), 360), b(101), 100);
        assert!(m.get(&("big".into(), 360)).is_none());
    }

    #[test]
    fn a_damaged_cover_list_is_kept_aside() {
        let dir = TempDir::new("art-damaged");
        let store = Store::new(&dir);
        std::fs::create_dir_all(store.dir()).unwrap();
        std::fs::write(store.dir().join("covers.json"), "{broken").unwrap();
        assert!(store.load_index().is_empty());
        assert!(store.dir().join("covers.json.damaged").exists());
    }

    #[test]
    fn a_second_read_comes_from_memory() {
        let dir = TempDir::new("art-memory");
        let store = Store::new(&dir);
        let v = "a".repeat(VERSION_BYTES * 2);
        let thumbs = Thumbs {
            width: 1,
            height: 1,
            jpegs: vec![(THUMB_SMALL, vec![1, 2, 3])],
        };
        store.save(&v, &thumbs).unwrap();
        let first = store.read(&v, THUMB_SMALL).unwrap();
        let second = store.read(&v, THUMB_SMALL).unwrap();
        assert!(!first.1 && second.1);
        assert_eq!(&*second.0, &[1, 2, 3]);
    }

    #[test]
    fn paths_cannot_leave_the_music_root() {
        let root = Path::new("/srv/music");
        assert_eq!(
            under_root(root, "A/B"),
            Some(PathBuf::from("/srv/music/A/B"))
        );
        assert_eq!(under_root(root, ""), Some(PathBuf::from("/srv/music/")));
        assert_eq!(under_root(root, "A/../../etc"), None);
        assert_eq!(under_root(root, "/etc"), None);
    }

    #[test]
    fn thumbnails_are_square_jpegs_and_small_pictures_are_low_res() {
        let png = test_png(640, [200, 30, 30]);
        let t = make_thumbs(&png).unwrap();
        assert_eq!((t.width, t.height), (640, 640));
        assert_eq!(t.jpegs.len(), 2);
        for (size, bytes) in &t.jpegs {
            assert_eq!(&bytes[..2], &[0xFF, 0xD8], "JPEG");
            let back = image::load_from_memory(bytes).unwrap();
            assert_eq!((back.width(), back.height()), (*size, *size));
        }
        assert_eq!(flag_for(640, 640), CoverFlag::Ok);
        assert_eq!(flag_for(300, 900), CoverFlag::LowRes);
        assert!(make_thumbs(b"not a picture").is_err());
    }

    #[test]
    fn folder_images_are_found_by_name_in_order() {
        let dir = TempDir::new("art");
        assert!(folder_image(&dir).is_none());
        std::fs::write(dir.join("Front.PNG"), b"front").unwrap();
        std::fs::write(dir.join("notes.jpg"), b"other").unwrap();
        assert_eq!(folder_image(&dir).as_deref(), Some(&b"front"[..]));
        std::fs::write(dir.join("Folder.jpg"), b"folder").unwrap();
        assert_eq!(folder_image(&dir).as_deref(), Some(&b"folder"[..]));
        std::fs::write(dir.join("Cover.jpg"), b"old").unwrap();
        assert_eq!(folder_image(&dir).as_deref(), Some(&b"old"[..]));
        std::fs::write(dir.join("cover.jpg"), b"cover").unwrap();
        assert_eq!(folder_image(&dir).as_deref(), Some(&b"cover"[..]));
    }

    #[test]
    fn the_store_refuses_odd_versions() {
        let s = Store::new(Path::new("/nonexistent"));
        assert!(s.read("../x", THUMB_SMALL).is_none());
        assert!(s.read("../../../../etc/pass", THUMB_SMALL).is_none());
        assert!(s.read("abcd", THUMB_SMALL).is_none());
        assert!(s.read("0123456789abcdeg", THUMB_SMALL).is_none());
        assert!(s.read("", THUMB_SMALL).is_none());
        let v = version_of(b"abc");
        assert_eq!(v.len(), 16);
        assert!(s.read(&v, 17).is_none());
        assert_eq!(
            s.path(&v, THUMB_SMALL),
            Some(Path::new("/nonexistent/thumbs").join(format!("{v}-{THUMB_SMALL}.jpg")))
        );
        assert_eq!(parse_version(&v).map(|b| hex(&b)), Some(v));
    }
}
