//! Measures the live heap an image paint adds on a page with a CMYK sidecar, where the image's own
//! colour is mirrored into the sidecar (#3530). The raster workspace reservation for an image paint
//! counts the pixmap snapshots, so the mirror itself must work in place rather than buffer a write
//! per painted pixel.
//!
//! The binary has its own counting global allocator, so it runs as one test: other tests in the same
//! process would add their allocations to the count.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering};

use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::render_separations;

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

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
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

/// A 100 pt page whose `/Half` state declares transparency, so `render_separations` composites
/// through the CMYK sidecar. `/Im1` is a 2x2 opaque red DeviceRGB image.
fn page(content: &str) -> Vec<u8> {
    let red = "FF0000FF0000FF0000FF0000";
    let bodies = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 100 100] /Resources << \
         /ExtGState << /Half << /Type /ExtGState /ca 0.5 >> >> /XObject << /Im1 5 0 R >> >> \
         /Contents 4 0 R >>"
            .to_string(),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        format!(
            "<< /Type /XObject /Subtype /Image /Width 2 /Height 2 /ColorSpace /DeviceRGB /BitsPerComponent 8 \
             /Filter /ASCIIHexDecode /Length {} >>\nstream\n{red}>\nendstream",
            red.len() + 1
        ),
    ];
    let mut buf: Vec<u8> = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in bodies.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", index + 1).as_bytes());
    }
    let xref = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", bodies.len() + 1).as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            bodies.len() + 1
        )
        .as_bytes(),
    );
    buf
}

const DPI: u32 = 720;

fn peak_render(content: &str) -> usize {
    let doc = PdfDocument::from_bytes(page(content)).expect("parse");
    let before = CURRENT.load(Ordering::SeqCst);
    PEAK.store(before, Ordering::SeqCst);
    let plates = render_separations(&doc, 0, DPI).expect("render");
    let peak = PEAK.load(Ordering::SeqCst) - before;
    drop(plates);
    peak
}

#[test]
fn mirroring_an_image_into_the_sidecar_buffers_nothing_per_pixel() {
    let pixels = (100 * DPI as usize / 72).pow(2);
    // A plain fill of the same area takes the same canvas, sidecar and snapshot allocations. ~keep
    let fill = peak_render("1 0 0 rg 0 0 100 100 re f");
    let image = peak_render("q 100 0 0 100 0 0 cm /Im1 Do Q");
    let extra = image.saturating_sub(fill);
    assert!(
        extra <= pixels * 6,
        "the image paint held {extra} bytes over a fill of {pixels} pixels ({fill} vs {image})"
    );
}
