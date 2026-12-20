//! Copy removals for raw CMYK and masked images (GH#3887). Copies are counted as allocations of
//! the exact raster size the old path allocated on top of the decoded buffer.

#![allow(unsafe_code)]
// ~keep: test binaries print by design; org logging policy exempts tests
#![allow(clippy::print_stdout)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use xberg_native_pdf::SoftMaskedImage;
use xberg_native_pdf::document::PdfDocument;
use xberg_native_pdf::extractors::images::decode_cmyk_jpeg_to_rgb_with_profile;
use xberg_native_pdf::extractors::{ColorSpace, ImageData, PdfImage, PixelFormat};

thread_local! {
    static TARGETS: Cell<[usize; 2]> = const { Cell::new([usize::MAX; 2]) };
    static HITS: Cell<[usize; 2]> = const { Cell::new([0; 2]) };
}

struct Counting;

// SAFETY: every call forwards to `System`; only thread-local counters are touched.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        if let Ok(targets) = TARGETS.try_with(Cell::get)
            && let Ok(mut hits) = HITS.try_with(Cell::get)
        {
            for (index, target) in targets.iter().enumerate() {
                if *target != usize::MAX && layout.size() == *target {
                    hits[index] += 1;
                }
            }
            let _ = HITS.try_with(|slot| slot.set(hits));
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

fn count_allocations<T>(targets: [usize; 2], run: impl FnOnce() -> T) -> ([usize; 2], T) {
    TARGETS.with(|slot| slot.set(targets));
    HITS.with(|slot| slot.set([0; 2]));
    let result = run();
    let hits = HITS.with(Cell::get);
    TARGETS.with(|slot| slot.set([usize::MAX; 2]));
    (hits, result)
}

#[test]
fn cmyk_jpeg_decode_reuses_the_decoded_plane() {
    const JPEG: &[u8] = include_bytes!("fixtures/adobe_cmyk_10x11_white.jpg");
    let cmyk_bytes = 10 * 11 * 4;
    let rgb_bytes = 10 * 11 * 3;
    let ([cmyk_allocations, rgb_allocations], rgb) = count_allocations([cmyk_bytes, rgb_bytes], || {
        decode_cmyk_jpeg_to_rgb_with_profile(JPEG, None).expect("CMYK JPEG decodes")
    });
    assert_eq!(rgb.len(), rgb_bytes);
    assert_eq!(
        cmyk_allocations, 1,
        "jpeg-decoder allocates its CMYK raster once; conversion must not copy it"
    );
    assert_eq!(
        rgb_allocations, 0,
        "RGB conversion must compact the decoded plane in place"
    );
    for chunk in rgb.as_chunks::<3>().0 {
        assert!(
            chunk[0] > 200 && chunk[1] > 200 && chunk[2] > 200,
            "expected bright RGB, got {chunk:?}"
        );
    }
}

#[test]
fn raw_cmyk_into_dynamic_image_compacts_in_place() {
    let width = 523u32;
    let height = 401u32;
    let pixels: Vec<u8> = (0..(width * height * 4) as usize).map(|i| (i % 251) as u8).collect();
    let expected = PdfImage::new(
        width,
        height,
        ColorSpace::DeviceCMYK,
        8,
        ImageData::Raw {
            pixels: pixels.clone(),
            format: PixelFormat::CMYK,
        },
    )
    .to_dynamic_image()
    .expect("borrowed decode");
    let ptr = pixels.as_ptr();
    let image = PdfImage::new(
        width,
        height,
        ColorSpace::DeviceCMYK,
        8,
        ImageData::Raw {
            pixels,
            format: PixelFormat::CMYK,
        },
    );
    let ([rgb_allocations, _], moved) = count_allocations([(width * height * 3) as usize, usize::MAX], || {
        image.into_dynamic_image().expect("owned decode")
    });
    assert_eq!(moved.as_bytes(), expected.as_bytes(), "pixels byte-identical");
    assert_eq!(moved.as_bytes().as_ptr(), ptr, "CMYK raster converted in place");
    assert_eq!(rgb_allocations, 0, "no second RGB raster allocation");
}

fn soft_mask_pdf(width: u32, height: u32, samples: &[u8], mask_samples: &[u8]) -> Vec<u8> {
    let stream = |dict: &str, data: &[u8]| {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R >> >> >>"
        )
        .into_bytes(),
        stream("", format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q").as_bytes()),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /ColorSpace /DeviceRGB /BitsPerComponent 8 /SMask 6 0 R"
            ),
            samples,
        ),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /ColorSpace /DeviceGray /BitsPerComponent 8"
            ),
            mask_samples,
        ),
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
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    pdf
}

#[test]
fn soft_mask_compositing_moves_the_raw_color_raster() {
    let width = 523u32;
    let height = 401u32;
    let base_len = (width * height * 3) as usize;
    let samples: Vec<u8> = (0..base_len).map(|i| (i % 251) as u8).collect();
    let mask_samples: Vec<u8> = (0..(width * height) as usize).map(|i| (i % 200) as u8).collect();
    let pdf = soft_mask_pdf(width, height, &samples, &mask_samples);
    let doc = PdfDocument::from_bytes(pdf).expect("open");
    let handles = doc.page_image_handles(0).expect("enumerate handles");
    assert_eq!(
        handles.iter().filter(|handle| !handle.is_mask()).count(),
        1,
        "one base image handle"
    );

    let mut moving_image = handles[0].decode().expect("decode base");
    let ([moving_copies, _], taken) = count_allocations([base_len, usize::MAX], || {
        handles[0]
            .apply_soft_mask_taking(&mut moving_image)
            .expect("apply soft mask")
    });
    assert_eq!(moving_copies, 0, "taking apply moves the raw color raster");
    assert!(moving_image.data().is_empty(), "the moved raster left the image");
    let Some(SoftMaskedImage::Composited(taken)) = taken else {
        panic!("expected a composited image");
    };

    let borrowed_image = handles[0].decode().expect("decode base");
    let ([borrowed_copies, _], borrowed) = count_allocations([base_len, usize::MAX], || {
        handles[0].apply_soft_mask(&borrowed_image).expect("apply soft mask")
    });
    assert_eq!(borrowed_copies, 1, "the borrowed path still copies the raster");
    let Some(SoftMaskedImage::Composited(borrowed)) = borrowed else {
        panic!("expected a composited image");
    };
    assert_eq!(
        taken.as_bytes(),
        borrowed.as_bytes(),
        "composited pixels and alpha are byte-identical"
    );
}

#[test]
fn gray_iccbased_png_encoding_does_not_allocate_rgb_raster() {
    let width = 523u32;
    let height = 401u32;
    let pixels_len = (width * height) as usize;
    let pixels: Vec<u8> = (0..pixels_len).map(|i| (i % 251) as u8).collect();
    let expected = pixels.clone();
    let image = PdfImage::new(
        width,
        height,
        ColorSpace::ICCBased(1),
        8,
        ImageData::Raw {
            pixels,
            format: PixelFormat::Grayscale,
        },
    );
    let ([rgb_allocations, _], png) = count_allocations([pixels_len * 3, usize::MAX], || {
        image.to_png_bytes().expect("encode PNG")
    });
    assert_eq!(rgb_allocations, 0, "Gray ICCBased encodes L8 without widening to RGB");
    assert_eq!(png[25], 0, "PNG IHDR colour type is grayscale");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_luma8();
    assert_eq!(decoded.dimensions(), (width, height));
    assert_eq!(decoded.as_raw(), &expected, "gray pixels stay byte-identical");
}

/// A page painting a 523 x 401 one-channel image through `color_space` and `function` (object 6).
fn tinted_page(color_space: &str, function: &[u8], samples: &[u8]) -> PdfDocument {
    let width = 523u32;
    let height = 401u32;
    let stream = |dict: &str, data: &[u8]| {
        let mut body = format!("<< {dict} /Length {} >>\nstream\n", data.len()).into_bytes();
        body.extend_from_slice(data);
        body.extend_from_slice(b"\nendstream");
        body
    };
    let objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {width} {height}] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R >> >> >>"
        )
        .into_bytes(),
        stream("", format!("q {width} 0 0 {height} 0 0 cm /Im0 Do Q").as_bytes()),
        stream(
            &format!(
                "/Type /XObject /Subtype /Image /Width {width} /Height {height} \
                 /BitsPerComponent 8 /ColorSpace {color_space}"
            ),
            samples,
        ),
        function.to_vec(),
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
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(pdf).expect("open synthetic PDF")
}

fn assert_neutral_tint_encodes_l8(color_space: &str, function: &[u8]) {
    let width = 523u32;
    let height = 401u32;
    let len = (width * height) as usize;
    let samples: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let doc = tinted_page(color_space, function, &samples);
    let mut images = doc.extract_images(0).expect("extract images");
    assert_eq!(images.len(), 1);
    let image = images.remove(0);
    assert!(image.paints_through_tints());
    let ([rgb_allocations, _], png) =
        count_allocations([len * 3, usize::MAX], || image.to_png_bytes().expect("encode PNG"));
    assert_eq!(
        rgb_allocations, 0,
        "{color_space} encodes neutral tints as L8 without RGB"
    );
    assert_eq!(png[25], 0, "{color_space} PNG IHDR colour type is grayscale");
    let decoded = image::load_from_memory(&png).expect("valid PNG").to_luma8();
    let expected: Vec<u8> = samples.iter().map(|&sample| 255 - sample).collect();
    assert_eq!(
        decoded.as_raw(),
        &expected,
        "{color_space} keeps transformed tint values"
    );
}

#[test]
fn neutral_separation_png_encoding_does_not_allocate_rgb_raster() {
    assert_neutral_tint_encodes_l8(
        "[/Separation /Black /DeviceGray 6 0 R]",
        b"<< /FunctionType 2 /Domain [0 1] /C0 [1] /C1 [0] /N 1 >>",
    );
}

#[test]
fn neutral_devicen_png_encoding_does_not_allocate_rgb_raster() {
    assert_neutral_tint_encodes_l8(
        "[/DeviceN [/Spot] /DeviceGray 6 0 R]",
        b"<< /FunctionType 4 /Domain [0 1] /Range [0 1] /Length 16 >>\nstream\n{ 1 exch sub }\nendstream",
    );
}
