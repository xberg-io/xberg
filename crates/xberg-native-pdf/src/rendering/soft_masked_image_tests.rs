//! A mask larger than the image it masks keeps its own resolution (ISO 32000-1 8.9.6.3 and
//! 11.6.5.2: the mask maps onto the unit square independently of the image samples).

use super::{ImageFormat, MaskRoom, PageRenderer, RenderOptions};
use crate::document::PdfDocument;

const MASK_SIDE: usize = 64;

/// A 1-bit mask square, `set` marking the samples inside rows and columns 16..48.
fn square_mask(set: u8) -> Vec<u8> {
    let row_bytes = MASK_SIDE / 8;
    let mut bytes = vec![!set; MASK_SIDE * row_bytes];
    for row in 16..48 {
        for byte in 2..6 {
            bytes[row * row_bytes + byte] = set;
        }
    }
    bytes
}

fn stream(entries: &str, data: &[u8]) -> Vec<u8> {
    let mut object = format!("<< {entries} /Length {} >>\nstream\n", data.len()).into_bytes();
    object.extend_from_slice(data);
    object.extend_from_slice(b"\nendstream");
    object
}

fn document(image_entries: &str, image: &[u8], mask_entries: &str, mask: &[u8]) -> PdfDocument {
    document_drawn(
        "q 100 0 0 100 0 0 cm /Im0 Do Q",
        100,
        image_entries,
        image,
        mask_entries,
        mask,
    )
}

/// A square page of `side` points whose content stream is `content`, drawing `/Im0`.
fn document_drawn(
    content: &str,
    side: u32,
    image_entries: &str,
    image: &[u8],
    mask_entries: &str,
    mask: &[u8],
) -> PdfDocument {
    let objects = [
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {side} {side}] /Contents 4 0 R \
             /Resources << /XObject << /Im0 5 0 R >> >> >>"
        )
        .into_bytes(),
        stream("", content.as_bytes()),
        stream(&format!("/Type /XObject /Subtype /Image {image_entries}"), image),
        stream(&format!("/Type /XObject /Subtype /Image {mask_entries}"), mask),
    ];
    let mut bytes = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(bytes.len());
        bytes.extend(format!("{} 0 obj\n", index + 1).as_bytes());
        bytes.extend(object);
        bytes.extend(b"\nendobj\n");
    }
    let xref = bytes.len();
    bytes.extend(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        bytes.extend(format!("{offset:010} 00000 n \n").as_bytes());
    }
    bytes.extend(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    PdfDocument::from_bytes(bytes).expect("parse the masked-image PDF")
}

/// Luma of the pixel at (`x`, `y`) of the page rendered at 72 dpi, one pixel per point.
fn render_luma(doc: &PdfDocument) -> impl Fn(usize, usize) -> u8 {
    let options = RenderOptions {
        format: ImageFormat::RawRgba8,
        ..RenderOptions::with_dpi(72)
    };
    let image = PageRenderer::new(options).render_page(doc, 0).expect("render the page");
    assert_eq!((image.width, image.height), (100, 100));
    move |x, y| image.data[(y * 100 + x) * 4]
}

/// The painted square covers points 25..75, so these probes sit well inside and outside it.
fn assert_square_painted(luma: impl Fn(usize, usize) -> u8) {
    for (x, y) in [(30, 30), (50, 50), (70, 70), (30, 70), (70, 30)] {
        assert!(
            luma(x, y) < 64,
            "({x}, {y}) lies inside the masked square and must be ink"
        );
    }
    for (x, y) in [(10, 10), (90, 90), (10, 90), (90, 10), (50, 10), (10, 50)] {
        assert!(
            luma(x, y) > 192,
            "({x}, {y}) lies outside the masked square and must be paper"
        );
    }
}

/// A room of `max_bytes` that clamps no axis to a footprint.
fn room(max_bytes: u64) -> MaskRoom {
    MaskRoom {
        footprint: (u32::MAX, u32::MAX),
        max_bytes,
        page_bound: false,
    }
}

/// The page-sized shape the defect came from: a flat 2x2 indexed image under a soft mask that
/// carries all the detail.
#[test]
fn soft_mask_larger_than_a_flat_indexed_image_keeps_its_resolution() {
    let doc = document(
        "/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 /SMask 6 0 R",
        &[0, 0],
        "/Width 64 /Height 64 /ColorSpace /DeviceGray /BitsPerComponent 1",
        &square_mask(0xff),
    );
    assert_square_painted(render_luma(&doc));
}

#[test]
fn stencil_mask_larger_than_the_image_keeps_its_resolution() {
    let doc = document(
        "/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 /Mask 6 0 R",
        &[0, 0],
        "/Width 64 /Height 64 /ImageMask true /BitsPerComponent 1",
        &square_mask(0x00),
    );
    assert_square_painted(render_luma(&doc));
}

/// The same page with an image of the mask's own size already painted correctly. It pins the
/// result the 2x2 pages must now match.
#[test]
fn soft_mask_of_the_image_size_paints_the_same_square() {
    let doc = document(
        "/Width 64 /Height 64 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 6 0 R",
        &vec![0; MASK_SIDE * MASK_SIDE],
        "/Width 64 /Height 64 /ColorSpace /DeviceGray /BitsPerComponent 1",
        &square_mask(0xff),
    );
    assert_square_painted(render_luma(&doc));
}

/// A mask smaller than the image still stretches over it, as before.
#[test]
fn soft_mask_smaller_than_the_image_still_stretches_over_it() {
    let mask = [0x00u8, 0x00, 0x3c, 0x3c, 0x3c, 0x3c, 0x00, 0x00];
    let doc = document(
        "/Width 64 /Height 64 /ColorSpace /DeviceGray /BitsPerComponent 8 /SMask 6 0 R",
        &vec![0; MASK_SIDE * MASK_SIDE],
        "/Width 8 /Height 8 /ColorSpace /DeviceGray /BitsPerComponent 1",
        &mask,
    );
    let luma = render_luma(&doc);
    assert!(luma(50, 50) < 64);
    assert!(luma(10, 10) > 192);
    assert!(luma(90, 50) > 192);
}

/// A mask whose enlargement of the image would pass the byte limit is sampled at the largest
/// size that fits, and the raster stays within the limit.
#[test]
fn widening_an_image_to_its_mask_respects_the_byte_limit() {
    let mut image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255]));
    super::widen_to_mask(&mut image, (1000, 1000), room(64 * 1024));
    let bytes = u64::from(image.width()) * u64::from(image.height()) * 4;
    assert!(bytes <= 64 * 1024, "the widened raster holds {bytes} bytes");
    assert!(
        image.width() > 2 && image.height() > 2,
        "the image still grows to the largest size that fits"
    );

    let mut unchanged = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255]));
    super::widen_to_mask(&mut unchanged, (1000, 1000), room(8));
    assert_eq!(
        unchanged.dimensions(),
        (2, 2),
        "a limit below the image's own size leaves it alone"
    );
}

/// The mask folds into alpha at its own resolution: one mask cell is one alpha cell.
#[test]
fn fold_keeps_every_cell_of_a_larger_mask() {
    let mut image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255]));
    let mask = image::GrayImage::from_fn(8, 8, |x, y| image::Luma([if (x + y) % 2 == 0 { 255 } else { 0 }]));
    assert!(super::fold_mask_into_alpha(&mut image, &mask, false, room(u64::MAX)));
    assert_eq!(image.dimensions(), (8, 8));
    for (x, y, pixel) in image.enumerate_pixels() {
        assert_eq!(pixel[3], mask.get_pixel(x, y)[0], "cell ({x}, {y})");
    }
}

/// The packed-bit stencil fold (the CCITT and JBIG2 route) keeps every cell of a larger mask too.
#[test]
fn bilevel_stencil_fold_keeps_every_cell_of_a_larger_mask() {
    // One row per byte, a checkerboard: even cells hold sample 0, which paints by default.
    let bits: Vec<u8> = (0..8)
        .map(|y| if y % 2 == 0 { 0b0101_0101 } else { 0b1010_1010 })
        .collect();
    for inverted in [false, true] {
        let mut image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255]));
        super::fold_bilevel_stencil_into_alpha(&mut image, &bits, (8, 8), inverted, room(u64::MAX));
        assert_eq!(image.dimensions(), (8, 8));
        for (x, y, pixel) in image.enumerate_pixels() {
            let sample_is_zero = (x + y) % 2 == 0;
            let paints = sample_is_zero != inverted;
            assert_eq!(
                pixel[3],
                if paints { 255 } else { 0 },
                "cell ({x}, {y}), inverted {inverted}"
            );
        }
    }
}

/// A sample past the end of the data paints, as it did before the fold widened the image.
#[test]
fn bilevel_stencil_fold_paints_where_the_data_ends() {
    let mut image = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]));
    super::fold_bilevel_stencil_into_alpha(&mut image, &[0xff], (8, 8), false, room(u64::MAX));
    assert_eq!(image.get_pixel(0, 0)[3], 0, "sample 1 does not paint by default");
    assert_eq!(image.get_pixel(0, 7)[3], 255, "no data, so paint");
}

/// An image that already holds more than the limit is not enlarged along the other axis either.
#[test]
fn widening_never_grows_a_raster_past_the_byte_limit() {
    let mut image = image::RgbaImage::from_pixel(2, 1000, image::Rgba([0, 0, 0, 255]));
    super::widen_to_mask(&mut image, (50, 1000), room(10_000));
    assert_eq!(image.dimensions(), (2, 1000));
}

/// Each output cell of a widening takes the pixel of the source cell that covers it, rows included.
#[test]
fn widening_copies_each_source_cell_to_the_cells_it_covers() {
    let mut image = image::RgbaImage::new(2, 2);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        *pixel = image::Rgba([(x * 100) as u8, (y * 100) as u8, 7, 255]);
    }
    super::widen_to_mask(&mut image, (4, 4), room(u64::MAX));
    assert_eq!(image.dimensions(), (4, 4));
    for (x, y, pixel) in image.enumerate_pixels() {
        assert_eq!(
            pixel.0,
            [(x / 2 * 100) as u8, (y / 2 * 100) as u8, 7, 255],
            "cell ({x}, {y})"
        );
    }
}

/// A `/SMaskInData` opacity plane keeps applying to an image that a larger `/Mask` widened.
#[test]
fn in_data_opacity_applies_to_an_image_a_mask_widened() {
    let mut image = image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 100, 50, 255]));
    let mask = image::GrayImage::from_pixel(4, 4, image::Luma([255]));
    assert!(super::fold_mask_into_alpha(&mut image, &mask, false, room(u64::MAX)));
    assert_eq!(image.dimensions(), (4, 4));
    assert!(super::fold_opacity_into_alpha(
        &mut image,
        &[255, 0, 0, 255],
        (2, 2),
        false
    ));
    for (x, y, pixel) in image.enumerate_pixels() {
        let opaque = (x / 2 + y / 2) % 2 == 0;
        assert_eq!(pixel[3], if opaque { 255 } else { 0 }, "cell ({x}, {y})");
    }
}

/// With no widening the plane applies one sample per pixel, premultiplying the colour when asked.
#[test]
fn in_data_opacity_applies_one_sample_per_pixel_of_an_unwidened_image() {
    let mut image = image::RgbaImage::from_pixel(2, 1, image::Rgba([200, 100, 50, 200]));
    assert!(super::fold_opacity_into_alpha(&mut image, &[255, 127], (2, 1), true));
    assert_eq!(image.get_pixel(0, 0).0, [156, 78, 39, 200]);
    assert_eq!(image.get_pixel(1, 0).0, [156, 78, 39, 99]);

    let mut mismatched = image::RgbaImage::from_pixel(2, 1, image::Rgba([1, 2, 3, 255]));
    assert!(!super::fold_opacity_into_alpha(&mut mismatched, &[0], (2, 1), false));
    assert_eq!(
        mismatched.get_pixel(0, 0)[3],
        255,
        "a plane of the wrong length is ignored"
    );
}

/// A mask that declares more cells than a `u64` byte count can hold must not wrap the size check
/// to zero: the product of two `u32` sides and four channels reaches 2^66.
#[test]
fn widening_to_a_mask_whose_byte_count_overflows_stays_within_the_limit() {
    let mut image = image::RgbaImage::from_pixel(2, 2, image::Rgba([0, 0, 0, 255]));
    super::widen_to_mask(&mut image, (1 << 31, 1 << 31), room(1 << 20));
    let bytes = u64::from(image.width()) * u64::from(image.height()) * 4;
    assert!(bytes <= 1 << 20, "the widened raster holds {bytes} bytes");
    assert!(
        image.width() > 2 && image.height() > 2,
        "it still grows as far as it fits"
    );
}

/// When one axis already sits at the image's own size, the other axis takes all the room left.
#[test]
fn widening_gives_a_pinned_axis_no_more_than_the_image_and_the_other_the_rest() {
    let mut image = image::RgbaImage::from_pixel(10, 2000, image::Rgba([0, 0, 0, 255]));
    super::widen_to_mask(&mut image, (500, 2000), room(2_000_000));
    assert_eq!(
        image.dimensions(),
        (250, 2000),
        "the width grows to the largest size that fits"
    );

    let mut tall = image::RgbaImage::from_pixel(2000, 10, image::Rgba([0, 0, 0, 255]));
    super::widen_to_mask(&mut tall, (2000, 500), room(2_000_000));
    assert_eq!(tall.dimensions(), (2000, 250), "the same holds for the height");
}

/// A stencil mask that declares 2^31 x 2^31 samples renders as it did before the widening.
#[test]
fn a_stencil_mask_declaring_two_to_the_31_squared_samples_renders() {
    let doc = document(
        "/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
        &[0, 0, 0, 0],
        "/Width 2147483648 /Height 2147483648 /ImageMask true /BitsPerComponent 1 /Filter /JBIG2Decode",
        &[0, 1, 2, 3],
    );
    let options = RenderOptions {
        format: ImageFormat::RawRgba8,
        ..RenderOptions::with_dpi(72)
    };
    let image = PageRenderer::new(options)
        .render_page(&doc, 0)
        .expect("render the page");
    assert_eq!((image.width, image.height), (100, 100));
}

/// A 1-bit mask square of `side` samples, `set` marking the samples inside the middle half.
fn big_square_mask(side: usize, set: u8) -> Vec<u8> {
    let row_bytes = side / 8;
    let mut bytes = vec![!set; side * row_bytes];
    for row in side / 4..side * 3 / 4 {
        for byte in row_bytes / 4..row_bytes * 3 / 4 {
            bytes[row * row_bytes + byte] = set;
        }
    }
    bytes
}

/// The three routes that fold a mask (soft mask, decoded stencil, packed-bit stencil) each take
/// their widening room from the source-image budget. The starved budget (400 KiB) fits the page
/// canvas and nothing beside the mask, whose packed bits alone take 512 KiB, so the 2x2 image
/// cannot grow at all.
#[test]
fn every_mask_route_widens_inside_the_source_image_budget() {
    const SIDE: usize = 2048;
    let routes = [
        (
            "soft mask",
            "/SMask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ColorSpace /DeviceGray /BitsPerComponent 1"),
            big_square_mask(SIDE, 0xff),
        ),
        (
            "decoded stencil",
            "/Mask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ImageMask true /BitsPerComponent 1"),
            big_square_mask(SIDE, 0x00),
        ),
        (
            "packed-bit stencil",
            "/Mask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ImageMask true /BitsPerComponent 1 /Filter /JBIG2Decode"),
            big_square_mask(SIDE, 0x00),
        ),
    ];
    for (route, reference, mask_entries, mask) in routes {
        let doc = document(
            &format!("/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 {reference}"),
            &[0, 0],
            &mask_entries,
            &mask,
        );
        let render = |max_working_bytes| {
            let options = RenderOptions {
                format: ImageFormat::RawRgba8,
                ..RenderOptions::with_dpi(72)
            };
            let budget = super::PngRenderBudget {
                max_working_bytes,
                minimum_dpi: 72,
            };
            let (image, _) = PageRenderer::new(options)
                .render_page_with_budget(0, &doc, Some(budget))
                .expect("render the page");
            move |x: usize, y: usize| image.data[(y * 100 + x) * 4]
        };
        let roomy = render(64 * 1024 * 1024);
        assert_square_painted_at(&roomy, route);
        let starved = render(400 * 1024);
        assert!(
            starved(30, 30) > 128,
            "{route}: a starved budget leaves the 2x2 image alone, whose cell holds a quarter of the square"
        );
    }
}

fn assert_square_painted_at(luma: &impl Fn(usize, usize) -> u8, route: &str) {
    assert!(luma(50, 50) < 64, "{route}: a roomy budget widens the image");
    assert!(luma(30, 30) < 64, "{route}: a roomy budget widens the image");
    assert!(luma(10, 10) > 192, "{route}: outside the square stays paper");
}

/// The footprint is the device pixels the image spans, read from the draw's matrix, so a rotated,
/// sheared or unevenly scaled draw is measured along the image's own axes. A length that is not
/// finite takes the canvas's longer side.
#[test]
fn the_footprint_follows_the_geometry_of_the_draw() {
    use tiny_skia::Transform;
    let footprint = |transform: Transform| {
        super::painted_footprint(super::image_budget::Placement::new(transform).painted(), (300, 200))
    };
    assert_eq!(
        footprint(Transform::from_row(100.0, 0.0, 0.0, 100.0, 0.0, 0.0)),
        (100, 100)
    );
    assert_eq!(
        footprint(Transform::from_row(200.0, 0.0, 0.0, 50.0, 0.0, 0.0)),
        (200, 50)
    );
    assert_eq!(
        footprint(Transform::from_row(60.0, 80.0, -80.0, 60.0, 0.0, 0.0)),
        (100, 100),
        "a turned square spans its side along each of its own axes"
    );
    assert_eq!(
        footprint(Transform::from_row(100.0, 0.0, 50.0, 100.0, 0.0, 0.0)),
        (100, 112),
        "a shear stretches the axis it leans"
    );
    assert_eq!(footprint(Transform::from_row(1.0e9, 0.0, 0.0, 0.5, 0.0, 0.0)), (300, 1));
    assert_eq!(
        footprint(Transform::from_row(f32::NAN, 0.0, 0.0, 10.0, 0.0, 0.0)),
        (300, 10)
    );
}

/// A mask finer than the device is not widened past the pixels the image spans, and an image that
/// is already larger keeps its size.
#[test]
fn widening_stops_at_the_footprint() {
    let at = |image: (u32, u32), mask: (u32, u32), footprint: (u32, u32)| {
        let mut raster = image::RgbaImage::from_pixel(image.0, image.1, image::Rgba([0, 0, 0, 255]));
        let room = MaskRoom {
            footprint,
            ..room(u64::MAX)
        };
        super::widen_to_mask(&mut raster, mask, room);
        raster.dimensions()
    };
    assert_eq!(at((2, 2), (65536, 65536), (100, 50)), (100, 50));
    assert_eq!(
        at((2, 2), (30, 40), (100, 50)),
        (30, 40),
        "a mask below the footprint keeps its size"
    );
    assert_eq!(
        at((200, 2), (65536, 65536), (100, 50)),
        (200, 50),
        "the image is never shrunk"
    );
}

/// A mask with fewer samples than a striped image leaves the image's own size and stripes alone.
#[test]
fn a_smaller_mask_leaves_a_striped_image_as_it_was() {
    let stripes = image::RgbaImage::from_fn(8, 8, |x, _| image::Rgba([if x % 2 == 0 { 0 } else { 255 }, 0, 0, 255]));
    let mut folded = stripes.clone();
    let mask = image::GrayImage::from_pixel(2, 2, image::Luma([255]));
    assert!(super::fold_mask_into_alpha(&mut folded, &mask, false, room(u64::MAX)));
    assert_eq!(folded, stripes, "an opaque coarse mask changes nothing");

    let mut widened = stripes.clone();
    super::widen_to_mask(&mut widened, (2, 2), room(u64::MAX));
    assert_eq!(widened, stripes);
}

/// Four mask samples per device pixel on each axis, with one ink sample in each cell of sixteen:
/// the cell keeps one sixteenth of its ink, where reading one sample per pixel keeps all or none.
#[test]
fn fold_averages_the_mask_samples_a_pixel_covers() {
    let footprint = MaskRoom {
        footprint: (16, 16),
        ..room(u64::MAX)
    };
    let mut gray = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 255]));
    let dots = image::GrayImage::from_fn(64, 64, |x, y| {
        image::Luma([if x % 4 == 1 && y % 4 == 2 { 255 } else { 0 }])
    });
    assert!(super::fold_mask_into_alpha(&mut gray, &dots, false, footprint));
    assert_eq!(gray.dimensions(), (16, 16));
    assert!(gray.pixels().all(|pixel| pixel[3] == 16), "255 / 16 rounds to 16");

    let mut stencil = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 255]));
    let ink = image::GrayImage::from_fn(64, 64, |x, y| {
        image::Luma([if x % 4 == 1 && y % 4 == 2 { 0 } else { 255 }])
    });
    assert!(super::fold_mask_into_alpha(&mut stencil, &ink, true, footprint));
    assert!(
        stencil.pixels().all(|pixel| pixel[3] == 16),
        "a stencil flips the polarity"
    );

    let row_bytes = 8;
    let mut bits = vec![0xffu8; 64 * row_bytes];
    for y in (2..64).step_by(4) {
        for x in (1..64).step_by(4) {
            bits[y * row_bytes + x / 8] &= !(0x80 >> (x % 8));
        }
    }
    let mut packed = image::RgbaImage::from_pixel(16, 16, image::Rgba([0, 0, 0, 255]));
    super::fold_bilevel_stencil_into_alpha(&mut packed, &bits, (64, 64), false, footprint);
    assert!(
        packed.pixels().all(|pixel| pixel[3] == 16),
        "a packed stencil averages its bits the same way"
    );
}

/// A packed stencil that declares far more samples than its data holds folds in time that follows
/// the device, not the declared size, however often the page draws it.
#[test]
fn a_packed_stencil_declaring_billions_of_samples_draws_fast_forty_times() {
    let draws = "q 100 0 0 100 0 0 cm /Im0 Do Q\n".repeat(40);
    let doc = document_drawn(
        &draws,
        100,
        "/Width 2 /Height 2 /ColorSpace /DeviceGray /BitsPerComponent 8 /Mask 6 0 R",
        &[0, 0, 0, 0],
        "/Width 65536 /Height 65536 /ImageMask true /BitsPerComponent 1 /Filter /JBIG2Decode",
        &[0, 1, 2, 3],
    );
    let started = std::time::Instant::now();
    let options = RenderOptions {
        format: ImageFormat::RawRgba8,
        ..RenderOptions::with_dpi(72)
    };
    let mut renderer = PageRenderer::new(options);
    renderer.render_page(&doc, 0).expect("render the page");
    let seconds = started.elapsed().as_secs_f32();
    assert!(seconds < 5.0, "40 draws took {seconds} s");
    assert_eq!(
        renderer.masked_fallback_draws, 0,
        "the footprint keeps every draw inside the page's room"
    );
}

/// A rotated draw widens to the size it spans on the device and keeps the mask's detail there.
#[test]
fn a_rotated_draw_keeps_the_resolution_of_its_mask() {
    let side = 70.71;
    let content = format!("q {side} {side} -{side} {side} 50 10 cm /Im0 Do Q");
    let doc = document_drawn(
        &content,
        100,
        "/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 /SMask 6 0 R",
        &[0, 0],
        "/Width 64 /Height 64 /ColorSpace /DeviceGray /BitsPerComponent 1",
        &square_mask(0xff),
    );
    let luma = render_luma(&doc);
    assert!(
        luma(50, 19) < 64,
        "the centre of the turned square is inside the mask's square"
    );
    assert!(luma(50, 76) > 192, "a corner of the image is outside it");
}

/// The widened rasters of one page share 256 MiB. Every draw of a 2048 point page takes 16 MiB, so
/// sixteen widen and the other four keep the image's own size and are counted; the next page of
/// the same renderer starts again at zero.
#[test]
fn the_widened_rasters_of_one_page_share_the_page_cap() {
    const DRAWS: usize = 20;
    let content = "q 2048 0 0 2048 0 0 cm /Im0 Do Q\n".repeat(DRAWS);
    let doc = document_drawn(
        &content,
        2048,
        "/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 /SMask 6 0 R",
        &[0, 0],
        "/Width 2048 /Height 2048 /ColorSpace /DeviceGray /BitsPerComponent 1",
        &big_square_mask(2048, 0xff),
    );
    let render = |renderer: &mut PageRenderer, max_working_bytes: Option<usize>| {
        let budget = max_working_bytes.map(|max_working_bytes| super::PngRenderBudget {
            max_working_bytes,
            minimum_dpi: 72,
        });
        renderer
            .render_page_with_budget(0, &doc, budget)
            .expect("render the page");
        renderer.masked_fallback_draws
    };
    let options = || RenderOptions {
        format: ImageFormat::RawRgba8,
        ..RenderOptions::with_dpi(72)
    };
    let mut renderer = PageRenderer::new(options());
    assert_eq!(render(&mut renderer, None), 4, "twenty draws, room for sixteen");
    assert_eq!(render(&mut renderer, None), 4, "a second page widens again");
    let mut budgeted = PageRenderer::new(options());
    assert_eq!(
        render(&mut budgeted, Some(8 << 30)),
        4,
        "a budget above 256 MiB leaves the page cap in force"
    );
}

/// The page canvas counts against the source-image budget beside the image rasters: a canvas of
/// 20x20 pixels leaves exactly the bytes less than one of 10x10 pixels for the widened raster.
#[test]
fn the_page_canvas_is_charged_to_the_widening_room() {
    use crate::extractors::images::{ColorSpace, ImageData, PdfImage, PixelFormat};
    let parent = PdfImage::new(
        2,
        2,
        ColorSpace::DeviceGray,
        8,
        ImageData::Raw {
            pixels: vec![0; 4],
            format: PixelFormat::Grayscale,
        },
    );
    let dynamic = image::DynamicImage::ImageLuma8(image::GrayImage::new(2, 2));
    let paint = dynamic.to_rgba8();
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72));
    renderer.source_image_budget = Some(super::image_budget::ImageBudget::new(1 << 20));
    let room = |side: u32| {
        let pixmap = tiny_skia::Pixmap::new(side, side).expect("a pixmap");
        renderer
            .masked_raster_limit(
                &pixmap,
                tiny_skia::Transform::identity(),
                (&parent, &dynamic, &paint),
                0,
            )
            .max_bytes
    };
    assert_eq!(room(10) - room(20), (20 * 20 - 10 * 10) * 4);
}

/// The page cap is charged by each of the three routes that widen an image to its mask, not only by
/// the `/SMask` key: twenty draws of a 2048-point page take sixteen widenings of 16 MiB and keep
/// four draws at the image's own size, whichever route the mask arrives by.
#[test]
fn every_mask_route_charges_the_page_cap() {
    const DRAWS: usize = 20;
    const SIDE: usize = 2048;
    let routes = [
        (
            "soft mask",
            "/SMask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ColorSpace /DeviceGray /BitsPerComponent 1"),
            big_square_mask(SIDE, 0xff),
        ),
        (
            "decoded stencil",
            "/Mask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ImageMask true /BitsPerComponent 1"),
            big_square_mask(SIDE, 0x00),
        ),
        (
            "packed-bit stencil",
            "/Mask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ImageMask true /BitsPerComponent 1 /Filter /JBIG2Decode"),
            big_square_mask(SIDE, 0x00),
        ),
        (
            "gray image as /Mask",
            "/Mask 6 0 R",
            format!("/Width {SIDE} /Height {SIDE} /ColorSpace /DeviceGray /BitsPerComponent 8"),
            vec![0u8; SIDE * SIDE],
        ),
    ];
    let content = "q 2048 0 0 2048 0 0 cm /Im0 Do Q\n".repeat(DRAWS);
    for (route, reference, mask_entries, mask) in routes {
        let doc = document_drawn(
            &content,
            2048,
            &format!("/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 {reference}"),
            &[0, 0],
            &mask_entries,
            &mask,
        );
        let options = RenderOptions {
            format: ImageFormat::RawRgba8,
            ..RenderOptions::with_dpi(72)
        };
        let mut renderer = PageRenderer::new(options);
        renderer
            .render_page_with_budget(0, &doc, None)
            .expect("render the page");
        assert_eq!(
            renderer.masked_fallback_draws, 4,
            "{route}: twenty draws, room for sixteen"
        );
    }
}

/// A budget that is tighter than the page cap holds the widening, so those draws are not counted as
/// kept at a coarser mask by the page's cap: the count stays zero.
#[test]
fn a_draw_held_by_the_source_image_budget_is_not_counted_against_the_page_cap() {
    const SIDE: usize = 2048;
    let doc = document(
        "/Width 2 /Height 2 /ColorSpace [/Indexed /DeviceRGB 0 <000000>] /BitsPerComponent 1 /SMask 6 0 R",
        &[0, 0],
        &format!("/Width {SIDE} /Height {SIDE} /ColorSpace /DeviceGray /BitsPerComponent 1"),
        &big_square_mask(SIDE, 0xff),
    );
    let options = RenderOptions {
        format: ImageFormat::RawRgba8,
        ..RenderOptions::with_dpi(72)
    };
    let budget = super::PngRenderBudget {
        max_working_bytes: 400 * 1024,
        minimum_dpi: 72,
    };
    let mut renderer = PageRenderer::new(options);
    renderer
        .render_page_with_budget(0, &doc, Some(budget))
        .expect("render the page");
    assert_eq!(renderer.masked_fallback_draws, 0);
}

/// The room says whether the page cap or the source-image budget is the tighter limit: no budget
/// leaves the page cap, a large budget leaves the page cap, and a small budget is the limit.
#[test]
fn the_room_names_the_limit_that_binds() {
    use crate::extractors::images::{ColorSpace, ImageData, PdfImage, PixelFormat};
    let parent = PdfImage::new(
        2,
        2,
        ColorSpace::DeviceGray,
        8,
        ImageData::Raw {
            pixels: vec![0; 4],
            format: PixelFormat::Grayscale,
        },
    );
    let dynamic = image::DynamicImage::ImageLuma8(image::GrayImage::new(2, 2));
    let paint = dynamic.to_rgba8();
    let pixmap = tiny_skia::Pixmap::new(10, 10).expect("a pixmap");
    let limit = |renderer: &PageRenderer| {
        renderer.masked_raster_limit(
            &pixmap,
            tiny_skia::Transform::identity(),
            (&parent, &dynamic, &paint),
            0,
        )
    };
    let mut renderer = PageRenderer::new(RenderOptions::with_dpi(72));
    let unbudgeted = limit(&renderer);
    assert!(unbudgeted.page_bound, "without a budget the page cap is the limit");
    assert_eq!(unbudgeted.max_bytes, super::MAX_MASKED_IMAGE_BYTES);

    renderer.source_image_budget = Some(super::image_budget::ImageBudget::new(8 << 30));
    let roomy = limit(&renderer);
    assert!(
        roomy.page_bound,
        "a budget above the page cap leaves the page cap tighter"
    );
    assert_eq!(roomy.max_bytes, super::MAX_MASKED_IMAGE_BYTES);

    renderer.source_image_budget = Some(super::image_budget::ImageBudget::new(1 << 20));
    let tight = limit(&renderer);
    assert!(!tight.page_bound, "a small budget is the tighter limit");
    assert!(tight.max_bytes < super::MAX_MASKED_IMAGE_BYTES);
}

/// A parent raster whose size the budget cannot read leaves no room to widen; the same parent as a
/// type it can read leaves room.
#[test]
fn a_parent_raster_of_unknown_size_leaves_no_widening_room() {
    use crate::extractors::images::{ColorSpace, ImageData, PdfImage, PixelFormat};
    let parent = PdfImage::new(
        2,
        2,
        ColorSpace::DeviceGray,
        8,
        ImageData::Raw {
            pixels: vec![0; 4],
            format: PixelFormat::Grayscale,
        },
    );
    let budget = super::image_budget::ImageBudget::new(1 << 30);
    let known = image::DynamicImage::ImageLuma8(image::GrayImage::new(2, 2));
    let paint = known.to_rgba8();
    assert!(
        budget.masked_raster_room(&parent, &known, &paint, 0, 0) > 0,
        "a raster of a known type leaves room"
    );
    let unknown = image::DynamicImage::ImageRgb16(image::ImageBuffer::new(2, 2));
    assert_eq!(budget.masked_raster_room(&parent, &unknown, &paint, 0, 0), 0);
}

/// An image that paints no area, or a sliver under one pixel, still spans one pixel on that axis, so
/// the widening target is never an empty raster.
#[test]
fn a_footprint_axis_is_at_least_one_pixel() {
    use tiny_skia::Transform;
    let footprint = |transform: Transform| {
        super::painted_footprint(super::image_budget::Placement::new(transform).painted(), (300, 200))
    };
    assert_eq!(footprint(Transform::from_row(0.0, 0.0, 0.0, 10.0, 0.0, 0.0)), (1, 10));
    assert_eq!(footprint(Transform::from_row(10.0, 0.0, 0.0, 0.0, 0.0, 0.0)), (10, 1));
    assert_eq!(super::painted_footprint((0.0, 0.0), (300, 200)), (1, 1));
    assert_eq!(super::painted_footprint((0.25, 0.0), (300, 200)), (1, 1));
}

/// A mask with no column or no row carries no sample to test, and an image with no pixel has nothing to
/// mask. Each input is refused by exactly one clause of the guards of the soft-mask fold and of the
/// packed-bit stencil fold, so each clause has an input only it decides.
#[test]
fn a_mask_or_an_image_without_a_sample_is_left_alone() {
    let opaque = |width, height| image::RgbaImage::from_pixel(width, height, image::Rgba([9, 8, 7, 255]));
    let bits = [0u8; 8];
    for (name, (mask_width, mask_height)) in [("no columns", (0, 4)), ("no rows", (4, 0))] {
        let mask = image::GrayImage::new(mask_width, mask_height);
        let mut soft = opaque(2, 2);
        assert!(
            !super::fold_mask_into_alpha(&mut soft, &mask, false, room(u64::MAX)),
            "a soft mask with {name} is refused"
        );
        assert_eq!(soft, opaque(2, 2), "a soft mask with {name} leaves the image alone");
        let mut packed = opaque(2, 2);
        super::fold_bilevel_stencil_into_alpha(&mut packed, &bits, (mask_width, mask_height), false, room(u64::MAX));
        assert_eq!(
            packed,
            opaque(2, 2),
            "a packed stencil with {name} leaves the image alone"
        );
    }
    for (name, (width, height)) in [("no columns", (0, 2)), ("no rows", (2, 0))] {
        let mask = image::GrayImage::from_pixel(4, 4, image::Luma([0]));
        let mut soft = opaque(width, height);
        assert!(
            super::fold_mask_into_alpha(&mut soft, &mask, false, room(u64::MAX)),
            "an image with {name} has nothing to mask, which is not a refusal"
        );
        assert_eq!(
            soft,
            opaque(width, height),
            "an image with {name} stays as it is under a soft mask"
        );
        let mut packed = opaque(width, height);
        super::fold_bilevel_stencil_into_alpha(&mut packed, &bits, (4, 4), false, room(u64::MAX));
        assert_eq!(
            packed,
            opaque(width, height),
            "an image with {name} stays as it is under a packed stencil"
        );
    }
}

/// A packed stencil whose data ends inside a row paints the samples after the end, as it painted
/// before the fold widened the image. The mask is 16 samples wide and holds one and a half rows of
/// data; sample 1 does not paint by default, so only the missing samples can.
#[test]
fn a_packed_stencil_that_ends_inside_a_row_paints_the_rest_of_the_row() {
    let bits = [0xffu8, 0xff, 0xff];
    let alpha = |size: (u32, u32)| {
        let mut raster = image::RgbaImage::from_pixel(size.0, size.1, image::Rgba([0, 0, 0, 255]));
        let fit = MaskRoom {
            footprint: size,
            ..room(u64::MAX)
        };
        super::fold_bilevel_stencil_into_alpha(&mut raster, &bits, (16, 2), false, fit);
        assert_eq!(raster.dimensions(), size, "the footprint keeps the image's size");
        raster.pixels().map(|pixel| pixel[3]).collect::<Vec<u8>>()
    };
    let mut one_cell_per_sample = vec![0u8; 24];
    one_cell_per_sample.extend([255u8; 8]);
    assert_eq!(alpha((16, 2)), one_cell_per_sample);
    assert_eq!(
        alpha((3, 2)),
        [0, 0, 0, 0, 102, 255],
        "the middle cell of the second row covers three samples the data holds and two it does not: 2 / 5 of 255"
    );
}

/// An opacity plane that has a zero side, or a length other than its size, is refused and leaves the
/// image as it was. Each input is refused by one clause of the guard.
#[test]
fn an_opacity_plane_that_does_not_fit_is_refused() {
    let base = || image::RgbaImage::from_pixel(2, 2, image::Rgba([200, 100, 50, 255]));
    for (name, plane, samples) in [
        ("no columns", (0, 2), 0),
        ("no rows", (2, 0), 0),
        ("too few samples", (2, 2), 3),
        ("too many samples", (2, 2), 5),
    ] {
        let mut image = base();
        assert!(
            !super::fold_opacity_into_alpha(&mut image, &vec![0; samples], plane, false),
            "a plane with {name} is refused"
        );
        assert_eq!(image, base(), "a plane with {name} leaves the image alone");
    }
    let mut applied = base();
    assert!(super::fold_opacity_into_alpha(&mut applied, &[0; 4], (2, 2), false));
    assert_eq!(applied.get_pixel(0, 0)[3], 0, "a plane that fits is applied");

    let mut empty = image::RgbaImage::new(0, 2);
    assert!(
        super::fold_opacity_into_alpha(&mut empty, &[0; 4], (2, 2), false),
        "an image with no pixel has none to fold into"
    );
}

/// Whatever the counts, each cell covers at least one sample, no cell reaches past the samples, and
/// the cells run in order over all of them. The clamps the ranges once carried follow from that.
#[test]
fn every_cell_of_an_axis_covers_samples_inside_the_axis() {
    for samples in 1..=40u32 {
        for cells in 1..=40u32 {
            let ranges = super::axis_ranges(cells, samples);
            assert_eq!(ranges.len(), cells as usize);
            assert_eq!(ranges[0].0, 0, "{cells} cells over {samples} samples start at 0");
            assert_eq!(
                ranges[cells as usize - 1].1,
                samples,
                "{cells} cells over {samples} samples end at the last sample"
            );
            let mut previous_start = 0;
            for &(start, end) in &ranges {
                assert!(
                    start < end && end <= samples,
                    "{cells} cells over {samples} samples: {start}..{end}"
                );
                assert!(
                    start >= previous_start,
                    "{cells} cells over {samples} samples: out of order"
                );
                previous_start = start;
            }
        }
    }
    assert_eq!(
        super::axis_ranges(2, u32::MAX),
        [(0, u32::MAX / 2), (u32::MAX / 2, u32::MAX)]
    );
}
