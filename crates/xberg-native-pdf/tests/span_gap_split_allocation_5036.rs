//! Splitting a tracked string at its glyph gaps must cost memory in proportion to the string, not
//! to its square: every glyph of such a string becomes its own span (#5036). Own binary, so the
//! counting allocator sees only this test.

#![allow(clippy::print_stdout)]

mod common;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

use xberg_native_pdf::document::PdfDocument;

struct Counting;

static BYTES: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every operation delegates unchanged to System; the counter does not allocate.
#[allow(
    unsafe_code,
    reason = "counting real allocations requires delegating the GlobalAlloc interface"
)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        BYTES.fetch_add(new_size, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// Bytes allocated per glyph to read one `TJ` string whose tracking puts a cell gap after every
/// glyph.
fn bytes_per_glyph(glyphs: usize) -> usize {
    let content = format!("BT /F1 1 Tf 3 Tc 10 100 Td [({})] TJ ET", "A".repeat(glyphs));
    let page = format!("/Type /Page /Parent 2 0 R /MediaBox [0 0 {} 792]", glyphs * 4 + 100);
    let pdf = common::build_minimal_pdf_raw(content.as_bytes(), page.as_bytes());
    let document = PdfDocument::from_bytes(pdf).expect("open fixture");
    let before = BYTES.load(Ordering::Relaxed);
    let started = Instant::now();
    let spans = document.extract_spans(0).expect("extract_spans");
    let elapsed = started.elapsed();
    let used = BYTES.load(Ordering::Relaxed) - before;
    assert_eq!(spans.len(), glyphs, "every glyph is its own span");
    println!("{glyphs} glyphs: {elapsed:?}, {used} bytes allocated");
    used / glyphs
}

#[test]
fn splitting_a_tracked_string_allocates_in_proportion_to_its_length() {
    bytes_per_glyph(500);
    let small = bytes_per_glyph(500);
    let large = bytes_per_glyph(2_000);
    assert!(
        large < small * 2,
        "{small} bytes per glyph for 500 glyphs, {large} for 2000"
    );
}
