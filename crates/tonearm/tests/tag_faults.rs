#![cfg(unix)]

#[path = "support/tag_audio.rs"]
mod audio;

use std::process::Command;

use audio::{EVERY, Folder, Kind};
use tonearm::fileerror::FileError;
use tonearm::tidy::tags::{self, Field};

fn with_file_size_limit<T>(bytes: u64, act: impl FnOnce() -> T) -> T {
    let mut was = libc::rlimit {
        rlim_cur: 0,
        rlim_max: 0,
    };
    // SAFETY: `was` is a valid place for the current limit.
    assert_eq!(unsafe { libc::getrlimit(libc::RLIMIT_FSIZE, &mut was) }, 0);
    let limit = libc::rlimit {
        rlim_cur: bytes,
        rlim_max: was.rlim_max,
    };
    // SAFETY: `limit` is a valid limit that only lowers the soft value.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &limit) }, 0);
    let out = act();
    // SAFETY: `was` is the limit read above.
    assert_eq!(unsafe { libc::setrlimit(libc::RLIMIT_FSIZE, &was) }, 0);
    out
}

fn grown(kind: Kind, limit: u64) -> (Result<(), FileError>, Vec<String>, bool) {
    let folder = Folder::new("faults");
    let original = kind.bytes();
    let path = folder.put(kind.file(), &original);
    let edits = vec![(Field::Title, vec!["long title ".repeat(2000)])];
    let done = with_file_size_limit(limit, || tags::write(&path, &edits));
    let kept = std::fs::read(&path).expect("read") == original;
    (done, folder.names(), kept)
}

const CHILD: &str = "TONEARM_FILE_SIZE_CHILD";

fn in_its_own_process(name: &str, body: impl FnOnce()) {
    if std::env::var_os(CHILD).is_some() {
        body();
        return;
    }
    let done = Command::new(std::env::current_exe().expect("this test binary"))
        .args([name, "--exact", "--nocapture"])
        .env(CHILD, "1")
        .output()
        .expect("child");
    let said = String::from_utf8_lossy(&done.stdout);
    println!("{said}");
    let errors = String::from_utf8_lossy(&done.stderr);
    assert!(
        done.status.success() && said.contains("1 passed"),
        "{said}\n{errors}"
    );
}

fn every_kind_out_of_room(mut check: impl FnMut(Kind, u64, FileError)) {
    // SAFETY: ignoring SIGXFSZ turns an oversized write into an error, with no handler to run.
    unsafe { libc::signal(libc::SIGXFSZ, libc::SIG_IGN) };
    for kind in EVERY {
        let len = kind.bytes().len() as u64;
        for limit in [0, len / 2, len - 1, len + 10, len + 4000] {
            let (done, names, kept) = grown(kind, limit);
            assert!(kept, "{kind:?} {limit}");
            assert_eq!(names, [kind.file()], "{kind:?} {limit}");
            check(kind, limit, done.expect_err("refused"));
        }
        let (done, names, _) = grown(kind, u64::from(u32::MAX));
        assert_eq!(done, Ok(()), "{kind:?}");
        assert_eq!(names, [kind.file()], "{kind:?}");
    }
}

#[test]
fn a_write_that_runs_out_of_room_leaves_the_file_and_no_copy() {
    in_its_own_process(
        "a_write_that_runs_out_of_room_leaves_the_file_and_no_copy",
        || {
            let mut failures = 0;
            every_kind_out_of_room(|_, _, _| failures += 1);
            println!("{failures} writes failed part way");
            assert_eq!(failures, EVERY.len() * 5);
        },
    );
}

#[test]
fn a_write_that_runs_out_of_room_is_offered_for_retry() {
    in_its_own_process("a_write_that_runs_out_of_room_is_offered_for_retry", || {
        let mut unretried = Vec::new();
        every_kind_out_of_room(|kind, limit, why| {
            if !why.worth_retrying() {
                unretried.push(format!("{kind:?} at {limit}: {why:?}"));
            }
        });
        assert!(unretried.is_empty(), "\n{}", unretried.join("\n"));
    });
}
