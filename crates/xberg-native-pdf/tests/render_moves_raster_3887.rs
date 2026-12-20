//! Rendering an unmasked raw image moves its raster into the decoded image instead of copying
//! it (GH#3887). Raster copies are counted as allocations of exactly the raster's size.

#![allow(unsafe_code)]
// ~keep: test binaries print by design; org logging policy exempts tests
#![allow(clippy::print_stdout)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::rendering::{RenderOptions, render_page};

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

/// A 600 pt page painting one image at its own size, so a 72 dpi render resamples nothing.
fn image_page(color_space: &str, image_entries: &str, extra_objects: Vec<Vec<u8>>, samples: &[u8]) -> Vec<u8> {
    let stream = |dict: &str, data: &[u8]| {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let objects: Vec<Vec<u8>> = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 600 600] /Contents 4 0 R \
          /Resources << /XObject << /Im0 5 0 R >> >> >>"
            .to_vec(),
        stream("", format!("q {WIDTH} 0 0 {HEIGHT} 0 0 cm /Im0 Do Q").as_bytes()),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} \
                 /BitsPerComponent 8 /ColorSpace {color_space} {image_entries}"
            ),
            samples,
        ),
    ];
    let mut objects = objects;
    objects.extend(extra_objects);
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

/// Render a page with the given image entries and extra objects, returning how many
/// raster-sized allocations that took. Decoding the image stream takes one.
fn raster_sized_allocations_for(
    color_space: &str,
    image_entries: &str,
    extra_objects: Vec<Vec<u8>>,
    samples: &[u8],
    channels: u32,
) -> usize {
    let len = (WIDTH * HEIGHT * channels) as usize;
    let doc = PdfDocument::from_bytes(image_page(color_space, image_entries, extra_objects, samples)).expect("open");
    let options = RenderOptions::with_dpi(72).as_raw();

    RASTER_SIZE.with(|size| size.set(len));
    RASTER_SIZED.with(|count| count.set(0));
    render_page(&doc, 0, &options).expect("render");
    RASTER_SIZE.with(|size| size.set(usize::MAX));

    let count = RASTER_SIZED.with(Cell::get);
    println!("{image_entries}: {count} allocations of {len} bytes");
    count
}

fn raster_sized_allocations(color_space: &str, channels: u32) -> usize {
    let len = (WIDTH * HEIGHT * channels) as usize;
    let samples: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let doc = PdfDocument::from_bytes(image_page(&format!("/{color_space}"), "", Vec::new(), &samples)).expect("open");
    let options = RenderOptions::with_dpi(72).as_raw();

    RASTER_SIZE.with(|size| size.set(len));
    RASTER_SIZED.with(|count| count.set(0));
    let rendered = render_page(&doc, 0, &options).expect("render");
    RASTER_SIZE.with(|size| size.set(usize::MAX));

    // The image's lower left corner sits on the page's, so its last row is the page's last row.
    let row = (rendered.width * (rendered.height - 1) * 4) as usize;
    let first_of_last_row = ((HEIGHT - 1) * WIDTH * channels) as usize;
    assert_eq!(rendered.data[row], samples[first_of_last_row], "the image was painted");

    let count = RASTER_SIZED.with(Cell::get);
    println!("{color_space}: {count} allocations of {len} bytes");
    count
}

#[test]
fn rendering_an_rgb_image_does_not_copy_its_raster() {
    assert_eq!(raster_sized_allocations("DeviceRGB", 3), 1);
}

#[test]
fn rendering_a_gray_image_does_not_copy_its_raster() {
    assert_eq!(raster_sized_allocations("DeviceGray", 1), 1);
}

/// A stencil `/Mask` reads a separate plane, so the base image's raster still moves.
#[test]
fn rendering_a_stencil_masked_image_does_not_copy_its_raster() {
    let samples: Vec<u8> = (0..WIDTH * HEIGHT * 3).map(|i| (i % 251) as u8).collect();
    let stencil = vec![0x00u8; (WIDTH.div_ceil(8) * HEIGHT) as usize];
    let mut mask = format!(
        "<< /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} /ImageMask true \
         /BitsPerComponent 1 /Length {} >>\nstream\n",
        stencil.len()
    )
    .into_bytes();
    mask.extend_from_slice(&stencil);
    mask.extend_from_slice(b"\nendstream");
    assert_eq!(
        raster_sized_allocations_for("/DeviceRGB", "/Mask 6 0 R", vec![mask], &samples, 3),
        1
    );
}

/// A soft mask reads a separate image, so the base image's raster still moves.
#[test]
fn rendering_a_soft_masked_image_does_not_copy_its_raster() {
    let samples: Vec<u8> = (0..WIDTH * HEIGHT * 3).map(|i| (i % 251) as u8).collect();
    let mask_samples = vec![0x80u8; (WIDTH * HEIGHT) as usize];
    let mut smask = format!(
        "<< /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} \
         /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n",
        mask_samples.len()
    )
    .into_bytes();
    smask.extend_from_slice(&mask_samples);
    smask.extend_from_slice(b"\nendstream");
    assert_eq!(
        raster_sized_allocations_for("/DeviceRGB", "/SMask 6 0 R", vec![smask], &samples, 3),
        1
    );
}

/// A gray base and its gray soft mask each decode into the one plane they keep; the compositing
/// step moves the mask through `into_luma8` instead of copying it into a second gray plane.
#[test]
fn rendering_a_gray_soft_masked_image_does_not_copy_mask_or_base() {
    let samples = vec![123u8; (WIDTH * HEIGHT) as usize];
    let mask_samples = vec![0x80u8; (WIDTH * HEIGHT) as usize];
    let mut smask = format!(
        "<< /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} \
         /ColorSpace /DeviceGray /BitsPerComponent 8 /Length {} >>\nstream\n",
        mask_samples.len()
    )
    .into_bytes();
    smask.extend_from_slice(&mask_samples);
    smask.extend_from_slice(b"\nendstream");
    assert_eq!(
        raster_sized_allocations_for("/DeviceGray", "/SMask 6 0 R", vec![smask], &samples, 1),
        2,
        "one allocation for the base decode and one for the mask decode"
    );
}

/// A color-key `/Mask` tests the samples carried by the decoded image after the move.
#[test]
fn rendering_a_color_keyed_image_does_not_copy_its_raster() {
    let samples: Vec<u8> = (0..WIDTH * HEIGHT * 3).map(|i| (i % 251) as u8).collect();
    assert_eq!(
        raster_sized_allocations_for("/DeviceRGB", "/Mask [0 0 0 0 0 0]", Vec::new(), &samples, 3),
        1
    );
}

fn render_pixel(pdf: Vec<u8>, x: u32, y: u32) -> [u8; 3] {
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    let rendered = render_page(&doc, 0, &RenderOptions::with_dpi(72).as_raw()).expect("render");
    let at = ((y * rendered.width + x) * 4) as usize;
    [rendered.data[at], rendered.data[at + 1], rendered.data[at + 2]]
}

/// A stencil `/Mask` whose every sample is 1, which hides the whole image.
#[test]
fn a_masked_image_is_not_painted_through_the_moved_raster() {
    let samples = vec![0u8; (WIDTH * HEIGHT * 3) as usize];
    let stencil = vec![0xFFu8; (WIDTH.div_ceil(8) * HEIGHT) as usize];
    let mut mask = format!(
        "<< /Type /XObject /Subtype /Image /Width {WIDTH} /Height {HEIGHT} /ImageMask true \
         /BitsPerComponent 1 /Length {} >>\nstream\n",
        stencil.len()
    )
    .into_bytes();
    mask.extend_from_slice(&stencil);
    mask.extend_from_slice(b"\nendstream");
    let pdf = image_page("/DeviceRGB", "/Mask 6 0 R", vec![mask], &samples);
    assert_eq!(
        render_pixel(pdf, 10, 550),
        [255, 255, 255],
        "the masked image left the page blank"
    );
}

/// A Separation image paints its tint, not the raw ink samples read as gray.
#[test]
fn a_tinted_image_paints_its_tint_through_the_moved_raster() {
    let samples = vec![255u8; (WIDTH * HEIGHT) as usize];
    let space = "[/Separation /Spot /DeviceRGB << /FunctionType 2 /Domain [0 1] /C0 [1 1 1] /C1 [1 0 0] /N 1 >>]";
    let pdf = image_page(space, "", Vec::new(), &samples);
    assert_eq!(
        render_pixel(pdf, 10, 599 - 10),
        [255, 0, 0],
        "full ink paints the spot color"
    );
}

/// A color-key `/Mask` reads the source samples after decoding, so they must still be there.
#[test]
fn a_color_keyed_image_is_not_painted_through_the_moved_raster() {
    let samples = vec![0u8; (WIDTH * HEIGHT * 3) as usize];
    let pdf = image_page("/DeviceRGB", "/Mask [0 0 0 0 0 0]", Vec::new(), &samples);
    assert_eq!(
        render_pixel(pdf, 10, 550),
        [255, 255, 255],
        "every keyed sample left the page blank"
    );
}

/// A colour-key range that does not match keeps the image painted at its own RGB values after the
/// raster was moved into the decoded image.
#[test]
fn a_moved_color_keyed_image_keeps_unmasked_pixels() {
    let samples: Vec<u8> = (0..WIDTH * HEIGHT * 3)
        .map(|i| match i % 3 {
            0 => 200,
            1 => 100,
            _ => 50,
        })
        .collect();
    let pdf = image_page("/DeviceRGB", "/Mask [0 0 0 0 0 0]", Vec::new(), &samples);
    assert_eq!(render_pixel(pdf, 10, 550), [200, 100, 50]);
}

/// A colour-key range that matches every pixel still masks it after the move.
#[test]
fn a_moved_color_keyed_image_hides_matching_pixels() {
    let samples: Vec<u8> = (0..WIDTH * HEIGHT * 3)
        .map(|i| match i % 3 {
            0 => 200,
            1 => 100,
            _ => 50,
        })
        .collect();
    let pdf = image_page("/DeviceRGB", "/Mask [200 200 100 100 50 50]", Vec::new(), &samples);
    assert_eq!(render_pixel(pdf, 10, 550), [255, 255, 255]);
}

/// A DeviceGray colour-key mask reads the moved DeviceGray raster, not only RGB samples.
#[test]
fn a_moved_gray_color_keyed_image_still_masks() {
    let samples = vec![0u8; (WIDTH * HEIGHT) as usize];
    let pdf = image_page("/DeviceGray", "/Mask [0 0]", Vec::new(), &samples);
    assert_eq!(
        render_pixel(pdf, 10, 550),
        [255, 255, 255],
        "every zero sample stays masked"
    );
}
