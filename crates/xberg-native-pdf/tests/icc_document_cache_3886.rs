//! An embedded ICC profile stream is decoded once per document, not once per page or image
//! (GH#3886). The decode is counted as allocations of at least half the profile's decoded
//! size: every other buffer in these documents is far smaller.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::io::Write as _;

use flate2::Compression;
use flate2::write::ZlibEncoder;
use xberg_native_pdf::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

const PROFILE_BYTES: usize = 777_777;

thread_local! {
    static PROFILE_SIZED: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: every call forwards to `System`; only a thread-local counter is added.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        count(layout.size());
        // SAFETY: the caller's contract is passed through unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is passed through unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        count(new_size);
        // SAFETY: the caller's contract is passed through unchanged.
        unsafe { System.realloc(ptr, layout, new_size) }
    }
}

fn count(size: usize) {
    if size >= PROFILE_BYTES / 2 {
        let _ = PROFILE_SIZED.try_with(|count| count.set(count.get() + 1));
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn cmyk_profile() -> Vec<u8> {
    // Two random bits a byte: a fourfold compression ratio stays inside the decoder's
    // decompression-bomb limit, and the compressed bytes stay below the counted size. ~keep
    let mut state = 1u32;
    let mut profile: Vec<u8> = (0..PROFILE_BYTES)
        .map(|_| {
            state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            (state >> 30) as u8
        })
        .collect();
    profile[..128].fill(0);
    profile[8..12].copy_from_slice(&0x0400_0000u32.to_be_bytes());
    profile[12..16].copy_from_slice(b"prtr");
    profile[16..20].copy_from_slice(b"CMYK");
    profile[20..24].copy_from_slice(b"Lab ");
    profile[36..40].copy_from_slice(b"acsp");
    profile
}

fn flate(data: &[u8]) -> Vec<u8> {
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(data).expect("compress");
    encoder.finish().expect("compress")
}

fn stream(dict: &str, data: &[u8]) -> Vec<u8> {
    let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
    body.extend_from_slice(data);
    body.extend_from_slice(b"\nendstream");
    body
}

/// Two pages that each fill a rectangle in, and draw an image in, the same `/ICCBased` space.
fn two_page_pdf() -> Vec<u8> {
    two_page_pdf_with_image("[/ICCBased 6 0 R]", &[64u8; 16 * 16 * 4])
}

/// The same two pages, with the image in `image_space` holding `samples`. Object 8 is the
/// `/ICCBased` array, for an image space that reaches it indirectly.
fn two_page_pdf_with_image(image_space: &str, samples: &[u8]) -> Vec<u8> {
    let page = "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 40 40] /Contents 5 0 R \
                /Resources << /ColorSpace << /CS0 [/ICCBased 6 0 R] >> /XObject << /Im0 7 0 R >> >> >>";
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R 4 0 R] /Count 2 >>".to_vec(),
        page.as_bytes().to_vec(),
        page.as_bytes().to_vec(),
        stream(
            "",
            b"/CS0 cs 0.2 0.4 0.6 0.1 sc 0 0 20 20 re f q 16 0 0 16 20 20 cm /Im0 Do Q",
        ),
        stream("/N 4 /Filter /FlateDecode", &flate(&cmyk_profile())),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width 16 /Height 16 /BitsPerComponent 8 /ColorSpace {image_space}"
            ),
            samples,
        ),
        b"[/ICCBased 6 0 R]".to_vec(),
    ];
    let mut pdf = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (index, body) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.extend_from_slice(format!("{} 0 obj\n", index + 1).as_bytes());
        pdf.extend_from_slice(body);
        pdf.extend_from_slice(b"\nendobj\n");
    }
    let xref = pdf.len();
    pdf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        pdf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    let trailer = format!(
        "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
        objects.len() + 1
    );
    pdf.extend_from_slice(trailer.as_bytes());
    pdf
}

/// Profile-sized allocations made while `operation` runs on this thread.
fn profile_allocations(operation: impl FnOnce()) -> usize {
    PROFILE_SIZED.with(|count| count.set(0));
    operation();
    PROFILE_SIZED.with(Cell::get)
}

/// What one decode and parse of the profile allocates, so the tests below can ask for exactly one.
fn one_decode() -> usize {
    let doc = PdfDocument::from_bytes(two_page_pdf()).expect("open");
    let allocations = profile_allocations(|| {
        assert_eq!(doc.extract_images(0).expect("extract").len(), 1);
    });
    assert!(allocations > 0, "the profile decode must be visible to the counter");
    allocations
}

#[test]
fn images_on_two_pages_decode_their_shared_profile_once() {
    let once = one_decode();
    let doc = PdfDocument::from_bytes(two_page_pdf()).expect("open");
    let both = profile_allocations(|| {
        for page in 0..2 {
            assert_eq!(doc.extract_images(page).expect("extract").len(), 1);
        }
    });
    assert_eq!(both, once);
}

#[test]
fn indexed_images_on_two_pages_decode_their_shared_base_profile_once() {
    let once = one_decode();
    for space in [
        "[/Indexed [/ICCBased 6 0 R] 1 <00000000 40404040>]",
        "[/Indexed 8 0 R 1 <00000000 40404040>]",
    ] {
        let doc = PdfDocument::from_bytes(two_page_pdf_with_image(space, &[1u8; 16 * 16])).expect("open");
        let both = profile_allocations(|| {
            for page in 0..2 {
                assert_eq!(doc.extract_images(page).expect("extract").len(), 1);
            }
        });
        assert_eq!(both, once, "{space}");
    }
}

#[test]
fn rendering_two_pages_decodes_the_profile_as_often_as_rendering_one() {
    let render = |pages: std::ops::Range<usize>| {
        let doc = PdfDocument::from_bytes(two_page_pdf()).expect("open");
        profile_allocations(|| {
            for page in pages {
                render_page(&doc, page, &RenderOptions::default()).expect("render");
            }
        })
    };
    let one_page = render(0..1);
    assert!(one_page > 0, "the profile decode must be visible to the counter");
    assert_eq!(render(0..2), one_page);
}
