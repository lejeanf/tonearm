use std::path::Path;

use crate::fileerror::FileError;

pub const RESERVE: u64 = 2 * 1024 * 1024 * 1024;
const CACHE_RESERVE: u64 = 64 * 1024 * 1024;
const COPY_FLOOR: u64 = 64 * 1024 * 1024;
const MOST_OF_DISK: u64 = 20;
const LEAST: u64 = 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Disk {
    pub free: u64,
    pub total: u64,
    pub out_of_files: bool,
}

impl Disk {
    fn keeps(self, reserve: u64, bytes: u64) -> bool {
        let reserve = reserve.min(self.total / MOST_OF_DISK);
        !self.out_of_files && self.free >= bytes.saturating_add(reserve)
    }

    pub fn is_low(self) -> bool {
        !self.keeps(RESERVE, 0)
    }

    pub fn is_roomy(self) -> bool {
        let reserve = RESERVE.min(self.total / MOST_OF_DISK);
        !self.out_of_files && self.free >= reserve.saturating_add(reserve / 2)
    }

    pub fn is_full(self) -> bool {
        self.out_of_files || self.free < LEAST
    }
}

#[cfg(test)]
thread_local! {
    static PRETEND: std::cell::Cell<Option<Disk>> = const { std::cell::Cell::new(None) };
}

#[cfg(test)]
pub fn pretend<T>(disk: Disk, run: impl FnOnce() -> T) -> T {
    PRETEND.set(Some(disk));
    let out = run();
    PRETEND.set(None);
    out
}

pub fn disk(path: &Path) -> Option<Disk> {
    #[cfg(test)]
    if let Some(d) = PRETEND.get() {
        return Some(d);
    }
    measured(path)
}

#[cfg(unix)]
fn measured(path: &Path) -> Option<Disk> {
    use std::os::unix::ffi::OsStrExt as _;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut found = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is NUL-terminated and `found` is a statvfs the call may write.
    if unsafe { libc::statvfs(path.as_ptr(), found.as_mut_ptr()) } != 0 {
        return None;
    }
    // SAFETY: statvfs returned 0, so it filled `found`.
    let s = unsafe { found.assume_init() };
    let block = s.f_frsize;
    Some(Disk {
        free: s.f_bavail.saturating_mul(block),
        total: s.f_blocks.saturating_mul(block),
        out_of_files: s.f_files > 0 && s.f_favail == 0,
    })
}

#[cfg(not(unix))]
fn measured(_: &Path) -> Option<Disk> {
    None
}

pub fn room_for(dir: &Path, bytes: u64) -> Result<(), FileError> {
    match disk(dir) {
        Some(d) if !d.keeps(RESERVE, bytes) => Err(FileError::LowSpace),
        _ => Ok(()),
    }
}

pub fn room_for_copy(dir: &Path, bytes: u64) -> Result<(), FileError> {
    match disk(dir) {
        Some(d) if !d.keeps(COPY_FLOOR, bytes) => Err(FileError::NoRoom),
        _ => Ok(()),
    }
}

pub fn cache_room(dir: &Path, bytes: usize) -> bool {
    disk(dir).is_none_or(|d| d.keeps(CACHE_RESERVE, bytes as u64))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1024 * 1024 * 1024;

    fn with(free: u64, total: u64) -> Disk {
        Disk {
            free,
            total,
            out_of_files: false,
        }
    }

    #[test]
    fn the_reserve_is_kept_after_the_file_is_written_and_a_small_disk_keeps_a_twentieth() {
        let big = with(3 * GB, 4000 * GB);
        assert!(big.keeps(RESERVE, GB));
        assert!(!big.keeps(RESERVE, GB + 1));
        let small = with(GB, 10 * GB);
        assert!(small.keeps(RESERVE, GB / 2));
        assert!(!small.keeps(RESERVE, GB / 2 + 1));
        assert!(!with(GB, 10 * GB).keeps(RESERVE, u64::MAX));
    }

    #[test]
    fn a_roomy_disk_has_half_the_reserve_on_top() {
        let big = 4000 * GB;
        assert!(!with(3 * GB - 1, big).is_roomy() && with(3 * GB, big).is_roomy());
        let small = 20 * GB;
        assert!(!with(GB + GB / 2 - 1, small).is_roomy());
        assert!(with(GB + GB / 2, small).is_roomy());
        let no_files = Disk {
            out_of_files: true,
            ..with(GB, GB)
        };
        assert!(!no_files.is_roomy());
    }

    #[test]
    fn a_disk_without_bytes_or_without_file_entries_is_full() {
        assert!(with(LEAST - 1, GB).is_full());
        assert!(!with(LEAST, GB).is_full());
        let no_files = Disk {
            out_of_files: true,
            ..with(GB, GB)
        };
        assert!(no_files.is_full() && !no_files.keeps(RESERVE, 0));
    }

    #[test]
    fn a_copy_that_replaces_its_file_may_use_the_reserve_down_to_a_floor() {
        const MB: u64 = 1024 * 1024;
        let dir = Path::new("/anywhere");
        pretend(with(GB, 4000 * GB), || {
            assert_eq!(room_for(dir, GB / 2), Err(FileError::LowSpace));
            assert_eq!(room_for_copy(dir, GB / 2), Ok(()));
            assert_eq!(room_for_copy(dir, GB - 64 * MB), Ok(()));
            assert_eq!(room_for_copy(dir, GB - 64 * MB + 1), Err(FileError::NoRoom));
            assert_eq!(room_for_copy(dir, u64::MAX), Err(FileError::NoRoom));
        });
        pretend(with(100 * MB, 200 * MB), || {
            assert_eq!(room_for_copy(dir, 90 * MB), Ok(()));
            assert_eq!(room_for_copy(dir, 90 * MB + 1), Err(FileError::NoRoom));
        });
        let no_files = Disk {
            out_of_files: true,
            ..with(GB, 4000 * GB)
        };
        assert_eq!(
            pretend(no_files, || room_for_copy(dir, 1)),
            Err(FileError::NoRoom)
        );
        assert_eq!(
            room_for_copy(Path::new("/no/such/folder"), u64::MAX),
            Ok(())
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_folder_has_a_disk_and_a_missing_one_has_none() {
        let here = disk(&std::env::temp_dir()).unwrap();
        assert!(here.total >= here.free && here.total > 0, "{here:?}");
        assert_eq!(disk(Path::new("/no/such/folder")), None);
    }
}
