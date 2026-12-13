#[path = "support/tag_audio.rs"]
mod audio;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};

use audio::{EVERY, Folder, Kind};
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

static MEASURED: OnceLock<Vec<Held>> = OnceLock::new();

const SOUND: usize = 8 << 20;
const SERVICE_LIMIT: usize = 256_000_000;
const REST_OF_THE_SERVER: usize = 64 << 20;
const LARGEST_BUFFERED: usize = 64 << 20;

fn peak(act: impl FnOnce()) -> usize {
    let before = NOW.load(Ordering::Relaxed);
    PEAK.store(before, Ordering::Relaxed);
    act();
    PEAK.load(Ordering::Relaxed).saturating_sub(before)
}

struct Held {
    kind: Kind,
    size: usize,
    reading: usize,
    writing: usize,
}

fn measured(kind: Kind) -> Held {
    let folder = Folder::new("memory");
    let path = folder.put(kind.file(), &kind.build(SOUND));
    let size = std::fs::metadata(&path).expect("size").len() as usize;
    let reading = peak(|| {
        tags::read(&path, &[Field::Title]).expect("read");
    });
    let writing = peak(|| {
        let edits = vec![(Field::Title, vec!["A new title".to_owned()])];
        tags::write(&path, &edits).expect("write");
    });
    Held {
        kind,
        size,
        reading,
        writing,
    }
}

fn every_format() -> &'static [Held] {
    MEASURED.get_or_init(|| {
        let held: Vec<Held> = EVERY.into_iter().map(measured).collect();
        for h in &held {
            println!(
                "{:?}: file {:.1} MiB, a read holds {:.2} times it, a write {:.2} times",
                h.kind,
                h.size as f64 / f64::from(1 << 20),
                h.reading as f64 / h.size as f64,
                h.writing as f64 / h.size as f64,
            );
        }
        held
    })
}

fn streamed(kind: Kind) -> bool {
    matches!(kind, Kind::Mp3V23 | Kind::Mp3V24 | Kind::Flac)
}

#[test]
fn a_streamed_format_is_read_and_written_in_a_fraction_of_its_size() {
    for h in every_format().iter().filter(|h| streamed(h.kind)) {
        assert!(h.reading < h.size / 4, "{:?} read", h.kind);
        assert!(h.writing < h.size / 4, "{:?} write", h.kind);
    }
}

#[test]
fn a_buffered_format_holds_a_known_multiple_of_its_size() {
    for h in every_format().iter().filter(|h| !streamed(h.kind)) {
        assert!(h.reading < h.size * 3 / 2, "{:?} read", h.kind);
        assert!(h.writing < h.size * 5 / 2, "{:?} write", h.kind);
    }
}

#[test]
fn the_largest_accepted_file_fits_the_service_memory_limit() {
    let room = SERVICE_LIMIT - REST_OF_THE_SERVER;
    let mut too_big = Vec::new();
    for h in every_format().iter().filter(|h| !streamed(h.kind)) {
        let at_the_cap = h.writing as f64 / h.size as f64 * LARGEST_BUFFERED as f64;
        if at_the_cap > room as f64 {
            too_big.push(format!("{:?}: {:.0} MiB", h.kind, at_the_cap / 1_048_576.0));
        }
    }
    assert!(too_big.is_empty(), "\n{}", too_big.join("\n"));
}
