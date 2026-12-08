//! Writing `cover.jpg`: the only place Tonearm changes the music library (PLAN §8,
//! `docs/ARCHITECTURE.md` › Security model). Every rule is enforced here, in code:
//!
//! - **Under the root.** The album folder is canonicalised (every symlink resolved) and must
//!   be strictly inside the canonical music root, and a folder.
//! - **No symlink races.** The folder is then opened without following a last-component
//!   symlink, and the folder actually opened is checked again through `/proc/self/fd`: a
//!   folder swapped for a link between the check and the open is caught, and every later step
//!   goes through that open folder, never through the path again.
//! - **One file name.** Only `cover.jpg` is written (plus its temporary file, created with
//!   `O_EXCL` next to it so the rename stays on one file system).
//! - **Only our own images.** The bytes must be a JPEG under the size cap; callers pass what
//!   [`super::image::make`] encoded, never bytes from outside.
//! - **Atomic.** Temporary file, `fsync`, rename, `fsync` of the folder: a crash leaves the
//!   old cover or the new one, never half of one.
//! - **Never over a cover without confirmation**, never over anything that is not a plain
//!   file (a link, a folder), and the previous cover is kept (outside the library) for undo.

use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};

use crate::net::Kind;

/// The one file name written into the library.
pub const FILE_NAME: &str = "cover.jpg";

/// Why a write was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WriteError {
    /// The folder is not inside the music root (or it is the root itself).
    Outside,
    /// The folder does not exist or is not a folder.
    NotAFolder,
    /// A `cover.jpg` is there and replacing it was not confirmed.
    Exists,
    /// `cover.jpg` is a link, a folder or something else than a plain file.
    NotAFile,
    /// The bytes are not a JPEG Tonearm made, or too big.
    BadImage,
    /// Undo: the cover changed since it was written.
    Changed,
    /// The music folder cannot be written (a read-only mount, or no permission).
    ReadOnly,
    Io(String),
}

impl std::fmt::Display for WriteError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Outside => "the album folder is outside the music folder",
            Self::NotAFolder => "the album folder cannot be found",
            Self::Exists => "the album already has a cover.jpg: confirm to replace it",
            Self::NotAFile => "cover.jpg in the album folder is not a plain file",
            Self::BadImage => "the cover is not a valid image",
            Self::Changed => "the cover was changed since: nothing was undone",
            Self::ReadOnly => {
                "the music folder is read-only on this server: Tonearm cannot write cover.jpg"
            }
            Self::Io(e) => return write!(f, "the cover could not be written: {e}"),
        })
    }
}

impl std::error::Error for WriteError {}

fn io(e: std::io::Error) -> WriteError {
    match e.kind() {
        std::io::ErrorKind::ReadOnlyFilesystem | std::io::ErrorKind::PermissionDenied => {
            WriteError::ReadOnly
        }
        kind => WriteError::Io(kind.to_string()),
    }
}

/// What a write did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The cover that was replaced, when there was one (to keep for undo).
    pub previous: Option<Vec<u8>>,
}

/// The canonical album folder: `dir` (absolute, or relative to `root`) with every link
/// resolved, strictly under the canonical `root`.
pub fn album_folder(root: &Path, dir: &Path) -> Result<PathBuf, WriteError> {
    let root = root.canonicalize().map_err(|_| WriteError::NotAFolder)?;
    if dir.is_relative()
        && dir
            .components()
            .any(|c| !matches!(c, Component::Normal(_) | Component::CurDir))
    {
        // `..`, a drive prefix, or a root inside a relative path: never needed, always refused.
        return Err(WriteError::Outside);
    }
    let joined = if dir.is_absolute() {
        dir.to_path_buf()
    } else {
        root.join(dir)
    };
    let real = joined.canonicalize().map_err(|_| WriteError::NotAFolder)?;
    if real == root || !real.starts_with(&root) {
        return Err(WriteError::Outside);
    }
    if !real.is_dir() {
        return Err(WriteError::NotAFolder);
    }
    Ok(real)
}

/// An album folder, open, and checked to be the one we meant.
struct OpenFolder {
    /// Kept open: `/proc/self/fd/N` points at it as long as it lives.
    _dir: File,
    /// The path every file operation goes through (`/proc/self/fd/N` on Linux).
    base: PathBuf,
}

impl OpenFolder {
    fn open(root: &Path, dir: &Path) -> Result<Self, WriteError> {
        let real = album_folder(root, dir)?;
        let canonical_root = root.canonicalize().map_err(|_| WriteError::NotAFolder)?;
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let dir_file = options.open(&real).map_err(|_| WriteError::NotAFolder)?;
        let base = Self::verified_base(&dir_file, &real, &canonical_root)?;
        Ok(Self {
            _dir: dir_file,
            base,
        })
    }

    /// On Linux: the open folder's `/proc/self/fd` path, after checking that it really is
    /// `real` (inside the root). Elsewhere: `real` itself.
    #[cfg(target_os = "linux")]
    fn verified_base(dir: &File, real: &Path, root: &Path) -> Result<PathBuf, WriteError> {
        use std::os::fd::AsRawFd as _;
        let fd_path = PathBuf::from(format!("/proc/self/fd/{}", dir.as_raw_fd()));
        match std::fs::read_link(&fd_path) {
            Ok(target) => {
                if target != real || target == root || !target.starts_with(root) {
                    return Err(WriteError::Outside);
                }
                Ok(fd_path)
            }
            // No /proc (an unusual sandbox): the canonical path, already checked.
            Err(_) => Ok(real.to_path_buf()),
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn verified_base(_dir: &File, real: &Path, _root: &Path) -> Result<PathBuf, WriteError> {
        Ok(real.to_path_buf())
    }

    fn cover(&self) -> PathBuf {
        self.base.join(FILE_NAME)
    }

    /// The current cover: `None` when there is none; refused when it is not a plain file.
    fn read_cover(&self) -> Result<Option<Vec<u8>>, WriteError> {
        let path = self.cover();
        match std::fs::symlink_metadata(&path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(io(e)),
            Ok(m) if !m.file_type().is_file() => return Err(WriteError::NotAFile),
            Ok(_) => {}
        }
        let mut options = OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let mut file = options.open(&path).map_err(|_| WriteError::NotAFile)?;
        if !file.metadata().map_err(io)?.is_file() {
            return Err(WriteError::NotAFile);
        }
        let mut bytes = Vec::new();
        Read::by_ref(&mut file)
            .take(super::image::MAX_INPUT_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io)?;
        Ok(Some(bytes))
    }

    /// Temporary file, `fsync`, rename over `cover.jpg`, `fsync` of the folder.
    fn replace_cover(&self, jpeg: &[u8]) -> Result<(), WriteError> {
        let tmp = self.base.join(format!(
            ".{FILE_NAME}.tonearm-{}-{:x}",
            std::process::id(),
            nonce()
        ));
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt as _;
            options
                .mode(0o644)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
        }
        let result = (|| {
            let mut file = options.open(&tmp)?;
            // The service runs with `UMask=0077`; MPD and file shares must still read the
            // cover, so the mode is set on the open file, past the umask.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
            }
            file.write_all(jpeg)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(&tmp, self.cover())
        })();
        if let Err(e) = result {
            let _ = std::fs::remove_file(&tmp);
            return Err(io(e));
        }
        // The rename is durable once the folder is synced; a failure here is not fatal.
        if let Ok(d) = File::open(&self.base) {
            let _ = d.sync_all();
        }
        Ok(())
    }
}

fn nonce() -> u64 {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        return u64::from(std::process::id());
    }
    u64::from_le_bytes(b)
}

/// Bytes that may be written: a JPEG within the cap.
fn check_jpeg(jpeg: &[u8]) -> Result<(), WriteError> {
    if jpeg.len() > super::image::MAX_COVER_BYTES || Kind::sniff(jpeg) != Some(Kind::Jpeg) {
        return Err(WriteError::BadImage);
    }
    super::image::dimensions(jpeg).ok_or(WriteError::BadImage)?;
    Ok(())
}

/// Writes `jpeg` as `cover.jpg` in the album folder `dir` under `root`. Blocking.
pub fn write_cover(
    root: &Path,
    dir: &Path,
    jpeg: &[u8],
    replace: bool,
) -> Result<Written, WriteError> {
    check_jpeg(jpeg)?;
    let folder = OpenFolder::open(root, dir)?;
    let previous = folder.read_cover()?;
    if previous.is_some() && !replace {
        return Err(WriteError::Exists);
    }
    folder.replace_cover(jpeg)?;
    Ok(Written { previous })
}

/// Puts back what was there before Tonearm wrote `written`: the `previous` cover, or no
/// cover at all. Refused when `cover.jpg` is no longer what Tonearm wrote. Blocking.
pub fn undo(
    root: &Path,
    dir: &Path,
    written: &[u8],
    previous: Option<&[u8]>,
) -> Result<(), WriteError> {
    let folder = OpenFolder::open(root, dir)?;
    match folder.read_cover()? {
        Some(now) if now == written => {}
        _ => return Err(WriteError::Changed),
    }
    match previous {
        // The old file was a cover someone else made: it is put back byte for byte, but only
        // if it still looks like an image.
        Some(old) => {
            if old.len() > super::image::MAX_INPUT_BYTES
                || Kind::sniff(old).is_none_or(|k| k == Kind::Ico)
            {
                return Err(WriteError::BadImage);
            }
            folder.replace_cover(old)
        }
        None => std::fs::remove_file(folder.cover()).map_err(io),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::covers::image::{make, sample};

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!(
            "tonearm-cover-{name}-{}-{:x}",
            std::process::id(),
            nonce()
        ));
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn jpeg() -> Vec<u8> {
        make(&sample(32, 32, ::image::ImageFormat::Png), None)
            .unwrap()
            .cover
    }

    fn files(dir: &Path) -> Vec<String> {
        let mut v: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }

    #[test]
    fn a_cover_is_written_atomically_with_nothing_left_behind() {
        let root = temp("write");
        std::fs::create_dir_all(root.join("Artist/Album")).unwrap();
        let w = write_cover(&root, Path::new("Artist/Album"), &jpeg(), false).unwrap();
        assert_eq!(w.previous, None);
        assert_eq!(files(&root.join("Artist/Album")), vec!["cover.jpg"]);
        assert_eq!(
            std::fs::read(root.join("Artist/Album/cover.jpg")).unwrap(),
            jpeg()
        );
        // An absolute folder under the root works too.
        write_cover(&root, &root.join("Artist/Album"), &jpeg(), true).unwrap();
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_that_cannot_be_written_says_so() {
        use std::os::unix::fs::PermissionsExt as _;
        if unsafe { libc::geteuid() } == 0 {
            return;
        }
        let root = temp("readonly");
        let album = root.join("Artist/Album");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::set_permissions(&album, std::fs::Permissions::from_mode(0o555)).unwrap();
        let r = write_cover(&root, Path::new("Artist/Album"), &jpeg(), false);
        std::fs::set_permissions(&album, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(r.unwrap_err(), WriteError::ReadOnly);
        assert!(WriteError::ReadOnly.to_string().contains("read-only"));
        assert!(files(&album).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn an_existing_cover_needs_confirmation_and_is_kept_for_undo() {
        let root = temp("exists");
        let album = root.join("A");
        std::fs::create_dir_all(&album).unwrap();
        std::fs::write(album.join("cover.jpg"), b"\xff\xd8\xffold").unwrap();
        let new = jpeg();
        assert_eq!(
            write_cover(&root, Path::new("A"), &new, false),
            Err(WriteError::Exists)
        );
        let w = write_cover(&root, Path::new("A"), &new, true).unwrap();
        assert_eq!(w.previous.as_deref(), Some(&b"\xff\xd8\xffold"[..]));
        undo(&root, Path::new("A"), &new, w.previous.as_deref()).unwrap();
        assert_eq!(
            std::fs::read(album.join("cover.jpg")).unwrap(),
            b"\xff\xd8\xffold"
        );
        // Undo of a first cover removes it; undo after a change is refused.
        std::fs::remove_file(album.join("cover.jpg")).unwrap();
        write_cover(&root, Path::new("A"), &new, false).unwrap();
        std::fs::write(album.join("cover.jpg"), b"\xff\xd8\xffother").unwrap();
        assert_eq!(
            undo(&root, Path::new("A"), &new, None),
            Err(WriteError::Changed)
        );
        std::fs::write(album.join("cover.jpg"), &new).unwrap();
        undo(&root, Path::new("A"), &new, None).unwrap();
        assert!(files(&album).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn path_traversal_is_refused() {
        let base = temp("trav");
        let root = base.join("music");
        std::fs::create_dir_all(root.join("A")).unwrap();
        std::fs::create_dir_all(base.join("elsewhere")).unwrap();
        for bad in ["../elsewhere", "A/../../elsewhere", "", ".", "A/.."] {
            let got = write_cover(&root, Path::new(bad), &jpeg(), true);
            assert!(
                matches!(got, Err(WriteError::Outside | WriteError::NotAFolder)),
                "{bad:?}: {got:?}"
            );
        }
        assert_eq!(
            write_cover(&root, &base.join("elsewhere"), &jpeg(), true),
            Err(WriteError::Outside)
        );
        assert_eq!(
            write_cover(&root, Path::new("missing"), &jpeg(), true),
            Err(WriteError::NotAFolder)
        );
        assert!(files(&base.join("elsewhere")).is_empty());
        std::fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn only_our_own_jpeg_is_written() {
        let root = temp("bytes");
        std::fs::create_dir_all(root.join("A")).unwrap();
        for bad in [
            &b"<svg/>"[..],
            b"\x89PNG\r\n\x1a\n",
            b"\xff\xd8\xffnot really",
        ] {
            assert_eq!(
                write_cover(&root, Path::new("A"), bad, true),
                Err(WriteError::BadImage)
            );
        }
        let mut huge = jpeg();
        huge.resize(crate::covers::image::MAX_COVER_BYTES + 1, 0);
        assert_eq!(
            write_cover(&root, Path::new("A"), &huge, true),
            Err(WriteError::BadImage)
        );
        assert!(files(&root.join("A")).is_empty());
        std::fs::remove_dir_all(root).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_never_lead_out_of_the_root() {
        use std::os::unix::fs::symlink;
        let base = temp("link");
        let root = base.join("music");
        let outside = base.join("outside");
        std::fs::create_dir_all(root.join("Real")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        // An album folder that is a link to a folder outside the root.
        symlink(&outside, root.join("Escape")).unwrap();
        assert_eq!(
            write_cover(&root, Path::new("Escape"), &jpeg(), true),
            Err(WriteError::Outside)
        );
        // A parent component that is a link out of the root.
        std::fs::create_dir_all(outside.join("Sub")).unwrap();
        assert_eq!(
            write_cover(&root, Path::new("Escape/Sub"), &jpeg(), true),
            Err(WriteError::Outside)
        );
        // cover.jpg itself a link to a file outside: refused, and the target is untouched.
        std::fs::write(outside.join("secret.jpg"), b"keep").unwrap();
        symlink(outside.join("secret.jpg"), root.join("Real/cover.jpg")).unwrap();
        assert_eq!(
            write_cover(&root, Path::new("Real"), &jpeg(), true),
            Err(WriteError::NotAFile)
        );
        assert_eq!(std::fs::read(outside.join("secret.jpg")).unwrap(), b"keep");
        // A link inside the root to another album inside the root is fine.
        symlink(root.join("Real"), root.join("Alias")).unwrap();
        std::fs::remove_file(root.join("Real/cover.jpg")).unwrap();
        write_cover(&root, Path::new("Alias"), &jpeg(), false).unwrap();
        assert!(root.join("Real/cover.jpg").is_file());
        // A link to the root itself is the root: refused.
        symlink(&root, root.join("Up")).unwrap();
        assert_eq!(
            write_cover(&root, Path::new("Up"), &jpeg(), true),
            Err(WriteError::Outside)
        );
        assert_eq!(files(&outside), vec!["Sub", "secret.jpg"]);
        std::fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_cover_jpg_is_not_replaced() {
        let root = temp("dir");
        std::fs::create_dir_all(root.join("A/cover.jpg")).unwrap();
        assert_eq!(
            write_cover(&root, Path::new("A"), &jpeg(), true),
            Err(WriteError::NotAFile)
        );
        std::fs::remove_dir_all(root).unwrap();
    }
}
