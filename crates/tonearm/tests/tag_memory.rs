mod support;

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use support::flac_of;
use tonearm::tidy::tags::{self, Field};

struct Counting;

thread_local! {
    static NOW: Cell<isize> = const { Cell::new(0) };
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn counted(by: isize) {
    let _ = NOW.try_with(|now| {
        now.set(now.get() + by);
        let _ = PEAK.try_with(|peak| peak.set(peak.get().max(now.get())));
    });
}

// SAFETY: every call goes to the system allocator unchanged; only sizes are counted.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        counted(layout.size().cast_signed());
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        counted(-layout.size().cast_signed());
        // SAFETY: the caller's contract is passed on as it is.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        counted(new_size.cast_signed() - layout.size().cast_signed());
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
    let before = NOW.get();
    PEAK.set(before);
    let done = tags::write(&path, &vec![(Field::Title, vec!["A new title".to_owned()])]);
    let peak = (PEAK.get() - before).cast_unsigned();
    assert!(done.is_ok(), "{name}: {done:?}");
    let now = tags::read(&path, &[Field::Title]).expect("read");
    assert_eq!(now[0].1, ["A new title"], "{name}");
    let _ = std::fs::remove_dir_all(dir);
    peak
}

#[test]
fn a_write_holds_a_small_part_of_the_file_in_memory() {
    let busy = Arc::new(AtomicBool::new(true));
    let (others, started) = (busy.clone(), std::sync::mpsc::channel());
    let elsewhere = std::thread::spawn(move || {
        while others.load(Ordering::Relaxed) {
            let held = std::hint::black_box(vec![1u8; SIZE]);
            let _ = started.0.send(held.len());
        }
    });
    started.1.recv().expect("another thread allocates");
    for (name, bytes) in [("a.flac", flac_of(SIZE)), ("a.mp3", mp3())] {
        let peak = peak_of(name, bytes);
        assert!(
            peak < SIZE / 8,
            "{name}: {} MiB held for a file of {} MiB",
            peak >> 20,
            SIZE >> 20
        );
    }
    busy.store(false, Ordering::Relaxed);
    elsewhere.join().expect("the other thread");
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
