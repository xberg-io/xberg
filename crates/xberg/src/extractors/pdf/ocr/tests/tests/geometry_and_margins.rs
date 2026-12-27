use super::*;

/// Deliberately non-square (`processed_width` 200 != `processed_height` 100):
/// a square raster cannot distinguish a width/height mix-up from correct code,
/// since the two dimensions are interchangeable in that case. This is exactly
/// the shape that let the pre-fix 90/270 arms of `undo_auto_rotate_point` ship
/// with `processed_width` and `processed_height` swapped relative to what the
/// inverse rotation requires.
///
/// Against the unfixed 90 arm (`(y, processed_height - x)`), this call returns
/// `(40.0, 70.0)` instead of the `(40.0, 170.0)` asserted below.
#[cfg(feature = "ocr")]
#[test]
fn undo_auto_rotate_point_90_arm_uses_processed_width_for_the_second_coordinate() {
    let (x, y) = undo_auto_rotate_point(30.0, 40.0, 90, 200.0, 100.0);
    assert_eq!((x, y), (40.0, 170.0));
}

/// Companion to the 90-arm test above, same non-square dimensions.
///
/// Against the unfixed 270 arm (`(processed_width - y, x)`), this call returns
/// `(160.0, 30.0)` instead of the `(60.0, 30.0)` asserted below.
#[cfg(feature = "ocr")]
#[test]
fn undo_auto_rotate_point_270_arm_uses_processed_height_for_the_first_coordinate() {
    let (x, y) = undo_auto_rotate_point(30.0, 40.0, 270, 200.0, 100.0);
    assert_eq!((x, y), (60.0, 30.0));
}

/// Control: the 180 arm was already correct before and after the 90/270 fix
/// (a half-turn does not swap width and height, so there is no dimension to mix
/// up). Same non-square dimensions and inputs as the 90/270 tests above; this
/// must stay green across the fix.
#[cfg(feature = "ocr")]
#[test]
fn undo_auto_rotate_point_180_arm_is_unaffected_by_the_90_270_fix() {
    let (x, y) = undo_auto_rotate_point(30.0, 40.0, 180, 200.0, 100.0);
    assert_eq!((x, y), (170.0, 60.0));
}

/// GLM paired mode pushes the SAME `region_bbox` into both `formulas[].bbox` and
/// `table_bboxes` (`candle_ocr/glm_ocr_backend.rs`), but
/// `undo_upright_raster_correction` corrected only `ocr_internal_document` elements
/// and `tables`. On a `/Rotate != 0` page the formula box therefore stayed in the
/// upright raster's frame while its table twin was mapped back, and
/// `formula_bbox_to_page_points` then rescaled it against MediaBox-raster page
/// dimensions.
///
/// Against unfixed code the formula assertion below fails with the untouched input
/// box (10, 20, 30, 40) instead of the corrected one.
#[cfg(all(feature = "ocr", feature = "pdf"))]
#[test]
fn undo_upright_raster_correction_maps_a_formula_bbox_like_its_table_twin() {
    let region = crate::types::extraction::BoundingBox {
        x0: 10.0,
        y0: 20.0,
        x1: 30.0,
        y1: 40.0,
    };
    let mut result = crate::types::ExtractedDocument {
        tables: vec![std::sync::Arc::new(crate::types::Table {
            bounding_box: Some(region),
            ..Default::default()
        })],
        formulas: vec![crate::types::Formula {
            latex: "x^2".to_string(),
            bbox: Some(region),
            page: Some(1),
        }],
        ..Default::default()
    };

    undo_upright_raster_correction(&mut result, 90, 200, 100);

    let table_bbox = result.tables[0]
        .bounding_box
        .expect("the table bbox must survive the correction");
    let formula_bbox = result.formulas[0]
        .bbox
        .expect("the formula bbox must survive the correction");

    assert_ne!(
        table_bbox, region,
        "a 90 degree correction must actually move the table bbox, or this test proves nothing"
    );
    assert_eq!(
        formula_bbox, table_bbox,
        "a formula bbox holding the same region as a table bbox must be mapped identically"
    );
}

/// Plain finds a table by its element, and takes the elements of a page by their page number. A read of tables alone
/// has no paragraph that would bring the elements.
#[cfg(all(feature = "ocr", feature = "pdf"))]
#[test]
fn each_table_of_a_page_gets_one_element_with_the_page_number() {
    use crate::extractors::pdf::ocr::document::attach_page_ocr_payload;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let tables = || vec![crate::types::Table::default(), crate::types::Table::default()];
    let elements = |document: &InternalDocument| -> Vec<_> {
        document
            .elements
            .iter()
            .map(|element| (element.kind, element.page))
            .collect()
    };
    let table = |table_index| (ElementKind::Table { table_index }, Some(3));

    let mut document = InternalDocument::new("pdf");
    attach_page_ocr_payload(&mut document, tables(), Vec::new(), 3);
    assert_eq!(document.tables.len(), 2);
    assert_eq!(elements(&document), [table(0), table(1)]);

    // A document that places its tables itself keeps its elements. ~keep
    let mut document = InternalDocument::new("pdf");
    for table_index in [1, 0] {
        document.push_element(InternalElement::text(ElementKind::Table { table_index }, "", 0).with_page(3));
    }
    attach_page_ocr_payload(&mut document, tables(), Vec::new(), 3);
    assert_eq!(elements(&document), [table(1), table(0)]);
}

/// `undo_upright_raster_correction` corrected `ocr_internal_document`, `tables`, and
/// `formulas` but skipped `ocr_elements` entirely — the word/line/block boxes
/// `attach_page_ocr_payload` copies straight onto the assembled document with no further
/// pixel-space transform. On a `RequiresUpright` backend (sceptre, PaddleOCR-VL, the VLM
/// backend, GLM-OCR, DeepSeek-OCR, TrOCR, Tesseract-WASM) run against a `/Rotate != 0`
/// page, every word/line box stayed in the upright raster's frame forever.
///
/// Non-square `upright_width`/`upright_height` (200x100), matching the Bug-A tests, so a
/// square raster cannot hide a width/height mix-up in the geometry conversion either.
///
/// Against unfixed code neither assertion holds: `ocr_elements` is not read at all inside
/// `undo_upright_raster_correction`, so the rectangle stays `{left: 10, top: 20, width: 15,
/// height: 10}` and the quadrilateral stays `[(0,0), (50,0), (50,20), (0,20)]` — identical
/// to the untouched input asserted against below.
#[cfg(all(feature = "ocr", feature = "pdf"))]
#[test]
fn undo_upright_raster_correction_maps_ocr_element_geometry() {
    use crate::types::ocr_elements::{OcrBoundingGeometry, OcrElement};

    let mut result = crate::types::ExtractedDocument {
        ocr_elements: vec![
            OcrElement {
                geometry: OcrBoundingGeometry::Rectangle {
                    left: 10,
                    top: 20,
                    width: 15,
                    height: 10,
                },
                ..Default::default()
            },
            OcrElement {
                geometry: OcrBoundingGeometry::Quadrilateral {
                    points: [(0, 0), (50, 0), (50, 20), (0, 20)]
                        .into_iter()
                        .map(Into::into)
                        .collect(),
                },
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    undo_upright_raster_correction(&mut result, 90, 200, 100);

    let elements = result.ocr_elements;
    assert_eq!(
        elements[0].geometry,
        OcrBoundingGeometry::Rectangle {
            left: 20,
            top: 175,
            width: 10,
            height: 15,
        },
        "the rectangle's corners must be mapped through the fixed 90-degree arm, not left in the upright raster"
    );
    assert_eq!(
        elements[1].geometry,
        OcrBoundingGeometry::Quadrilateral {
            points: [(0, 200), (0, 150), (20, 150), (20, 200)]
                .into_iter()
                .map(Into::into)
                .collect(),
        },
        "the quad's points must be mapped through the fixed 90-degree arm, not left in the upright raster"
    );
}

/// A page whose OCR came back effectively blank must NOT overwrite that page's native
/// text. Reported against a 16-page scanned ordinance whose page renders were empty:
/// tesseract returned a couple of noise characters per page, every one cleared the old
/// `!text.trim().is_empty()` bar, and the accepted replacements deleted the native text
/// -- so enabling OCR returned FEWER characters than not enabling it (174 vs 185).
#[test]
#[cfg(feature = "ocr")]
fn should_reject_blank_ocr_page_rather_than_overwrite_native_text() {
    let native = "Page one has real native content here.\nPage two also has real content.";
    let split = native.find('\n').expect("newline") + 1;
    let boundaries = vec![boundary(1, 0, split), boundary(2, split, native.len())];

    let mut ocr_results: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    // What a blank page render actually produces: a scrap of noise.
    ocr_results.insert(1, "  a \n".to_string());

    let accepted = accepted_ocr_page_replacements(native, &boundaries, &ocr_results, &t(), |_| true);
    assert!(
        accepted.is_empty(),
        "blank OCR output must not be accepted as a replacement, got {accepted:?}"
    );

    let merged = apply_ocr_page_replacements(native, &boundaries, &accepted);
    assert_eq!(merged, native, "native text must survive a blank OCR page untouched");
    assert!(
        merged.chars().filter(|c| !c.is_whitespace()).count() >= native.chars().filter(|c| !c.is_whitespace()).count(),
        "OCR must never reduce the non-whitespace character count below native"
    );
}

/// The complement: real OCR text still replaces the page, so the guard above cannot be
/// satisfied by simply refusing everything.
#[test]
#[cfg(feature = "ocr")]
fn should_still_accept_ocr_page_with_real_recovered_text() {
    let native = "garbled\nPage two native.";
    let split = native.find('\n').expect("newline") + 1;
    let boundaries = vec![boundary(1, 0, split), boundary(2, split, native.len())];

    let mut ocr_results: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    ocr_results.insert(1, "ORDINANCE NO. 2197\n".to_string());

    let accepted = accepted_ocr_page_replacements(native, &boundaries, &ocr_results, &t(), |_| true);
    assert_eq!(accepted.len(), 1, "a page with real OCR text must be accepted");

    let merged = apply_ocr_page_replacements(native, &boundaries, &accepted);
    assert!(merged.contains("ORDINANCE NO. 2197"), "OCR text must reach the output");
    assert!(merged.contains("Page two native."), "untouched pages must be preserved");
}

#[test]
#[cfg(feature = "ocr")]
fn should_keep_rich_native_text_when_ocr_recovers_less_content() {
    let native = "বাংলা ভাষায় লেখা এই অনুসন্ধানযোগ্য অনুচ্ছেদে নির্ভরযোগ্য তথ্য এবং পরিমাপ রয়েছে। ".repeat(24);
    let boundaries = vec![boundary(1, 0, native.len())];
    let ocr_results = ahash::AHashMap::from_iter([(
        1,
        "A short English OCR fragment with much less recovered information.".to_string(),
    )]);

    let accepted = accepted_ocr_page_replacements(&native, &boundaries, &ocr_results, &t(), |_| true);
    assert!(
        accepted.is_empty(),
        "lower-information OCR must not overwrite a strong native text layer"
    );

    let merged = apply_ocr_page_replacements(&native, &boundaries, &accepted);
    assert_eq!(merged, native);
}

/// Replacing a page with OCR text of a different length shifts every later offset, so
/// the native boundaries no longer describe the merged text. Anything mapping a byte
/// offset back to a page -- including page tagging, which is what `doc.pages` is built
/// from -- reads the wrong page without this re-map.
#[test]
#[cfg(feature = "ocr")]
fn should_remap_page_boundaries_onto_the_merged_text() {
    let native = "AAA\nBBB\nCCC";
    let boundaries = vec![boundary(1, 0, 4), boundary(2, 4, 8), boundary(3, 8, native.len())];

    let mut accepted: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    accepted.insert(2, "LONGER PAGE TWO\n".to_string());

    let merged = apply_ocr_page_replacements(native, &boundaries, &accepted);
    let remapped = boundaries_after_replacements(&boundaries, &accepted);

    assert_eq!(remapped.len(), 3);
    // Page 1 is before the replacement: unchanged.
    assert_eq!((remapped[0].byte_start, remapped[0].byte_end), (0, 4));
    // Page 2 grew to the replacement's length.
    assert_eq!(remapped[1].byte_start, 4);
    assert_eq!(remapped[1].byte_end, 4 + "LONGER PAGE TWO\n".len());
    // Page 3 shifted by the delta, and must still address its own text.
    assert_eq!(remapped[2].byte_end, merged.len());
    assert_eq!(
        &merged[remapped[2].byte_start..remapped[2].byte_end],
        "CCC",
        "page 3 must still resolve to its own content after the shift"
    );
    assert_eq!(
        &merged[remapped[1].byte_start..remapped[1].byte_end],
        "LONGER PAGE TWO\n",
        "page 2 must resolve to the OCR text that replaced it"
    );
}

/// Issue #181: TATR tables recognized during full-document OCR must carry a
/// deterministic `table_id`, `columns`, and `bounding_box` derived from
/// `detection_bbox` — not `..Default::default()` blanks.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn recognized_table_to_public_table_assigns_id_columns_and_bounding_box() {
    let recognized = crate::RecognizedTable {
        detection_bbox: crate::layout::BBox::new(10.0, 20.0, 110.0, 220.0),
        cells: vec![
            vec!["Name".to_string(), "Age".to_string()],
            vec!["Alice".to_string(), "30".to_string()],
        ],
        markdown: "| Name | Age |\n|---|---|\n| Alice | 30 |".to_string(),
    };

    let table = recognized_table_to_public_table(&recognized, 3, 1);

    assert_eq!(table.page_number, 3);
    assert_eq!(table.table_id.as_deref(), Some("table-2"));
    assert_eq!(table.columns, Some(vec!["Name".to_string(), "Age".to_string()]));
    let bbox = table.bounding_box.expect("bounding box must be populated");
    assert_eq!(bbox.x0, 10.0);
    assert_eq!(bbox.y0, 20.0);
    assert_eq!(bbox.x1, 110.0);
    assert_eq!(bbox.y1, 220.0);
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn should_filter_positioned_ocr_paragraphs_by_pdf_page_margins() {
    let mut header = ocr_paragraph("header");
    header.block_bbox = Some((20.0, 950.0, 300.0, 970.0));
    let mut body = ocr_paragraph("body");
    body.block_bbox = Some((20.0, 400.0, 300.0, 420.0));
    let mut footer = ocr_paragraph("footer");
    footer.block_bbox = Some((20.0, 20.0, 300.0, 40.0));
    let mut paragraphs = vec![header, body, footer];

    let outcome = filter_ocr_paragraphs_by_page_margins(
        &mut paragraphs,
        1000.0,
        crate::pdf::native::text::PageMarginFractions {
            top: 0.10,
            bottom: 0.10,
        },
    );

    assert!(outcome.removed);
    assert!(!outcome.missing_geometry);
    assert_eq!(ocr_paragraphs_plain_text(&paragraphs), "body");
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn should_preserve_unpositioned_ocr_text_and_report_missing_geometry() {
    let mut paragraphs = vec![ocr_paragraph("text-only backend output")];

    let outcome = filter_ocr_paragraphs_by_page_margins(
        &mut paragraphs,
        1000.0,
        crate::pdf::native::text::PageMarginFractions {
            top: 0.10,
            bottom: 0.10,
        },
    );

    assert!(!outcome.removed);
    assert!(outcome.missing_geometry);
    assert_eq!(ocr_paragraphs_plain_text(&paragraphs), "text-only backend output");
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn should_treat_all_positioned_ocr_paragraphs_removed_as_complete_filtering() {
    let mut header = ocr_paragraph("header only");
    header.block_bbox = Some((20.0, 950.0, 300.0, 970.0));
    let mut paragraphs = vec![header];

    let outcome = filter_ocr_paragraphs_by_page_margins(
        &mut paragraphs,
        1000.0,
        crate::pdf::native::text::PageMarginFractions { top: 0.10, bottom: 0.0 },
    );

    assert!(outcome.removed);
    assert!(!outcome.missing_geometry);
    assert!(paragraphs.is_empty());
}

#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn should_report_missing_geometry_when_structured_ocr_paragraphs_are_empty() {
    let mut paragraphs = Vec::new();

    let outcome = filter_ocr_paragraphs_by_page_margins(
        &mut paragraphs,
        1000.0,
        crate::pdf::native::text::PageMarginFractions {
            top: 0.10,
            bottom: 0.10,
        },
    );

    assert!(!outcome.removed);
    assert!(outcome.missing_geometry);
}

#[cfg(feature = "ocr")]
#[test]
fn should_preserve_layout_header_when_ocr_content_filter_includes_headers() {
    let mut header = ocr_paragraph("header");
    header.is_page_furniture = true;
    header.layout_class = Some(crate::pdf::structure::types::LayoutHintClass::PageHeader);
    let mut paragraphs = vec![header];
    let config = ExtractionConfig {
        content_filter: Some(crate::core::config::ContentFilterConfig {
            include_headers: true,
            ..crate::core::config::ContentFilterConfig::default()
        }),
        ..ExtractionConfig::default()
    };

    apply_ocr_layout_content_filter(&mut paragraphs, &config);

    assert!(!paragraphs[0].is_page_furniture);
}

/// Issue #4947: a layout-model page footer survives the content filter when
/// `include_footers = true`, including the retained-furniture marker that lets the
/// assembled footer layer render, and stays out when the filter leaves it off.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn included_footer_layout_region_renders_through_pdf_ocr_assembly() {
    let assemble = |include_footers: bool| {
        let mut footer = ocr_paragraph("Example Press");
        footer.is_page_furniture = true;
        footer.layout_class = Some(crate::pdf::structure::types::LayoutHintClass::PageFooter);
        let mut paragraphs = vec![ocr_paragraph("Annual Report of the Garden Council"), footer];
        let filter = crate::core::config::ContentFilterConfig {
            include_footers,
            ..crate::core::config::ContentFilterConfig::default()
        };
        let config = ExtractionConfig {
            output_format: crate::core::config::OutputFormat::Markdown,
            content_filter: Some(filter.clone()),
            ..ExtractionConfig::default()
        };
        apply_ocr_layout_content_filter(&mut paragraphs, &config);
        let mut doc =
            crate::pdf::structure::assemble_internal_document(vec![paragraphs], &[], None, &[], &Default::default());
        doc.mark_retained_furniture_for_render(filter.include_headers, filter.include_footers);
        crate::rendering::render_markdown(&doc)
    };

    let included = assemble(true);
    assert!(included.contains("Annual Report of the Garden Council"), "{included}");
    assert!(included.contains("Example Press"), "{included}");
    let excluded = assemble(false);
    assert!(excluded.contains("Annual Report of the Garden Council"), "{excluded}");
    assert!(!excluded.contains("Example Press"), "{excluded}");
}

/// Issue #695: on the OCR + `--layout` route, `ocr_doc_to_layout_paragraphs`
/// only sets `is_list_item` from a high-confidence `ListItem` layout hint and
/// never from the paragraph's own text, unlike the native-PDF assembler's
/// `looks_like_list_item`. When the layout model fails to emit (or mislabels)
/// a `ListItem` box for a numbered/bulleted line, the paragraph is built with
/// `is_list_item: false` and stays that way -- exactly what a plain
/// `ocr_doc_to_layout_paragraphs` call (without the fallback this test
/// exercises) would leave behind.
///
/// Without `apply_ocr_text_list_fallback`, every assertion below except the
/// first (heading is left alone, which was already true before this change)
/// fails: a fresh paragraph carries `is_list_item: false` by construction, and
/// nothing in this call path would ever flip it.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_classifies_unclassified_numbered_and_bulleted_paragraphs() {
    let mut paragraphs = vec![
        ocr_paragraph("1. As shown on Exhibit B-1, the PD encompasses 0.7906 acre."),
        ocr_paragraph("2. Land Use: Live/Work Townhomes"),
        ocr_paragraph("- a dash-bulleted item"),
        ocr_paragraph("• a bullet-marked item"),
        ocr_paragraph("54. 529"),
    ];

    apply_ocr_text_list_fallback(&mut paragraphs);

    assert!(paragraphs[0].is_list_item, "numbered marker '1.' must be recovered");
    assert!(paragraphs[1].is_list_item, "numbered marker '2.' must be recovered");
    assert!(paragraphs[2].is_list_item, "dash marker '- ' must be recovered");
    assert!(paragraphs[3].is_list_item, "bullet marker must be recovered");
    assert!(!paragraphs[4].is_list_item, "a number of a table is no list item");
}

/// A GENUINE numbered-section heading is left untouched even though it shares
/// the "digit, separator, text" shape a list marker has: "1. INTRODUCTION" is
/// excluded by `looks_like_list_item` itself (via `is_numbered_section_heading`,
/// its ALL-CAPS-remainder branch), so this paragraph never reaches the override
/// branch at all. This assertion passes with or without the fix -- it pins the
/// "a real heading is never reclassified" half of the contract that the next
/// two tests exercise from the other direction (a heading whose text is NOT a
/// genuine section heading).
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_never_overrides_a_genuine_numbered_section_heading() {
    let mut paragraph = ocr_paragraph("1. INTRODUCTION");
    paragraph.heading_level = Some(2);

    apply_ocr_text_list_fallback(std::slice::from_mut(&mut paragraph));

    assert_eq!(
        paragraph.heading_level,
        Some(2),
        "an existing heading must survive untouched"
    );
    assert!(
        !paragraph.is_list_item,
        "a paragraph already classified as a heading must not also become a list item"
    );
}

/// Regression for the `--ocr-scanned-pages --layout` list-F1 collapse (task
/// #665): on `ordinance_2197_scanned.pdf` the layout model classified
/// `"8. Maximum height of structures: 50'"` as a `Title` heading rather than a
/// `ListItem`. Its text is NOT a genuine numbered section heading -- unlike
/// "1. INTRODUCTION" above, the remainder is mixed-case prose, so
/// `is_numbered_section_heading` (and therefore the exclusion inside
/// `looks_like_list_item`) does not fire -- so the text-marker signal must win.
///
/// Against the pre-fix code (which `continue`s whenever `heading_level.is_some()`,
/// unconditionally), both assertions fail: `is_list_item` stays `false` and
/// `heading_level` stays `Some(2)`.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_overrides_a_misclassified_title_heading() {
    let mut paragraph = ocr_paragraph("8. Maximum height of structures: 50'");
    paragraph.heading_level = Some(2);
    paragraph.layout_class = Some(crate::pdf::structure::types::LayoutHintClass::Title);

    apply_ocr_text_list_fallback(std::slice::from_mut(&mut paragraph));

    assert!(
        paragraph.is_list_item,
        "an unambiguous list marker must win over a Title heading hint"
    );
    assert_eq!(
        paragraph.heading_level, None,
        "heading_level must be cleared: assembly.rs checks heading_level BEFORE is_list_item, \
             so leaving it set would silently render this as a heading regardless of is_list_item"
    );
}

/// Same override, exercised through a `SectionHeader` hint instead of `Title`
/// (the two layout classes `should_promote_logo_followed_by_title` /
/// `apply_hint_to_paragraph` can assign `heading_level` from), and at a
/// different heading level, to show the override is not level- or
/// hint-class-specific.
///
/// Against the pre-fix code, both assertions fail for the same reason as above.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_overrides_a_misclassified_section_header_heading() {
    let mut paragraph = ocr_paragraph("(2) Second item continues the numbered run");
    paragraph.heading_level = Some(3);
    paragraph.layout_class = Some(crate::pdf::structure::types::LayoutHintClass::SectionHeader);

    apply_ocr_text_list_fallback(std::slice::from_mut(&mut paragraph));

    assert!(
        paragraph.is_list_item,
        "an unambiguous list marker must win over a SectionHeader heading hint"
    );
    assert_eq!(
        paragraph.heading_level, None,
        "heading_level must be cleared alongside setting is_list_item"
    );
}

// ~keep
// Pinned against `apply_ocr_text_list_fallback_overrides_a_misclassified_section_header_heading`
// above: that test proves `"(2) Second item …"` (capital `S`) is an unambiguous list marker
// that must override a `SectionHeader` heading hint. This test proves the mirror case is
// deliberately NOT a list marker: `pdf::structure::pipeline::is_inline_parenthesized_quantity`
// treats a same-line, lowercase continuation after a parenthesized numeric marker
// (`"(2) second item …"`) as the shape of a spelled-out quantity clarification ("Two (2)
// additional…") that happens to start a wrapped line, not a genuine enumerated item -- a
// genuine item is a new sentence and so starts with a capital letter.
//
// The test that used to occupy this string (`ba76d1b497`, 2026-08-19) asserted the opposite
// -- that lowercase "(2) second item …" WAS a list marker -- and went undetected as wrong
// once `is_inline_parenthesized_quantity` landed in `75e50e4156` (2026-08-21) without touching
// this file: the fixture and the production rule silently diverged. Keeping both the capital-
// and lowercase-marker cases side by side means the next change to either
// `looks_like_list_item` or `is_inline_parenthesized_quantity` cannot repeat that collision
// without failing one of these two tests.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_leaves_a_lowercase_parenthesized_quantity_continuation_unclassified() {
    let mut paragraph = ocr_paragraph("(2) second item continues the numbered run");
    paragraph.heading_level = Some(3);
    paragraph.layout_class = Some(crate::pdf::structure::types::LayoutHintClass::SectionHeader);

    apply_ocr_text_list_fallback(std::slice::from_mut(&mut paragraph));

    assert!(
        !paragraph.is_list_item,
        "a lowercase continuation after a parenthesized numeric marker reads as a spelled-out \
             quantity clarification, not a genuine enumerated item, so it must not be swept into \
             the list classification"
    );
    assert_eq!(
        paragraph.heading_level,
        Some(3),
        "the fallback only fills gaps for unambiguous list markers; an ambiguous shape must \
             leave the existing SectionHeader heading hint untouched"
    );
}

/// A paragraph already marked as a list item by a high-confidence layout hint
/// must be left exactly as-is: the fallback only fills gaps, it never
/// re-derives a classification the layout path already made.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_leaves_already_classified_list_items_untouched() {
    let mut paragraph = ocr_paragraph("plain prose with no marker at all");
    paragraph.is_list_item = true;

    apply_ocr_text_list_fallback(std::slice::from_mut(&mut paragraph));

    assert!(
        paragraph.is_list_item,
        "an existing list classification must survive untouched"
    );
}

/// Plain prose -- the overwhelming majority of any document's paragraphs --
/// must never be swept into the list classification. Without this guard the
/// fallback would be a net regression, not a fix.
///
/// Asserted through `apply_ocr_text_list_fallback` rather than the marker
/// predicate directly: the predicate is now
/// `pdf::structure::pipeline::looks_like_list_item`, which owns its own tests,
/// and what matters here is that the OCR route consults it and acts on the
/// answer. The author-byline case ("A. Smith, B. Jones") is included because
/// it is exactly what an OCR-route-local re-implementation of the marker rules
/// would get wrong -- it only passes because the shared predicate is used.
#[cfg(all(feature = "ocr", feature = "layout-detection"))]
#[test]
fn apply_ocr_text_list_fallback_leaves_ordinary_prose_and_non_list_shapes_unclassified() {
    let texts = [
        "This is an ordinary sentence with no marker.",
        "1000. Four-digit identifiers are not list markers.",
        "2024. A total of 3 trucks were used.",
        "1. INTRODUCTION",
        "A. Smith, B. Jones, Journal of Irreproducible Results",
        "",
    ];
    let mut paragraphs: Vec<_> = texts.iter().map(|text| ocr_paragraph(text)).collect();

    apply_ocr_text_list_fallback(&mut paragraphs);

    for (paragraph, text) in paragraphs.iter().zip(texts) {
        assert!(!paragraph.is_list_item, "must not classify as a list item: {text:?}");
    }
}

/// #713: on the non-layout OCR route, `apply_ocr_text_list_fallback` was gated on
/// `feature = "layout-detection"` even though it does no layout classification at
/// all -- it is a pure text-marker pass. This is deliberately compiled and run
/// under `feature = "ocr"` alone (no `layout-detection` in this test's own `cfg`)
/// to prove it no longer requires that feature.
///
/// Against unfixed code this does not compile in an `ocr`-only build (the function
/// itself carries `#[cfg(all(feature = "ocr", feature = "layout-detection"))]`); in
/// a build where `layout-detection` happens to be on too (the common CI default),
/// it still documents the intended availability contract this fix changes.
#[cfg(feature = "ocr")]
#[test]
fn apply_ocr_text_list_fallback_is_available_without_layout_detection() {
    let mut paragraphs = vec![ocr_paragraph("1. Item without any ML layout classification")];

    apply_ocr_text_list_fallback(&mut paragraphs);

    assert!(paragraphs[0].is_list_item);
}

/// #713 end-to-end for the non-layout OCR route: a single hOCR block spanning
/// three numbered items must, after both fixes (`ocr_doc_to_paragraphs`'s
/// marker-splitting and `apply_ocr_text_list_fallback`'s text-marker
/// classification), come out as three separately classified list items -- the
/// same outcome the ML-layout route already got via `push_body_group` +
/// `apply_ocr_text_list_fallback`.
///
/// Against unfixed code this asserts `paragraphs.len() == 3` and
/// `paragraphs[i].is_list_item` for each; today `ocr_doc_to_paragraphs` returns a
/// single unsplit, unclassified paragraph (`len() == 1`, `is_list_item == false`).
#[cfg(feature = "ocr")]
#[test]
fn non_layout_route_recovers_list_items_from_a_multi_marker_ocr_block() {
    let mut doc = crate::types::internal::InternalDocument::new("test");
    let mut elem = crate::types::internal::InternalElement::text(
        crate::types::internal::ElementKind::OcrText {
            level: crate::types::ocr_elements::OcrElementLevel::Block,
        },
        "1. First item\n2. Second item\n3. Third item",
        0,
    );
    elem.bbox = Some(crate::types::extraction::BoundingBox {
        x0: 10.0,
        y0: 10.0,
        x1: 200.0,
        y1: 100.0,
    });
    doc.push_element(elem);

    let mut paragraphs = crate::pdf::structure::adapters::ocr_doc_to_paragraphs(
        &doc,
        1000,
        crate::pdf::structure::adapters::OcrFontSizeScale::uniform(1.0),
    );
    apply_ocr_text_list_fallback(&mut paragraphs);

    assert_eq!(
        paragraphs.len(),
        3,
        "each marker-opening line must become its own paragraph"
    );
    assert!(
        paragraphs.iter().all(|paragraph| paragraph.is_list_item),
        "every split item must be classified"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_empty_text_triggers_fallback() {
    let decision = evaluate_native_text_for_ocr("", Some(1), &t());
    assert!(decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_replacement_chars_trigger_fallback() {
    let text = "The \u{FFFD}\u{FFFD}\u{FFFD} quick \u{FFFD}\u{FFFD}\u{FFFD} brown fox";
    let stats = NativeTextStats::from(text);
    assert_eq!(stats.garbage_char_count, 6);
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_fragmented_words_trigger_fallback() {
    let text = "T h e q u i c k b r o w n f o x j u m p s";
    let stats = NativeTextStats::from(text);
    assert!(stats.fragmented_word_ratio > 0.8);
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_good_text_no_fallback() {
    let text = "This is a normal paragraph with meaningful words and proper structure. \
                    It contains multiple sentences that form a coherent text block.";
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(!decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_undecodable_ratio_helper_flags_pua_heavy_text() {
    let garbage = pua_garbage_text();
    let stats = NativeTextStats::from(&garbage);
    assert!(
        stats.undecodable_ratio >= 0.99,
        "expected near-total undecodable ratio for all-PUA text, got {}",
        stats.undecodable_ratio
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_undecodable_ratio_helper_ignores_occasional_symbols() {
    let text = "This is a normal paragraph with meaningful words \u{2022} and one bullet symbol, \
                    plus a trademark\u{2122} and a section sign \u{00A7} sprinkled in for good measure.";
    let stats = NativeTextStats::from(text);
    assert!(
        stats.undecodable_ratio < 0.05,
        "expected a near-zero undecodable ratio for normal prose with a few symbols, got {}",
        stats.undecodable_ratio
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_undecodable_ratio_helper_excludes_cjk_kana_hangul_emoji() {
    let text = "\u{65E5}\u{672C}\u{8A9E} \u{D55C}\u{AD6D}\u{C5B4} \u{4E2D}\u{6587} \
                    \u{3072}\u{3089}\u{304C}\u{306A} \u{30AB}\u{30BF}\u{30AB}\u{30CA} \
                    with latin words and emoji \u{1F600}\u{1F680}";
    let stats = NativeTextStats::from(text);
    assert_eq!(
        stats.undecodable_ratio, 0.0,
        "CJK/Kana/Hangul/emoji must not count as undecodable, got {}",
        stats.undecodable_ratio
    );
}

/// A text layer that decodes almost entirely into the Unicode Private Use Area — the
/// signature of a `Type0`/`Identity-H` font with `CIDToGIDMap /Identity`, no
/// `/ToUnicode` CMap, and an embedded subset with neither `cmap` nor `post` — must be
/// routed to OCR exactly like a scanned page, even though it has a full, visible,
/// glyph-rich text layer (issue #1254).
#[cfg(feature = "ocr")]
#[test]
fn test_undecodable_text_layer_routes_to_ocr() {
    let garbage = pua_garbage_text();
    let decision = evaluate_native_text_for_ocr(&garbage, Some(1), &t());
    assert!(
        decision.fallback,
        "a page whose text layer is mostly undecodable glyph indices must trigger OCR fallback"
    );
}

/// Normal prose that happens to contain a handful of real symbols (bullets, trademark
/// signs, section marks) must NOT be misclassified as an undecodable text layer.
#[cfg(feature = "ocr")]
#[test]
fn test_normal_text_with_symbols_does_not_route_to_ocr() {
    let text = "This is a normal paragraph with meaningful words \u{2022} and one bullet symbol, \
                    plus a trademark\u{2122} and a section sign \u{00A7} sprinkled in for good measure. \
                    It contains multiple sentences that form a coherent, legible text block.";
    let decision = evaluate_native_text_for_ocr(text, Some(1), &t());
    assert!(
        !decision.fallback,
        "normal prose with a few symbols must not trigger OCR fallback via the undecodable-ratio signal"
    );
}

/// A scanned page with a garbage/undecodable text layer produces a
/// pre-rendered structured doc plus enough low-alphanumeric characters to
/// look "non-textual", but the per-document check flags the whole document.
/// The whole-document failure must win over the non-text skip and route to
/// OCR, otherwise a scanner PDF is silently returned as empty native text
/// (issue #1338).
#[cfg(feature = "ocr")]
#[test]
fn test_whole_doc_failure_overrides_non_text_skip() {
    let thresholds = t();
    let outcome = evaluate_ocr_skip_gate(
        true, // pre-rendered structured doc present
        50,
        0.1, // < alnum_ws_ratio_threshold (0.4): looks non-textual
        &gate_decision(true, true),
        &thresholds,
    );
    assert_eq!(
        outcome,
        OcrGateOutcome::RunFallback,
        "a whole-document quality failure must route to OCR, not SkipNonText"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_fallback_overrides_non_text_skip() {
    let thresholds = t();
    let mut decision = gate_decision(true, false);
    decision.failing_pages = vec![3];

    let outcome = evaluate_ocr_skip_gate(true, thresholds.non_text_min_chars, 0.1, &decision, &thresholds);

    assert_eq!(outcome, OcrGateOutcome::RunFallbackOnPages(vec![3]));
}

#[cfg(feature = "ocr")]
#[test]
fn test_dot_leader_toc_fallback_overrides_non_text_ratio() {
    let thresholds = t();
    let text = "Introduction....................1\nMethods.................7";
    let total_chars = text.chars().count();
    let alnum_ws_chars = text
        .chars()
        .filter(|character| character.is_alphanumeric() || character.is_whitespace())
        .count();
    let alnum_ws_ratio = alnum_ws_chars as f64 / total_chars as f64;
    let mut decision = gate_decision(true, false);
    decision.failing_pages = vec![1];

    assert!((alnum_ws_ratio - 0.374).abs() < 0.002);
    assert!(alnum_ws_ratio < thresholds.alnum_ws_ratio_threshold);
    assert!(total_chars >= thresholds.non_text_min_chars);
    assert_eq!(
        evaluate_ocr_skip_gate(true, total_chars, alnum_ws_ratio, &decision, &thresholds),
        OcrGateOutcome::RunFallbackOnPages(vec![1])
    );
}

/// A genuinely non-textual *structured* document (a rendered diagram whose
/// stray label characters are mostly punctuation) that still passes the
/// per-document quality check must keep skipping OCR — the guard must not
/// over-trigger and OCR every diagram.
#[cfg(feature = "ocr")]
#[test]
fn test_non_text_structured_doc_still_skips_ocr() {
    let thresholds = t();
    let outcome = evaluate_ocr_skip_gate(true, 50, 0.1, &gate_decision(false, false), &thresholds);
    assert_eq!(
        outcome,
        OcrGateOutcome::SkipNonText,
        "a non-textual structured doc that passes the quality check must still skip OCR"
    );
}

/// A genuinely scanned page (no native text layer at all) must still route to OCR,
/// preserving pre-existing behavior alongside the new undecodable-text-layer trigger.
#[cfg(feature = "ocr")]
#[test]
fn test_scanned_empty_page_still_routes_to_ocr() {
    let decision = evaluate_native_text_for_ocr("   \n\t  ", Some(1), &t());
    assert!(decision.fallback, "an empty/scanned page must still route to OCR");
    assert_eq!(decision.stats.undecodable_ratio, 0.0);
}

#[cfg(feature = "ocr")]
#[test]
fn test_per_page_single_bad_page_triggers() {
    use crate::types::PageBoundary;

    let text = "Good text on page one with meaningful content.\x00\x00\x00";
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: 46,
        },
        PageBoundary {
            page_number: 2,
            byte_start: 46,
            byte_end: text.len(),
        },
    ];
    let decision = evaluate_per_page_ocr(text, Some(&boundaries), Some(2), &t());
    assert!(decision.fallback);
}

#[cfg(feature = "ocr")]
#[test]
fn test_multi_page_garbage_threshold_routes_only_failing_page() {
    use crate::types::PageBoundary;

    let thresholds = t();
    let garbage = "\u{FFFD}".repeat(thresholds.min_garbage_chars * 8);
    let first_page = format!("Page one heading {garbage} end");
    let second_page = "This second page contains reliable searchable measurements and explanatory text. \
                           Its native text layer should remain untouched by OCR.";
    let text = format!("{first_page}{second_page}");
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: first_page.len(),
        },
        PageBoundary {
            page_number: 2,
            byte_start: first_page.len(),
            byte_end: text.len(),
        },
    ];

    let decision = evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &thresholds);

    assert!(
        decision.fallback,
        "the page at the configured threshold must still route to OCR"
    );
    assert_eq!(decision.failing_pages, vec![1]);
    assert!(
        !decision.whole_doc_failure,
        "aggregate replacement characters must not force whole-document OCR"
    );
    assert_eq!(
        evaluate_ocr_skip_gate(false, text.len(), 0.9, &decision, &thresholds),
        OcrGateOutcome::RunFallbackOnPages(vec![1])
    );
}

#[cfg(feature = "ocr")]
#[test]
fn test_multi_page_garbage_threshold_without_boundaries_uses_aggregate_fallback() {
    let thresholds = t();
    let garbage = "\u{FFFD}".repeat(thresholds.min_garbage_chars * 64);
    let text = format!(
        "This multi-page document contains reliable searchable measurements and explanatory text. \
             Its replacement characters still require aggregate fallback without page boundaries {garbage}."
    );

    let decision = evaluate_per_page_ocr(&text, None, Some(2), &thresholds);

    assert!(decision.fallback);
    assert!(decision.whole_doc_failure);
    assert!(decision.failing_pages.is_empty());
}

#[cfg(feature = "ocr")]
#[test]
fn test_multi_page_garbage_threshold_with_invalid_boundaries_uses_aggregate_fallback() {
    use crate::types::PageBoundary;

    let thresholds = t();
    let garbage = "\u{FFFD}".repeat(thresholds.min_garbage_chars * 64);
    let text = format!(
        "This multi-page document contains reliable searchable measurements and explanatory text. \
             Its replacement characters still require aggregate fallback with stale boundaries {garbage}."
    );
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: text.len() + 1,
            byte_end: text.len() + 2,
        },
        PageBoundary {
            page_number: 2,
            byte_start: text.len() + 2,
            byte_end: text.len() + 3,
        },
    ];

    let decision = evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &thresholds);

    assert!(decision.fallback);
    assert!(decision.whole_doc_failure);
    assert!(decision.failing_pages.is_empty());
}

#[cfg(feature = "ocr")]
#[test]
fn test_multi_page_garbage_threshold_outside_boundaries_keeps_readable_pages() {
    use crate::types::PageBoundary;

    let thresholds = t();
    let first_page = "This first page contains reliable searchable measurements and explanatory text.";
    let garbage = "\u{FFFD}".repeat(thresholds.min_garbage_chars);
    let second_page = "This second page also contains reliable searchable measurements and explanatory text.";
    let text = format!("{first_page}{garbage}{second_page}");
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: first_page.len(),
        },
        PageBoundary {
            page_number: 2,
            byte_start: first_page.len() + garbage.len(),
            byte_end: text.len(),
        },
    ];

    let decision = evaluate_per_page_ocr(&text, Some(&boundaries), Some(2), &thresholds);

    assert!(
        !decision.fallback,
        "a few markers between readable pages do not replace their text"
    );
    assert!(!decision.whole_doc_failure);
    assert!(decision.failing_pages.is_empty());
}

// xberg#1667: `apply_flagged_pages` is the union step that lets the
// default `Auto` OCR strategy see the same fabricated-mapping signal `ScannedPages`
// already reads from `PdfMetadata.scanned_pages` (issue #1254). These tests exercise it
// directly, without a character-statistic decision in play, so a text-shape regression in
// `NativeTextStats` cannot mask a routing regression here.
#[cfg(feature = "ocr")]
#[test]
fn apply_flagged_pages_is_a_no_op_when_the_list_is_empty() {
    let mut decision = evaluate_native_text_for_ocr(
        "Clean prose with plenty of ordinary alphanumeric words on this single page.",
        Some(1),
        &t(),
    );
    let before_fallback = decision.fallback;
    let before_whole_doc = decision.whole_doc_failure;

    apply_flagged_pages(&mut decision, &[], true, Some(1));

    assert_eq!(decision.fallback, before_fallback);
    assert_eq!(decision.whole_doc_failure, before_whole_doc);
    assert!(decision.failing_pages.is_empty());
}

/// The exact shape of issue #1667: text that passes every character-class check (so the
/// decision from `evaluate_native_text_for_ocr` alone is `fallback: false`) must still be
/// forced to OCR once a page is known to carry a fabricated mapping.
#[cfg(feature = "ocr")]
#[test]
fn apply_flagged_pages_forces_fallback_on_structurally_clean_text() {
    let clean_text = "synthetic fabricated text used only to confirm that automatic \
                           routing reaches the configured ocr backend correctly";
    let mut decision = evaluate_native_text_for_ocr(clean_text, Some(1), &t());
    assert!(
        !decision.fallback,
        "the fixture text must look clean to the character-class gate on its own: {:?}",
        decision.stats
    );

    apply_flagged_pages(&mut decision, &[1], true, Some(1));

    assert!(
        decision.fallback,
        "a known-fabricated page must force OCR regardless of shape"
    );
    assert_eq!(decision.failing_pages, vec![1]);
    assert!(
        decision.whole_doc_failure,
        "the only page in a 1-page document failing must be a whole-document failure"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn apply_flagged_pages_unions_with_existing_character_class_failures() {
    let mut decision = OcrFallbackDecision {
        stats: NativeTextStats::default(),
        avg_non_whitespace: 0.0,
        avg_alnum: 0.0,
        fallback: true,
        failing_pages: vec![2],
        whole_doc_failure: false,
    };

    apply_flagged_pages(&mut decision, &[1, 2], true, Some(3));

    assert_eq!(
        decision.failing_pages,
        vec![1, 2],
        "the union must be deduplicated and sorted, not merely appended"
    );
    assert!(
        !decision.whole_doc_failure,
        "2 of 3 pages failing is not a whole-document failure"
    );
}

/// Regression coverage folded in from #1678 code review: a page index at or beyond
/// `page_count` must be dropped, not accepted into `failing_pages` and not treated as
/// evidence toward `whole_doc_failure`. `page_count` here is `Some(2)`, and page `5` is a
/// caller bug (out-of-range), not a real page 5 on this 2-page document.
#[cfg(feature = "ocr")]
#[test]
fn apply_flagged_pages_drops_a_page_index_at_or_beyond_page_count() {
    let mut decision = OcrFallbackDecision {
        stats: NativeTextStats::default(),
        avg_non_whitespace: 0.0,
        avg_alnum: 0.0,
        fallback: false,
        failing_pages: Vec::new(),
        whole_doc_failure: false,
    };

    apply_flagged_pages(&mut decision, &[5], true, Some(2));

    assert!(
        decision.failing_pages.is_empty(),
        "an out-of-range page index must not pad failing_pages: {:?}",
        decision.failing_pages
    );
    assert!(
        !decision.fallback,
        "a wholly out-of-range flagged-page list must not force fallback"
    );
    assert!(
        !decision.whole_doc_failure,
        "an out-of-range page index must not be counted toward whole_doc_failure"
    );
}

/// A mix of one in-range and one out-of-range index: the in-range page is kept and the
/// out-of-range one is silently dropped, not padded into the set used for the
/// `whole_doc_failure` comparison against `page_count`.
#[cfg(feature = "ocr")]
#[test]
fn apply_flagged_pages_keeps_in_range_pages_while_dropping_out_of_range_ones() {
    let mut decision = OcrFallbackDecision {
        stats: NativeTextStats::default(),
        avg_non_whitespace: 0.0,
        avg_alnum: 0.0,
        fallback: false,
        failing_pages: Vec::new(),
        whole_doc_failure: false,
    };

    apply_flagged_pages(&mut decision, &[1, 5], true, Some(2));

    assert_eq!(
        decision.failing_pages,
        vec![1],
        "only the in-range page may survive into failing_pages"
    );
    assert!(decision.fallback);
    assert!(
        !decision.whole_doc_failure,
        "1 of 2 real pages failing is not a whole-document failure, even though 2 indices were passed in"
    );
}

#[cfg(feature = "ocr")]
#[test]
fn apply_flagged_pages_without_boundaries_forces_whole_document() {
    let mut decision = evaluate_native_text_for_ocr("Clean prose that looks fine on its own.", Some(1), &t());

    apply_flagged_pages(&mut decision, &[1], false, None);

    assert!(decision.fallback);
    assert!(
        decision.whole_doc_failure,
        "without boundaries there is no page subset to OCR, so the whole document must fall back"
    );
    assert!(
        decision.failing_pages.is_empty(),
        "failing_pages is meaningless without boundaries and must stay untouched"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_merge_empty_ocr_result_keeps_native_text() {
    use crate::types::PageBoundary;

    let native = "PAGE ONE NATIVE\nPAGE TWO NATIVE";
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: 16,
        },
        PageBoundary {
            page_number: 2,
            byte_start: 16,
            byte_end: native.len(),
        },
    ];
    let mut ocr_results: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    ocr_results.insert(2, String::new());

    let merged = merge_ocr_pages_into_native(native, &boundaries, &ocr_results);
    assert_eq!(
        merged, native,
        "an empty OCR result must not overwrite the page's native text"
    );
    assert!(merged.contains("PAGE TWO NATIVE"));
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn test_merge_nonempty_ocr_result_replaces_native_text() {
    use crate::types::PageBoundary;

    let native = "PAGE ONE NATIVE\ngarbage page two";
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: 16,
        },
        PageBoundary {
            page_number: 2,
            byte_start: 16,
            byte_end: native.len(),
        },
    ];
    let mut ocr_results: ahash::AHashMap<u32, String> = ahash::AHashMap::new();
    ocr_results.insert(2, "CLEAN OCR PAGE TWO".to_string());

    let merged = merge_ocr_pages_into_native(native, &boundaries, &ocr_results);
    assert!(merged.contains("PAGE ONE NATIVE"));
    assert!(merged.contains("CLEAN OCR PAGE TWO"));
    assert!(!merged.contains("garbage page two"));
}

#[test]
fn test_accepted_replacements_reject_empty_missing_duplicate_overlap_and_invalid_utf8() {
    use crate::types::PageBoundary;

    let native = "A•BCDE";
    let bullet = native.find('•').unwrap();
    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: native.len(),
            byte_end: native.len(),
        },
        PageBoundary {
            page_number: 3,
            byte_start: 0,
            byte_end: 1,
        },
        PageBoundary {
            page_number: 3,
            byte_start: 1,
            byte_end: 1,
        },
        PageBoundary {
            page_number: 4,
            byte_start: bullet + 1,
            byte_end: native.len(),
        },
        PageBoundary {
            page_number: 5,
            byte_start: 0,
            byte_end: native.len(),
        },
        PageBoundary {
            page_number: 6,
            byte_start: 1,
            byte_end: native.len(),
        },
    ];
    let mut raw = ahash::AHashMap::new();
    raw.insert(1, "accepted".to_string());
    raw.insert(2, "missing boundary".to_string());
    raw.insert(3, "duplicate boundary".to_string());
    raw.insert(4, "invalid UTF-8 offset".to_string());
    raw.insert(5, "overlap one".to_string());
    raw.insert(6, "overlap two".to_string());
    raw.insert(7, "   ".to_string());

    let accepted = accepted_ocr_page_replacements(native, &boundaries, &raw, &t(), |_| true);

    assert_eq!(accepted.len(), 1);
    assert_eq!(accepted.get(&1).map(String::as_str), Some("accepted"));
}

#[test]
fn test_zero_width_consecutive_replacements_have_deterministic_page_order() {
    use crate::types::PageBoundary;

    let boundaries = vec![
        PageBoundary {
            page_number: 1,
            byte_start: 0,
            byte_end: 0,
        },
        PageBoundary {
            page_number: 2,
            byte_start: 0,
            byte_end: 0,
        },
    ];
    let raw = ahash::AHashMap::from_iter([(2, "page two".to_string()), (1, "page one|".to_string())]);

    let accepted = accepted_ocr_page_replacements("", &boundaries, &raw, &t(), |_| true);
    let merged = apply_ocr_page_replacements("", &boundaries, &accepted);

    assert_eq!(merged, "page one|page two");
}

#[test]
fn test_structured_mixed_merge_preserves_assets_and_remaps_relationships() {
    use crate::types::internal::{
        ElementKind, InternalDocument, InternalElement, Relationship, RelationshipKind, RelationshipTarget,
    };

    let mut doc = InternalDocument::new("pdf");
    doc.tables.push(crate::types::Table {
        cells: vec![vec!["kept".to_string()]],
        page_number: 2,
        bounding_box: None,
        ..Default::default()
    });
    doc.images.push(crate::types::ExtractedImage {
        image_index: 0,
        page_number: Some(2),
        ocr_result: Some(Box::new(crate::types::ExtractedDocument {
            content: "DUPLICATE INLINE OCR".to_string(),
            ..Default::default()
        })),
        ..Default::default()
    });
    let mut push = |kind, text: &str, page| {
        let mut element = InternalElement::text(kind, text, 0);
        element.page = page;
        doc.push_element(element);
    };
    push(ElementKind::Paragraph, "native page one", Some(1));
    push(ElementKind::PageBreak, "", None);
    push(ElementKind::ListStart { ordered: false }, "", None);
    push(ElementKind::ListItem { ordered: false }, "stale page two", Some(2));
    push(ElementKind::Table { table_index: 0 }, "", Some(2));
    push(ElementKind::Image { image_index: 0 }, "", Some(2));
    push(ElementKind::ListEnd, "", None);
    push(ElementKind::PageBreak, "", None);
    push(ElementKind::Paragraph, "native page three", Some(3));
    doc.elements[3].anchor = Some("removed-target".to_string());
    doc.elements[8].anchor = Some("retained-target".to_string());
    doc.relationships.push(Relationship {
        source: 0,
        target: RelationshipTarget::Index(5),
        kind: RelationshipKind::Caption,
    });
    doc.relationships.push(Relationship {
        source: 3,
        target: RelationshipTarget::Index(8),
        kind: RelationshipKind::Caption,
    });
    doc.relationships.push(Relationship {
        source: 0,
        target: RelationshipTarget::Key("retained-target".to_string()),
        kind: RelationshipKind::InternalLink,
    });
    doc.relationships.push(Relationship {
        source: 0,
        target: RelationshipTarget::Key("removed-target".to_string()),
        kind: RelationshipKind::InternalLink,
    });

    let mut ocr_results = ahash::AHashMap::new();
    ocr_results.insert(2, "DUPLICATE INLINE OCR\n\nOCR paragraph two".to_string());
    merge_ocr_pages_into_internal_document(&mut doc, &ocr_results);

    let kinds: Vec<ElementKind> = doc.elements.iter().map(|element| element.kind).collect();
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, ElementKind::PageBreak))
            .count(),
        2
    );
    assert!(!kinds.iter().any(|kind| matches!(kind, ElementKind::Table { .. })));
    assert_eq!(
        kinds
            .iter()
            .filter(|kind| matches!(kind, ElementKind::Image { .. }))
            .count(),
        1
    );
    assert!(
        !doc.elements
            .iter()
            .any(|element| element.text.contains("stale page two"))
    );
    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::OcrText { .. }))
            .map(|element| element.text.as_str())
            .collect::<Vec<_>>(),
        vec!["DUPLICATE INLINE OCR", "OCR paragraph two"]
    );
    assert_eq!(doc.tables.len(), 1);
    assert_eq!(doc.images.len(), 1);
    assert!(
        doc.images[0].ocr_result.is_some(),
        "public nested OCR data must be preserved"
    );
    doc.append_ocr_text = true;
    for rendered in [
        crate::rendering::render_plain(&doc),
        crate::rendering::render_markdown(&doc),
        crate::rendering::render_djot(&doc),
    ] {
        assert_eq!(
            rendered.matches("DUPLICATE INLINE OCR").count(),
            1,
            "whole-page OCR must suppress duplicate nested image OCR rendering: {rendered}"
        );
    }
    let derived = crate::extraction::derive::derive_extraction_result(
        doc.clone(),
        true,
        crate::core::config::OutputFormat::Plain,
    );
    let document = serde_json::to_string(derived.document.as_ref().expect("document structure must exist"))
        .expect("document structure must serialize");
    assert!(
        !document.contains("xberg:internal"),
        "internal renderer flags must not be public"
    );
    assert_eq!(doc.relationships.len(), 2);
    let RelationshipTarget::Index(target) = doc.relationships[0].target else {
        panic!("retained indexed relationship must stay resolved");
    };
    assert!(matches!(doc.elements[target as usize].kind, ElementKind::Image { .. }));
    assert!(matches!(doc.relationships[1].target, RelationshipTarget::Key(ref key) if key == "retained-target"));
    let ids: std::collections::HashSet<&str> = doc.elements.iter().map(|element| element.id.as_ref()).collect();
    assert_eq!(ids.len(), doc.elements.len(), "rebuilt element IDs must be unique");
}

#[test]
fn test_structured_mixed_merge_inserts_missing_page_in_order() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let mut doc = InternalDocument::new("pdf");
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "page one", 0).with_page(1));
    doc.push_element(InternalElement::text(ElementKind::PageBreak, "", 0));
    doc.push_element(InternalElement::text(ElementKind::Paragraph, "page three", 0).with_page(3));
    let mut ocr_results = ahash::AHashMap::new();
    ocr_results.insert(2, "new page two".to_string());

    merge_ocr_pages_into_internal_document(&mut doc, &ocr_results);

    let texts: Vec<&str> = doc
        .elements
        .iter()
        .filter(|element| !element.text.is_empty())
        .map(|element| element.text.as_str())
        .collect();
    assert_eq!(texts, vec!["page one", "new page two", "page three"]);
    assert_eq!(
        doc.elements
            .iter()
            .filter(|element| matches!(element.kind, ElementKind::PageBreak))
            .count(),
        2
    );
}

#[test]
fn test_structured_mixed_merge_prefers_page_document_and_keeps_text_fallback() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let mut native = InternalDocument::new("pdf");
    native.push_element(InternalElement::text(ElementKind::Paragraph, "native one", 0).with_page(1));
    native.push_element(InternalElement::text(ElementKind::Paragraph, "stale two", 0).with_page(2));
    native.push_element(InternalElement::text(ElementKind::Paragraph, "stale three", 0).with_page(3));

    let mut structured_page = InternalDocument::new("pdf");
    structured_page.push_element(
        InternalElement::text(ElementKind::Heading { level: 2 }, "Structured OCR heading", 0).with_page(1),
    );
    let empty_structured_page = InternalDocument::new("pdf");
    let structured_pages = ahash::AHashMap::from_iter([(2, structured_page), (3, empty_structured_page)]);
    let replacements =
        ahash::AHashMap::from_iter([(2, "flat OCR two".to_string()), (3, "fallback OCR three".to_string())]);

    merge_structured_ocr_pages_into_internal_document(&mut native, &replacements, &structured_pages);

    assert!(native.elements.iter().any(|element| {
        element.text == "Structured OCR heading"
            && element.page == Some(2)
            && matches!(element.kind, ElementKind::Heading { level: 2 })
    }));
    assert!(!native.elements.iter().any(|element| element.text == "flat OCR two"));
    assert!(native.elements.iter().any(|element| {
        element.text == "fallback OCR three"
            && element.page == Some(3)
            && matches!(element.kind, ElementKind::OcrText { .. })
    }));
}

/// A structured OCR page carrying assets is merged structurally, not flattened
/// back to raw text (#57/#59). This previously asserted the opposite: the flat
/// fallback ran and the page's table was lost.
#[test]
fn test_structured_mixed_merge_reindexes_pages_with_assets() {
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

    let mut native = InternalDocument::new("pdf");
    native.push_element(InternalElement::text(ElementKind::Paragraph, "stale page", 0).with_page(2));

    let mut structured_page = InternalDocument::new("pdf");
    structured_page
        .push_element(InternalElement::text(ElementKind::Heading { level: 2 }, "heading before table", 0).with_page(2));
    structured_page.push_element(InternalElement::text(ElementKind::Table { table_index: 0 }, "", 0).with_page(2));
    structured_page.tables.push(crate::types::Table {
        cells: vec![vec!["value".to_string()], vec!["retained".to_string()]],
        page_number: 2,
        ..Default::default()
    });

    let structured_pages = ahash::AHashMap::from_iter([(2, structured_page)]);
    let replacements = ahash::AHashMap::from_iter([(
        2,
        "heading before table\n\n| value |\n| --- |\n| retained |".to_string(),
    )]);

    merge_structured_ocr_pages_into_internal_document(&mut native, &replacements, &structured_pages);

    assert_eq!(
        native.tables.len(),
        1,
        "the page's table must be merged into the parent"
    );
    assert_eq!(
        crate::table_to_markdown(&native.tables[0]),
        "| value |\n| --- |\n| retained |\n"
    );
    assert_eq!(native.tables[0].page_number, 2);
    assert!(
        native.elements.iter().any(|element| {
            element.text == "heading before table" && matches!(element.kind, ElementKind::Heading { level: 2 })
        }),
        "the structured heading must survive instead of being flattened to OCR text"
    );
    assert!(
        native
            .elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::Table { table_index: 0 })),
        "the table reference must be rebased onto the parent's collection"
    );
    assert!(
        !native
            .elements
            .iter()
            .any(|element| matches!(element.kind, ElementKind::OcrText { .. })),
        "the raw-text fallback must not run for a structurally merged page"
    );
    assert!(!native.elements.iter().any(|element| element.text == "stale page"));
}
