mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use support::flac_of;
use tonearm::tidy::tags::{self, Field};

struct Counting;

static NOW: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every call goes to the system allocator unchanged; only sizes are counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let now = NOW.fetch_add(layout.size(), Ordering::Relaxed) + layout.size();
        PEAK.fetch_max(now, Ordering::Relaxed);
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        NOW.fetch_sub(layout.size(), Ordering::Relaxed);
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        if new_size > layout.size() {
            let more = new_size - layout.size();
            let now = NOW.fetch_add(more, Ordering::Relaxed) + more;
            PEAK.fetch_max(now, Ordering::Relaxed);
        } else {
            NOW.fetch_sub(layout.size() - new_size, Ordering::Relaxed);
        }
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

const SIZE: usize = 48 << 20;

fn mp3() -> Vec<u8> {
    let mut frame = vec![0xFF, 0xFB, 0x90, 0x64];
    frame.resize(417, 0x55);
    frame.repeat(SIZE / 417)
}

fn peak_of(name: &str, bytes: Vec<u8>) -> usize {
    let dir = std::env::temp_dir().join(format!("tonearm-tag-memory-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    let path = dir.join(name);
    std::fs::write(&path, bytes).expect("write");
    let before = NOW.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    let done = tags::write(&path, &vec![(Field::Title, vec!["A new title".to_owned()])]);
    let peak = PEAK.load(Ordering::Relaxed) - before;
    assert!(done.is_ok(), "{name}: {done:?}");
    let now = tags::read(&path, &[Field::Title]).expect("read");
    assert_eq!(now[0].1, ["A new title"], "{name}");
    let _ = std::fs::remove_dir_all(dir);
    peak
}

#[test]
fn a_write_holds_a_small_part_of_the_file_in_memory() {
    for (name, bytes) in [("a.flac", flac_of(SIZE)), ("a.mp3", mp3())] {
        let peak = peak_of(name, bytes);
        assert!(
            peak < SIZE / 8,
            "{name}: {} MiB held for a file of {} MiB",
            peak >> 20,
            SIZE >> 20
        );
    }
}

#[test]
fn a_written_file_is_not_left_in_the_page_cache() {
    let dir = std::env::temp_dir().join(format!("tonearm-tag-cache-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("dir");
    for (name, bytes) in [("a.flac", flac_of(SIZE)), ("a.mp3", mp3())] {
        let path = dir.join(name);
        std::fs::write(&path, bytes).expect("write");
        tags::write(&path, &vec![(Field::Title, vec!["A new title".to_owned()])]).expect("written");
        let held = support::resident(&path);
        println!("{name}: {held:?} of {SIZE} bytes are in memory after the write");
        assert!(
            held.is_none_or(|h| h <= 2 << 20),
            "{name} left in memory: {held:?}"
        );
    }
    let _ = std::fs::remove_dir_all(dir);
}
