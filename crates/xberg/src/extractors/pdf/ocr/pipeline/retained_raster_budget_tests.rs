use super::super::rendering::PageSource;
use super::{retained_ocr_source_bytes, upright_raster_for_backend};
use crate::core::config::OcrConfig;
use crate::extractors::image::reserve_retained_ocr_raster;
use crate::extractors::security::SecurityLimits;
use crate::plugins::PageOrientationHandling;
use crate::plugins::registry::get_ocr_backend_registry;
use image::ImageEncoder;
use std::sync::Arc;

#[test]
fn rotated_png_reserves_the_distinct_original_allocation_for_both_pdf_routes() {
    const SOURCE_CAPACITY: usize = 32 * 1024;
    const LIMIT: usize = 128 * 1024;
    let raster = image::RgbImage::from_pixel(8, 16, image::Rgb([21, 34, 55]));
    let mut encoded = Vec::with_capacity(SOURCE_CAPACITY);
    image::codecs::png::PngEncoder::new(&mut encoded)
        .write_image(raster.as_raw(), 8, 16, image::ColorType::Rgb8.into())
        .unwrap();
    let original = PageSource::Png(Arc::new(encoded));
    let upright = |angle| {
        upright_raster_for_backend(&original, 8, 16, angle, PageOrientationHandling::RequiresUpright, None).unwrap()
    };
    let (same, width, height, angle) = upright(0);
    assert!(original.ptr_eq(&same));
    assert_eq!((width, height, angle), (8, 16, 0));
    let (rotated, width, height, angle) = upright(90);
    assert!(!original.ptr_eq(&rotated));
    assert_eq!((width, height, angle), (16, 8, 90));
    assert!(original.retained_bytes() > original.png().unwrap().len().max(rotated.retained_bytes()));

    crate::plugins::ensure_ocr_backends_initialized();
    let backend = get_ocr_backend_registry().read().get("tesseract").unwrap();
    assert!(get_ocr_backend_registry().read().is_builtin_tesseract(&backend));
    let config = || OcrConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: LIMIT,
            ..Default::default()
        }),
        ..Default::default()
    };
    let remaining = |retained| {
        let (original, effective) = reserve_retained_ocr_raster(&backend, (config(), config()), retained).unwrap();
        [
            original.security_limits.unwrap().max_content_size,
            effective.security_limits.unwrap().max_content_size,
        ]
    };

    for raster_bytes in [0, raster.as_raw().len()] {
        let unrotated = retained_ocr_source_bytes(&original, &same, raster_bytes);
        assert_eq!(remaining(unrotated), [LIMIT - raster_bytes; 2]);

        let rotated = retained_ocr_source_bytes(&original, &rotated, raster_bytes);
        assert_eq!(
            remaining(rotated),
            [LIMIT - raster_bytes - original.retained_bytes(); 2]
        );
    }
    let overflow = retained_ocr_source_bytes(&original, &rotated, usize::MAX);
    assert!(reserve_retained_ocr_raster(&backend, (config(), config()), overflow).is_err());
}

#[test]
fn rotated_raster_matches_the_png_rotation_and_reserves_its_distinct_original() {
    let mut raster = image::RgbImage::from_pixel(8, 16, image::Rgb([21, 34, 55]));
    raster.put_pixel(0, 0, image::Rgb([200, 1, 2]));
    let original = PageSource::from_rgb8(raster.as_raw().clone(), 8, 16).unwrap();
    let upright = |source: &PageSource, angle| {
        upright_raster_for_backend(source, 8, 16, angle, PageOrientationHandling::RequiresUpright, None).unwrap()
    };
    let (same, ..) = upright(&original, 0);
    assert!(original.ptr_eq(&same));
    for angle in [90, 180, 270] {
        let (rotated, width, height, applied) = upright(&original, angle);
        assert!(!original.ptr_eq(&rotated));
        assert_eq!(applied, angle);
        let expected = crate::pdf::render::rotate_dynamic_image(image::DynamicImage::ImageRgb8(raster.clone()), angle);
        assert_eq!((width, height), (expected.width(), expected.height()));
        let PageSource::Raster(rotated_raster) = &rotated else {
            panic!("a raster stays a raster when turned");
        };
        assert_eq!(rotated_raster.rgb(), expected.as_bytes());
        assert!(!rotated_raster.is_encoded(), "turning a page must not encode it");
    }
    let (rotated, ..) = upright(&original, 90);
    assert_eq!(
        retained_ocr_source_bytes(&original, &same, 5),
        original.retained_bytes(),
        "an unturned raster is charged by its own pixels, not by the smaller batch figure"
    );
    assert_eq!(
        retained_ocr_source_bytes(&original, &rotated, 5),
        5 + original.retained_bytes()
    );
}

#[test]
fn raster_rotation_is_refused_when_the_turned_copy_does_not_fit() {
    let original = PageSource::from_rgb8(vec![0; 400 * 300 * 3], 400, 300).unwrap();
    let limits = SecurityLimits {
        max_content_size: 400 * 300 * 3,
        ..Default::default()
    };
    let error = upright_raster_for_backend(
        &original,
        400,
        300,
        90,
        PageOrientationHandling::RequiresUpright,
        Some(&limits),
    )
    .expect_err("the raster and its turned copy exceed the limit");
    assert!(matches!(error, crate::XbergError::Validation { .. }), "{error:?}");
}

/// The backend-side turn of a full letter page at 300 DPI is admitted at the default limit: it
/// allocates only the turned copy beside the held pixels, so it may not be charged like the PNG
/// route's decode and re-encode (13 bytes a pixel), which refused this page.
#[test]
fn raster_rotation_of_a_default_dpi_letter_page_fits_the_default_limit() {
    let original = PageSource::from_rgb8(vec![255; 2550 * 3300 * 3], 2550, 3300).unwrap();
    let (rotated, width, height, applied) = upright_raster_for_backend(
        &original,
        2550,
        3300,
        90,
        PageOrientationHandling::RequiresUpright,
        None,
    )
    .expect("a page the render planner admitted must turn under the default limit");
    assert_eq!((width, height, applied), (3300, 2550, 90));
    assert!(matches!(rotated, PageSource::Raster(_)));
}

/// A raw raster page the pipeline holds is charged exactly once: by its own pixels (and any PNG
/// made from it) when nothing else accounts for it, and not again when the rendered image it was
/// copied from is also reported as retained.
#[test]
fn an_unturned_raster_page_is_accounted_exactly_once() {
    let pixels = 64 * 48 * 3;
    let original = PageSource::from_rgb8(vec![7; pixels], 64, 48).unwrap();
    let (same, ..) =
        upright_raster_for_backend(&original, 64, 48, 0, PageOrientationHandling::RequiresUpright, None).unwrap();
    assert!(original.ptr_eq(&same));

    // No rendered image alive (the lazy and single-page routes): the raster is the whole charge.
    assert_eq!(retained_ocr_source_bytes(&original, &same, 0), pixels);
    // The rendered image it was copied from is the same page, so it is not added on top.
    assert_eq!(retained_ocr_source_bytes(&original, &same, pixels), pixels);

    // A PNG made from the raster is held beside it and is part of the one charge.
    let png = original.png().unwrap();
    assert!(!png.is_empty());
    assert_eq!(retained_ocr_source_bytes(&original, &same, 0), original.retained_bytes());
    assert!(original.retained_bytes() >= pixels + png.len());

    // The charge reaches the per-read limit once.
    crate::plugins::ensure_ocr_backends_initialized();
    let backend = get_ocr_backend_registry().read().get("tesseract").unwrap();
    let limit = 1 << 20;
    let config = || OcrConfig {
        security_limits: Some(SecurityLimits {
            max_content_size: limit,
            ..Default::default()
        }),
        ..Default::default()
    };
    let charge = retained_ocr_source_bytes(&original, &same, pixels);
    let (reserved, effective) = reserve_retained_ocr_raster(&backend, (config(), config()), charge).unwrap();
    for config in [reserved, effective] {
        assert_eq!(config.security_limits.unwrap().max_content_size, limit - charge);
    }
}
