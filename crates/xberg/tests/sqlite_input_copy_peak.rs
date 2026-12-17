//! In-memory SQLite input is copied once, into SQLite's own buffer, and never into a Rust-heap
//! copy first (#3869).
//!
//! The binary has its own counting global allocator, so it runs as one test: other tests in
//! the same process would add their allocations to the count. SQLite allocates through the C
//! allocator, so its buffer is not counted here.
#![cfg(all(feature = "sqlite", feature = "tokio-runtime"))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use xberg::{ExtractInput, ExtractionConfig, extract};

struct Counting;

static CURRENT: AtomicUsize = AtomicUsize::new(0);
static PEAK: AtomicUsize = AtomicUsize::new(0);

fn grow(bytes: usize) {
    let current = CURRENT.fetch_add(bytes, Ordering::SeqCst) + bytes;
    PEAK.fetch_max(current, Ordering::SeqCst);
}

fn shrink(bytes: usize) {
    CURRENT.fetch_sub(bytes, Ordering::SeqCst);
}

// SAFETY: every method forwards to `System` with the caller's arguments unchanged and only
// updates two counters, so the `GlobalAlloc` contract of `System` carries over. ~keep
#[allow(unsafe_code)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() {
            grow(layout.size());
        }
        pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
        shrink(layout.size());
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // A moving realloc holds the old and the new block at once, so count both first. ~keep
        grow(new_size);
        let moved = unsafe { System.realloc(pointer, layout, new_size) };
        if moved.is_null() {
            shrink(new_size);
        } else {
            shrink(layout.size());
        }
        moved
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// A database that is almost all free pages: the file is large, the extracted table is tiny.
fn sparse_database(free_bytes: usize) -> Vec<u8> {
    let directory = tempfile::TempDir::new().unwrap();
    let path = directory.path().join("sparse.sqlite");
    let connection = rusqlite::Connection::open(&path).unwrap();
    connection
        .execute_batch(&format!(
            "PRAGMA auto_vacuum = NONE;
             CREATE TABLE records (value TEXT);
             INSERT INTO records VALUES ('kept');
             CREATE TABLE filler (value BLOB);
             INSERT INTO filler VALUES (zeroblob({free_bytes}));
             DROP TABLE filler;"
        ))
        .unwrap();
    drop(connection);
    std::fs::read(path).unwrap()
}

#[tokio::test]
async fn in_memory_sqlite_input_is_not_copied_on_the_rust_heap() {
    let database = sparse_database(32 * 1024 * 1024);
    let size = database.len();
    assert!(size > 32 * 1024 * 1024);
    let input = ExtractInput::from_bytes(database, "application/vnd.sqlite3", Some("sparse.sqlite".to_string()));
    let config = ExtractionConfig {
        use_cache: false,
        ..ExtractionConfig::default()
    };

    let base = CURRENT.load(Ordering::SeqCst);
    PEAK.store(base, Ordering::SeqCst);
    let result = extract(input, &config).await.unwrap();
    let peak = PEAK.load(Ordering::SeqCst) - base;

    assert_eq!(result.results[0].tables[0].cells, [["value"], ["kept"]]);
    assert!(peak < size / 2, "peak {peak} bytes above the {size} byte input");
}
