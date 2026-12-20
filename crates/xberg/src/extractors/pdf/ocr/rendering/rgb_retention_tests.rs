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
    let (rendered, _) = crate::pdf::render::render_pdf_ocr_page_with_dpi(&document, 0, None, &limits).unwrap();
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
    let ((index, retained), _) = render_one_selected_page(&document, rotations[0], 0, &limits, None, None).unwrap();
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

    let (rendered, _) = crate::pdf::render::render_pdf_ocr_page_with_dpi(&document, 0, None, &limits).unwrap();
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
