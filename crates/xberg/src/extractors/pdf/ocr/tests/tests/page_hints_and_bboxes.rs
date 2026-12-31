use super::*;

/// Unit-mismatch regression for `assemble_mixed_ocr_page_document`'s font-size
/// resolution: `rescale_ocr_bboxes_to_page_points` (exercised by the previous test)
/// rescales `element.bbox` into PDF points, but never touches `element.ocr_geometry`
/// -- it stays raw OCR raster pixels, because `extraction::derive::OcrElement::geometry`
/// documents that field as public raster-pixel-space API and rescaling it in place
/// would corrupt that contract (and round away sub-pixel precision, since its point
/// type is `(u32, u32)`). A `Quadrilateral`-geometry element -- sceptre and paddle's
/// shape; Tesseract's `Rectangle` geometry never takes this branch -- must therefore
/// have its quad-edge-height font-size proxy scaled by the page's *own*
/// points-per-pixel ratio, not left in raw pixels.
///
/// This fixture's raster/page pair (1700x2200px over 612x792pt, matching the previous
/// test) gives a height-axis scale of 792 / 2200 = 0.36. The element's quad spans a
/// 100px-tall band; the correctly-scaled font size is 100 * 0.36 = 36.0pt.
///
/// Against unfixed code (`assemble_mixed_ocr_page_document` calling
/// `ocr_doc_to_paragraphs(&doc, page_height, 1.0)` with one flat `1.0` scale for both
/// the bbox and geometry fallback branches), this asserts `36.0` and fails: the actual
/// value is `100.0`, the raw unscaled raster-pixel quad-edge height -- inflated by
/// exactly the 1/0.36 ~= 2.78x this fixture's raster resolution implies (the ~2.08x
/// figure quoted at 150 DPI is this same ratio at a different render resolution).
#[test]
fn build_mixed_ocr_page_document_scales_quad_geometry_font_size_into_page_points() {
    use crate::types::extraction::BoundingBox;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;

    let mut ocr_doc = InternalDocument::new("pdf");
    let mut element = InternalElement::text(
        ElementKind::OcrText {
            level: OcrElementLevel::Block,
        },
        "SCEPTRE HEADING",
        0,
    );
    // Deliberately a different height from the quad below (150px vs 100px), so a
    // result of `150.0 * 0.36 = 54.0` (or unscaled `150.0`) would indicate the
    // bbox-height fallback fired instead of the quad-edge one -- it must not, since
    // `resolve_ocr_font_size_pt` always prefers `ocr_geometry` when present.
    element.bbox = Some(BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 500.0,
        y1: 350.0,
    });
    // A straight (unskewed) 100px-tall quad: `quad_edge_height_px` averages the two
    // side edges, both exactly 100px here, isolating this test from the
    // skew-robustness behavior `test_ocr_doc_uses_quad_edge_height_not_skewed_aabb_height_for_font_size`
    // (`pdf::structure::adapters`) already covers.
    element.ocr_geometry = Some(crate::types::OcrBoundingGeometry::Quadrilateral {
        points: [(100, 200), (500, 200), (500, 300), (100, 300)]
            .into_iter()
            .map(Into::into)
            .collect(),
    });
    ocr_doc.push_element(element);

    let mut result = crate::types::ExtractedDocument {
        content: "SCEPTRE HEADING".to_string(),
        ocr_internal_document: Some(ocr_doc),
        ..Default::default()
    };

    let (_page_doc, paragraphs) = build_mixed_ocr_page_document(
        &mut result,
        &crate::core::config::OcrConfig::default(),
        1,
        1700,
        2200,
        612.0,
        792.0,
        disabled_page_margins(),
    )
    .expect("an OCR document with a quad-geometry text element must produce a page document");

    assert_eq!(paragraphs.len(), 1);
    assert!(
        (paragraphs[0].dominant_font_size - 36.0).abs() < 1e-3,
        "expected the quad-edge height rescaled into PDF points (100px * 0.36 = 36.0pt), got {}",
        paragraphs[0].dominant_font_size
    );
}

/// #529 (extends #1423) — the `vlm_fallback` / explicit-`pipeline` route builds its
/// page document without going through `build_mixed_ocr_page_document`, so it never
/// received the pixel -> point conversion at all and emitted raw raster pixels. The
/// paragraph bbox is scaled only (it is already bottom-left), the table bbox and its
/// element get the full scale-and-flip, and every box must fit on the page.
#[test]
fn should_emit_page_point_bboxes_when_ocr_runs_via_vlm_fallback_pipeline() {
    const PAGE_WIDTH_PT: f64 = 612.0;
    const PAGE_HEIGHT_PT: f64 = 792.0;

    // 1700x2200px raster of a 612x792pt (US Letter) page: scale_x = scale_y = 0.36.
    let page_doc = build_pipeline_ocr_page_document(
        Some(assembled_pipeline_page_document()),
        Vec::new(),
        Vec::new(),
        "hello",
        4,
        (1700, 2200),
        (PAGE_WIDTH_PT as f32, PAGE_HEIGHT_PT as f32),
    )
    .expect("a pipeline document must produce a page document");

    let paragraph = page_doc
        .elements
        .iter()
        .find(|element| element.text == "hello")
        .expect("the pipeline paragraph must survive");
    let bbox = paragraph.bbox.expect("paragraph must keep its bbox");
    assert_eq!(bbox.x0, 36.0);
    assert_eq!(bbox.y0, 698.4);
    assert_eq!(bbox.x1, 108.0);
    assert_eq!(bbox.y1, 720.0);
    // The defining symptom of #1423 is a box that cannot fit on the page: unconverted,
    // this paragraph reports y1 = 2000 against a 792pt page.
    assert!(
        bbox.x1 <= PAGE_WIDTH_PT && bbox.y1 <= PAGE_HEIGHT_PT,
        "paragraph bbox must fit within the page, got ({}, {})-({}, {})",
        bbox.x0,
        bbox.y0,
        bbox.x1,
        bbox.y1
    );

    let table_bbox = page_doc.tables[0]
        .bounding_box
        .expect("the table must keep its bounding box");
    assert_eq!(table_bbox.x0, 36.0);
    assert_eq!(table_bbox.y0, 648.0, "bottom = 792 - 400 * 0.36");
    assert_eq!(table_bbox.x1, 108.0);
    assert_eq!(table_bbox.y1, 720.0, "top = 792 - 200 * 0.36");
    assert!(
        table_bbox.x1 <= PAGE_WIDTH_PT && table_bbox.y1 <= PAGE_HEIGHT_PT,
        "table bbox must fit within the page, got ({}, {})-({}, {})",
        table_bbox.x0,
        table_bbox.y0,
        table_bbox.x1,
        table_bbox.y1
    );

    let table_element_bbox = page_doc
        .elements
        .iter()
        .find(|element| matches!(element.kind, crate::types::internal::ElementKind::Table { .. }))
        .and_then(|element| element.bbox)
        .expect("the table element must keep its bbox");
    assert_eq!(
        (
            table_element_bbox.x0,
            table_element_bbox.y0,
            table_element_bbox.x1,
            table_element_bbox.y1
        ),
        (36.0, 648.0, 108.0, 720.0),
        "the table element must report the same bottom-left point rect as its table"
    );
}

/// #529 — a pipeline stage that produced only a table (no structured document) must
/// still get a page document whose table bbox is in page points, and a stage that
/// produced nothing structured must still produce no document at all.
#[test]
fn should_convert_pipeline_table_bboxes_when_no_structured_document_is_returned() {
    use crate::types::extraction::BoundingBox;

    let mut table = ocr_table("| a | b |", 1);
    table.bounding_box = Some(BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 400.0,
    });

    let page_doc = build_pipeline_ocr_page_document(
        None,
        vec![table],
        Vec::new(),
        "scanned prose",
        2,
        (1700, 2200),
        (612.0, 792.0),
    )
    .expect("a pipeline result with a table must produce a page document");

    assert_eq!(page_doc.tables.len(), 1);
    assert_eq!(page_doc.tables[0].page_number, 2, "table renumbered onto its page");
    let bbox = page_doc.tables[0].bounding_box.expect("table bbox must survive");
    assert_eq!((bbox.x0, bbox.y0, bbox.x1, bbox.y1), (36.0, 648.0, 108.0, 720.0));

    assert!(
        build_pipeline_ocr_page_document(
            None,
            Vec::new(),
            Vec::new(),
            "text only",
            2,
            (1700, 2200),
            (612.0, 792.0)
        )
        .is_none(),
        "a text-only pipeline result must keep the raw-text replacement path"
    );
}

/// #530 — on a page with `/Rotate` 90 or 270 the OCR bbox conversion must still land
/// inside the page. `xberg_native_pdf` renders such a page in *displayed* orientation (with
/// width and height swapped relative to the MediaBox), but every OCR route rasterizes
/// through `normalize_rendered_page_for_ocr`, which applies the inverse quarter turn
/// and hands OCR a raster back in raw MediaBox orientation — the same convention
/// `layout_runner::render_layout_chunk` encodes by using the raw MediaBox dimensions
/// whenever `normalize_for_ocr` is set. `page_dimensions_pt` also returns the raw
/// MediaBox, so the two agree and no axis swap belongs in the conversion.
///
/// This test pins that agreement: it fails if the raster stops being MediaBox-oriented
/// or if a swap is introduced into the conversion, either of which puts rotated-page
/// boxes off the page.
#[test]
fn should_convert_ocr_bboxes_within_page_bounds_on_rotated_pages() {
    for rotation in [90, 270] {
        let bytes = rotated_landscape_pdf(rotation);
        let rendered = render_selected_pages_for_ocr(&bytes::Bytes::copy_from_slice(&bytes), &[0])
            .expect("rotated page must render for OCR");
        let (_, image) = rendered.first().expect("page 0 must be rendered");
        let (raster_width_px, raster_height_px) = (image.width(), image.height());

        let document = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("fixture PDF must open");
        let (page_width_pt, page_height_pt) = page_dimensions_pt(&document, 0);
        assert_eq!(
            (page_width_pt, page_height_pt),
            (200.0, 100.0),
            "/Rotate {rotation}: page_dimensions_pt reports the raw MediaBox"
        );
        assert!(
            raster_width_px > raster_height_px,
            "/Rotate {rotation}: the OCR raster must keep the MediaBox's landscape \
                 orientation, got {raster_width_px}x{raster_height_px}"
        );

        // A table box covering the whole raster must convert to exactly the whole page.
        let mut tables = [ocr_table("| a | b |", 1)];
        tables[0].bounding_box = Some(crate::types::extraction::BoundingBox {
            x0: 0.0,
            y0: 0.0,
            x1: f64::from(raster_width_px),
            y1: f64::from(raster_height_px),
        });
        rescale_ocr_bboxes_to_page_points(
            None,
            &mut tables,
            raster_width_px,
            raster_height_px,
            page_width_pt,
            page_height_pt,
        );

        let bbox = tables[0].bounding_box.expect("table bbox must survive rescale");
        assert_eq!(
            (bbox.x0, bbox.y0, bbox.x1, bbox.y1),
            (0.0, 0.0, 200.0, 100.0),
            "/Rotate {rotation}: a full-raster box must map onto the full page"
        );
        assert!(
            bbox.x1 <= f64::from(page_width_pt) && bbox.y1 <= f64::from(page_height_pt),
            "/Rotate {rotation}: converted bbox must fit within the page"
        );
    }
}

/// The PDF OCR route is the only caller that can know a raster's true resolution, and it
/// must say so: without the hint the OCR preprocessor assumes 72 DPI for a page rendered at
/// 150 and resizes by more than twice the correct factor.
///
/// Fails on unfixed code: `ocr_config_with_page_rotation_hint` takes two arguments there, so
/// this does not compile. Dropping the third argument makes it compile and then fail on the
/// first assertion — an unrotated page is a documented no-op, so `backend_options` stays
/// `None` and the lookup yields `None` rather than `Some(150.0)`.
#[test]
fn should_stamp_source_dpi_hint_even_on_an_unrotated_page() {
    const RENDER_DPI: f64 = 150.0;
    let config = crate::core::config::ocr::OcrConfig::default();

    // Another test may hold a public backend under this name in the default set. ~keep
    let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
    let hinted =
        ocr_config_with_page_rotation_hint(&plugins, &config, 0, Some(RENDER_DPI), false, false, false).into_owned();

    assert_eq!(hinted.call_context.source_dpi, Some(RENDER_DPI));
    assert_eq!(
        hinted.call_context.page_rotation_degrees, None,
        "an unrotated page must not gain a rotation hint it does not need"
    );
    assert_eq!(
        hinted.backend_options, None,
        "a built-in backend reads the call context"
    );
}

/// Both hints are independent and both survive on a page that has each.
///
/// Fails on unfixed code by not compiling (two-argument signature); with the third argument
/// dropped the `source_dpi` assertion fails with `left: None, right: Some(96.0)`.
#[test]
fn should_stamp_both_page_hints_when_a_rotated_page_has_a_known_dpi() {
    const REDUCED_RENDER_DPI: f64 = 96.0;
    let config = crate::core::config::ocr::OcrConfig::default();

    // Another test may hold a public backend under this name in the default set. ~keep
    let plugins = crate::plugins::set::PluginSet::without_ocr_backends();
    let hinted =
        ocr_config_with_page_rotation_hint(&plugins, &config, 270, Some(REDUCED_RENDER_DPI), false, false, false)
            .into_owned();

    assert_eq!(hinted.call_context.page_rotation_degrees, Some(270));
    assert_eq!(hinted.call_context.source_dpi, Some(REDUCED_RENDER_DPI));
    assert_eq!(
        hinted.backend_options, None,
        "a built-in backend reads the call context"
    );
}

#[test]
fn should_also_publish_page_hints_in_the_options_of_a_custom_backend() {
    let config = crate::core::config::ocr::OcrConfig {
        backend: "my-backend".to_string(),
        ..Default::default()
    };

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        270,
        Some(96.0),
        true,
        false,
        false,
    );

    assert_eq!(hinted.call_context.page_rotation_degrees, Some(270));
    assert_eq!(hinted.call_context.source_dpi, Some(96.0));
    assert_eq!(
        hinted.backend_options,
        Some(serde_json::json!({ "page_rotation_degrees": 270, "source_dpi": 96.0 }))
    );
}

#[test]
fn should_let_the_rendered_resolution_win_over_a_stated_one_and_a_placed_one_yield_to_it() {
    let stated = crate::core::config::ocr::OcrConfig {
        backend_options: Some(serde_json::json!({ "source_dpi": 96.0 })),
        ..Default::default()
    };
    let effective = crate::extraction::image::explicit_source_dpi_from_ocr_config;

    let rendered = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &stated,
        0,
        Some(150.0),
        false,
        false,
        false,
    );
    assert_eq!(effective(&rendered), Some(150.0));

    let placed =
        crate::core::config::ocr::with_source_dpi(crate::plugins::set::default_plugin_set(), &stated, Some(150.0));
    assert_eq!(effective(&placed), Some(96.0));
}

/// With nothing to say the helper still borrows rather than clones, so pages that carry
/// neither hint keep paying nothing.
///
/// Fails on unfixed code by not compiling; the borrow behaviour itself is unchanged, which
/// is what this pins.
#[test]
fn should_borrow_config_when_no_page_hint_applies() {
    let config = crate::core::config::ocr::OcrConfig::default();

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        false,
        false,
        false,
    );

    assert!(matches!(hinted, Cow::Borrowed(_)), "no hints must mean no config clone");
}

/// #1786: a page that is one full-page raster gets the whole-image segmentation mode the
/// standalone image route applies (sparse text, PSM 11; wasm32 uses 6, so this runs off
/// wasm32 only), when the caller set none.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn should_apply_the_whole_image_psm_to_a_scan_page_when_the_caller_set_none() {
    let config = crate::core::config::ocr::OcrConfig::default();

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        true,
        false,
        false,
    );

    let psm = hinted.tesseract_config.as_ref().and_then(|c| c.psm);
    assert_eq!(
        psm,
        Some(11),
        "a scan page must use the sparse-text mode image OCR uses"
    );
}

/// GH#1896: a text-layer page routed to OCR because its character map is unusable needs
/// block segmentation so table labels and values remain on the same row. This page-local
/// hint takes precedence over the ordinary scan-page default, while an explicit caller PSM
/// still wins.
#[test]
fn should_apply_block_psm_only_for_an_unmapped_text_page_without_an_explicit_psm() {
    let config = crate::core::config::ocr::OcrConfig::default();
    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        true,
        true,
        false,
    );
    assert_eq!(hinted.tesseract_config.as_ref().and_then(|c| c.psm), Some(6));

    let explicit = crate::core::config::ocr::OcrConfig {
        tesseract_config: Some(crate::types::TesseractConfig {
            psm: Some(4),
            ..Default::default()
        }),
        ..Default::default()
    };
    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &explicit,
        0,
        None,
        true,
        true,
        false,
    );
    assert_eq!(hinted.tesseract_config.as_ref().and_then(|c| c.psm), Some(4));

    let other_backend = crate::core::config::ocr::OcrConfig {
        backend: "paddleocr".to_string(),
        ..Default::default()
    };
    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &other_backend,
        0,
        None,
        false,
        true,
        false,
    );
    assert!(hinted.tesseract_config.is_none());
}

/// Block mode goes to a page that automatic routing listed only when the page carries no
/// scan raster: a listed inset scan keeps the scan's segmentation mode, a listed page without
/// a raster takes block mode, an unlisted page never does, and with no document at hand the
/// list decides.
#[test]
fn single_block_for_ocr_page_skips_a_listed_page_that_carries_a_scan() {
    let listed = std::collections::HashSet::from([1]);
    let decide = |pdf: Option<&bytes::Bytes>, page_number: usize| {
        let mut fallback_pdf_state = None;
        single_block_for_ocr_page(
            Some(&listed),
            page_number,
            None,
            &mut fallback_pdf_state,
            pdf,
            &crate::pdf::native::PdfReopen::default(),
            0,
        )
    };
    let inset_scan = bytes::Bytes::from(crate::pdf::render::build_full_page_raster_pdf(
        (100.0, 100.0),
        (400, 400),
        0.64,
        0,
    ));
    let no_raster = bytes::Bytes::from(crate::pdf::render::build_minimal_pdf_with_mediabox(100.0, 100.0));

    assert!(
        !decide(Some(&inset_scan), 1),
        "a listed page that carries a scan keeps the scan's segmentation mode"
    );
    assert!(
        decide(Some(&no_raster), 1),
        "a listed page without a scan raster takes block mode"
    );
    assert!(!decide(Some(&no_raster), 2), "an unlisted page never takes block mode");
    assert!(decide(None, 1), "with no document at hand, the list decides");
}

#[cfg(feature = "ocr")]
#[tokio::test]
#[serial_test::serial]
async fn whole_document_automatic_fallback_applies_block_mode_only_to_fabricated_pages() {
    let image = image::load_from_memory(include_bytes!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/tests/fixtures/ocr/lone_quantity_invoice.png"
    )))
    .expect("fixture must decode");
    let images = [image.clone(), image];
    let hints = PageOcrHints {
        source_dpi: None,
        known_full_page_scan: false,
        single_block_pages: Some(std::sync::Arc::new(std::collections::HashSet::from([1]))),
        native_page_layers: None,
        ..Default::default()
    };
    let config = ExtractionConfig {
        use_cache: false,
        ocr: Some(crate::core::config::OcrConfig::default()),
        ..Default::default()
    };

    let result = extract_with_ocr_with_page_hints(
        None,
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
        Some(hints),
    )
    .await
    .expect("whole-document OCR must succeed");
    let entries = result
        .4
        .expect("accepted OCR pages must produce a document")
        .metadata
        .additional
        .remove(crate::ocr_metadata_keys::OCR_PAGE_SEGMENTATION_MODES_METADATA_KEY)
        .and_then(|value| value.as_array().cloned())
        .expect("accepted Tesseract pages must record their effective PSM");

    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0], serde_json::json!({ "page_number": 1, "psm": 6 }));
    assert_eq!(entries[1]["page_number"], serde_json::json!(2));
    assert_ne!(entries[1]["psm"], serde_json::json!(6));
}

/// GH#1894: the scan-detection density check's result must reach the call context so
/// `TesseractBackend::config_to_tesseract` can make the page take default preprocessing
/// unconditionally, however dark the raster reads.
///
/// Negative control (flip the trailing `true` to `false`): the assertion fails, proving it
/// reads the recorded fact rather than passing regardless of `whole_page_raster`.
#[test]
fn should_stamp_known_full_page_scan_hint_for_a_tesseract_scan_page() {
    let config = crate::core::config::ocr::OcrConfig::default();

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        true,
        false,
        false,
    );

    assert!(
        hinted.call_context.known_full_page_scan,
        "a whole-page scan must stamp the hint config_to_tesseract reads"
    );
}

#[test]
fn should_keep_whole_image_psm_and_scan_hints_during_layout_assembly() {
    let config = crate::core::config::ocr::OcrConfig::default();

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        Some(288.0),
        true,
        false,
        true,
    );

    assert_eq!(hinted.tesseract_config.as_ref().and_then(|config| config.psm), Some(11));
    assert!(hinted.call_context.known_full_page_scan);
    assert_eq!(hinted.call_context.source_dpi, Some(288.0));
}

/// A page that is not a whole-page scan must not be marked as one.
#[test]
fn should_not_stamp_known_full_page_scan_hint_for_a_non_scan_page() {
    let config = crate::core::config::ocr::OcrConfig::default();

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        false,
        false,
        false,
    );

    assert!(
        !hinted.call_context.known_full_page_scan,
        "a non-scan page must not carry the hint"
    );
}

/// #1828: `whole_page_raster_for_ocr_page` is the one place that decides whether a page is
/// a scan for the whole-image PSM hint, called from both the non-layout OCR routes (which
/// pass an open `lazy_pdf_render_state`) and the layout-detection route (which does not,
/// since it hands in pre-rendered `images` -- see the `let` in `extract_with_ocr_for_page`).
/// Before this fix, the second branch was hardcoded `false`, so a scanned page's PSM
/// depended on whether layout detection was on. Pins the two branches at parity: given the
/// exact same PDF bytes, the `lazy_pdf_render_state`-backed answer (mirroring the
/// non-layout routes) and the `content`-only, no-render-state answer (mirroring the
/// layout-detection route) must agree, for both a scan page and an ordinary vector page.
///
/// Fails on unfixed code: the `None` branch returns `false` unconditionally, so the scan
/// assertion fails with `left: false, right: true`.
#[test]
fn whole_page_raster_for_ocr_page_agrees_with_and_without_a_render_state() {
    let scan_bytes = crate::pdf::render::build_full_page_raster_pdf((100.0, 100.0), (400, 400), 1.0, 0);
    let vector_bytes = crate::pdf::render::build_minimal_pdf_with_mediabox(100.0, 100.0);

    for (bytes, expected, label) in [(&scan_bytes, true, "scan page"), (&vector_bytes, false, "vector page")] {
        let (render_state_doc, page_count, rotations) =
            open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(bytes)).expect("fixture must open");
        let with_render_state = Some((render_state_doc, page_count, rotations));
        let via_render_state = whole_page_raster_for_ocr_page(
            with_render_state.as_ref(),
            &mut None,
            None,
            &crate::pdf::native::PdfReopen::default(),
            0,
        );
        assert_eq!(
            via_render_state, expected,
            "{label}: the render-state branch (mirrors the non-layout OCR routes) disagrees with the fixture"
        );

        let mut fallback_pdf_state: Option<Option<xberg_native_pdf::PdfDocument>> = None;
        let via_fallback = whole_page_raster_for_ocr_page(
            None,
            &mut fallback_pdf_state,
            Some(&bytes::Bytes::copy_from_slice(bytes)),
            &crate::pdf::native::PdfReopen::default(),
            0,
        );
        assert_eq!(
            via_fallback, via_render_state,
            "{label}: the layout-detection route's answer must match the non-layout route's"
        );
    }
}

/// The caller's own `psm` always wins, and a page that is not a scan keeps the engine default
/// (no `tesseract_config` materialised at all).
///
/// The explicit-psm case still clones (GH#1894): the scan page's `known_full_page_scan` hint
/// has nothing to do with PSM and must reach the call context regardless of whether the
/// caller already chose a segmentation mode.
#[test]
fn should_keep_an_explicit_psm_and_leave_a_vector_page_on_the_engine_default() {
    let explicit = crate::core::config::ocr::OcrConfig {
        tesseract_config: Some(crate::types::TesseractConfig {
            psm: Some(6),
            ..Default::default()
        }),
        ..Default::default()
    };
    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &explicit,
        0,
        None,
        true,
        false,
        false,
    );
    assert_eq!(hinted.tesseract_config.as_ref().and_then(|c| c.psm), Some(6));
    assert!(
        hinted.call_context.known_full_page_scan,
        "a known scan page must carry the hint even when psm is already explicit"
    );

    let config = crate::core::config::ocr::OcrConfig::default();
    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        false,
        false,
        false,
    );
    assert!(
        hinted.tesseract_config.is_none(),
        "a page that is not a scan keeps the engine default"
    );
    assert!(matches!(hinted, Cow::Borrowed(_)));
}

/// The PSM default is a Tesseract setting; another backend's config is not touched.
#[test]
fn should_not_materialise_a_tesseract_config_for_another_backend_on_a_scan_page() {
    let config = crate::core::config::ocr::OcrConfig {
        backend: "paddleocr".to_string(),
        ..Default::default()
    };

    let hinted = ocr_config_with_page_rotation_hint(
        crate::plugins::set::default_plugin_set(),
        &config,
        0,
        None,
        true,
        false,
        false,
    );

    assert!(hinted.tesseract_config.is_none());
    assert!(matches!(hinted, Cow::Borrowed(_)));
}

/// The derivation itself, at the call site's own boundary: a Letter page rendered at the 150
/// DPI the route asks for is 1275px wide, and that is what must reach the hint.
///
/// Fails on unfixed code: `rendered_page_source_dpi` does not exist, so this does not
/// compile — there was no per-page DPI anywhere on this route to assert against.
#[test]
fn should_derive_source_dpi_from_the_rendered_letter_page() {
    let content = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let doc = xberg_native_pdf::PdfDocument::from_bytes(content).expect("fixture must open");

    assert_eq!(rendered_page_source_dpi(&doc, 0, 1275), Some(150.0));
}

/// #1753 — the `source_dpi` hint, unlike the `/Rotate` hint above, was still derived only
/// from `lazy_pdf_render_state`, which the images-driven route never opens. A layout pass
/// renders its page rasters at the same 150 DPI the OCR route would have used, but with
/// the hint absent the preprocessor falls back to assuming 72 DPI and upscales an already
/// correctly-sampled raster by ~4.2x instead of the intended ~2x.
///
/// Fails on unfixed code: `backend_options` carries no `source_dpi` key at all, because
/// the only derivation site is gated on `lazy_pdf_render_state`, which is `None` whenever
/// `images` is supplied.
#[tokio::test]
async fn should_derive_source_dpi_for_pre_rendered_layout_page_images() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Mutex;

    const BACKEND_NAME: &str = "source-dpi-capturing-mock";
    const LETTER_WIDTH_PT: f32 = 612.0;
    const LETTER_HEIGHT_PT: f32 = 792.0;
    const RENDER_DPI: f64 = 150.0;
    const RASTER_WIDTH_PX: u32 = 1275;
    const RASTER_HEIGHT_PX: u32 = 1650;

    struct SourceDpiCapturingBackend {
        captured_backend_options: Mutex<Vec<Option<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for SourceDpiCapturingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.captured_backend_options
                .lock()
                .unwrap()
                .push(config.backend_options.clone());
            Ok(ExtractedDocument {
                content: "text".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for SourceDpiCapturingBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let backend = std::sync::Arc::new(SourceDpiCapturingBackend {
        captured_backend_options: Mutex::new(Vec::new()),
    });
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);

    let content = crate::pdf::render::build_minimal_pdf_with_mediabox(LETTER_WIDTH_PT, LETTER_HEIGHT_PT);
    let images = vec![image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        RASTER_WIDTH_PX,
        RASTER_HEIGHT_PX,
        image::Rgb([255; 3]),
    ))];

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&content)),
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    assert!(result.is_ok(), "extract_with_ocr should succeed: {:?}", result.err());

    let captured = backend.captured_backend_options.lock().unwrap();
    assert_eq!(captured.len(), 1, "backend should have been called exactly once");
    let source_dpi = captured[0]
        .as_ref()
        .and_then(|opts| opts.get("source_dpi"))
        .and_then(serde_json::Value::as_f64);
    assert_eq!(
        source_dpi,
        Some(RENDER_DPI),
        "a {RASTER_WIDTH_PX}px-wide raster of a {LETTER_WIDTH_PT}pt-wide page is {RENDER_DPI} DPI, \
             and the images-driven route must say so instead of leaving the preprocessor on its \
             72-DPI assumption (#1753); got backend_options = {:?}",
        captured[0]
    );
}

/// #4429 — the images-driven route never opens `lazy_pdf_render_state`, but it still publishes
/// the assembled OCR document, so its node boxes must leave the OCR raster in page points using
/// the page geometry read from `content`. A 1275x1650 raster of a 612x792pt Letter page scales
/// both axes by 0.48; the pre-fix code left the element at its raster-pixel coordinates.
#[test]
fn pre_rendered_page_images_scale_assembled_ocr_boxes_to_page_points() {
    crate::extractors::pdf::ocr::run_on_ocr_test_stack(8 * 1024 * 1024, check_pre_rendered_page_images_scale);
}

async fn check_pre_rendered_page_images_scale() {
    use crate::core::config::{OcrConfig, OutputFormat};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    use crate::types::ocr_elements::OcrElementLevel;
    use crate::types::{BoundingBox, ExtractedDocument};

    const BACKEND_NAME: &str = "pre-rendered-box-scale-mock";
    const LETTER_WIDTH_PT: f32 = 612.0;
    const LETTER_HEIGHT_PT: f32 = 792.0;
    const RASTER_WIDTH_PX: u32 = 1275;
    const RASTER_HEIGHT_PX: u32 = 1650;
    const PIXEL_BBOX: BoundingBox = BoundingBox {
        x0: 100.0,
        y0: 200.0,
        x1: 300.0,
        y1: 260.0,
    };

    struct BoxReturningBackend;

    #[async_trait::async_trait]
    impl OcrBackend for BoxReturningBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        async fn process_image(&self, _: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let mut doc = InternalDocument::new("pdf");
            let mut element = InternalElement::text(
                ElementKind::OcrText {
                    level: OcrElementLevel::Block,
                },
                "Hello world",
                0,
            );
            element.bbox = Some(PIXEL_BBOX);
            doc.push_element(element);
            Ok(ExtractedDocument {
                content: "Hello world".to_string(),
                ocr_internal_document: Some(doc),
                ..Default::default()
            })
        }
    }

    impl Plugin for BoxReturningBackend {
        fn name(&self) -> &str {
            BACKEND_NAME
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(BoxReturningBackend)]);

    let content = crate::pdf::render::build_minimal_pdf_with_mediabox(LETTER_WIDTH_PT, LETTER_HEIGHT_PT);
    let images = vec![image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
        RASTER_WIDTH_PX,
        RASTER_HEIGHT_PX,
        image::Rgb([255; 3]),
    ))];
    let config = ExtractionConfig {
        output_format: OutputFormat::Markdown,
        ocr: Some(OcrConfig {
            backend: BACKEND_NAME.to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let (_, _, _, _, document, ..) = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&content)),
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await
    .expect("pre-rendered OCR must succeed");

    let document = document.expect("the OCR read must publish a structured document");
    let bbox = document
        .elements
        .iter()
        .find(|element| element.text.contains("Hello world"))
        .and_then(|element| element.bbox)
        .expect("the OCR paragraph must carry a bbox");

    let scale_x = f64::from(LETTER_WIDTH_PT) / f64::from(RASTER_WIDTH_PX);
    let scale_y = f64::from(LETTER_HEIGHT_PT) / f64::from(RASTER_HEIGHT_PX);
    let raster_height = f64::from(RASTER_HEIGHT_PX);
    let expected = BoundingBox {
        x0: PIXEL_BBOX.x0 * scale_x,
        y0: (raster_height - PIXEL_BBOX.y1) * scale_y,
        x1: PIXEL_BBOX.x1 * scale_x,
        y1: (raster_height - PIXEL_BBOX.y0) * scale_y,
    };
    for (name, actual, expected) in [
        ("x0", bbox.x0, expected.x0),
        ("y0", bbox.y0, expected.y0),
        ("x1", bbox.x1, expected.x1),
        ("y1", bbox.y1, expected.y1),
    ] {
        assert!(
            (actual - expected).abs() <= 1e-3,
            "{name}: expected {expected} (page points), got {actual} in {bbox:?}"
        );
    }
}

/// The guard on the #1753 derivation: a pre-rendered raster is only trusted to report its
/// own DPI when both axes agree, so a display-oriented render of a rotated page (axes
/// swapped relative to the MediaBox) stays hint-free instead of claiming a wrong DPI.
#[test]
fn should_only_trust_a_pre_rendered_page_dpi_when_both_axes_agree() {
    let letter_pt = (612.0, 792.0);

    assert_eq!(
        super::super::super::rendering::pre_rendered_page_source_dpi(letter_pt, 1275, 1650),
        Some(150.0),
        "a whole-page MediaBox-oriented render must report its true DPI"
    );
    assert_eq!(
        super::super::super::rendering::pre_rendered_page_source_dpi(letter_pt, 1650, 1275),
        None,
        "axes swapped by a display-oriented render of a rotated page must yield no hint"
    );
    assert_eq!(
        super::super::super::rendering::pre_rendered_page_source_dpi(letter_pt, 600, 800),
        None,
        "a crop or otherwise non-whole-page raster must yield no hint"
    );
}

/// #643 — a backend that declares `PageOrientationHandling::RequiresUpright` must receive
/// an upright raster on a rotated page, not the same MediaBox-oriented (sideways) raster
/// every other backend gets. `normalize_rendered_page_for_ocr` deliberately hands every
/// backend that raw-orientation raster (#530); Tesseract self-corrects it and PaddleOCR
/// recognises the rotated text correctly (only block order needs fixing), but a
/// `RequiresUpright` backend (sceptre in production) emits character garbage on it instead
/// — confirmed this session by feeding the same page through an upright render.
///
/// Fails on unfixed code: without `upright_raster_for_backend` wired into the OCR call, the
/// backend receives the same landscape MediaBox raster as every other backend (width >
/// height, per the #530 invariant on this fixture) instead of the portrait upright raster
/// asserted below.
#[tokio::test]
async fn should_send_an_upright_raster_to_a_requires_upright_backend_on_a_rotated_page() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, PageOrientationHandling, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Mutex;

    struct RequiresUprightCapturingBackend {
        captured_dimensions: Mutex<Vec<(u32, u32)>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for RequiresUprightCapturingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                page_orientation_handling: PageOrientationHandling::RequiresUpright,
                ..Default::default()
            }
        }
        async fn process_image(&self, image_bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let decoded = image::load_from_memory(image_bytes).expect("captured raster bytes must decode");
            self.captured_dimensions
                .lock()
                .unwrap()
                .push((decoded.width(), decoded.height()));
            Ok(ExtractedDocument {
                content: "text".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for RequiresUprightCapturingBackend {
        fn name(&self) -> &str {
            "requires-upright-capturing-mock"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let backend = std::sync::Arc::new(RequiresUprightCapturingBackend {
        captured_dimensions: Mutex::new(Vec::new()),
    });
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);

    // Same fixture convention as the two tests above: a landscape MediaBox with
    // `/Rotate 270`. The raw MediaBox raster (what every backend got before this fix) keeps
    // that landscape shape (width > height, #530); the upright raster this backend needs is
    // the display orientation instead, portrait (width < height).
    let content = rotated_landscape_pdf(270);

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "requires-upright-capturing-mock".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&content)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    assert!(result.is_ok(), "extract_with_ocr should succeed: {:?}", result.err());

    let captured = backend.captured_dimensions.lock().unwrap();
    assert_eq!(captured.len(), 1, "backend should have been called exactly once");
    let (width, height) = captured[0];
    assert!(
        width < height,
        "a RequiresUpright backend must receive an upright (portrait) raster on a \
             /Rotate 270 page, not the raw landscape MediaBox raster every other backend gets; \
             got {width}x{height}"
    );
}

/// #643 pin — a backend that does NOT declare `RequiresUpright` (e.g. Tesseract's
/// `SelfCorrecting`) must keep receiving exactly the raster this route has always sent it:
/// the raw MediaBox-oriented raster `render_full_pdf_ocr_batch`/
/// `normalize_rendered_page_for_ocr` produce (#530), byte-for-byte. Tesseract's output is
/// the control for every OCR-rotation measurement this session; a future change that starts
/// rotating its input for the wrong backend would invalidate that measurement silently, and
/// this test exists so that cannot happen without failing here first.
#[tokio::test]
async fn should_leave_a_self_correcting_backends_raster_byte_for_byte_unchanged() {
    use crate::core::config::OcrConfig;
    use crate::plugins::{OcrBackend, OcrBackendType, PageOrientationHandling, Plugin};
    use crate::types::ExtractedDocument;
    use std::sync::Mutex;

    struct SelfCorrectingCapturingBackend {
        captured_bytes: Mutex<Vec<Vec<u8>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for SelfCorrectingCapturingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                page_orientation_handling: PageOrientationHandling::SelfCorrecting,
                ..Default::default()
            }
        }
        async fn process_image(&self, image_bytes: &[u8], _: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.captured_bytes.lock().unwrap().push(image_bytes.to_vec());
            Ok(ExtractedDocument {
                content: "text".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for SelfCorrectingCapturingBackend {
        fn name(&self) -> &str {
            "self-correcting-capturing-mock"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let backend = std::sync::Arc::new(SelfCorrectingCapturingBackend {
        captured_bytes: Mutex::new(Vec::new()),
    });
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);

    let content = rotated_landscape_pdf(270);

    // Independently reproduce the exact raster this route sends every backend, via the
    // same private helpers `extract_with_ocr` itself calls, so the comparison below is
    // byte-for-byte against production behaviour rather than a re-derived approximation.
    let (expected_doc, _page_count, expected_rotations) =
        open_pdf_for_full_ocr(&bytes::Bytes::copy_from_slice(&content))
            .expect("fixture PDF must open for OCR rendering");
    let expected_encoded = render_full_pdf_ocr_batch(
        &expected_doc,
        &expected_rotations,
        0..1,
        &crate::security::SecurityLimits::default(),
        None,
    )
    .expect("fixture page must render");
    let (_, expected_bytes, _, _) = expected_encoded.into_iter().next().expect("page 0 must render");

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            backend: "self-correcting-capturing-mock".to_string(),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    let result = extract_with_ocr(
        Some(&bytes::Bytes::copy_from_slice(&content)),
        None,
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        None,
    )
    .await;

    assert!(result.is_ok(), "extract_with_ocr should succeed: {:?}", result.err());

    let captured = backend.captured_bytes.lock().unwrap();
    assert_eq!(captured.len(), 1, "backend should have been called exactly once");
    assert_eq!(
        captured[0],
        *expected_bytes.png().unwrap(),
        "a SelfCorrecting backend's raster must stay byte-for-byte identical to the raw \
             MediaBox raster this route has always sent it; this pins that a future orientation \
             fix cannot silently start rotating it"
    );
}

/// #651 — closes the gap in `extract_mixed_ocr_native`'s multi-stage pipeline route: its
/// two `run_ocr_pipeline` calls passed `content: None` and, before this fix, had no
/// parameter at all carrying the page's own `/Rotate` value, so neither the
/// `ocr_config_with_page_rotation_hint` block-order hint nor the
/// `upright_raster_for_backend` upright-raster correction ever reached a stage backend on
/// this route — unlike the sibling single-backend route (972d2269f7 / #643), which already
/// applies both.
///
/// Targets page 2 of a 2-page document (not page 1) so the test cannot pass by accident:
/// a fix that always resolved page 0's/page 1's rotation instead of the actually-OCR'd
/// page's (e.g. from a naive index-based `content` lookup misaligned to a single detached
/// image, which is exactly what a `content: Some(content)` fix without the explicit
/// per-page override would have done) would still leave this backend on the wrong raster.
///
/// Fails on unfixed code: without the rotation threaded from `extract_mixed_ocr_native`
/// through `run_ocr_pipeline` to the stage's OCR call, the `RequiresUpright` backend
/// receives the raw landscape MediaBox raster (width > height, per the #530 invariant) and
/// no `page_rotation_degrees` in `backend_options`, so both assertions below fail.
#[cfg(pdf_ocr)]
#[tokio::test]
async fn mixed_ocr_pipeline_route_threads_page_rotation_to_a_requires_upright_backend() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, PageOrientationHandling, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::{Arc, Mutex};

    struct RequiresUprightCapturingPipelineBackend {
        captured_dimensions: Mutex<Vec<(u32, u32)>>,
        captured_backend_options: Mutex<Vec<Option<serde_json::Value>>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for RequiresUprightCapturingPipelineBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                page_orientation_handling: PageOrientationHandling::RequiresUpright,
                ..Default::default()
            }
        }
        async fn process_image(&self, image_bytes: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            let decoded = image::load_from_memory(image_bytes).expect("captured raster bytes must decode");
            self.captured_dimensions
                .lock()
                .unwrap()
                .push((decoded.width(), decoded.height()));
            self.captured_backend_options
                .lock()
                .unwrap()
                .push(config.backend_options.clone());
            Ok(ExtractedDocument {
                content: "page two ocr text".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for RequiresUprightCapturingPipelineBackend {
        fn name(&self) -> &str {
            "pipeline-requires-upright-capturing-mock"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let backend = Arc::new(RequiresUprightCapturingPipelineBackend {
        captured_dimensions: Mutex::new(Vec::new()),
        captured_backend_options: Mutex::new(Vec::new()),
    });
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([backend.clone()]);

    // Page 2 is landscape (200x100) with `/Rotate 270`; page 1 is an ordinary portrait
    // page and is never OCR'd (`ocr_page_numbers = &[2]` below), so a fix that resolved
    // page 1's (nonexistent) rotation instead of page 2's own would not accidentally
    // satisfy this test.
    let pdf = two_page_pdf_second_page_rotated(270);

    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: "pipeline-requires-upright-capturing-mock".to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        // Accept the first (only) stage unconditionally: this test exercises rotation
        // threading, not the quality-based selection policy.
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };

    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(pipeline),
            ..Default::default()
        }),
        ..Default::default()
    }
    .with_plugin_set(plugins.clone());

    // `accepted_ocr_page_replacements` (which the returned map at index 1 reflects) only
    // accepts an OCR'd page whose number has a matching, non-overlapping native-text
    // boundary, so both pages need real boundaries even though only page 2 is OCR'd.
    let page1_text = "page one native text";
    let page2_text = "page two native text";
    let native_text = format!("{page1_text}\n{page2_text}");
    let boundaries = vec![
        PageBoundary {
            byte_start: 0,
            byte_end: page1_text.len(),
            page_number: 1,
        },
        PageBoundary {
            byte_start: page1_text.len() + 1,
            byte_end: native_text.len(),
            page_number: 2,
        },
    ];

    let result = extract_mixed_ocr_native(
        &native_text,
        &boundaries,
        &[2],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect("extract_mixed_ocr_native must succeed");

    assert!(
        result.results_map.contains_key(&2),
        "page 2's OCR text must have been accepted as a replacement: {:?}",
        result.results_map
    );

    let captured_dims = backend.captured_dimensions.lock().unwrap();
    assert_eq!(captured_dims.len(), 1, "backend should have been called exactly once");
    let (width, height) = captured_dims[0];
    assert!(
        width < height,
        "a RequiresUpright backend driven through the multi-stage pipeline route must \
             receive an upright (portrait) raster for a /Rotate 270 page, not the raw \
             landscape MediaBox raster every backend used to get; got {width}x{height}"
    );

    let captured_options = backend.captured_backend_options.lock().unwrap();
    let rotation_hint = captured_options[0]
        .as_ref()
        .and_then(|opts| opts.get("page_rotation_degrees"))
        .and_then(|v| v.as_u64());
    assert_eq!(
        rotation_hint,
        Some(270),
        "the multi-stage pipeline route must also carry the page's /Rotate value into \
             backend_options, exactly as the single-backend route already does (972d2269f7); \
             got backend_options = {:?}",
        captured_options[0]
    );
}

#[cfg(pdf_ocr)]
#[tokio::test]
async fn selected_page_pipeline_keeps_whole_document_scan_hints() {
    use crate::core::config::{OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    use crate::plugins::{OcrBackend, OcrBackendType, Plugin};
    use crate::types::{ExtractedDocument, PageBoundary};
    use std::sync::{Arc, Mutex};

    struct TesseractHintCapturingBackend {
        configs: Mutex<Vec<OcrConfig>>,
    }

    #[async_trait::async_trait]
    impl OcrBackend for TesseractHintCapturingBackend {
        fn backend_type(&self) -> OcrBackendType {
            OcrBackendType::Custom
        }
        fn supports_language(&self, _: &str) -> bool {
            true
        }
        fn capabilities(&self) -> crate::plugins::OcrCapabilities {
            crate::plugins::OcrCapabilities {
                stock_tesseract_profile: true,
                ..Default::default()
            }
        }
        async fn process_image(&self, _: &[u8], config: &OcrConfig) -> crate::Result<ExtractedDocument> {
            self.configs.lock().unwrap().push(config.clone());
            Ok(ExtractedDocument {
                content: "scanned page text".to_string(),
                ..Default::default()
            })
        }
    }

    impl Plugin for TesseractHintCapturingBackend {
        fn name(&self) -> &str {
            "tesseract"
        }
        fn version(&self) -> String {
            "1.0.0".to_string()
        }
        fn initialize(&self) -> crate::Result<()> {
            Ok(())
        }
        fn shutdown(&self) -> crate::Result<()> {
            Ok(())
        }
    }

    let backend = Arc::new(TesseractHintCapturingBackend {
        configs: Mutex::new(Vec::new()),
    });

    let pipeline = OcrPipelineConfig {
        stages: vec![OcrPipelineStage {
            backend: "tesseract".to_string(),
            priority: 100,
            language: None,
            preprocessing: None,
            tesseract_config: None,
            paddle_ocr_settings: None,
            vlm_config: None,
            backend_options: None,
        }],
        quality_thresholds: OcrQualityThresholds {
            pipeline_min_quality: 0.0,
            ..Default::default()
        },
    };
    let config = ExtractionConfig {
        ocr: Some(OcrConfig {
            pipeline: Some(pipeline.clone()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let pdf = crate::pdf::render::build_full_page_raster_pdf((100.0, 100.0), (400, 400), 1.0, 0);
    let rendered =
        render_selected_pages_for_ocr(&bytes::Bytes::copy_from_slice(&pdf), &[0]).expect("scan page renders");
    let images = rendered.into_iter().map(|(_, image)| image).collect::<Vec<_>>();

    let config = config.with_plugin_set(crate::plugins::set::PluginSet::with_only_ocr_backend(backend.clone()));
    run_ocr_pipeline(
        Some(&bytes::Bytes::copy_from_slice(&pdf)),
        Some(&images),
        #[cfg(feature = "layout-detection")]
        None,
        &config,
        &pipeline,
        None,
        None,
    )
    .await
    .expect("whole-document pipeline succeeds");

    let native_text = "native page text";
    let boundaries = [PageBoundary {
        byte_start: 0,
        byte_end: native_text.len(),
        page_number: 1,
    }];
    extract_mixed_ocr_native(
        native_text,
        &boundaries,
        &[1],
        &bytes::Bytes::copy_from_slice(&pdf),
        &config,
        None,
    )
    .await
    .expect("selected-page pipeline succeeds");

    let configs = backend.configs.lock().unwrap();
    assert_eq!(configs.len(), 2, "each route must call the backend once");
    let whole = &configs[0];
    let selected = &configs[1];
    assert_eq!(
        selected.call_context.source_dpi, whole.call_context.source_dpi,
        "selected-page and whole-document OCR must use the same source DPI"
    );
    assert!(whole.call_context.source_dpi.is_some());
    assert!(selected.call_context.known_full_page_scan);
    assert_eq!(
        selected.tesseract_config.as_ref().and_then(|config| config.psm),
        whole.tesseract_config.as_ref().and_then(|config| config.psm),
        "selected-page and whole-document OCR must use the same scan segmentation mode"
    );
    assert!(whole.tesseract_config.as_ref().and_then(|config| config.psm).is_some());
}

/// Pins the WP-A fix: today (before wiring OCR paragraphs through
/// `extract_document_structure_from_segments`) `heuristically_restructured_ocr_pages`
/// does not exist and the OCR route never promotes anything, so a scanned-PDF
/// Markdown extraction shows zero headings and zero list items regardless of how
/// font sizes vary across the page (`dominant_font_size` was hardcoded to `12.0`
/// for every OCR paragraph). This must fail against that code: it asserts both a
/// `Heading` and a `ListItem` element are present.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_promotes_headings_and_lists_for_markdown() {
    let pages = heading_and_list_ocr_pages();
    let mut config = ExtractionConfig::default();
    config.output_format = crate::core::config::OutputFormat::Markdown;

    let doc = heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config)
        .expect("font-size variation and list markers should produce a restructured document");

    assert!(
        doc.elements
            .iter()
            .any(|element| matches!(element.kind, crate::types::internal::ElementKind::Heading { .. })),
        "expected at least one Heading element, got kinds: {:?}",
        doc.elements.iter().map(|e| &e.kind).collect::<Vec<_>>()
    );
    assert!(
        doc.elements
            .iter()
            .any(|element| matches!(element.kind, crate::types::internal::ElementKind::ListItem { .. })),
        "expected at least one ListItem element, got kinds: {:?}",
        doc.elements.iter().map(|e| &e.kind).collect::<Vec<_>>()
    );
}

/// Pins the `Plain` gate: the exact same input that produces headings and list
/// items under `Markdown` (previous test) must be left untouched under `Plain` --
/// `heuristically_restructured_ocr_pages` must return `None` so the caller keeps
/// its pre-existing, unstructured assembly and Plain-format output stays
/// byte-identical to before WP-A. A version of the fix that forgot the
/// `output_format` gate (ran the heuristic unconditionally) would fail this.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_is_noop_for_plain_output() {
    let pages = heading_and_list_ocr_pages();
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Plain,
        ..Default::default()
    };

    assert!(heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config).is_none());
}

#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_applies_explicit_content_filter_to_plain_output() {
    let pages = heading_and_list_ocr_pages();
    let config = ExtractionConfig {
        content_filter: Some(crate::core::config::ContentFilterConfig::default()),
        ..ExtractionConfig::default()
    };

    assert!(heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config).is_some());
}

/// Pins the ML-layout precedence: when `ocr_doc_to_layout_paragraphs` (or
/// `promote_anchored_ordered_list_sequences`) has already classified a paragraph
/// as a heading or list item, the segment heuristic must not run at all --
/// re-deriving structure from bare segments would discard that classification
/// instead of adding to it (the ML-layout OCR route already measures correct
/// headings on the reference fixture; this test only pins the *skip*, not that
/// route's own output).
#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_skips_when_already_layout_classified() {
    let mut pages = heading_and_list_ocr_pages();
    pages[0][0].heading_level = Some(1);
    let mut config = ExtractionConfig::default();
    config.output_format = crate::core::config::OutputFormat::Markdown;

    assert!(heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config).is_none());
}

#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_keep_layout_owned_display_math() {
    use crate::pdf::structure::types::LayoutHintClass;
    use crate::types::internal::ElementKind;

    let mut pages = heading_and_list_ocr_pages();
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..Default::default()
    };
    pages[0][0].is_formula = true;
    assert!(heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config).is_some());

    pages.truncate(1);
    pages[0][0].layout_class = Some(LayoutHintClass::Formula);
    assert!(heuristically_restructured_ocr_pages(&pages, &[1000.0], &[], &config).is_none());

    let filtered = ExtractionConfig {
        content_filter: Some(crate::core::config::ContentFilterConfig {
            strip_repeating_text: true,
            ..Default::default()
        }),
        ..config
    };
    let kept = heuristically_restructured_ocr_pages(&pages, &[1000.0], &[], &filtered)
        .expect("an explicit furniture filter still assembles the classified paragraphs");
    assert_eq!(
        kept.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::Formula))
            .count(),
        1,
    );
}

#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_keep_formulas_and_other_page_headings() {
    use crate::pdf::structure::types::LayoutHintClass;
    use crate::types::internal::ElementKind;

    let mut pages = heading_and_list_ocr_pages();
    pages.swap(0, 1);
    let equation = &mut pages[0][0];
    equation.text = "x^2 + y^2 = z^2".to_owned();
    equation.lines[0].segments[0].text.clone_from(&equation.text);
    equation.is_formula = true;
    equation.layout_class = Some(LayoutHintClass::Formula);

    for explicit_furniture_filter in [false, true] {
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            content_filter: explicit_furniture_filter.then(|| crate::core::config::ContentFilterConfig {
                strip_repeating_text: true,
                ..Default::default()
            }),
            ..Default::default()
        };
        let document = heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config)
            .expect("a formula on the first page must not veto reconstruction of the second page");
        let roles: Vec<_> = document
            .elements
            .iter()
            .filter_map(|element| match element.kind {
                ElementKind::Formula => Some(("formula", element.page, element.text.as_str())),
                ElementKind::Heading { .. } if element.text == "ANNUAL REPORT OVERVIEW" => {
                    Some(("heading", element.page, element.text.as_str()))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            roles,
            [
                ("formula", Some(1), "x^2 + y^2 = z^2"),
                ("heading", Some(2), "ANNUAL REPORT OVERVIEW"),
            ],
            "explicit furniture filter: {explicit_furniture_filter}"
        );
    }
}

#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_filters_already_classified_pages_when_requested() {
    let mut pages = heading_and_list_ocr_pages();
    pages[0][0].heading_level = Some(1);
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        content_filter: Some(crate::core::config::ContentFilterConfig::default()),
        ..ExtractionConfig::default()
    };

    assert!(heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], &[], &config).is_some());
}

/// nougat_005: the segment pass deleted the scan's "Page N of 5" folios as validated page
/// numbers, and the retention gate, which needs every OCR character back, then discarded the
/// pass and all 22 headings it found. OCR text keeps its page numbers, so the headings stay.
/// The native control proves the folios sit where page-number validation deletes them.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_keeps_folios_and_the_headings_found() {
    let pages = folio_footed_ocr_pages();
    assert!(!segment_structure_text(&pages, false).contains("Page 2 of 4"));
    assert!(segment_structure_text(&pages, true).contains("Page 2 of 4"));

    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };
    let doc = heuristically_restructured_ocr_pages(&pages, &[1000.0; 4], &[], &config)
        .expect("the retention gate must accept a pass that kept every folio");

    assert!(crate::rendering::render_plain(&doc).contains("Page 2 of 4"));
    assert!(
        doc.elements
            .iter()
            .any(|element| matches!(element.kind, crate::types::internal::ElementKind::Heading { .. })),
        "expected a Heading element, got kinds: {:?}",
        doc.elements.iter().map(|e| &e.kind).collect::<Vec<_>>()
    );
}

/// Pins a content-loss defect surfaced while A/B-testing hybrid OCR on scanned documents: the VLM
/// backend (`llm::vlm_ocr::VlmOcrBackend::process_image`) never populates
/// `ocr_internal_document` or `ocr_elements` -- it returns bare markdown `content`
/// plus `tables` parsed separately out of that same text via `extract_gfm_tables`,
/// with `bounding_box: None` on every table. The page's paragraphs are then built by
/// `ocr_text_to_paragraphs`, which puts the page text in `PdfParagraph.text` and
/// leaves `.lines` empty (there is no per-line geometry to carry).
///
/// `segments_from_ocr_pages` -- this heuristic's only way to see page content --
/// harvests `SegmentData` exclusively from `paragraph.lines`, so it sees zero
/// segments for every such page regardless of how much prose `.text` actually
/// holds. `extract_document_structure_from_segments` therefore reconstructs zero
/// paragraphs. When no table exists either, the resulting document has no elements
/// at all, `!doc.elements.is_empty()` is false, and this function correctly returns
/// `None` so the caller's own text-based fallback assembly (which does read
/// `.text`) wins.
///
/// But `assemble_internal_document` still emits a `Table` element for every
/// `tables` entry even when every page's paragraph list is empty. So the instant a
/// VLM page contains at least one GFM table, the reconstructed document is
/// non-empty -- it holds exactly the table elements -- and `Some(doc)` wins over
/// the caller's fallback, discarding every paragraph of prose the page actually
/// had. This must fail against that code: it asserts the prose surrounding the
/// table survives whenever this function accepts its own restructured document.
#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_preserves_prose_around_a_bare_text_table() {
    let page_text = "Before the table, prose explains what follows.\n\n\
                          | Col A | Col B |\n\
                          | --- | --- |\n\
                          | 1 | 2 |\n\n\
                          After the table, more prose continues the document.";
    let pages = vec![crate::pdf::structure::adapters::ocr_text_to_paragraphs(page_text)];
    let table = ocr_table("| Col A | Col B |\n| --- | --- |\n| 1 | 2 |", 1);

    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };

    let result = heuristically_restructured_ocr_pages(&pages, &[1000.0], std::slice::from_ref(&table), &config);

    // The fix makes this return None so the caller's `.text` fallback wins, and BEFORE the
    // fix it returned Some(doc) holding only the Table. Asserting only inside `if let Some`
    // therefore passes vacuously post-fix and tests nothing, so pin the outcome first: a
    // prose-free reconstruction must be rejected outright. ~keep
    assert!(
        result.is_none(),
        "a reconstruction holding only a table must be rejected so the caller's text fallback \
             is used; got: {:?}",
        result
            .as_ref()
            .map(|d| d.elements.iter().map(|e| (&e.kind, &e.text)).collect::<Vec<_>>())
    );

    // Retained so that if the heuristic is ever changed to return a document here, that
    // document is still held to preserving the prose around the table. ~keep
    if let Some(doc) = result {
        let rendered = doc
            .elements
            .iter()
            .map(|element| element.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        assert!(
            rendered.contains("Before the table"),
            "prose before the table was dropped; elements: {:?}",
            doc.elements.iter().map(|e| (&e.kind, &e.text)).collect::<Vec<_>>()
        );
        assert!(
            rendered.contains("After the table"),
            "prose after the table was dropped; elements: {:?}",
            doc.elements.iter().map(|e| (&e.kind, &e.text)).collect::<Vec<_>>()
        );
    }
}

/// A document-wide "some prose survived" check is insufficient for hybrid OCR: a
/// geometry-backed page can contribute a valid heading or paragraph while a separate
/// bare-text page contributes no segments at all. A table on that bare-text page still
/// makes the combined reconstruction non-empty, so accepting it would silently discard
/// only the second page's prose. The heuristic must decline the combined reconstruction
/// and let the caller's per-page text fallback preserve both pages. ~keep
#[cfg(feature = "ocr-pipeline")]
#[test]
fn heuristically_restructured_ocr_pages_rejects_mixed_document_when_one_page_loses_prose() {
    let structured_page = heading_and_list_ocr_pages().remove(0);
    let bare_page_text = "Second-page prose before the table.\n\n\
                              | Col A | Col B |\n\
                              | --- | --- |\n\
                              | 1 | 2 |\n\n\
                              Second-page prose after the table.";
    let bare_page = crate::pdf::structure::adapters::ocr_text_to_paragraphs(bare_page_text);
    let pages = vec![structured_page, bare_page];
    let table = ocr_table("| Col A | Col B |\n| --- | --- |\n| 1 | 2 |", 2);
    let config = ExtractionConfig {
        output_format: crate::core::config::OutputFormat::Markdown,
        ..ExtractionConfig::default()
    };

    let result = heuristically_restructured_ocr_pages(&pages, &[1000.0, 1000.0], std::slice::from_ref(&table), &config);

    assert!(
        result.is_none(),
        "a reconstruction that loses one page's prose must be rejected even when another \
             page contributed structured prose; got: {:?}",
        result.as_ref().map(|document| {
            document
                .elements
                .iter()
                .map(|element| (element.page, &element.kind, &element.text))
                .collect::<Vec<_>>()
        })
    );
}

/// `auto_rotate` chooses whether a page is turned, not whether a poor scan is read a second time.
/// A request for rotation that cannot load its model must not read less than no request.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn should_keep_the_segmentation_retry_for_every_auto_rotate_setting() {
    for auto_rotate in [None, Some(false), Some(true)] {
        let config = crate::core::config::ocr::OcrConfig {
            auto_rotate,
            ..Default::default()
        };
        let hinted = ocr_config_with_page_rotation_hint(
            crate::plugins::set::default_plugin_set(),
            &config,
            0,
            None,
            true,
            false,
            false,
        );
        assert!(
            hinted.call_context.automatic_segmentation_retry,
            "auto_rotate: {auto_rotate:?}"
        );
    }
}
