use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use tonearm_proto::covers::LOW_RES_PX;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoverFlag {
    Missing,
    Present { px: u32 },
}

impl CoverFlag {
    pub fn needs_cover(self) -> bool {
        match self {
            Self::Missing => true,
            Self::Present { px } => px < LOW_RES_PX,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AlbumInfo {
    pub id: String,
    pub artist: String,
    pub title: String,
    pub dir: PathBuf,
    pub mb_release_id: Option<String>,
    pub mb_release_group_id: Option<String>,
    pub cover: CoverFlag,
}

pub trait AlbumSource: Send + Sync {
    fn album(&self, id: &str) -> Option<AlbumInfo>;
    fn albums_missing_covers(&self) -> Vec<AlbumInfo>;
    fn cover_changed(&self, id: &str);
    fn cover_known(&self, _id: &str) -> bool {
        true
    }
    fn ready(&self) -> bool {
        true
    }
    fn version(&self) -> u64 {
        0
    }
}

pub struct LibrarySource(pub crate::library::Handle);

impl LibrarySource {
    fn info(&self, a: &crate::library::model::Album) -> AlbumInfo {
        use tonearm_proto::library::CoverFlag as Lib;
        let cover = match self.0.cover(a.id) {
            Some(c) if matches!(c.flag, Lib::Ok | Lib::LowRes) => CoverFlag::Present {
                px: c.width.min(c.height),
            },
            Some(c) if c.flag == Lib::Missing => CoverFlag::Missing,
            _ => CoverFlag::Present { px: LOW_RES_PX },
        };
        AlbumInfo {
            id: a.id.to_string(),
            artist: a.artist_name.clone(),
            title: a.title.clone(),
            dir: PathBuf::from(&a.dir),
            mb_release_id: (!a.mb_album.is_empty()).then(|| a.mb_album.clone()),
            mb_release_group_id: None,
            cover,
        }
    }
}

impl AlbumSource for LibrarySource {
    fn album(&self, id: &str) -> Option<AlbumInfo> {
        let n: u32 = id.parse().ok()?;
        let index = self.0.index();
        index.album(n).map(|a| self.info(a))
    }

    fn albums_missing_covers(&self) -> Vec<AlbumInfo> {
        use tonearm_proto::library::CoverFlag as Lib;
        let index = self.0.index();
        let covers = self.0.covers();
        index
            .albums
            .iter()
            .filter(|a| {
                covers
                    .get(&a.id)
                    .is_some_and(|c| matches!(c.flag, Lib::Missing | Lib::LowRes))
            })
            .map(|a| self.info(a))
            .collect()
    }

    fn cover_changed(&self, id: &str) {
        let Ok(n) = id.parse::<u32>() else { return };
        let index = self.0.index();
        let Some(changed) = index.album(n) else {
            self.0.recheck_cover(n);
            return;
        };
        let dir = changed.dir.as_str();
        for a in index
            .albums
            .iter()
            .filter(|a| a.id == n || a.dir == dir || a.first_dir == dir)
        {
            self.0.recheck_cover(a.id);
        }
    }

    fn ready(&self) -> bool {
        !self.0.status().hash.is_empty()
    }

    fn cover_known(&self, id: &str) -> bool {
        use tonearm_proto::library::CoverFlag as Lib;
        id.parse::<u32>()
            .ok()
            .and_then(|n| self.0.cover(n))
            .is_some_and(|c| c.flag != Lib::Unchecked)
    }

    fn version(&self) -> u64 {
        let s = self.0.status();
        let mut h = Sha256::new();
        h.update(s.hash.as_bytes());
        h.update(s.covers.missing.to_le_bytes());
        h.update(s.covers.low_res.to_le_bytes());
        let d = h.finalize();
        u64::from_le_bytes(d[..8].try_into().unwrap_or_default())
    }
}

#[derive(Clone)]
pub struct Library(pub std::sync::Arc<dyn AlbumSource>);

impl std::fmt::Debug for Library {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Library")
    }
}

const MAX_DEPTH: usize = 4;
const MAX_FOLDERS: usize = 50_000;
const RESCAN_AFTER: Duration = Duration::from_secs(10 * 60);

pub struct FolderScan {
    root: PathBuf,
    state: Mutex<ScanState>,
}

#[derive(Default)]
struct ScanState {
    albums: Arc<HashMap<String, AlbumInfo>>,
    at: Option<Instant>,
    running: bool,
}

impl FolderScan {
    pub fn start(root: PathBuf) -> Arc<Self> {
        let scan = Arc::new(Self {
            root,
            state: Mutex::new(ScanState::default()),
        });
        scan.refresh_in_background();
        scan
    }

    pub fn scan_now(root: PathBuf) -> Arc<Self> {
        let albums = scan(&root);
        Arc::new(Self {
            root,
            state: Mutex::new(ScanState {
                albums: Arc::new(albums),
                at: Some(Instant::now()),
                running: false,
            }),
        })
    }

    fn snapshot(self: &Arc<Self>) -> Arc<HashMap<String, AlbumInfo>> {
        let stale = {
            let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.at.is_none_or(|t| t.elapsed() > RESCAN_AFTER) && !st.running
        };
        if stale {
            self.refresh_in_background();
        }
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .albums
            .clone()
    }

    fn refresh_in_background(self: &Arc<Self>) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.running {
                return;
            }
            st.running = true;
        }
        let me = self.clone();
        let work = move || {
            let albums = scan(&me.root);
            let mut st = me.state.lock().unwrap_or_else(|e| e.into_inner());
            st.albums = Arc::new(albums);
            st.at = Some(Instant::now());
            st.running = false;
        };
        match tokio::runtime::Handle::try_current() {
            Ok(rt) => {
                rt.spawn_blocking(work);
            }
            Err(_) => work(),
        }
    }
}

pub struct ScanSource(pub Arc<FolderScan>);

impl AlbumSource for ScanSource {
    fn album(&self, id: &str) -> Option<AlbumInfo> {
        self.0.snapshot().get(id).cloned()
    }

    fn albums_missing_covers(&self) -> Vec<AlbumInfo> {
        let mut v: Vec<AlbumInfo> = self
            .0
            .snapshot()
            .values()
            .filter(|a| a.cover.needs_cover())
            .cloned()
            .collect();
        v.sort_by(|a, b| (&a.artist, &a.title).cmp(&(&b.artist, &b.title)));
        v
    }

    fn cover_changed(&self, id: &str) {
        let scan = &self.0;
        let mut st = scan.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(album) = st.albums.get(id).cloned() else {
            return;
        };
        let mut albums = (*st.albums).clone();
        let dir = scan.root.join(&album.dir);
        albums.insert(
            id.to_owned(),
            AlbumInfo {
                cover: folder_cover(&dir),
                ..album
            },
        );
        st.albums = Arc::new(albums);
    }

    fn ready(&self) -> bool {
        self.0
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .at
            .is_some()
    }
}

pub fn folder_id(rel: &Path) -> String {
    let digest = Sha256::digest(rel.to_string_lossy().as_bytes());
    digest[..8].iter().map(|b| format!("{b:02x}")).collect()
}

fn scan(root: &Path) -> HashMap<String, AlbumInfo> {
    let mut albums = HashMap::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    let mut visited = 0usize;
    while let Some((dir, depth)) = stack.pop() {
        visited += 1;
        if visited > MAX_FOLDERS {
            tracing::warn!("cover scan stopped after {MAX_FOLDERS} folders");
            break;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut has_audio = false;
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else { continue };
            let path = entry.path();
            if ft.is_dir() {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                let hidden =
                    name.starts_with('.') || (depth == 0 && crate::library::model::is_own(&name));
                if depth < MAX_DEPTH && !hidden {
                    stack.push((path, depth + 1));
                }
            } else if ft.is_file() && crate::library::files::is_audio(&path) {
                has_audio = true;
            }
        }
        if !has_audio || depth == 0 {
            continue;
        }
        let Ok(rel) = dir.strip_prefix(root) else {
            continue;
        };
        let name = |p: Option<&Path>| {
            p.and_then(Path::file_name)
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default()
        };
        let title = name(Some(rel));
        let artist = if depth >= 2 {
            name(rel.parent())
        } else {
            String::new()
        };
        let id = folder_id(rel);
        albums.insert(
            id.clone(),
            AlbumInfo {
                id,
                artist,
                title,
                dir: rel.to_path_buf(),
                mb_release_id: None,
                mb_release_group_id: None,
                cover: folder_cover(&dir),
            },
        );
    }
    albums
}

fn has_ext(path: &Path, exts: &[&str]) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| exts.iter().any(|x| e.eq_ignore_ascii_case(x)))
}

fn folder_cover(dir: &Path) -> CoverFlag {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return CoverFlag::Missing;
    };
    let mut best: Option<u32> = None;
    for entry in entries.flatten() {
        let path = entry.path();
        let stem = path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default()
            .to_ascii_lowercase();
        if !crate::library::art::NAMES.contains(&stem.as_str())
            || !has_ext(&path, &crate::library::art::EXTS)
        {
            continue;
        }
        if !entry.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let px = read_head(&path, 256 * 1024)
            .and_then(|b| super::image::dimensions(&b))
            .map_or(1, |(w, h)| w.min(h));
        best = Some(best.map_or(px, |b| b.max(px)));
    }
    best.map_or(CoverFlag::Missing, |px| CoverFlag::Present { px })
}

fn read_head(path: &Path, n: u64) -> Option<Vec<u8>> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).ok()?;
    let mut buf = Vec::new();
    file.take(n).read_to_end(&mut buf).ok()?;
    Some(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folders_with_audio_are_albums_and_folder_images_count() {
        let root = std::env::temp_dir().join(format!("tonearm-scan-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for (dir, files) in [
            ("Artist A/First", vec!["01.flac", "02.flac"]),
            ("Artist A/Second", vec!["01.mp3", "cover.jpg"]),
            ("Artist B/Big", vec!["01.flac", "Folder.PNG"]),
            ("Artist B/Notes", vec!["readme.txt"]),
            ("Artist C/Ogg", vec!["01.oga", "cover.webp"]),
            ("Artist C/Dsd", vec!["01.dff"]),
        ] {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            for f in files {
                let bytes = match f {
                    "cover.jpg" => {
                        crate::covers::image::sample(300, 300, ::image::ImageFormat::Jpeg)
                    }
                    "Folder.PNG" => {
                        crate::covers::image::sample(800, 600, ::image::ImageFormat::Png)
                    }
                    "cover.webp" => {
                        crate::covers::image::sample(500, 500, ::image::ImageFormat::WebP)
                    }
                    _ => b"audio".to_vec(),
                };
                std::fs::write(root.join(dir).join(f), bytes).unwrap();
            }
        }
        let src = ScanSource(FolderScan::scan_now(root.clone()));
        let missing = src.albums_missing_covers();
        let names: Vec<(&str, &str)> = missing
            .iter()
            .map(|a| (a.artist.as_str(), a.title.as_str()))
            .collect();
        assert_eq!(
            names,
            vec![
                ("Artist A", "First"),
                ("Artist A", "Second"),
                ("Artist C", "Dsd")
            ]
        );
        assert_eq!(missing[0].cover, CoverFlag::Missing);
        assert_eq!(missing[1].cover, CoverFlag::Present { px: 300 });
        let big = src.album(&folder_id(Path::new("Artist B/Big"))).unwrap();
        assert_eq!(big.cover, CoverFlag::Present { px: 600 });
        let ogg = src.album(&folder_id(Path::new("Artist C/Ogg"))).unwrap();
        assert_eq!(ogg.cover, CoverFlag::Present { px: 500 });
        let dsd = src.album(&folder_id(Path::new("Artist C/Dsd"))).unwrap();
        assert_eq!(dsd.cover, CoverFlag::Missing);
        let first = missing[0].clone();
        std::fs::write(
            root.join(&first.dir).join("cover.jpg"),
            crate::covers::image::sample(700, 700, ::image::ImageFormat::Jpeg),
        )
        .unwrap();
        src.cover_changed(&first.id);
        assert_eq!(
            src.album(&first.id).unwrap().cover,
            CoverFlag::Present { px: 700 }
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
