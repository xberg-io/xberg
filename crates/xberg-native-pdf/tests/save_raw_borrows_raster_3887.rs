//! Saving a raw raster that needs no conversion encodes it where it is instead of copying it
//! first (GH#3887). The copy is counted as an allocation of exactly the raster's size.

#![allow(unsafe_code)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use xberg_native_pdf::extractors::{ColorSpace, ImageData, PdfImage, PixelFormat};

const WIDTH: u32 = 523;
const HEIGHT: u32 = 401;

thread_local! {
    static RASTER_SIZE: Cell<usize> = const { Cell::new(usize::MAX) };
    static RASTER_SIZED: Cell<usize> = const { Cell::new(0) };
}

struct Counting;

// SAFETY: every call forwards to `System`; only thread-local counters are touched.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if RASTER_SIZE.try_with(Cell::get) == Ok(layout.size()) {
            let _ = RASTER_SIZED.try_with(|count| count.set(count.get() + 1));
        }
        // SAFETY: the caller's contract is passed through unchanged.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract is passed through unchanged.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

fn assert_saves_without_copying(color_space: ColorSpace, format: PixelFormat, channels: u32) {
    let len = (WIDTH * HEIGHT * channels) as usize;
    let pixels: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let image = PdfImage::new(
        WIDTH,
        HEIGHT,
        color_space,
        8,
        ImageData::Raw {
            pixels: pixels.clone(),
            format,
        },
    );
    let dir = tempfile::tempdir().expect("temp dir");
    for name in ["out.png", "out.jpg"] {
        let path = dir.path().join(name);
        RASTER_SIZE.with(|size| size.set(len));
        RASTER_SIZED.with(|count| count.set(0));
        if name.ends_with("png") {
            image.save_as_png(&path).expect("save PNG");
        } else {
            image.save_as_jpeg(&path).expect("save JPEG");
        }
        RASTER_SIZE.with(|size| size.set(usize::MAX));
        assert_eq!(RASTER_SIZED.with(Cell::get), 0, "{name} copied the raster");
    }
    let png = image::open(dir.path().join("out.png")).expect("reopen PNG");
    assert_eq!(png.as_bytes(), pixels.as_slice());
}

#[test]
fn saving_an_rgb_raster_does_not_copy_it() {
    assert_saves_without_copying(ColorSpace::DeviceRGB, PixelFormat::RGB, 3);
}

#[test]
fn saving_a_gray_raster_does_not_copy_it() {
    assert_saves_without_copying(ColorSpace::DeviceGray, PixelFormat::Grayscale, 1);
}
