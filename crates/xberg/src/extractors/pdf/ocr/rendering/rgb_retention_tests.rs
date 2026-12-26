use super::*;
use image::ImageEncoder;

fn clone_rgb_for_png_encode(
    image: &image::DynamicImage,
    security_limits: &crate::extractors::security::SecurityLimits,
) -> crate::Result<image::RgbImage> {
    rgb_for_png_encode(image, security_limits).map(std::borrow::Cow::into_owned)
}

#[test]
fn selected_page_retains_only_the_rgb_pixels_consumed_by_ocr() {
    let document = xberg_native_pdf::PdfDocument::from_bytes(
        include_bytes!("../../../../../tests/fixtures/ocr/rotated_financial_table.pdf").to_vec(),
    )
    .unwrap();
    let limits = crate::extractors::security::SecurityLimits::default();
    let rotations = crate::pdf::render::get_page_rotations(&document, 1);
    let (rendered, _) =
        crate::pdf::render::render_pdf_ocr_page_with_dpi(&document, 0, None, &limits, &mut Vec::new()).unwrap();
    let (png, width, height) = crate::pdf::render::normalize_rendered_page_for_ocr_with_security_limits(
        rendered.data,
        rendered.width,
        rendered.height,
        rotations[0],
        &limits,
    )
    .unwrap();
    let original = crate::extraction::image_decode::decode_standard_image_with_security_limits(&png, &limits).unwrap();
    assert!(original.to_rgba8().pixels().all(|pixel| pixel[3] == 255));
    let expected_rgb = original.to_rgb8();
    let ((index, retained), _) =
        render_one_selected_page(&document, rotations[0], 0, &limits, None, None, &mut Vec::new()).unwrap();
    assert_eq!(index, 0);
    assert_eq!((retained.width(), retained.height()), (width, height));
    assert_eq!(retained.to_rgb8(), expected_rgb);
    assert_eq!(retained.color(), image::ColorType::Rgb8);
    assert_eq!(retained.as_bytes(), expected_rgb.as_raw());
    assert_eq!(
        encode_for_backend(&retained, &limits),
        encode_for_backend(&original, &limits)
    );
}

fn encode_for_backend(image: &image::DynamicImage, limits: &crate::extractors::security::SecurityLimits) -> Vec<u8> {
    let rgb = clone_rgb_for_png_encode(image, limits).unwrap();
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut png)
        .write_image(rgb.as_raw(), rgb.width(), rgb.height(), image::ColorType::Rgb8.into())
        .unwrap();
    png
}

#[test]
fn png_encode_borrows_rgb8_pixels_and_admits_exactly_what_the_clone_admits() {
    let rgb = image::RgbImage::from_fn(31, 17, |x, y| image::Rgb([x as u8, y as u8, (x * y) as u8]));
    let rgb_page = image::DynamicImage::ImageRgb8(rgb.clone());
    let rgba_page = image::DynamicImage::ImageRgba8(image::DynamicImage::ImageRgb8(rgb.clone()).to_rgba8());
    let unlimited = crate::extractors::security::SecurityLimits::default();

    let borrowed = rgb_for_png_encode(&rgb_page, &unlimited).unwrap();
    assert!(matches!(borrowed, std::borrow::Cow::Borrowed(_)));
    assert_eq!(borrowed.as_raw().as_ptr(), rgb_page.as_bytes().as_ptr());
    let converted = rgb_for_png_encode(&rgba_page, &unlimited).unwrap();
    assert!(matches!(converted, std::borrow::Cow::Owned(_)));
    assert_eq!(*converted, rgb);

    let admitted_at = |page: &image::DynamicImage| {
        // Spans both pages' peaks: pixels plus the 256 KiB encode allowance. ~keep
        (266_000..269_000)
            .map(|max_content_size| {
                let limits = crate::extractors::security::SecurityLimits {
                    max_content_size,
                    ..Default::default()
                };
                (
                    rgb_for_png_encode(page, &limits).is_ok(),
                    clone_rgb_for_png_encode(page, &limits).is_ok(),
                )
            })
            .collect::<Vec<_>>()
    };
    for page in [&rgb_page, &rgba_page] {
        let decisions = admitted_at(page);
        assert!(decisions.iter().all(|(borrowing, cloning)| borrowing == cloning));
        assert!(
            decisions.iter().any(|(admitted, _)| *admitted),
            "some budget admits the page"
        );
        assert!(
            decisions.iter().any(|(admitted, _)| !*admitted),
            "some budget refuses the page"
        );
    }
}

#[cfg(feature = "ocr")]
#[test]
fn raster_page_pixels_are_not_counted_as_encoded_bytes_while_a_stored_png_is() {
    let raster = PageSource::from_rgb8(vec![0; 8 * 16 * 3], 8, 16).unwrap();
    assert_eq!(raster.retained_bytes(), 8 * 16 * 3);
    assert_eq!(raster.retained_encoded_bytes(), 0);
    let png = raster.png().unwrap();
    assert_eq!(raster.retained_encoded_bytes(), png.capacity());
    assert_eq!(raster.retained_bytes(), 8 * 16 * 3 + png.capacity());
    let stored = PageSource::Png(std::sync::Arc::new(vec![0; 128]));
    assert_eq!(stored.retained_encoded_bytes(), stored.retained_bytes());
    assert_eq!(stored.retained_encoded_bytes(), 128);
}

/// The full-document route hands out raw pixels that decode-equal the PNG route's page, and it
/// does not encode a PNG just to hold the page.
#[test]
fn full_route_page_is_an_unencoded_raster_equal_to_the_png_route_page() {
    let document = xberg_native_pdf::PdfDocument::from_bytes(
        include_bytes!("../../../../../tests/fixtures/ocr/rotated_financial_table.pdf").to_vec(),
    )
    .unwrap();
    let limits = crate::extractors::security::SecurityLimits::default();
    let rotations = crate::pdf::render::get_page_rotations(&document, 1);
    let (_, page, width, height) = render_one_full_pdf_ocr_page(&document, &rotations, 0, &limits, None).unwrap();
    let PageSource::Raster(raster) = &page else {
        panic!("the full route must hand out a raster page");
    };
    assert!(!raster.is_encoded(), "rendering a page must not PNG-encode it");
    assert_eq!((raster.width(), raster.height()), (width, height));

    let (rendered, _) =
        crate::pdf::render::render_pdf_ocr_page_with_dpi(&document, 0, None, &limits, &mut Vec::new()).unwrap();
    let (png, w, h) = crate::pdf::render::normalize_rendered_page_for_ocr_with_security_limits(
        rendered.data,
        rendered.width,
        rendered.height,
        rotations[0],
        &limits,
    )
    .unwrap();
    assert_eq!((w, h), (width, height));
    let expected = crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(&png, &limits).unwrap();
    assert_eq!(raster.rgb(), expected.as_raw().as_slice());
    // The PNG form exists once someone asks for it, and decodes to the same pixels.
    let lazy =
        crate::extraction::image_decode::decode_standard_rgb8_with_security_limits(&page.png().unwrap(), &limits)
            .unwrap();
    assert_eq!(lazy.as_raw(), expected.as_raw());
}

#[test]
fn raster_blank_probe_agrees_with_the_png_probe() {
    let limits = crate::extractors::security::SecurityLimits::default();
    let white = image::RgbImage::from_pixel(64, 64, image::Rgb([255; 3]));
    let mut inked = white.clone();
    for y in 8..40 {
        for x in 8..40 {
            inked.put_pixel(x, y, image::Rgb([0; 3]));
        }
    }
    for image in [white, inked] {
        let (w, h) = image.dimensions();
        let png = encode_for_backend(&image::DynamicImage::ImageRgb8(image.clone()), &limits);
        let from_png = page_source_needs_xobject_fallback("", &PageSource::Png(std::sync::Arc::new(png)), &limits);
        let from_raster =
            page_source_needs_xobject_fallback("", &PageSource::from_rgb8(image.into_raw(), w, h).unwrap(), &limits);
        assert_eq!(from_png.draw_failed, from_raster.draw_failed);
        assert_eq!(from_png.needs_fallback, from_raster.needs_fallback);
    }
}

/// A captured page raster is returned to users, so it is encoded as the eager encode always was
/// (default compression, adaptive filtering), not with the fast transient settings a backend
/// decodes. Same pixels either way, but the user-facing PNG must be the smaller one.
#[test]
fn output_png_uses_the_default_encoding_not_the_transient_one() {
    let limits = crate::extractors::security::SecurityLimits::default();
    let rgb = image::RgbImage::from_fn(256, 256, |x, y| image::Rgb([x as u8, y as u8, (x / 2 + y / 2) as u8]));
    let expected = encode_for_backend(&image::DynamicImage::ImageRgb8(rgb.clone()), &limits);
    let source = PageSource::from_rgb8(rgb.clone().into_raw(), 256, 256).unwrap();

    let output = source.png_for_output().unwrap();
    assert_eq!(*output, expected, "output PNG must match the default PngEncoder bytes");
    let transient = source.png().unwrap();
    assert!(
        output.len() < transient.len(),
        "output {} bytes must be smaller than the fast transient {} bytes",
        output.len(),
        transient.len()
    );
    assert_eq!(image::load_from_memory(&output).unwrap().to_rgb8(), rgb);
    // A stored PNG is handed through untouched.
    let stored = PageSource::Png(std::sync::Arc::new(expected.clone()));
    assert_eq!(*stored.png_for_output().unwrap(), expected);
}

#[tokio::test]
async fn output_png_async_matches_sync_and_does_not_populate_the_transient_cache() {
    let rgb = image::RgbImage::from_fn(600, 600, |x, y| image::Rgb([x as u8, y as u8, 7]));
    let source = PageSource::from_rgb8(rgb.into_raw(), 600, 600).unwrap();
    let sync = source.png_for_output().unwrap();
    let asynchronous = source.png_for_output_async().await.unwrap();
    assert_eq!(*sync, *asynchronous);
    assert_eq!(
        source.retained_bytes(),
        600 * 600 * 3,
        "the output encode is not retained"
    );
}

/// A turn is charged as the raster beside its turned copy, on both routes. The full-OCR route used to
/// charge the PNG route's decode, turn and re-encode (13 bytes a pixel), which refused a 2550x3300
/// page at the default limit although the render planner had just admitted it and a turn of pixels
/// allocates only the copy: every page of a `/Rotate` PDF failed to OCR.
#[test]
fn a_turn_is_charged_as_the_raster_and_its_copy_only() {
    let raster = |width: u32, height: u32| xberg_native_pdf::rendering::Rgb8Raster {
        width,
        height,
        data: vec![255; (width * height * 3) as usize],
    };
    // Rotation 90 needs a quarter turn back.
    assert_ne!(crate::pdf::render::ocr_page_correction_degrees(90), 0);

    let tight = crate::extractors::security::SecurityLimits {
        max_content_size: 600 * 800 * 3 * 2,
        ..Default::default()
    };
    upright_rgb8_page(raster(600, 800), 90, &tight, 0).expect("the raster beside its copy fits exactly");
    let too_tight = crate::extractors::security::SecurityLimits {
        max_content_size: 600 * 800 * 3 * 2 - 1,
        ..Default::default()
    };
    assert!(
        upright_rgb8_page(raster(600, 800), 90, &too_tight, 0).is_err(),
        "a budget below the raster and its copy must still refuse the turn"
    );

    // A letter page at the default 300 DPI under the default 100 MiB limit.
    let defaults = crate::extractors::security::SecurityLimits::default();
    let turned = upright_rgb8_page(raster(2550, 3300), 90, &defaults, 0)
        .expect("a default-DPI letter page must turn under the default limit");
    assert_eq!((turned.width(), turned.height()), (3300, 2550));
}
