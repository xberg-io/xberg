//! The shared unmapped-glyph helper hands its fallback text to the caller as a borrow, so a run of
//! codes that no font map resolves allocates nothing per glyph (#4181). The Type 3 font of the
//! fixture has a ToUnicode map without these codes, so every code of the run reaches the fallback.
//! Own binary, so the counting allocator sees only this test.

#[path = "common/fallback_pin_pdf.rs"]
mod fallback_pin_pdf;

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use fallback_pin_pdf::fallback_pin_pdf;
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

/// One Tj of `glyphs` codes the Type 3 font has no mapping for, so each reaches the fallback: letters, and the degree and currency
/// signs its symbol tables map.
fn allocations_for(glyphs: usize) -> usize {
    let body = "AB\\260\\243\\245\\242CD".repeat(glyphs / 8);
    let content = format!("BT /F4 12 Tf 72 700 Td ({body}) Tj ET");
    let document = PdfDocument::from_bytes(fallback_pin_pdf(&content)).expect("open fixture");
    let before = ALLOCATIONS.load(Ordering::Relaxed);
    let chars = document.extract_chars(0).expect("extract_chars");
    let used = ALLOCATIONS.load(Ordering::Relaxed) - before;
    assert_eq!(chars.len(), glyphs, "the run produced {} chars", chars.len());
    assert!(
        chars
            .iter()
            .take(8)
            .map(|c| c.char)
            .eq("AB\u{B0}\u{A3}\u{A5}\u{A2}CD".chars())
    );
    used
}

#[test]
fn unmapped_glyph_fallback_does_not_allocate_per_glyph() {
    allocations_for(400);
    let small = allocations_for(400);
    let large = allocations_for(4400);
    let per_glyph = large.saturating_sub(small) as f64 / 4000.0;
    assert!(
        per_glyph < 0.1,
        "{per_glyph:.3} allocations per glyph ({small} for 400 glyphs, {large} for 4400)"
    );
}
