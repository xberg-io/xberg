use super::*;

/// Without an `ImageExtractionConfig`, a Letter page renders at the unchanged historical
/// default of 150 DPI: 8.5in * 150 = 1275px wide.
#[test]
fn render_full_pdf_ocr_batch_defaults_to_150_dpi_without_images_config() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        None,
    )
    .expect("blank Letter page must render");

    assert_eq!(batch.len(), 1);
    let (_, _, width, height) = &batch[0];
    assert_eq!(*width, 1275, "8.5in at 150 DPI is 1275px wide");
    assert_eq!(*height, 1650, "11in at 150 DPI is 1650px tall");
}

/// #1786: a page that is one full-page raster (a scan) renders at the raster's own density,
/// not at the 150 default that downsamples it before the OCR preprocessor upscales it again.
/// A 400 px raster painted over a 100 pt page is 288 dpi, so the page renders 400 px wide.
#[test]
fn render_full_pdf_ocr_batch_renders_a_full_page_raster_at_its_own_density() {
    let pdf = crate::pdf::render::build_full_page_raster_pdf((100.0, 100.0), (400, 400), 1.0, 0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        None,
    )
    .expect("a full-page raster must render");

    let (_, _, width, height) = &batch[0];
    assert_eq!(
        *width, 400,
        "a 288 dpi scan of a 100 pt page renders 400 px wide, not 208"
    );
    assert_eq!(*height, 400);
}

/// The control for the test above: the same raster covering a quarter of a page that
/// carries 20 lines of native text is a figure on a text page, and the page keeps the 150
/// dpi default (100 pt at 150 dpi is 208.3 px, which the renderer rounds up to 209).
#[test]
fn render_full_pdf_ocr_batch_keeps_the_default_dpi_for_a_page_with_a_figure() {
    let pdf = crate::pdf::render::build_full_page_raster_pdf((100.0, 100.0), (400, 400), 0.25, 20);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        None,
    )
    .expect("a figure page must render");

    let (_, _, width, _) = &batch[0];
    assert_eq!(
        *width, 209,
        "a figure covering a quarter of the page must not change the render dpi"
    );
}

/// The ceiling holds on a real page size: a Letter page carrying a 600 dpi scan renders at
/// `SCAN_PAGE_MAX_RENDER_DPI` (2550 x 3300 px) and stays inside the default security limits
/// through the raster normalization step, which is the claim the ceiling's comment makes.
#[test]
fn render_full_pdf_ocr_batch_caps_a_letter_scan_at_the_ceiling_within_default_limits() {
    let pdf = crate::pdf::render::build_full_page_raster_pdf((612.0, 792.0), (5100, 6600), 1.0, 0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        None,
    )
    .expect("a Letter scan at the ceiling must render inside the default limits");

    let (_, _, width, height) = &batch[0];
    assert_eq!((*width, *height), (2550, 3300), "8.5 x 11 in at the 300 dpi ceiling");
}

/// #1577 still holds on a scan: a configured `target_dpi` decides, not the raster's density.
#[test]
fn render_full_pdf_ocr_batch_lets_a_configured_dpi_win_over_the_raster_density() {
    let pdf = crate::pdf::render::build_full_page_raster_pdf((100.0, 100.0), (400, 400), 1.0, 0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();
    let images_config = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(72),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(600),
        ..Default::default()
    };

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        Some(&images_config),
    )
    .expect("a full-page raster must render");

    let (_, _, width, _) = &batch[0];
    assert_eq!(
        *width, 100,
        "100 pt at the configured 72 dpi is 100 px, whatever the raster's density"
    );
}

/// The #1577 behavior: a configured `target_dpi` inside the security budget must actually
/// change the rendered pixel dimensions, not be silently ignored. Before the fix, this
/// page rendered identically regardless of `images_config`.
#[test]
fn render_full_pdf_ocr_batch_honours_configured_target_dpi() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();
    let images_config = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(300),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(600),
        ..Default::default()
    };

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        Some(&images_config),
    )
    .expect("blank Letter page must render");

    assert_eq!(batch.len(), 1);
    let (_, _, width, height) = &batch[0];
    assert_eq!(*width, 2550, "8.5in at 300 DPI is 2550px wide");
    assert_eq!(*height, 3300, "11in at 300 DPI is 3300px tall");
}

#[test]
fn render_full_pdf_ocr_batch_caps_dpi_to_the_png_encode_limit() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();
    let images_config = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(400),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(600),
        ..Default::default()
    };

    let mut warnings = Vec::new();
    let (batch, _) = render_full_pdf_ocr_batch_with_dpi(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        Some(&images_config),
        None,
        &mut warnings,
    )
    .expect("the configured DPI must be lowered before the render exceeds the PNG encode limit");

    let (_, _, width, height) = &batch[0];
    assert_eq!((*width, *height), (2593, 3355), "Letter at the native 305 DPI cap");
    assert_eq!(warnings.len(), 1);
    assert_eq!(warnings[0].source, "pdf-render");
    assert_eq!(
        warnings[0].message,
        "Page 1 OCR render DPI was reduced from 400 to 305 to fit security_limits.max_content_size"
    );
}

#[test]
fn render_full_pdf_ocr_batch_caps_fractional_media_box_with_renderer_dimensions() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(72.1, 72.1);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();
    let images_config = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(100),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(600),
        ..Default::default()
    };
    let security_limits = crate::extractors::security::SecurityLimits {
        // The older 11-byte estimate admits a 100x100 raster here. Native 12-byte
        // accounting instead admits 95x95 at 94 DPI, after rounding the fraction up. ~keep
        max_content_size: 100 * 100 * 11 + 256 * 1024,
        ..Default::default()
    };

    let batch = render_full_pdf_ocr_batch(&doc, &page_rotations, 0..1, &security_limits, Some(&images_config))
        .expect("the cap must use the renderer's ceil dimensions before validating the PNG encode");

    assert_eq!(batch.len(), 1);
    let (_, _, width, height) = &batch[0];
    assert_eq!((*width, *height), (95, 95));
}

#[test]
fn render_full_pdf_ocr_batch_caps_a_legal_scan_under_default_limits() {
    let pdf = crate::pdf::render::build_full_page_raster_pdf((612.0, 1008.0), (2550, 4200), 1.0, 0);
    let (doc, _page_count, page_rotations) = open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).unwrap();

    let batch = render_full_pdf_ocr_batch(
        &doc,
        &page_rotations,
        0..1,
        &crate::extractors::security::SecurityLimits::default(),
        None,
    )
    .expect("the scan-density DPI must be lowered before a legal page exceeds the default limit");

    let (_, _, width, height) = &batch[0];
    assert_eq!((*width, *height), (2295, 3780), "Legal at the native 270 DPI cap");
}

/// Two pages: the first renders (at a reduced DPI under a small limit, which records a warning), the
/// second is too wide to render at the lowest DPI within that limit.
fn pdf_with_an_unrenderable_second_page() -> xberg_native_pdf::PdfDocument {
    use lopdf::{Document, Object, Stream, dictionary};

    let mut document = Document::with_version("1.5");
    let pages_id = document.new_object_id();
    let mut kids = Vec::new();
    for media_box in [[100, 200], [20000, 8]] {
        let content = document.add_object(Stream::new(dictionary! {}, Vec::new()));
        let page = document.add_object(dictionary! {
            "Type" => "Page",
            "Parent" => pages_id,
            "MediaBox" => vec![0.into(), 0.into(), media_box[0].into(), media_box[1].into()],
            "Resources" => dictionary! {},
            "Contents" => content,
        });
        kids.push(Object::from(page));
    }
    document.objects.insert(
        pages_id,
        Object::Dictionary(dictionary! { "Type" => "Pages", "Kids" => kids, "Count" => 2 }),
    );
    let catalog_id = document.add_object(dictionary! { "Type" => "Catalog", "Pages" => pages_id });
    document.trailer.set("Root", catalog_id);
    let mut bytes = Vec::new();
    document.save_to(&mut bytes).expect("fixture must serialize");
    xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture must open")
}

fn assert_failed_ocr_render_keeps_only_prior_warning(
    render: impl Fn(
        &xberg_native_pdf::PdfDocument,
        &[u32],
        &crate::extractors::security::SecurityLimits,
        &mut Vec<crate::types::ProcessingWarning>,
    ) -> crate::Result<(Vec<EncodedPage>, PageRasterDpis)>,
) {
    use crate::extractors::security::SecurityLimits;

    let doc = pdf_with_an_unrenderable_second_page();
    let rotation = crate::pdf::render::get_page_rotations(&doc, 2);
    assert_eq!(rotation, vec![0, 0]);
    let strict = SecurityLimits {
        max_content_size: 256 * 1024 + 6 * 12,
        ..Default::default()
    };
    let mut warnings = vec![crate::core::diagnostics::warning(
        "prior-render",
        "earlier page warning",
    )];
    let error = render(&doc, &rotation, &strict, &mut warnings).expect_err("the second page must exceed the limit");
    assert!(
        error.to_string().contains("security_limits.max_content_size"),
        "{error}"
    );
    let (next, _) = render(&doc, &rotation, &SecurityLimits::default(), &mut warnings)
        .expect("the same pages must render with the default budget");
    assert_eq!(next.len(), 2);

    assert_eq!(
        warnings.len(),
        1,
        "only the earlier warning should remain: {warnings:?}"
    );
    assert_eq!(warnings[0].source, "prior-render");
    assert_eq!(warnings[0].message, "earlier page warning");
}

#[cfg(all(feature = "tokio-runtime", not(target_arch = "wasm32")))]
#[test]
fn failed_ocr_render_does_not_leak_dpi_warning_from_rayon_worker() {
    let worker = rayon::ThreadPoolBuilder::new()
        .num_threads(1)
        .build()
        .expect("test pool");
    worker.install(|| {
        assert_failed_ocr_render_keeps_only_prior_warning(|doc, rotation, limits, warnings| {
            render_full_pdf_ocr_batch_with_dpi(doc, rotation, 0..2, limits, None, None, warnings)
        });
    });
}

/// The same contract on whichever render path the build compiles, parallel or sequential.
#[test]
fn failed_ocr_render_does_not_leak_dpi_warning_into_the_next_batch() {
    assert_failed_ocr_render_keeps_only_prior_warning(|doc, rotation, limits, warnings| {
        render_full_pdf_ocr_batch_with_dpi(doc, rotation, 0..2, limits, None, None, warnings)
    });
}

#[test]
fn ocr_render_caps_dpi_to_the_actual_native_png_budget() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(72.1, 72.1);
    let (doc, _, rotations) =
        open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).expect("fixture PDF must open");
    let images = crate::core::config::ImageExtractionConfig {
        target_dpi: Some(100),
        auto_adjust_dpi: Some(false),
        min_dpi: Some(72),
        max_dpi: Some(600),
        ..Default::default()
    };
    let limits = crate::extractors::security::SecurityLimits {
        max_content_size: 100 * 100 * 12 + 256 * 1024,
        ..Default::default()
    };
    let full = render_full_pdf_ocr_batch(&doc, &rotations, 0..1, &limits, Some(&images)).unwrap();
    let (selected, failures) = render_selected_pages_from_document(&doc, &rotations, &[0], &limits, Some(&images));
    assert_eq!((full[0].2, full[0].3), (100, 100));
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!((selected[0].1.width(), selected[0].1.height()), (100, 100));
}

#[test]
fn ocr_render_refuses_native_budget_overrun_at_safeguard_floor() {
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(20000.0, 8.0);
    let (doc, _, rotations) =
        open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&pdf)).expect("fixture PDF must open");
    // At the safeguard DPI the planner's 11 bytes a pixel fit this limit and the renderer's 12 do
    // not; under a smaller limit the planner lowers the DPI and the page renders. ~keep
    let limits = crate::extractors::security::SecurityLimits {
        max_content_size: 1_550_000,
        ..Default::default()
    };
    let error = render_full_pdf_ocr_batch(&doc, &rotations, 0..1, &limits, None)
        .expect_err("the safeguard DPI must exceed the native limit");
    assert!(
        error
            .to_string()
            .contains("PDF raster 16112x7 exceeds security_limits.max_content_size"),
        "{error}"
    );
}
