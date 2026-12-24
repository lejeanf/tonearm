use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use tokio::io::{AsyncReadExt, AsyncWriteExt};

pub struct FakeHttp {
    pub addr: std::net::SocketAddr,
    seen: Arc<Mutex<Vec<String>>>,
}

impl FakeHttp {
    pub async fn serve(
        answer: impl Fn(&str, &str) -> (u16, String) + Send + Sync + 'static,
    ) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind");
        let addr = listener.local_addr().expect("address");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (log, answer) = (seen.clone(), Arc::new(answer));
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let (log, answer) = (log.clone(), answer.clone());
                tokio::spawn(async move {
                    let mut raw = Vec::new();
                    let mut buf = [0u8; 4096];
                    loop {
                        let text = String::from_utf8_lossy(&raw).into_owned();
                        if let Some((head, body)) = text.split_once("\r\n\r\n") {
                            let length = head
                                .lines()
                                .filter_map(|l| l.split_once(':'))
                                .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
                                .and_then(|(_, v)| v.trim().parse().ok())
                                .unwrap_or(0);
                            if body.len() >= length {
                                break;
                            }
                        }
                        match s.read(&mut buf).await {
                            Ok(0) | Err(_) => return,
                            Ok(n) => raw.extend_from_slice(&buf[..n]),
                        }
                    }
                    let request = String::from_utf8_lossy(&raw).into_owned();
                    let mut first = request.split_whitespace();
                    let (method, target) = (
                        first.next().unwrap_or_default(),
                        first.next().unwrap_or_default(),
                    );
                    log.lock().expect("log").push(request.clone());
                    let (status, out) = answer(method, target);
                    let response = format!(
                        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{out}",
                        out.len()
                    );
                    let _ = s.write_all(response.as_bytes()).await;
                });
            }
        });
        Self { addr, seen }
    }

    pub fn requests(&self) -> Vec<String> {
        self.seen.lock().expect("log").clone()
    }
}

pub struct TempDir(PathBuf);

impl TempDir {
    pub fn new(tag: &str) -> Self {
        static N: AtomicU32 = AtomicU32::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("tonearm-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("temp dir");
        Self(dir)
    }
}

impl Deref for TempDir {
    type Target = Path;

    fn deref(&self) -> &Path {
        &self.0
    }
}

impl AsRef<Path> for TempDir {
    fn as_ref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[test]
fn the_directory_is_gone_after_drop() {
    let dir = TempDir::new("drop");
    let path = dir.to_path_buf();
    std::fs::create_dir(path.join("sub")).unwrap();
    std::fs::write(path.join("sub/file"), b"x").unwrap();
    drop(dir);
    assert!(!path.exists(), "{}", path.display());
}

#[cfg(target_os = "linux")]
pub fn resident(path: &Path) -> Option<u64> {
    use std::os::fd::AsRawFd as _;
    let file = std::fs::File::open(path).expect("open");
    let len = usize::try_from(file.metadata().expect("size").len()).expect("fits");
    // SAFETY: statfs fills the zeroed struct it is given for an open descriptor.
    let kind = unsafe {
        let mut found: libc::statfs = std::mem::zeroed();
        assert_eq!(libc::fstatfs(file.as_raw_fd(), &raw mut found), 0, "statfs");
        found.f_type
    };
    if len == 0 || kind == libc::TMPFS_MAGIC {
        println!("{}: not held on a disk, nothing to measure", path.display());
        return None;
    }
    // SAFETY: a read-only shared mapping of an open file, never read, unmapped before returning.
    let held = unsafe {
        let none = std::ptr::null_mut();
        let map = libc::mmap(
            none,
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            file.as_raw_fd(),
            0,
        );
        assert_ne!(map, libc::MAP_FAILED, "mmap");
        let page = usize::try_from(libc::sysconf(libc::_SC_PAGESIZE)).expect("page size");
        let mut seen = vec![0u8; len.div_ceil(page)];
        assert_eq!(libc::mincore(map, len, seen.as_mut_ptr()), 0, "mincore");
        libc::munmap(map, len);
        seen.iter().filter(|b| **b & 1 == 1).count() * page
    };
    Some(held as u64)
}

#[cfg(not(target_os = "linux"))]
pub fn resident(_: &Path) -> Option<u64> {
    None
}
