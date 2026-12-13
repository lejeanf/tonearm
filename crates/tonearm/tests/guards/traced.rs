use std::path::Path;
use std::process::{Command, Output};

use crate::app::Error;

pub const DIR: &str = "TONEARM_GUARD_DIR";

pub fn run(child: &str, dir: &Path, strace: &[&str]) -> Result<Output, Error> {
    Command::new("strace")
        .args(["-f", "-qq"])
        .args(strace)
        .arg(std::env::current_exe()?)
        .args([
            child,
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(DIR, dir)
        .output()
        .map_err(|e| format!("this guard needs strace (apt-get install strace): {e}").into())
}

pub fn words(out: &Output) -> String {
    format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    )
}

pub fn mark(dir: &Path, name: &str) -> Result<(), Error> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let marks = dir.join("marks");
    std::fs::create_dir_all(&marks)?;
    std::fs::File::create(marks.join(format!("{n:03}.{}", name.replace('/', "_"))))?;
    Ok(())
}

pub fn child_dir() -> Option<std::path::PathBuf> {
    std::env::var_os(DIR).map(Into::into)
}
