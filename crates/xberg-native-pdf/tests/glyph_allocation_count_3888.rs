//! The glyph-level extraction path must not allocate per glyph: the allocations a page costs grow
//! with its number of show-text operators, not with the glyphs inside one (#3888). Own binary, so
//! the counting allocator sees only this test.

#[path = "common/glyph_pin_pdf.rs"]
mod glyph_pin_pdf;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use glyph_pin_pdf::glyph_pin_pdf;
use xberg_native_pdf::document::PdfDocument;

struct Counting;

static ALLOCATIONS: AtomicUsize = AtomicUsize::new(0);

// SAFETY: every operation delegates unchanged to System; the counter does not allocate.
#[allow(
    unsafe_code,
    reason = "counting real allocations requires delegating the GlobalAlloc interface"
)]
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        ALLOCATIONS.fetch_add(1, Ordering::Relaxed);
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

#[global_allocator]
static GLOBAL: Counting = Counting;

/// One font, one `Tj` of `glyphs` bytes: the simple font's ToUnicode maps byte 1 to a ligature and
/// byte 2 to U+FFFD, so the run takes the multi-char and unmapped branches too.
fn allocations_for(font: &str, glyphs: usize) -> usize {
    let body = "ab\\001c\\002d e".repeat(glyphs / 8);
    let content = format!("BT /{font} 12 Tf 72 700 Td ({body}) Tj ET");
    let document = PdfDocument::from_bytes(glyph_pin_pdf(&content)).expect("open fixture");
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let chars = document.extract_chars(0).expect("extract_chars");
    let used = ALLOCATIONS.load(Ordering::Relaxed) - before;
    assert!(chars.len() >= glyphs / 2, "the run produced {} chars", chars.len());
    used
}

#[test]
fn glyph_extraction_does_not_allocate_per_glyph() {
    for font in ["F1", "F2"] {
        allocations_for(font, 500);
        let small = allocations_for(font, 500);
        let large = allocations_for(font, 4500);
        let per_glyph = large.saturating_sub(small) as f64 / 4000.0;
        assert!(
            per_glyph < 0.1,
            "{font}: {per_glyph:.3} allocations per glyph ({small} for 500 glyphs, {large} for 4500)"
        );
    }
}
