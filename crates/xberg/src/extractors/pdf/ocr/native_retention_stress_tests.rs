#![cfg(feature = "pdf")]

use super::super::document::{LayerFirst, LineAt, put_layer_first_in_document};
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
use crate::extractors::pdf::unmapped_glyphs::{LOST_SYMBOL_GLYPH_MARKER, is_lost_glyph};
use crate::types::document_structure::{AnnotationKind, TextAnnotation};
use crate::types::internal::{ElementKind, InternalDocument, InternalElement};

fn repeated_rows(count: usize) -> (InternalDocument, LayerFirst, InternalElement) {
    let mut document = InternalDocument::new("pdf");
    let mut source = Vec::new();
    for row in 0..=count {
        let bbox = super::row_box(if row == count { count + 5 } else { row });
        let mut element = InternalElement::text(ElementKind::Paragraph, "Total 1OO", 0);
        element.page = Some(1);
        element.bbox = Some(crate::types::BoundingBox {
            x0: f64::from(bbox.left),
            y0: f64::from(bbox.top),
            x1: f64::from(bbox.right),
            y1: f64::from(bbox.bottom),
        });
        if row == count {
            element.annotations.push(TextAnnotation {
                start: 0,
                end: 5,
                kind: AnnotationKind::Bold,
            });
        }
        document.push_element(element);
        source.push(LineAt::new("Total 1OO", bbox));
    }
    let unowned = document.elements.last().unwrap().clone();
    let native = vec!["Total 100"; count];
    let boxes = super::page_boxes(&native, &source);
    let text = vec!["Total 1OO"; count + 1].join("\n");
    let first = super::super::document::layer_lines_to_put_first(
        &native.join("\n"),
        &text,
        false,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(&boxes),
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .expect("each native occurrence lacks literal OCR coverage");
    (document, first, unowned)
}

#[test]
fn should_preserve_all_equal_key_distinct_geometry_ocr_rows_while_restoring_native_rows() {
    let mut jobs = 0;
    for count in [250usize, 2000] {
        for sample in 0..3 {
            let start = web_time::Instant::now();
            let (mut document, first, unowned) = repeated_rows(count);
            assert_eq!(document.elements.len(), count + 1);
            assert_eq!(first.lines.lines().count(), count);
            let original = document.elements.clone();
            put_layer_first_in_document(&mut document, Some(1), &first);
            let elapsed_ns = start.elapsed().as_nanos();
            assert_eq!(document.elements.len(), count + 2);
            assert_eq!(
                document.elements[0].text.lines().collect::<Vec<_>>(),
                vec!["Total 100"; count]
            );
            assert_eq!(document.elements[1..], original);
            assert_eq!(document.elements.last().unwrap(), &unowned);
            assert!(elapsed_ns > 0);
            println!("STRUCTURED_RETENTION count={count} sample={sample} elapsed_ns={elapsed_ns} retained={count}");
            jobs += 1;
        }
    }
    assert_eq!(jobs, 6);
}

fn preserved_payload_case(kind: ElementKind, extra: bool, annotated: bool) {
    use super::super::document::{layer_lines_to_put_first, text_with_layer_first};
    use crate::core::config::OcrQualityThresholds;
    let layer = super::MINUTES.join("\n");
    let mut read = super::MINUTES[..7].to_vec();
    if extra {
        read.push("Paid today");
        assert!(!layer.split_whitespace().any(|word| word == "Paid" || word == "today"));
    } else {
        assert!(
            layer.starts_with(&read.join("\n")),
            "literal coverage alone cannot discard rich payload"
        );
    }
    let text = read.join("\n");
    let first = layer_lines_to_put_first(
        &layer,
        &text,
        false,
        &OcrQualityThresholds::default(),
        None,
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .unwrap();
    let mut document = InternalDocument::new("pdf");
    for (index, text) in read.iter().enumerate() {
        let mut element = InternalElement::text(if index == 0 { kind } else { ElementKind::Paragraph }, *text, 0);
        element.page = Some(1);
        if annotated && index == if extra { read.len() - 1 } else { 0 } {
            element.annotations.push(TextAnnotation {
                start: 0,
                end: 4,
                kind: AnnotationKind::Bold,
            });
            element.bbox = Some(crate::types::BoundingBox {
                x0: 0.0,
                y0: 100.0,
                x1: 100.0,
                y1: 112.0,
            });
        }
        document.push_element(element);
    }
    if matches!(kind, ElementKind::Table { .. }) {
        document.tables.push(crate::types::Table {
            cells: vec![vec!["Harbour".into(), "committee".into(), "minutes".into()]],
            page_number: 1,
            ..Default::default()
        });
    }
    let expected_plain = matches!(kind, ElementKind::Paragraph) && !annotated;
    assert_eq!(
        super::super::document::plain_ocr_page_can_yield_to_native(&document, &text),
        expected_plain
    );
    let original = document.elements.clone();
    let tables = serde_json::to_value(&document.tables).unwrap();
    put_layer_first_in_document(&mut document, Some(1), &first);
    assert_eq!(first.lines, super::MINUTES[7]);
    assert_eq!(document.elements[1..], original);
    assert_eq!(serde_json::to_value(&document.tables).unwrap(), tables);
    assert_eq!(
        text_with_layer_first(&text, &first),
        format!("{}\n\n{text}", super::MINUTES[7])
    );
}

#[test]
fn should_keep_genuine_ocr_only_words_and_annotations_beside_restored_native_text() {
    preserved_payload_case(ElementKind::Paragraph, true, true);
}

#[test]
fn should_keep_ocr_heading_payload_even_when_native_text_covers_every_ocr_token() {
    preserved_payload_case(ElementKind::Heading { level: 2 }, false, false);
}

#[test]
fn should_keep_ocr_table_payload_even_when_native_text_covers_every_ocr_token() {
    preserved_payload_case(ElementKind::Table { table_index: 0 }, false, false);
}

#[test]
#[ignore = "requires the captured hash-pinned public recipe native-control output"]
fn should_report_public_recipe_native_quality_and_language_routing() {
    use super::super::scoring::{
        apply_flagged_pages, evaluate_native_text_for_ocr, evaluate_per_page_ocr, native_layer_is_clean,
    };
    use crate::core::config::OcrQualityThresholds;
    let root = std::path::PathBuf::from(std::env::var_os("XBERG_2439_RECIPE_ROOT").expect("public recipe root"));
    let native: crate::types::ExtractedDocument =
        serde_json::from_slice(&std::fs::read(root.join("candidate-native.json")).unwrap()).unwrap();
    let pages = &native.pages;
    assert_eq!(pages.len(), 8);
    let thresholds = OcrQualityThresholds::default();
    let p8 = &pages[7].content;
    let clean = native_layer_is_clean(p8, &thresholds);
    let structural = evaluate_native_text_for_ocr(p8, Some(1), &thresholds);
    let mut text = String::new();
    let mut bounds = Vec::new();
    for page in pages {
        let start = text.len();
        text.push_str(&page.content);
        bounds.push(crate::types::PageBoundary {
            page_number: page.page_number,
            byte_start: start,
            byte_end: text.len(),
        });
        text.push_str("\n\n");
    }
    let mut gate = evaluate_per_page_ocr(&text, Some(&bounds), Some(8), &thresholds);
    let shape_pages = gate.failing_pages.clone();
    let plausibility = super::super::plausibility::scan_text_plausibility(&text, Some(&bounds), Some(8), &thresholds);
    apply_flagged_pages(&mut gate, &plausibility.implausible, true, Some(8));
    let report = serde_json::json!({"input":"saved actual public native-control page content",
        "page8_clean":clean,"page8_structural_fallback":structural.fallback,"page8_words":structural.stats.word_count,
        "shape_failing_pages":shape_pages,"implausible_pages":plausibility.implausible,
        "selected_pages":gate.failing_pages,"whole_document_failure":gate.whole_doc_failure});
    std::fs::write(
        root.join("native-route-recomputed.json"),
        serde_json::to_vec_pretty(&report).unwrap(),
    )
    .unwrap();
    assert!(clean);
    assert!(!structural.fallback);
    assert_eq!(structural.stats.word_count, 115);
    assert_eq!(shape_pages, [1, 2, 3, 4]);
    assert_eq!(plausibility.implausible, [8]);
    assert_eq!(gate.failing_pages, [1, 2, 3, 4, 8]);
    assert!(!gate.whole_doc_failure);
}

#[test]
fn should_keep_plain_ocr_only_words_even_without_rich_payload() {
    preserved_payload_case(ElementKind::Paragraph, true, false);
}

#[test]
fn should_keep_ocr_annotations_when_native_text_covers_every_ocr_token() {
    preserved_payload_case(ElementKind::Paragraph, false, true);
}

#[cfg(all(feature = "ocr", feature = "bundle-tessdata-eng"))]
#[tokio::test]
#[ignore = "requires public recipe; captures actual pre-render internal payload for preservation qualification"]
async fn should_capture_the_actual_public_recipe_page8_internal_payload() {
    use crate::plugins::InternalDocumentExtractor;
    let root = std::path::PathBuf::from(std::env::var_os("XBERG_2439_RECIPE_ROOT").expect("public recipe root"));
    let metrics: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join("candidate-metrics.json")).unwrap()).unwrap();
    let mut config: crate::core::config::ExtractionConfig = serde_json::from_value(metrics["config"].clone()).unwrap();
    let tessdata = tempfile::tempdir().unwrap();
    std::fs::write(
        tessdata.path().join("eng.traineddata"),
        xberg_tesseract::bundled_eng_traineddata().unwrap(),
    )
    .unwrap();
    config.ocr.as_mut().unwrap().tessdata_path = Some(tessdata.path().to_path_buf());
    let bytes = std::fs::read(root.join("generated/scan_first_half.pdf")).unwrap();
    let _ = crate::extract(
        crate::ExtractInput::from_bytes(bytes.clone(), "application/pdf", None),
        &crate::ExtractionConfig {
            ocr_mode: crate::OcrMode::Disabled,
            ..config.clone()
        },
    )
    .await
    .unwrap();
    let internal = crate::extractors::pdf::PdfExtractor::new()
        .extract_content(&bytes, "application/pdf", &config)
        .await
        .unwrap();
    std::fs::write(
        root.join("candidate-internal.json"),
        serde_json::to_vec_pretty(&internal).unwrap(),
    )
    .unwrap();
    let page: Vec<_> = internal
        .elements
        .iter()
        .filter(|element| element.page == Some(8))
        .collect();
    assert!(!page.is_empty());
    std::fs::write(
        root.join("candidate-page8-elements.json"),
        serde_json::to_vec_pretty(&page).unwrap(),
    )
    .unwrap();
}

#[test]
fn should_allow_only_finite_internal_measured_typography_as_plain_ocr_payload() {
    use super::super::document::plain_ocr_page_can_yield_to_native;
    let mut document = InternalDocument::new("pdf");
    document.push_element(InternalElement::text(
        ElementKind::Paragraph,
        "Harbour committee minutes",
        0,
    ));
    assert!(plain_ocr_page_can_yield_to_native(
        &document,
        "Harbour committee minutes"
    ));
    document.elements[0].set_measured_font_size(13.0);
    assert!(plain_ocr_page_can_yield_to_native(
        &document,
        "Harbour committee minutes"
    ));
    document.elements[0]
        .attributes
        .as_mut()
        .unwrap()
        .insert("semantic-role".into(), "author".into());
    assert!(!plain_ocr_page_can_yield_to_native(
        &document,
        "Harbour committee minutes"
    ));
}

fn coverage_fixture() -> (String, String, super::super::document::PageLineBoxes) {
    let layer = super::MINUTES.join("\n");
    let read = super::MINUTES[..7].join("\n");
    let boxes = super::page_boxes(
        &super::MINUTES,
        &super::lines_at_rows(&read, &(0..7).collect::<Vec<_>>()),
    );
    (layer, read, boxes)
}

#[test]
fn should_certify_only_literal_owned_complete_row_inventories() {
    use super::super::document::native_page_covers_ocr;
    let (layer, read, boxes) = coverage_fixture();
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    assert!(native_page_covers_ocr(&layer, &read, &thresholds, Some(&boxes)));
    assert!(!native_page_covers_ocr(&layer, &read, &thresholds, None));
    let mut unowned = boxes.clone();
    unowned.ocr[3].bbox = super::row_box(30);
    assert!(!native_page_covers_ocr(&layer, &read, &thresholds, Some(&unowned)));
    let mut incomplete = boxes.clone();
    incomplete.layer.pop();
    assert!(!native_page_covers_ocr(&layer, &read, &thresholds, Some(&incomplete)));
    let mut unclaimed = boxes.clone();
    unclaimed.ocr.pop();
    assert!(!native_page_covers_ocr(&layer, &read, &thresholds, Some(&unclaimed)));
    let changed = read.replace("Total 100", "Total -100");
    let changed_boxes = super::page_boxes(
        &super::MINUTES,
        &super::lines_at_rows(&changed, &(0..7).collect::<Vec<_>>()),
    );
    assert!(!native_page_covers_ocr(
        &layer,
        &changed,
        &thresholds,
        Some(&changed_boxes)
    ));
}

#[test]
fn should_reject_ambiguous_literal_occurrences_even_with_distinct_geometry() {
    use super::super::document::native_page_covers_ocr;
    let rows = super::MINUTES[..7]
        .iter()
        .chain(super::MINUTES[..7].iter())
        .copied()
        .collect::<Vec<_>>();
    let layer = rows.join("\n");
    let read = super::MINUTES[..7].join("\n");
    let boxes = super::page_boxes(&rows, &super::lines_at_rows(&read, &(7..14).collect::<Vec<_>>()));
    assert!(!native_page_covers_ocr(
        &layer,
        &read,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(&boxes)
    ));
}

#[test]
fn should_reject_ambiguous_geometry_despite_complete_literal_sequence_coverage() {
    use super::super::document::native_page_covers_ocr;
    let mut rows = super::MINUTES.to_vec();
    rows.push(super::MINUTES[0]);
    let text = rows.join("\n");
    let mut boxes = super::page_boxes(&rows, &super::lines_at_rows(&text, &(0..9).collect::<Vec<_>>()));
    boxes.layer[8].bbox = super::row_box(0);
    assert!(!native_page_covers_ocr(
        &text,
        &text,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(&boxes)
    ));
}

#[test]
fn should_reject_count_preserving_final_text_edits_and_semantic_metadata() {
    use super::super::document::plain_ocr_page_can_yield_to_native;
    let mut document = InternalDocument::new("pdf");
    document.push_element(InternalElement::text(
        ElementKind::Paragraph,
        "Harbour committee minutes",
        0,
    ));
    assert!(plain_ocr_page_can_yield_to_native(
        &document,
        "Harbour committee minutes"
    ));
    document.elements[0].text = "Paid committee minutes".into();
    assert!(!plain_ocr_page_can_yield_to_native(
        &document,
        "Harbour committee minutes"
    ));
    document.elements[0].text = "Harbour committee minutes".into();
    document.metadata.title = Some("OCR-only title".into());
    assert!(!plain_ocr_page_can_yield_to_native(
        &document,
        "Harbour committee minutes"
    ));
}

#[test]
fn should_preserve_explicit_forced_ocr_and_element_requests() {
    use super::super::document::native_preservation_is_automatic;
    let mut config = crate::ExtractionConfig {
        ocr: Some(crate::OcrConfig {
            enabled: true,
            ..Default::default()
        }),
        ..Default::default()
    };
    assert!(native_preservation_is_automatic(&config, 8));
    config.ocr_mode = crate::OcrMode::Force;
    assert!(!native_preservation_is_automatic(&config, 8));
    config.ocr_mode = crate::OcrMode::Auto;
    config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![8] };
    assert!(!native_preservation_is_automatic(&config, 8));
    assert!(native_preservation_is_automatic(&config, 9));
    config.ocr_mode = crate::OcrMode::Auto;
    config.ocr.as_mut().unwrap().element_config = Some(Default::default());
    assert!(!native_preservation_is_automatic(&config, 8));
}

#[test]
fn should_reject_sparse_native_unmapped_markers_without_stripping_ocr_payload() {
    use super::super::document::{
        layer_lines_to_put_first, native_page_covers_ocr, plain_ocr_page_can_yield_to_native, text_with_layer_first,
    };
    let mut native_rows = super::MINUTES.to_vec();
    native_rows.push("\u{fffd}");
    let layer = native_rows.join("\n");
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    assert!(
        super::super::scoring::native_layer_is_clean(&layer, &thresholds),
        "sparse marker is below legacy garble thresholds"
    );
    let mut checked = 0;
    for marker_read in [false, true] {
        let mut read_rows = super::MINUTES[..7].to_vec();
        let mut positions = (0..7).collect::<Vec<_>>();
        if marker_read {
            read_rows.push("\u{fffd}");
            positions.push(8);
        }
        let read = read_rows.join("\n");
        let boxes = super::page_boxes(&native_rows, &super::lines_at_rows(&read, &positions));
        let mut document = InternalDocument::new("pdf");
        document.push_element(InternalElement::text(ElementKind::Paragraph, &read, 0));
        assert!(plain_ocr_page_can_yield_to_native(&document, &read));
        assert!(!native_page_covers_ocr(&layer, &read, &thresholds, Some(&boxes)));
        let first = layer_lines_to_put_first(
            &layer,
            &read,
            false,
            &thresholds,
            Some(&boxes),
            crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
        )
        .unwrap();
        let merged = text_with_layer_first(&read, &first);
        assert!(merged.ends_with(&read));
        if marker_read {
            assert!(merged.ends_with('\u{fffd}'));
        }
        checked += 1;
    }
    assert_eq!(checked, 2);
}

type LexicalCopyCase = (super::super::document::LayerFirst, InternalDocument);

fn lexical_copy_case(native: &str, read: &str) -> LexicalCopyCase {
    use super::super::document::layer_lines_to_put_first;
    let mut layer = super::MINUTES.to_vec();
    layer[3] = native;
    let mut ocr = layer.clone();
    ocr[3] = read;
    let text = ocr.join("\n");
    let boxes = super::page_boxes(&layer, &super::lines_at_rows(&text, &(0..8).collect::<Vec<_>>()));
    let first = layer_lines_to_put_first(
        &layer.join("\n"),
        &text,
        false,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(&boxes),
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .unwrap();
    let mut document = InternalDocument::new("pdf");
    for (index, line) in ocr.iter().enumerate() {
        let mut element = InternalElement::text(ElementKind::Paragraph, *line, 0);
        element.page = Some(1);
        let bbox = super::row_box(index);
        element.bbox = Some(crate::types::BoundingBox {
            x0: f64::from(bbox.left),
            y0: f64::from(bbox.top),
            x1: f64::from(bbox.right),
            y1: f64::from(bbox.bottom),
        });
        if index == 3 {
            element.annotations.push(TextAnnotation {
                start: 0,
                end: line.len() as u32,
                kind: AnnotationKind::Bold,
            });
            element.annotations.push(TextAnnotation {
                start: 0,
                end: line.len() as u32,
                kind: AnnotationKind::Link {
                    url: "https://example.invalid/status".into(),
                    title: None,
                },
            });
            element.anchor = Some("ocr-alternative".into());
        }
        document.push_element(element);
    }
    document.relationships.push(crate::types::internal::Relationship {
        source: 3,
        target: crate::types::internal::RelationshipTarget::Index(0),
        kind: crate::types::internal::RelationshipKind::InternalLink,
    });
    (first, document)
}

#[test]
fn should_not_claim_a_same_length_lexical_alternative_is_a_false_ocr_copy() {
    for (native, read) in [("Status pending", "Status approved"), ("Total 100", "Total paid")] {
        let (first, document) = lexical_copy_case(native, read);
        assert_eq!(first.lines, native);
        let text = document
            .elements
            .iter()
            .map(|e| e.text.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        assert_eq!(
            super::super::document::text_with_layer_first(&text, &first),
            format!("{native}\n\n{text}")
        );
    }
}

#[test]
fn should_keep_lexical_alternative_geometry_annotations_and_source_order() {
    for (native, read) in [("Status pending", "Status approved"), ("Total 100", "Total paid")] {
        let (first, mut document) = lexical_copy_case(native, read);
        let original = document.elements.clone();
        put_layer_first_in_document(&mut document, Some(1), &first);
        assert_eq!(document.elements[0].text, native);
        assert_eq!(document.relationships.len(), 1);
        assert_eq!(document.relationships[0].source, 4);
        assert!(matches!(
            document.relationships[0].target,
            crate::types::internal::RelationshipTarget::Index(1)
        ));
        assert_eq!(
            document.relationships[0].kind,
            crate::types::internal::RelationshipKind::InternalLink
        );
        assert_eq!(
            document.elements[1..],
            original,
            "retain {read:?} and all original payload"
        );
    }
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn type0_retention_counts_meaningful_literal_occurrences_and_requires_markers() {
    use super::super::document::native_survives_type0_ink_loss;
    let native = "budget budget budget design design archive reader source \u{FFFD}";
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    assert!(native_survives_type0_ink_loss(
        native,
        "budget budget budget budget budget",
        &thresholds
    ));
    assert!(!native_survives_type0_ink_loss(
        native,
        "budget design archive reader",
        &thresholds
    ));
    assert!(!native_survives_type0_ink_loss(
        native,
        "budget budget budget design design archive reader source",
        &thresholds
    ));
    assert!(!native_survives_type0_ink_loss(
        "budget budget budget design archive reader",
        "wrong",
        &thresholds
    ));
    assert!(!native_survives_type0_ink_loss(
        "\u{FFFD} \u{FFFD} \u{FFFD}",
        "wrong",
        &thresholds
    ));
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn type0_retention_keeps_broken_words_that_the_read_does_not_recover() {
    use super::super::document::native_survives_type0_ink_loss;
    let native = "The committee met on Tuesd\u{FFFD}y to review the pl\u{FFFD}n for the new libr\u{FFFD}ry. \
                  Members read the report about the budget and the parking.";
    let same_words = "The committee met on Tuesd y to review the pl n forthe new libr ry. \
                      Members read the report about the budget and the parking.";
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let survives = |read: &str| native_survives_type0_ink_loss(native, read, &thresholds);

    assert!(survives(same_words), "the read holds the same broken words");
    assert!(
        !survives(&same_words.replace("Tuesd y", "Tuesday")),
        "the read recovers a broken word"
    );
    assert!(
        !survives(&format!("{same_words} 4815")),
        "the read holds a number the layer lacks"
    );
    assert!(
        !survives(&format!("{same_words} parking")),
        "the read holds a word more often than the layer"
    );
    assert!(
        !survives(
            &same_words
                .replace("Tuesd y", "Tuesday")
                .replace("pl n", "plan")
                .replace("libr ry", "library")
        ),
        "the read recovers each of the broken words"
    );
    // Each pair is what the layer adds to its broken words and what OCR saw there.
    for (lost, seen) in [
        ("\u{FFFD}500", "500"),
        ("1\u{FFFD}5", "1.5"),
        ("price \u{FFFD} high", "price \u{20AC} high"),
    ] {
        assert!(
            !native_survives_type0_ink_loss(
                &format!("{native} {lost}"),
                &format!("{same_words} {seen}"),
                &thresholds
            ),
            "the read can hold the lost sign: {seen}"
        );
    }
    assert!(
        native_survives_type0_ink_loss(
            &format!("{native} price \u{FFFD} high"),
            &format!("{same_words} price high"),
            &thresholds
        ),
        "a lost glyph that OCR does not read either changes nothing"
    );
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn a_noisy_read_that_repairs_few_broken_words_does_not_replace_a_clean_type0_layer() {
    use super::super::document::{native_survives_noisy_type0_read, native_survives_type0_ink_loss};
    let native = "The committee met on Tuesd\u{FFFD}y to review the pl\u{FFFD}n for the new libr\u{FFFD}ry. \
                  Members read the report about the budget and the parking.";
    let noisy = "The committee met on Tuesd y to review the pl n for the new libr ry. \
                 Members read the report about the budget and the parking. . \"8 aos ld oo";
    let thresholds = crate::core::config::OcrQualityThresholds::default();

    assert!(!native_survives_type0_ink_loss(native, noisy, &thresholds));
    assert!(native_survives_noisy_type0_read(native, noisy, &thresholds));
    assert!(!native_survives_noisy_type0_read(
        native,
        &noisy.replace("Tuesd y", "Tuesday").replace("pl n", "plan"),
        &thresholds
    ));
    assert!(!native_survives_noisy_type0_read(
        &format!("{native} \u{FFFD}500"),
        noisy,
        &thresholds
    ));
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn a_noisy_read_that_repairs_lost_ligatures_is_not_judged_a_second_copy() {
    use super::super::document::native_survives_noisy_type0_read;
    let native = "The committee met in the of\u{FFFD}ce to review the \u{FFFD}nal plan for the new library. \
                  Members read the report about the budget and \u{FFFD}led it with the clerk.";
    let repaired = "The committee met in the office to review the final plan for the new library. \
                    Members read the report about the budget and filed it with the clerk. . \"8 aos ld oo";
    let thresholds = crate::core::config::OcrQualityThresholds::default();

    assert!(!native_survives_noisy_type0_read(native, repaired, &thresholds));
    assert!(native_survives_noisy_type0_read(
        native,
        &repaired.replace("office", "of ce").replace("filed", "led"),
        &thresholds
    ));
}

/// A readable page that lost six glyphs: the lost-glyph markers sit between its words.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn readable_page_with_lost_glyphs() -> String {
    let words = "the committee reviewed the annual budget and approved the design of the new archive reader \
                 for every branch library after the long public meeting about the shared reading room";
    let mut page = String::new();
    for (at, word) in words.split(' ').enumerate() {
        page.push_str(word);
        page.push(' ');
        if at % 3 == 0 && at < 18 {
            page.push('\u{FFFD}');
            page.push(' ');
        }
    }
    assert_eq!(page.matches('\u{FFFD}').count(), 6, "the fixture holds six markers");
    page
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn one_page(page: &str) -> Vec<crate::types::PageBoundary> {
    vec![crate::types::PageBoundary {
        byte_start: 0,
        byte_end: page.len(),
        page_number: 1,
    }]
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marked_page_still_routes_to_ocr_but_keeps_its_readable_layer() {
    use super::super::document::clean_native_page_layers;
    use super::super::scoring::evaluate_native_text_for_ocr;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let page = readable_page_with_lost_glyphs();
    assert!(
        evaluate_native_text_for_ocr(&page, Some(1), &thresholds).fallback,
        "control: the routing gate still counts the markers"
    );
    let layers = clean_native_page_layers(&page, &one_page(&page), None, &thresholds);
    assert!(layers.contains_key(&1), "the readable words of the page stay a layer");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn ocr_that_drops_the_readable_words_of_a_marked_page_is_not_accepted() {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let read: ahash::AHashMap<u32, String> = [(1, "two stray words only".to_string())].into_iter().collect();
    let page = readable_page_with_lost_glyphs();
    let accepted = accepted_ocr_page_replacements(&page, &one_page(&page), &read, &thresholds, |_| true);
    assert!(accepted.is_empty(), "OCR keeps under half of the readable words");
    let all_lost = "\u{FFFD} ".repeat(20);
    let accepted = accepted_ocr_page_replacements(&all_lost, &one_page(&all_lost), &read, &thresholds, |_| true);
    assert!(
        accepted.contains_key(&1),
        "control: a page with no readable word keeps no protection"
    );
}

const ROW_WORDS: [&str; 20] = [
    "committee",
    "budget",
    "archive",
    "library",
    "reader",
    "harbour",
    "treasurer",
    "notice",
    "pier",
    "repairs",
    "minutes",
    "hours",
    "spring",
    "public",
    "design",
    "branch",
    "reading",
    "room",
    "annual",
    "meeting",
];

/// Forty distinct readable rows. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn forty_rows() -> Vec<String> {
    (0..40)
        .map(|n| {
            format!(
                "section {n} the {} {} approved the {} {} after the {}",
                ROW_WORDS[n % 20],
                ROW_WORDS[(n * 7 + 3) % 20],
                ROW_WORDS[(n * 3 + 1) % 20],
                ROW_WORDS[(n * 11 + 5) % 20],
                ROW_WORDS[(n * 13 + 2) % 20],
            )
        })
        .collect()
}

/// The ways a page loses glyphs, each on every fourth row: the native rows with markers, and the
/// rows as OCR reads them whole. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn marked_cases() -> Vec<(&'static str, Vec<String>, Vec<String>)> {
    type Loss = fn(usize, &str) -> (String, String);
    let cases: [(&str, Loss); 5] = [
        ("between, OCR reads no glyph", |_, row| {
            (row.replacen(" approved", " \u{FFFD} approved", 1), row.to_string())
        }),
        ("between, OCR reads the glyph", |_, row| {
            (
                row.replacen(" approved", " \u{FFFD} approved", 1),
                row.replacen(" approved", " - approved", 1),
            )
        }),
        ("inside a word", |_, row| {
            (row.replacen("approved", "appr\u{FFFD}ved", 1), row.to_string())
        }),
        ("inside a number", |n, row| {
            let from = format!("section {n} ");
            (
                row.replacen(&from, &format!("section {n}\u{FFFD}5 "), 1),
                row.replacen(&from, &format!("section {n}35 "), 1),
            )
        }),
        ("a whole word", |_, row| {
            // Ten marked rows out of forty need more than eight markers each to pass the 5% share. ~keep
            (row.replacen("approved", &"\u{FFFD}".repeat(16), 1), row.to_string())
        }),
    ];
    cases
        .into_iter()
        .map(|(name, loss)| {
            let (native, read) = forty_rows()
                .iter()
                .enumerate()
                .map(|(n, row)| {
                    if n % 4 == 0 {
                        loss(n, row)
                    } else {
                        (row.clone(), row.clone())
                    }
                })
                .unzip();
            (name, native, read)
        })
        .collect()
}

/// The stored layer of a one-page native text, which keeps its markers. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn stored_layer(native: &str) -> String {
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let layers = super::super::document::clean_native_page_layers(native, &one_page(native), None, &thresholds);
    let layer = layers
        .get(&1)
        .expect("the readable words of the marked page stay a layer")
        .clone();
    assert_eq!(layer, native.trim(), "a stored layer keeps its markers");
    layer
}

/// The page the caller gets after the rows the layer owns are put first: the production steps of
/// the mixed route, from the native text of the page to the merged text. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn merged_page(native: &str, read: &str, boxes: Option<&super::super::document::PageLineBoxes>) -> String {
    use super::super::document::{layer_lines_to_put_first, text_with_layer_first};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    layer_lines_to_put_first(
        &stored_layer(native),
        read,
        false,
        &thresholds,
        boxes,
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .map_or_else(|| read.to_string(), |first| text_with_layer_first(read, &first))
}

/// The line boxes of a page whose native rows and OCR rows lie on the same baselines. Each native
/// row with a marker comes as two segments that break before its first marker, as a text layer
/// can give it. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn row_boxes(native: &[String], read: &[String]) -> super::super::document::PageLineBoxes {
    let read: Vec<(String, usize)> = read.iter().map(|row| (row.clone(), 1)).collect();
    spanning_row_boxes(native, &read)
}

/// As `row_boxes`, with each OCR row given as its text and the number of native rows its box
/// spans, from the row after the one before it. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn spanning_row_boxes(native: &[String], read: &[(String, usize)]) -> super::super::document::PageLineBoxes {
    use crate::pdf::hierarchy::SegmentData;
    use crate::pdf::structure::types::{PdfLine, PdfParagraph};
    let tall_segment = |text: &str, row: usize, x: f32, width: f32, rows: usize| SegmentData {
        vertical_writing: false,
        text: text.to_string(),
        x,
        y: row as f32 * 12.0,
        width,
        height: rows as f32 * 12.0 - 2.0,
        font_size: 10.0,
        is_bold: false,
        is_italic: false,
        is_monospace: false,
        baseline_y: row as f32 * 12.0,
        rotation_degrees: 0.0,
        assigned_role: None,
        ocr_heading_spans: None,
        heading_text: None,
        ink_extent: None,
        text_style: None,
        inferred_space_offsets: Vec::new(),
    };
    let segment = |text: &str, row: usize, x: f32, width: f32| tall_segment(text, row, x, width, 1);
    let native: Vec<SegmentData> = native
        .iter()
        .enumerate()
        .flat_map(|(row, text)| match text.find(is_lost_glyph) {
            Some(at) if at > 0 => vec![
                segment(&text[..at], row, 0.0, 250.0),
                segment(&text[at..], row, 250.0, 250.0),
            ],
            _ => vec![segment(text, row, 0.0, 500.0)],
        })
        .collect();
    let mut next_row = 0;
    let lines = read
        .iter()
        .map(|(text, rows)| {
            let row = next_row;
            next_row += rows;
            (text, row, *rows)
        })
        .map(|(text, row, rows)| PdfLine {
            segments: vec![tall_segment(text, row, 0.0, 500.0, rows)],
            native_scripts: Vec::new(),
            baseline_y: Some(row as f32 * 12.0),
            dominant_font_size: 10.0,
            is_bold: false,
            is_monospace: false,
            end: Default::default(),
        })
        .collect();
    let paragraph = PdfParagraph {
        text: String::new(),
        lines,
        dominant_font_size: 10.0,
        heading_level: None,
        is_bold: false,
        is_list_item: false,
        is_code_block: false,
        is_formula: false,
        is_page_furniture: false,
        layout_class: None,
        layout_region_path: None,
        ocr_source_spans: Vec::new(),
        caption_for: None,
        block_bbox: None,
        word_count: 0,
    };
    let boxes =
        super::super::document::page_line_boxes(&native, &[paragraph], (1.0, 1.0)).expect("both sides have rows");
    assert!(
        boxes.layer.iter().all(|row| !row.key.contains(is_lost_glyph)),
        "a native box is keyed on its readable text"
    );
    boxes
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn marked_rows_that_ocr_read_whole_are_not_printed_twice() {
    for (name, native, read) in marked_cases() {
        assert_eq!(
            native.iter().filter(|row| row.contains('\u{FFFD}')).count(),
            10,
            "{name}"
        );
        let read = read.join("\n");
        assert_eq!(merged_page(&native.join("\n"), &read, None), read, "{name}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn marked_rows_that_ocr_read_whole_are_not_printed_twice_with_row_geometry() {
    for (name, native, read) in marked_cases() {
        let boxes = row_boxes(&native, &read);
        let read = read.join("\n");
        assert_eq!(merged_page(&native.join("\n"), &read, Some(&boxes)), read, "{name}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marked_row_is_judged_at_its_own_ocr_row_not_at_a_row_elsewhere() {
    let mut native = forty_rows();
    native[3] = "total 1\u{FFFD}0 for the year".to_string();
    native[9] = "total 100 for the year".to_string();
    let mut read = native.clone();
    read[3] = "total 1oo for the year".to_string();
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    assert_eq!(
        merged_page(&native.join("\n"), &read, Some(&boxes)),
        format!("total 1 0 for the year\n\n{read}"),
        "the OCR row at the marked row misreads it, so the row is put first"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn bullet_rows_ocr_read_with_another_marker_are_not_put_first() {
    let topics = [
        "• Database speed and growth",
        "• Advanced query training",
        "• Business reports and charts",
        "• Web forms for clerks",
        "• Printing without delays",
        "• Moving old programs",
        "• Data models and design",
        "• Very large archives",
        "• Partner education",
        "• Backup and recovery",
    ];
    let read = [
        "Database speed and growth",
        "e Advanced query training",
        "¢ Business reports and charts",
        "¢ Web forms for clerks",
        "¢ Printing without delays",
        "¢ Moving old programs",
        "« Data models and design",
        "¢ Very large archives",
        "e Partner education",
        "* Backup and recovery",
    ];
    let native: Vec<String> = topics.iter().map(|row| row.to_string()).collect();
    let read_rows: Vec<String> = read.iter().map(|row| row.to_string()).collect();
    let boxes = row_boxes(&native, &read_rows);
    let read_text = read_rows.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read_text, boxes),
            read_text,
            "a misread bullet keeps the OCR row in its place instead of restoring the native row"
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn rows_with_a_repeated_letter_bullet_and_another_marker_keep_the_ocr_row() {
    let topics = [
        "r Database performance and scalability",
        "r Advanced SQL knowledge",
        "r Business intelligence and analytics",
        "r DB2 Web Query",
    ];
    let read = [
        "¢ Database performance and scalability",
        "e Advanced SQL knowledge",
        "e Business intelligence and analytics",
        "¢ DB2 Web Query",
    ];
    let native: Vec<String> = topics.iter().map(|row| row.to_string()).collect();
    let read_rows: Vec<String> = read.iter().map(|row| row.to_string()).collect();
    let boxes = row_boxes(&native, &read_rows);
    let read_text = read_rows.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read_text, boxes),
            read_text,
            "a repeated single-character bullet is a marker, not missing content"
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_misread_prose_row_does_not_let_a_bullet_claim_the_same_ocr_row() {
    let bullet = "• Comprehensive annual planning committee report was published";
    let prose = "A comprehensive annual planning committee report was published.";
    let read = "A comprehensive annual planning committee report was published";
    let boxes = super::super::document::PageLineBoxes {
        layer: Vec::new(),
        ocr: vec![super::super::document::LineAt::new(
            read,
            super::super::document::LineBox {
                left: 0.0,
                top: 0.0,
                right: 500.0,
                bottom: 10.0,
            },
        )],
    };
    for (first, second) in [(bullet, prose), (prose, bullet)] {
        let layer = format!("{first}\n{second}");
        let merged = merged_page(&layer, read, Some(&boxes));
        assert_eq!(
            merged.to_lowercase().matches("comprehensive annual planning").count(),
            2,
            "{merged}"
        );
        assert!(merged.contains(bullet), "{merged}");
        assert!(merged.contains(prose), "{merged}");
        assert_eq!(merged.lines().filter(|line| !line.is_empty()).count(), 2, "{merged}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_value_sign_before_a_number_is_not_a_list_marker() {
    let layer = "≤ 100 units of stock remain in the warehouse today";
    let read = "100 units of stock remain in the warehouse today";
    assert_eq!(
        merged_page(layer, read, None),
        layer,
        "the sign before a number is content, so the native row comes back"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_unplaced_marker_row_takes_the_ocr_row_that_holds_it_after_the_marker() {
    let topics = [
        "• Database speed and growth",
        "• Advanced query training",
        "• Business reports and charts",
        "• Web forms for clerks",
        "• Printing without delays",
        "• Moving old programs",
        "• Data models and design",
        "• Very large archives",
        "• Partner education",
        "• Backup and recovery",
    ];
    let read = [
        "Database speed and growth",
        "e Advanced query training",
        "¢ Business reports and charts",
        "¢ Web forms for clerks",
        "¢ Printing without delays",
        "¢ Moving old programs",
        "« Data models and design",
        "¢ Very large archives",
        "e Partner education",
        "* Backup and recovery",
    ];
    let native: Vec<String> = topics.iter().map(|row| row.to_string()).collect();
    let read_rows: Vec<String> = read.iter().map(|row| row.to_string()).collect();
    let mut segments = native.clone();
    segments[3] = format!("{} and more", segments[3]);
    let boxes = row_boxes(&segments, &read_rows);
    let read_text = read_rows.join("\n");
    assert_eq!(
        merged_page(&native.join("\n"), &read_text, Some(&boxes)),
        read_text,
        "an unplaced marker row is covered by the OCR row after its marker"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_claimed_ocr_row_is_released_before_a_misread_is_chosen() {
    let base = forty_rows();
    let row = base[3].clone();
    let cases = [
        (
            "whole row",
            format!("{row} 12 cm3"),
            format!("{row} 12 cm3"),
            format!("{row} 12 cm3 extra"),
        ),
        ("marker row", format!("• {row}"), row.clone(), format!("• {row} extra")),
    ];
    for (name, a, read_a, b) in cases {
        let mut native = base.clone();
        native[3] = a;
        native[4] = b.clone();
        let mut read = base.clone();
        read[3] = read_a;
        read[4] = "worker four inspected the valve carefully and logged the reading".to_string();
        let mut segments = native.clone();
        segments[3] = format!("{} and more", segments[3]);
        segments[4] = format!("{} and more", segments[4]);
        let boxes = row_boxes(&segments, &read);
        let read_text = read.join("\n");
        assert_eq!(
            merged_page(&native.join("\n"), &read_text, Some(&boxes)),
            format!("{b}\n\n{read_text}"),
            "{name}: a row that claimed its OCR row keeps it out of the misread pool"
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marker_row_does_not_take_a_longer_prose_row_with_its_first_word() {
    let filler = "The archive keeps the records in order.\n".repeat(8);
    let layer = format!("• Backup\n{filler}Backup runs daily");
    let read = format!("{filler}Backup runs daily with logging");
    let merged = merged_page(&layer, &read, None);
    assert!(merged.contains("• Backup"), "{merged}");
    assert!(merged.contains("Backup runs daily with logging"), "{merged}");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn repeated_uppercase_i_is_not_a_bullet_marker() {
    let layer = "I approve the annual budget\nI support the library plans\nI recommend the revised schedule";
    let read = "I approve the annual budget\nI support the library plans\nrecommend the revised schedule";
    let merged = merged_page(layer, read, None);
    assert!(merged.contains("I recommend the revised schedule"), "{merged}");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_minus_sign_before_a_number_is_content_not_a_list_marker() {
    let prose = "The harbour team checks the valves before the granite meeting in spring. ".repeat(4);
    let layer = format!("{prose}\n- 12.50\n- 18.75\n- 40.00");
    let read = format!("{prose}\n12.50\n18.75\n40.00");
    let merged = merged_page(&layer, &read, None);
    for row in ["- 12.50", "- 18.75", "- 40.00"] {
        assert!(merged.contains(row), "{row} in {merged}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn repeated_lowercase_letters_before_capitalized_words_are_content_not_markers() {
    let layer = "Notes\nx Invoice received\nx Goods inspected\nx Payment approved";
    let read = "Notes\nInvoice received\nGoods inspected\nPayment approved";
    let merged = merged_page(layer, read, None);
    for row in ["x Invoice received", "x Goods inspected", "x Payment approved"] {
        assert!(merged.contains(row), "{row} in {merged}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn repeated_uppercase_letters_before_names_are_content_not_markers() {
    let layer = "Names\nI Smith\nI Jones\nI Brown\nA Smith\nA Jones\nA Brown";
    let read = "Names\n| Smith\n| Jones\n| Brown\n/ Smith\n/ Jones\n/ Brown";
    let merged = merged_page(layer, read, None);
    for row in ["I Smith", "I Jones", "I Brown", "A Smith", "A Jones", "A Brown"] {
        assert!(merged.contains(row), "{row} in {merged}");
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_row_without_a_native_box_of_its_text_comes_from_the_ocr_row_that_holds_it_whole() {
    let native = forty_rows();
    let mut segments = native.clone();
    segments[3] = format!("{} and more", segments[3]);
    let boxes = row_boxes(&segments, &native);
    let read = native.join("\n");
    assert_eq!(merged_page(&read, &read, Some(&boxes)), read);
    let mut misread = native.clone();
    misread[3] = misread[3].replacen(" the ", " then ", 1);
    let boxes = row_boxes(&segments, &misread);
    let misread = misread.join("\n");
    assert_eq!(
        merged_page(&read, &misread, Some(&boxes)),
        format!("{}\n\n{misread}", native[3]),
        "a row that no OCR row holds whole is put first; the OCR row read a word the native lacks, so it stays"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_unplaced_native_row_takes_the_ocr_row_that_misreads_it() {
    let (native, read) = measure_rows();
    let mut segments = native.clone();
    segments[3] = format!("{} and more", segments[3]);
    let boxes = row_boxes(&segments, &read);
    let mut kept = read.clone();
    kept.remove(3);
    assert_eq!(
        merged_page(&native.join("\n"), &read.join("\n"), Some(&boxes)),
        format!("{}\n\n{}", native[3], kept.join("\n")),
        "a row without a native box is put first, and the OCR row that misreads it is not printed"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn native_rows_that_ocr_reads_as_one_line_are_not_put_first() {
    let native = forty_rows();
    let mut read: Vec<(String, usize)> = native.iter().map(|row| (row.clone(), 1)).collect();
    let joined = format!("{} {}", native[5], native[6]);
    read.splice(5..7, [(joined, 2)]);
    let boxes = spanning_row_boxes(&native, &read);
    let read: Vec<String> = read.into_iter().map(|(row, _)| row).collect();
    let read = read.join("\n");
    assert_eq!(merged_page(&native.join("\n"), &read, Some(&boxes)), read);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_covers_each_equal_native_row_once() {
    let mut native = forty_rows();
    native[20] = native[2].clone();
    let mut segments = native.clone();
    segments[20] = format!("{} and more", segments[20]);
    let mut read = native.clone();
    read.remove(20);
    let mut spans: Vec<(String, usize)> = read.iter().map(|row| (row.clone(), 1)).collect();
    spans[19].1 = 2;
    let boxes = spanning_row_boxes(&segments, &spans);
    let read = read.join("\n");
    assert_eq!(
        merged_page(&native.join("\n"), &read, Some(&boxes)),
        format!("{}\n\n{read}", native[2]),
        "the second equal row finds the words of the first taken"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marked_row_that_ocr_reads_with_another_word_is_put_first() {
    for (name, native, read) in marked_cases() {
        let mut read = read;
        read[8] = read[8].replacen(" the ", " then ", 1);
        let boxes = row_boxes(&native, &read);
        let read = read.join("\n");
        for boxes in [None, Some(&boxes)] {
            let merged = merged_page(&native.join("\n"), &read, boxes);
            assert!(merged.ends_with(&format!("\n\n{read}")), "{name}: {merged}");
            assert_eq!(
                merged.lines().count(),
                42,
                "row 8 is put first once, the OCR row stays: {name}: {merged}"
            );
            assert!(!merged.contains('\u{FFFD}'), "{name}: {merged}");
        }
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marked_row_the_ocr_read_lacks_is_put_first_once_and_counts_only_its_own_markers() {
    use super::super::document::layer_lines_to_put_first;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (_, native, read) = marked_cases().swap_remove(2);
    let mut read = read;
    read.remove(4);
    let read = read.join("\n");
    let layer = stored_layer(&native.join("\n"));
    let first = layer_lines_to_put_first(
        &layer,
        &read,
        false,
        &thresholds,
        None,
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .expect("row 4 is missing");
    assert_eq!(first.lines, forty_rows()[4].replacen("approved", "appr ved", 1));
    assert_eq!(
        first.lost_glyphs, 1,
        "the nine marked rows that OCR read are not counted"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_row_of_markers_alone_is_not_put_first() {
    use super::super::document::layer_lines_to_put_first;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let clean = forty_rows();
    let native = format!("{}\n\u{FFFD}\u{FFFD}", clean.join("\n"));
    let read = clean[..39].join("\n");
    let first = layer_lines_to_put_first(
        &stored_layer(&native),
        &read,
        false,
        &thresholds,
        None,
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .expect("row 39 is missing");
    assert_eq!(first.lines, clean[39]);
    assert_eq!(first.lost_glyphs, 0);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_equal_row_takes_its_ocr_row_before_a_marked_row_does() {
    use super::super::document::layer_lines_to_put_first;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let clean = forty_rows();
    let marked = clean[0].replacen("approved", "appr\u{FFFD}ved", 1);
    let native = format!("{marked}\n{}", clean.join("\n"));
    let read = clean.join("\n");
    let first = layer_lines_to_put_first(
        &stored_layer(&native),
        &read,
        false,
        &thresholds,
        None,
        crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
    )
    .expect("one of the two rows 0 is missing");
    assert_eq!(first.lines, clean[0].replacen("approved", "appr ved", 1));
}

/// The ways geometry can hold two native rows that one OCR row reads: none (the text check), both
/// rows with their own box under the one OCR row that spans them (placed), and both rows without a
/// native box of their text (unplaced). The OCR read is the forty clean rows. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn one_ocr_row_under_two_native_rows(
    native: &[String],
) -> Vec<(&'static str, Option<super::super::document::PageLineBoxes>)> {
    let read = forty_rows();
    let mut spans: Vec<(String, usize)> = read.iter().map(|row| (row.clone(), 1)).collect();
    spans[0].1 = 2;
    let mut unplaced = native.to_vec();
    for row in &mut unplaced[..2] {
        row.push_str(" and more");
    }
    vec![
        ("no geometry", None),
        ("placed", Some(spanning_row_boxes(native, &spans))),
        ("unplaced", Some(spanning_row_boxes(&unplaced, &spans))),
    ]
}

/// Review point 3 of #2637: a marked row consumes the OCR row it matches, with row geometry as
/// without it, and an equal row takes its OCR row before a marked row does. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_equal_row_takes_its_ocr_row_before_a_marked_row_does_with_row_geometry() {
    let clean = forty_rows();
    let marked = clean[0].replacen("approved", "appr\u{FFFD}ved", 1);
    let native: Vec<String> = std::iter::once(marked).chain(clean.iter().cloned()).collect();
    let read = clean.join("\n");
    let expected = format!("{}\n\n{read}", clean[0].replacen("approved", "appr ved", 1));
    let failures: Vec<String> = one_ocr_row_under_two_native_rows(&native)
        .into_iter()
        .map(|(name, boxes)| (name, merged_page(&native.join("\n"), &read, boxes.as_ref())))
        .filter(|(_, merged)| *merged != expected)
        .map(|(name, merged)| format!("{name}: the marked row is put first once: {merged:?}"))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Review point 3 of #2637: two native copies of a marked row and one OCR row that reads it: the
/// OCR row covers one copy, and the other copy is put first. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn two_marked_copies_of_a_row_that_ocr_reads_once_put_one_copy_first() {
    let clean = forty_rows();
    let marked = clean[0].replacen("approved", "appr\u{FFFD}ved", 1);
    let native: Vec<String> = [marked.clone(), marked]
        .into_iter()
        .chain(clean[1..].iter().cloned())
        .collect();
    let read = clean.join("\n");
    let expected = format!("{}\n\n{read}", clean[0].replacen("approved", "appr ved", 1));
    let failures: Vec<String> = one_ocr_row_under_two_native_rows(&native)
        .into_iter()
        .map(|(name, boxes)| (name, merged_page(&native.join("\n"), &read, boxes.as_ref())))
        .filter(|(_, merged)| *merged != expected)
        .map(|(name, merged)| format!("{name}: one copy is put first: {merged:?}"))
        .collect();
    assert!(failures.is_empty(), "{failures:#?}");
}

/// Two native copies of one marked row and one OCR occurrence of it: the occurrence covers one
/// copy, so the other is put first, once, with and without row geometry. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn one_ocr_occurrence_covers_one_of_two_marked_copies() {
    use super::super::document::layer_lines_to_put_first;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let clean = forty_rows();
    let marked = clean[0].replacen("approved", "appr\u{FFFD}ved", 1);
    let mut native = vec![marked.clone(), marked];
    native.extend(clean[2..].iter().cloned());
    let mut read: Vec<(String, usize)> = vec![(clean[0].clone(), 2)];
    read.extend(clean[2..].iter().map(|row| (row.clone(), 1)));
    let boxes = spanning_row_boxes(&native, &read);
    let read_text = read.iter().map(|(row, _)| row.as_str()).collect::<Vec<_>>().join("\n");
    for boxes in [None, Some(&boxes)] {
        let first = layer_lines_to_put_first(
            &stored_layer(&native.join("\n")),
            &read_text,
            false,
            &thresholds,
            boxes,
            crate::extractors::pdf::ocr::document::PlainOcrRows::every(),
        )
        .expect("the second copy has no OCR occurrence");
        assert_eq!(
            first.lines,
            clean[0].replacen("approved", "appr ved", 1),
            "geometry: {}",
            boxes.is_some()
        );
        assert_eq!(first.lost_glyphs, 1);
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marker_inside_a_word_does_not_fuse_the_word_the_ocr_confirms() {
    use super::super::document::ocr_confirms_layer;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let split = "caf\u{FFFD}e ba\u{FFFD}nk li\u{FFFD}brary pa\u{FFFD}rk sc\u{FFFD}hool ma\u{FFFD}rket";
    let between = "caf \u{FFFD} e ba \u{FFFD} nk li \u{FFFD} brary pa \u{FFFD} rk sc \u{FFFD} hool ma \u{FFFD} rket";
    let whole = "cafe bank library park school market";
    assert!(
        !ocr_confirms_layer(split, whole, &thresholds),
        "caf<m>e is not the word cafe"
    );
    assert!(
        !ocr_confirms_layer(between, whole, &thresholds),
        "a marker between letters is a hole too"
    );
    let numbers = "1\u{FFFD}2 3\u{FFFD}4 5\u{FFFD}6 7\u{FFFD}8";
    assert!(
        !ocr_confirms_layer(numbers, "12 34 56 78", &thresholds),
        "1<m>2 is not the number 12"
    );
    let control = "the \u{FFFD} committee reviewed the \u{FFFD} annual budget and approved the \u{FFFD} design of the \
                   \u{FFFD} new archive reader for every \u{FFFD} branch library";
    let read = "the committee reviewed the annual budget and approved the design of the new archive reader for every \
                branch library";
    assert!(
        ocr_confirms_layer(control, read, &thresholds),
        "control: markers between words confirm"
    );
}

/// A page whose first twenty rows read and whose other half is lost glyphs, one for each letter or
/// digit of the readable half: the rows, the native text and its readable half. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn half_lost_page() -> (Vec<String>, String, String) {
    let clean = forty_rows();
    let readable = clean[..20].join("\n");
    let lost: String = "\u{FFFD}".repeat(readable.chars().filter(|c| c.is_alphanumeric()).count());
    let native = format!("{readable}\n{lost}");
    (clean, native, readable)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn half_a_page_lost_to_markers_is_judged_against_the_whole_page() {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (clean, native, readable) = half_lost_page();
    // The read holds 80% of the readable half: over the ratio against the layer, under it against
    // the whole page. ~keep
    let alnum = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
    let layer_alnum = alnum(&readable);
    let rows = (1..=20)
        .find(|&rows| alnum(&clean[..rows].join("\n")) * 10 >= layer_alnum * 8)
        .expect("twenty rows hold the layer");
    let ocr_reads_forty_percent = clean[..rows].join("\n");
    let read_alnum = alnum(&ocr_reads_forty_percent);
    assert!(
        read_alnum * 2 >= layer_alnum && read_alnum < layer_alnum,
        "fixture: the read holds over half of the layer and under half of the page"
    );
    let accepted = accepted_ocr_page_replacements(
        &native,
        &one_page(&native),
        &[(1, ocr_reads_forty_percent.clone())].into_iter().collect(),
        &thresholds,
        |_| true,
    );
    assert!(
        accepted.is_empty(),
        "40% of the real page is not a replacement for 50% of it"
    );
    let ocr_reads_all = clean[..20].join("\n");
    let accepted = accepted_ocr_page_replacements(
        &native,
        &one_page(&native),
        &[(1, ocr_reads_all)].into_iter().collect(),
        &thresholds,
        |_| true,
    );
    assert!(
        accepted.contains_key(&1),
        "control: OCR that reads the readable half is accepted"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn ocr_that_reads_sixty_percent_of_a_half_lost_page_is_accepted() {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (clean, native, readable) = half_lost_page();
    let alnum = |text: &str| text.chars().filter(|c| c.is_alphanumeric()).count();
    let page_alnum = alnum(&readable) * 2;
    let rows = (1..=40)
        .find(|&rows| alnum(&clean[..rows].join("\n")) * 10 >= page_alnum * 6)
        .expect("forty rows hold the page");
    let read = clean[..rows].join("\n");
    let share = alnum(&read) as f64 / page_alnum as f64;
    assert!(
        (0.6..0.65).contains(&share),
        "fixture: the read holds 60% of the page, well over the 0.5 line, not on it: {share}"
    );
    let accepted = accepted_ocr_page_replacements(
        &native,
        &one_page(&native),
        &[(1, read)].into_iter().collect(),
        &thresholds,
        |_| true,
    );
    assert!(
        accepted.contains_key(&1),
        "OCR that reads 60% of the real page replaces a layer that holds 50% of it"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn only_the_marked_page_of_a_document_keeps_its_native_text() {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let clean = forty_rows();
    let (_, marked, _) = marked_cases().swap_remove(0);
    let page_one = format!("{}\n", marked[..20].join("\n"));
    let page_two = format!("{}\n", clean[20..].join("\n"));
    let native = format!("{page_one}{page_two}");
    let boundaries = vec![
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: page_one.len(),
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: page_one.len(),
            byte_end: native.len(),
            page_number: 2,
        },
    ];
    let stray = "two stray words only".to_string();
    let read = [(1, stray.clone()), (2, stray)].into_iter().collect();
    let accepted = accepted_ocr_page_replacements(&native, &boundaries, &read, &thresholds, |_| true);
    assert!(
        accepted.is_empty(),
        "both pages are readable, so OCR that keeps a few words replaces neither"
    );
    let page_two_lost = "\u{FFFD} ".repeat(60);
    let native = format!("{page_one}{page_two_lost}");
    let boundaries = vec![
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: page_one.len(),
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: page_one.len(),
            byte_end: native.len(),
            page_number: 2,
        },
    ];
    let accepted = accepted_ocr_page_replacements(&native, &boundaries, &read, &thresholds, |_| true);
    assert_eq!(
        accepted.keys().copied().collect::<Vec<_>>(),
        vec![2],
        "only the page with nothing readable is replaced"
    );
}

/// Forty rows whose row 3 ends in a measure, and the same rows as OCR reads them: the measure's
/// digit as a quote. The OCR row keeps every word of the native row. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn measure_rows() -> (Vec<String>, Vec<String>) {
    let mut native = forty_rows();
    native[3] = format!("{} 12 cm3", native[3]);
    let mut read = native.clone();
    read[3] = format!("{} 12 cm\u{2019}", forty_rows()[3]);
    (native, read)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_that_misreads_a_native_row_put_first_is_not_printed() {
    let (native, read) = measure_rows();
    let boxes = row_boxes(&native, &read);
    let mut kept = read.clone();
    kept.remove(3);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read, boxes),
            format!("{}\n\n{}", native[3], kept.join("\n")),
            "geometry {}",
            boxes.is_some()
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_with_a_word_the_native_row_lacks_stays_beside_it() {
    let (native, mut read) = measure_rows();
    read[3] = format!("{} paid", read[3]);
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read, boxes),
            format!("{}\n\n{read}", native[3]),
            "geometry {}",
            boxes.is_some()
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_with_a_number_the_native_row_lacks_stays_beside_it() {
    let native = forty_rows();
    let mut read = native.clone();
    read[3] = read[3].replacen("section 3 ", "section 35 ", 1);
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read, boxes),
            format!("{}\n\n{read}", native[3]),
            "geometry {}",
            boxes.is_some()
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_that_drops_the_sign_of_a_number_stays_beside_it() {
    let mut native = forty_rows();
    native[3] = format!("{} total -100", native[3]);
    let mut read = native.clone();
    read[3] = format!("{} total 100", forty_rows()[3]);
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read, boxes),
            format!("{}\n\n{read}", native[3]),
            "geometry {}",
            boxes.is_some()
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_too_unlike_the_native_row_stays_beside_it() {
    let native = forty_rows();
    let mut read = native.clone();
    read[3] = read[3].replacen(" after the ", " ", 1);
    assert!(native[3].contains(" after the "), "row 3 loses two words");
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read, boxes),
            format!("{}\n\n{read}", native[3]),
            "geometry {}",
            boxes.is_some()
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_that_misreads_a_native_row_inside_a_heading_stays_beside_it() {
    use super::super::document::{PlainOcrRows, layer_lines_to_put_first, text_with_layer_first};
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (native, read) = measure_rows();
    let boxes = row_boxes(&native, &read);
    let mut doc = InternalDocument::new("pdf");
    for (index, row) in read.iter().enumerate() {
        let kind = if index == 3 {
            ElementKind::Heading { level: 2 }
        } else {
            ElementKind::Paragraph
        };
        let mut element = InternalElement::text(kind, row.as_str(), 0);
        element.page = Some(1);
        doc.push_element(element);
    }
    let read = read.join("\n");
    let layer = stored_layer(&native.join("\n"));
    for boxes in [None, Some(&boxes)] {
        let plain_rows = PlainOcrRows::of_page(Some(&doc), Some(1));
        let first =
            layer_lines_to_put_first(&layer, &read, false, &thresholds, boxes, plain_rows).expect("row 3 is put first");
        assert_eq!(first.lines, native[3]);
        assert!(
            first.misread_ocr_rows.is_empty(),
            "the misread row is a heading, which no native row replaces"
        );
        assert_eq!(text_with_layer_first(&read, &first), format!("{}\n\n{read}", native[3]));
    }
}

/// The misread OCR row is a plain paragraph of a page that also holds a table: the row leaves
/// by the element that holds it, not by the payload of the page. The whole-document run route,
/// without a noise verdict, so the OCR text has to confirm the layer first. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn should_print_a_row_once_when_its_ocr_misread_is_a_paragraph_on_a_page_with_a_table() {
    use super::super::document::{PageLayers, put_layers_first_in_run};
    use crate::core::config::ExtractionConfig;
    use crate::types::internal::{ElementKind, InternalDocument, InternalElement};
    let (native, read) = measure_rows();
    let table_row = "| Budget | 12 | 45 |";
    let mut doc = InternalDocument::new("pdf");
    for row in &read {
        let mut element = InternalElement::text(ElementKind::Paragraph, row.as_str(), 0);
        element.page = Some(1);
        doc.push_element(element);
    }
    let mut table = InternalElement::text(ElementKind::Table { table_index: 0 }, table_row, 0);
    table.page = Some(1);
    doc.push_element(table);
    let layers = ahash::AHashMap::from([(1, stored_layer(&native.join("\n")))]);
    let mut page_texts = vec![format!("{}\n{table_row}", read.join("\n"))];
    let mut text = page_texts[0].clone();
    put_layers_first_in_run(
        &mut text,
        &mut page_texts,
        Some(&mut doc),
        PageLayers {
            lines: &layers,
            boxes: &ahash::AHashMap::default(),
            band_kept: &[],
        },
        &[],
        0,
        &ExtractionConfig::default(),
    );
    let mut kept = read.clone();
    kept.remove(3);
    assert_eq!(
        text,
        format!("{}\n\n{}\n{table_row}", native[3], kept.join("\n")),
        "the row prints once, as the native read it; the table row stays"
    );
    assert_eq!(page_texts[0], text);
    let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
    let mut expected = vec![native[3].as_str()];
    expected.extend(kept.iter().map(String::as_str));
    expected.push(table_row);
    assert_eq!(
        texts, expected,
        "the misread paragraph leaves the page; the table element stays"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_misread_ocr_row_leaves_the_structured_page_once_and_an_emptied_element_leaves_it() {
    use super::super::document::{LayerFirst, MisreadOcrRow, finish_mixed_layer_prepend};
    use crate::types::internal::{
        ElementKind, InternalDocument, InternalElement, Relationship, RelationshipKind, RelationshipTarget,
    };

    let mut doc = InternalDocument::new("pdf");
    for (index, text) in ["total 12 cm\u{2019}", "alpha beta\ntotal 12 cm\u{2019}", "gamma"]
        .into_iter()
        .enumerate()
    {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
        element.bbox = Some(test_row_bbox(super::row_box(index)));
        doc.push_element(element);
    }
    doc.relationships.push(Relationship {
        source: 2,
        target: RelationshipTarget::Index(1),
        kind: RelationshipKind::InternalLink,
    });
    let first = LayerFirst {
        band_rule: false,
        lines: "total 12 cm3".to_string(),
        lost_glyphs: 0,
        source_layer: String::new(),
        misread_ocr_rows: vec![MisreadOcrRow {
            page: None,
            line: Some(0),
            bbox: Some(super::row_box(0)),
            key: "total 12 cm\u{2019}".into(),
            native_key: "total 12 cm3".into(),
        }],
    };
    let mut text = "total 12 cm\u{2019}\nalpha beta\ntotal 12 cm\u{2019}\ngamma".to_string();
    finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
    let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
    assert_eq!(
        texts,
        ["total 12 cm3", "alpha beta\ntotal 12 cm\u{2019}", "gamma"],
        "one native row takes one OCR row; the second equal row stays"
    );
    assert_eq!(doc.relationships.len(), 1);
    assert_eq!(
        doc.relationships[0].source, 2,
        "the source moves down one for the removed element, then up one for the layer"
    );
    assert!(
        matches!(doc.relationships[0].target, RelationshipTarget::Index(1)),
        "the target moves down one, then up one"
    );
    assert_eq!(text, "total 12 cm3\n\nalpha beta\ntotal 12 cm\u{2019}\ngamma");
}

/// A heading and a plain paragraph hold the same misread row: both stay without evidence that
/// identifies the paragraph occurrence. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ambiguous_misread_row_preserves_the_plain_paragraph_and_heading() {
    use super::super::document::{LayerFirst, MisreadOcrRow, finish_mixed_layer_prepend};
    let misread = "total 12 cm\u{2019}";
    for heading_first in [true, false] {
        let mut doc = InternalDocument::new("pdf");
        let heading = InternalElement::text(ElementKind::Heading { level: 1 }, misread, 0);
        let paragraph = InternalElement::text(ElementKind::Paragraph, misread, 0);
        let order = if heading_first {
            [heading, paragraph]
        } else {
            [paragraph, heading]
        };
        for mut element in order {
            element.page = Some(1);
            doc.push_element(element);
        }
        let first = LayerFirst {
            band_rule: false,
            lines: "total 12 cm3".to_string(),
            lost_glyphs: 0,
            source_layer: String::new(),
            misread_ocr_rows: vec![MisreadOcrRow {
                page: Some(1),
                line: Some(0),
                bbox: None,
                key: misread.into(),
                native_key: "total 12 cm3".into(),
            }],
        };
        let original = doc.elements.clone();
        let mut flat = format!("{misread}\n{misread}");
        finish_mixed_layer_prepend(&mut flat, Some(&mut doc), &first);
        assert_eq!(flat, format!("total 12 cm3\n\n{misread}\n{misread}"));
        assert_eq!(doc.elements[1..], original);
    }
}

/// Off the band rule, a misread OCR row whose text no element or table cell holds stays in the text,
/// boxed or not: the structured page shows the row in another form (here a list item that lost its
/// leading dash), so nothing was taken out of it, and the text keeps what the structured page keeps.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_misread_row_off_the_band_rule_stays_in_the_text_when_no_structured_line_holds_it() {
    use super::super::document::{MisreadOcrRow, finish_mixed_layer_prepend};
    let misread = "\u{2014} Database + \u{2014}";
    for bbox in [None, Some(super::row_box(0))] {
        let mut doc = InternalDocument::new("pdf");
        for row in ["Database + \u{2014}", "alpha beta gamma"] {
            doc.push_element(InternalElement::text(ElementKind::ListItem { ordered: false }, row, 0));
        }
        let original = doc.elements.clone();
        let first = LayerFirst {
            band_rule: false,
            lines: "Database".to_string(),
            lost_glyphs: 0,
            source_layer: "Database".to_string(),
            misread_ocr_rows: vec![MisreadOcrRow {
                page: None,
                line: Some(0),
                bbox,
                key: misread.to_lowercase(),
                native_key: "database".into(),
            }],
        };
        let mut text = format!("{misread}\nalpha beta gamma");
        finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
        assert_eq!(
            text,
            format!("Database\n\n{misread}\nalpha beta gamma"),
            "boxed {}: the OCR row stays",
            bbox.is_some()
        );
        assert_eq!(doc.elements[1..], original, "boxed {}", bbox.is_some());
    }
}

/// On a page outside the band rule, two equal native rows that the OCR text misreads the same way
/// keep every equal unboxed OCR row: no structured line can be told to stand for one of them, so
/// each stays in the text and in the structured page, as before the band rule.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn two_equal_unboxed_misread_rows_off_the_band_rule_keep_every_ocr_row() {
    use super::super::document::{PlainOcrRows, finish_mixed_layer_prepend, layer_lines_to_put_first};
    let misread = "total 12 cm\u{2019}";
    for (copies, left) in [(2, 2), (3, 3)] {
        let mut doc = InternalDocument::new("pdf");
        for row in std::iter::repeat_n(misread, copies).chain(["alpha beta gamma"]) {
            let mut element = InternalElement::text(ElementKind::Paragraph, row, 0);
            element.page = Some(1);
            doc.push_element(element);
        }
        let mut text = format!("{}\nalpha beta gamma", vec![misread; copies].join("\n"));
        let first = layer_lines_to_put_first(
            "total 12 cm3\ntotal 12 cm3",
            &text,
            true,
            &crate::core::config::OcrQualityThresholds::default(),
            None,
            PlainOcrRows::of_page(Some(&doc), Some(1)),
        )
        .expect("the native rows go first");
        assert_eq!(first.misread_ocr_rows.len(), 2, "each native row takes one misread row");
        assert!(first.misread_ocr_rows.iter().all(|row| row.bbox.is_none()));
        finish_mixed_layer_prepend(&mut text, Some(&mut doc), &first);
        let rows = |of: &str| of.lines().filter(|line| *line == misread).count();
        assert_eq!(
            text.lines().filter(|line| *line == "total 12 cm3").count(),
            2,
            "both native rows print: {text:?}"
        );
        assert_eq!(rows(&text), left, "{copies} OCR rows: {text:?}");
        let in_doc: usize = doc.elements.iter().map(|element| rows(&element.text)).sum();
        assert_eq!(
            in_doc, left,
            "{copies} OCR rows in the structured page: {:?}",
            doc.elements
        );
        assert!(text.contains("alpha beta gamma"));
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_whole_document_run_drops_the_misread_row_on_a_plain_page_only() {
    use super::super::document::{PageLayers, flat_ocr_page_document, put_layers_first_in_run};
    use super::super::scoring::OcrPageNoiseVerdict;
    use crate::core::config::ExtractionConfig;
    use crate::types::document_structure::{AnnotationKind, TextAnnotation};

    let verdict = OcrPageNoiseVerdict {
        page_index: 0,
        low_confidence: true,
        fragmented_noise: false,
        dictionary_noise: false,
        fragmented_word_ratio: 0.0,
        word_count: 4,
        mean_confidence: Some(0.2),
        dict_invalid_word_ratio: None,
        discarded: false,
    };
    let layers = ahash::AHashMap::from([(1, "total 12 cm3 of water".to_string())]);
    for rich in [false, true] {
        let mut page_texts = vec!["total 12 cm\u{2019} of water".to_string()];
        let mut text = page_texts[0].clone();
        let mut doc = flat_ocr_page_document(&text);
        doc.elements[0].page = Some(1);
        if rich {
            doc.elements[0].annotations.push(TextAnnotation {
                start: 0,
                end: 5,
                kind: AnnotationKind::Bold,
            });
        }
        put_layers_first_in_run(
            &mut text,
            &mut page_texts,
            Some(&mut doc),
            PageLayers {
                lines: &layers,
                boxes: &ahash::AHashMap::default(),
                band_kept: &[],
            },
            std::slice::from_ref(&verdict),
            0,
            &ExtractionConfig::default(),
        );
        let texts: Vec<&str> = doc.elements.iter().map(|element| element.text.as_str()).collect();
        if rich {
            assert_eq!(
                text, "total 12 cm3 of water\n\ntotal 12 cm\u{2019} of water",
                "a rich page keeps its OCR row"
            );
            assert_eq!(texts, ["total 12 cm3 of water", "total 12 cm\u{2019} of water"]);
        } else {
            assert_eq!(
                text, "total 12 cm3 of water",
                "a plain page prints the row once, as the native read it"
            );
            assert_eq!(texts, ["total 12 cm3 of water"]);
        }
        assert_eq!(page_texts[0], text);
    }
}

/// Forty rows whose row 0 begins with a lost glyph (`marker`, a checkbox before the text), and the
/// rows as OCR reads them, with `glyph` for what OCR made of the checkbox. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn checkbox_rows(marker: char, glyph: &str) -> (Vec<String>, Vec<String>) {
    let (mut native, mut read) = (forty_rows(), forty_rows());
    native[0] = format!("{marker}{}", native[0]);
    read[0] = format!("{glyph}{}", read[0]);
    (native, read)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_symbol_glyph_the_ocr_glued_to_a_word_puts_the_native_row_first_without_the_glued_row() {
    let (native, read) = checkbox_rows(LOST_SYMBOL_GLYPH_MARKER, "o");
    let boxes = row_boxes(&native, &read);
    let expected = format!("{}\n\n{}", forty_rows()[0], read[1..].join("\n"));
    for boxes in [None, Some(&boxes)] {
        assert_eq!(
            merged_page(&native.join("\n"), &read.join("\n"), boxes),
            expected,
            "geometry: {}",
            boxes.is_some()
        );
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_symbol_glyph_the_ocr_read_as_its_own_token_or_not_at_all_is_a_whole_read() {
    for glyph in ["o ", "", "☐ "] {
        let (native, read) = checkbox_rows(LOST_SYMBOL_GLYPH_MARKER, glyph);
        let boxes = row_boxes(&native, &read);
        let read = read.join("\n");
        for boxes in [None, Some(&boxes)] {
            assert_eq!(merged_page(&native.join("\n"), &read, boxes), read, "glyph {glyph:?}");
        }
    }
}

/// A lost glyph whose font is unknown may be a letter of the word, so the OCR read wins. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_lost_glyph_of_an_unknown_font_glued_by_the_ocr_is_a_whole_read() {
    let (native, read) = checkbox_rows('\u{FFFD}', "o");
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(merged_page(&native.join("\n"), &read, boxes), read);
    }
}

/// The native text lost a ligature inside a word; OCR read the word whole, so the page is the OCR
/// read, whichever font the lost glyph had. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_word_with_a_lost_glyph_inside_comes_from_the_ocr_that_read_it_whole() {
    let mut native = forty_rows();
    native[0] = native[0].replacen("approved", "appr\u{FFFD}ved", 1);
    native[1] = native[1].replacen("approved", &format!("appr{LOST_SYMBOL_GLYPH_MARKER}ved"), 1);
    let read = forty_rows();
    let boxes = row_boxes(&native, &read);
    let read = read.join("\n");
    for boxes in [None, Some(&boxes)] {
        assert_eq!(merged_page(&native.join("\n"), &read, boxes), read);
    }
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marked_page_whose_remainder_is_garbage_keeps_no_layer() {
    use super::super::document::{accepted_ocr_page_replacements, clean_native_page_layers};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let page = format!("{m} #%& \u{FFFD} @!* ~~ {m}{m} |||\n", m = LOST_SYMBOL_GLYPH_MARKER).repeat(30);
    assert!(
        !clean_native_page_layers(&page, &one_page(&page), None, &thresholds).contains_key(&1),
        "nothing readable remains to keep"
    );
    let read = [(1, "two stray words only".to_string())].into_iter().collect();
    let accepted = accepted_ocr_page_replacements(&page, &one_page(&page), &read, &thresholds, |_| true);
    assert!(accepted.contains_key(&1), "the OCR text replaces the page");
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn the_marked_page_judgement_is_off_under_a_configured_pipeline() {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let read: ahash::AHashMap<u32, String> = [(1, "two stray words only".to_string())].into_iter().collect();
    let page = readable_page_with_lost_glyphs();
    let accepted = accepted_ocr_page_replacements(&page, &one_page(&page), &read, &thresholds, |_| false);
    assert!(
        accepted.contains_key(&1),
        "a configured pipeline judges the marked page as before: its markers are garble"
    );
    let clean = format!("{}\n", forty_rows()[..20].join("\n"));
    for judge in [false, true] {
        let accepted = accepted_ocr_page_replacements(&clean, &one_page(&clean), &read, &thresholds, |_| judge);
        assert!(
            accepted.is_empty(),
            "control: a clean page keeps its text under either arm ({judge})"
        );
    }
}

/// A mixed-route config whose OCR runs the named fake backend alone, or as a configured pipeline. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn mixed_route_config(backend: &str, pipeline: bool) -> crate::core::config::ExtractionConfig {
    use crate::core::config::{ExtractionConfig, OcrConfig, OcrPipelineConfig, OcrPipelineStage, OcrQualityThresholds};
    ExtractionConfig {
        use_cache: false,
        ocr: Some(OcrConfig {
            backend: backend.to_string(),
            pipeline: pipeline.then(|| OcrPipelineConfig {
                stages: vec![OcrPipelineStage {
                    backend: backend.to_string(),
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
            }),
            ..Default::default()
        }),
        ..Default::default()
    }
}

/// The mixed route replaces a marked page when no ink proof of the same page backs its native
/// text, whatever the route: a short read of a layer nothing corroborates is no reason to keep the
/// layer. A forced page and a configured pipeline replace it too. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn the_mixed_route_replaces_a_marked_page_its_ink_does_not_corroborate() {
    use super::super::pipeline::extract_mixed_ocr_native;
    use crate::extractors::pdf::page_model::MixedOcrPages;
    const BACKEND: &str = "marked-page-route-backend";
    const READ: &str = "two stray words only";
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(super::StageBackend {
        name: BACKEND,
        text: READ,
        noisy: false,
    })]);
    let pdf = crate::pdf::render::build_minimal_pdf_with_mediabox(612.0, 792.0);
    let page = readable_page_with_lost_glyphs();
    let mut results = Vec::new();
    for (name, pipeline, forced) in [
        ("single", false, false),
        ("pipeline", true, false),
        ("forced", false, true),
    ] {
        let mut config = mixed_route_config(BACKEND, pipeline).with_plugin_set(plugins.clone());
        if forced {
            config.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] };
        }
        let run = extract_mixed_ocr_native(
            &page,
            &one_page(&page),
            &[1],
            &bytes::Bytes::copy_from_slice(&pdf),
            &config,
            None,
        )
        .await;
        results.push((name, run));
    }
    assert_eq!(results.len(), 3);
    for (name, run) in results {
        let MixedOcrPages {
            text,
            results_map: replaced,
            ..
        } = run.unwrap();
        assert!(
            replaced.get(&1).is_some_and(|text| text.contains(READ)),
            "{name}: the uncorroborated marked page is replaced: {text:?} {replaced:?}"
        );
    }
}

/// A two-page PDF whose pages have no content; the fake backend reads whichever page is rendered. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn blank_two_page_pdf() -> Vec<u8> {
    let mut buf = b"%PDF-1.4\n".to_vec();
    let mut offsets = Vec::new();
    let objects = [
        "<</Type /Catalog /Pages 2 0 R>>",
        "<</Type /Pages /Kids [3 0 R 4 0 R] /Count 2>>",
        "<</Type /Page /MediaBox [0 0 612 792] /Parent 2 0 R>>",
        "<</Type /Page /MediaBox [0 0 612 792] /Parent 2 0 R>>",
    ];
    for (n, body) in objects.iter().enumerate() {
        offsets.push(buf.len());
        buf.extend_from_slice(format!("{} 0 obj\n{body}\nendobj\n", n + 1).as_bytes());
    }
    let xref = buf.len();
    buf.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for offset in offsets {
        buf.extend_from_slice(format!("{offset:010} 00000 n \n").as_bytes());
    }
    buf.extend_from_slice(
        format!(
            "trailer\n<</Size {} /Root 1 0 R>>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    buf
}

/// A long marked native layer that nothing corroborates, beside a short correct read: the read
/// replaces the page and the other page is untouched, whichever page comes first and whichever
/// output format. The whole text is compared, so a row printed twice fails. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[tokio::test]
async fn a_long_marked_layer_nothing_corroborates_gives_way_to_the_short_correct_read() {
    use super::super::pipeline::extract_mixed_ocr_native;
    use crate::core::config::OutputFormat;
    use crate::extractors::pdf::page_model::MixedOcrPages;
    const BACKEND: &str = "covered-layer-route-backend";
    const READ: &str = "visible invoice total";
    let plugins = crate::plugins::set::PluginSet::with_ocr_backends([std::sync::Arc::new(super::StageBackend {
        name: BACKEND,
        text: READ,
        noisy: false,
    })]);
    let pdf = blank_two_page_pdf();
    let (_, marked_rows, _) = marked_cases().swap_remove(4);
    let marked = format!("{}\n", marked_rows[..20].join("\n"));
    let clean = format!("{}\n", forty_rows()[20..].join("\n"));
    let mut runs = Vec::new();
    for format in [OutputFormat::Plain, OutputFormat::Markdown] {
        for marked_first in [true, false] {
            let (native, marked_page) = if marked_first {
                (format!("{marked}{clean}"), 1u32)
            } else {
                (format!("{clean}{marked}"), 2u32)
            };
            let (first, second) = if marked_first {
                (marked.len(), clean.len())
            } else {
                (clean.len(), marked.len())
            };
            let boundaries = vec![
                crate::types::PageBoundary {
                    byte_start: 0,
                    byte_end: first,
                    page_number: 1,
                },
                crate::types::PageBoundary {
                    byte_start: first,
                    byte_end: first + second,
                    page_number: 2,
                },
            ];
            let mut config = mixed_route_config(BACKEND, false).with_plugin_set(plugins.clone());
            config.output_format = format.clone();
            let run = extract_mixed_ocr_native(
                &native,
                &boundaries,
                &[marked_page],
                &bytes::Bytes::copy_from_slice(&pdf),
                &config,
                None,
            )
            .await;
            runs.push((format!("{:?}", config.output_format), marked_first, marked_page, run));
        }
    }
    assert_eq!(runs.len(), 4);
    for (format, marked_first, marked_page, run) in runs {
        let MixedOcrPages {
            text,
            results_map: replaced,
            ..
        } = run.unwrap();
        let label = format!("{format}, marked first: {marked_first}");
        let expected = if marked_first {
            format!("{READ}{clean}")
        } else {
            format!("{clean}{READ}")
        };
        assert_eq!(text, expected, "{label}");
        assert_eq!(
            replaced.keys().copied().collect::<Vec<_>>(),
            vec![marked_page],
            "{label}"
        );
        assert_eq!(replaced[&marked_page], READ, "{label}");
    }
}

/// The same covered layer under the automatic Tesseract config, where the ink gate decides: without
/// ink proof the short correct read replaces the marked page in either page order, and with it the
/// page stays native. The merged text is compared whole. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn the_ink_gate_decides_whether_a_short_read_replaces_a_long_marked_layer() {
    use super::super::document::{
        accepted_ocr_page_replacements, apply_ocr_page_replacements, marked_page_is_judged_on_readable_text as judged,
    };
    const READ: &str = "visible invoice total";
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let config = mixed_route_config("tesseract", false);
    let (_, marked_rows, _) = marked_cases().swap_remove(4);
    let marked = format!("{}\n", marked_rows[..20].join("\n"));
    let clean = format!("{}\n", forty_rows()[20..].join("\n"));
    for marked_first in [true, false] {
        let (native, marked_page, boundaries) = if marked_first {
            let native = format!("{marked}{clean}");
            (native, 1u32, page_pair(marked.len(), clean.len()))
        } else {
            let native = format!("{clean}{marked}");
            (native, 2u32, page_pair(clean.len(), marked.len()))
        };
        let read: ahash::AHashMap<u32, String> = [(marked_page, READ.to_string())].into_iter().collect();
        for (ink, replaced) in [(false, true), (true, false)] {
            let accepted = accepted_ocr_page_replacements(&native, &boundaries, &read, &thresholds, |page| {
                judged(&config, page, false, ink)
            });
            let merged = apply_ocr_page_replacements(&native, &boundaries, &accepted);
            let expected = match (replaced, marked_first) {
                (false, _) => native.clone(),
                (true, true) => format!("{READ}{clean}"),
                (true, false) => format!("{clean}{READ}"),
            };
            assert_eq!(merged, expected, "marked first: {marked_first}, ink proof: {ink}");
        }
    }
}

/// The boundaries of a two-page text whose pages are `first` and `second` bytes long. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
fn page_pair(first: usize, second: usize) -> Vec<crate::types::PageBoundary> {
    vec![
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: first,
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: first,
            byte_end: first + second,
            page_number: 2,
        },
    ]
}

/// With ink proof present the ink gate alone would keep the marked page native; a forced page or
/// `force_ocr` must still let the OCR read replace it. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn ink_proof_does_not_keep_a_forced_marked_page_native() {
    use super::super::document::{accepted_ocr_page_replacements, marked_page_is_judged_on_readable_text as judged};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let page = readable_page_with_lost_glyphs();
    let read: ahash::AHashMap<u32, String> = [(1, "two stray words only".to_string())].into_iter().collect();
    let mut by_pages = mixed_route_config("tesseract", false);
    by_pages.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] };
    let mut by_flag = mixed_route_config("tesseract", false);
    by_flag.ocr_mode = crate::OcrMode::Force;
    for (name, config, native_kept) in [
        ("automatic", mixed_route_config("tesseract", false), true),
        ("force_ocr_pages", by_pages, false),
        ("force_ocr", by_flag, false),
    ] {
        let accepted = accepted_ocr_page_replacements(&page, &one_page(&page), &read, &thresholds, |p| {
            judged(&config, p, false, true)
        });
        assert_eq!(accepted.is_empty(), native_kept, "{name}: {accepted:?}");
    }
}

/// A marked page is judged on its readable text only where the run may keep native text
/// automatically and the page's ink corroborates it. ~keep
#[cfg(all(feature = "pdf", feature = "ocr"))]
#[test]
fn a_marked_page_is_judged_on_readable_text_only_in_automatic_mode_with_ink() {
    use super::super::document::marked_page_is_judged_on_readable_text as judged;
    let auto = mixed_route_config("tesseract", false);
    assert!(judged(&auto, 1, false, true), "automatic mode with ink");
    assert!(!judged(&auto, 1, false, false), "no ink corroboration");
    assert!(!judged(&auto, 1, true, true), "a hidden-layer probe");
    let mut forced = mixed_route_config("tesseract", false);
    forced.ocr_mode = crate::OcrMode::ForcePages { pages: vec![1] };
    assert!(!judged(&forced, 1, false, true), "a forced page");
    assert!(judged(&forced, 2, false, true), "control: another page of the same run");
    let mut all = mixed_route_config("tesseract", false);
    all.ocr_mode = crate::OcrMode::Force;
    assert!(!judged(&all, 2, false, true), "force_ocr");
    assert!(
        !judged(&mixed_route_config("tesseract", true), 1, false, true),
        "a configured pipeline"
    );
}

/// With the page-wise judgement, only the page the ink corroborates keeps its native text. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn only_the_corroborated_marked_page_keeps_its_native_text() {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (_, marked, _) = marked_cases().swap_remove(4);
    let page = format!("{}\n", marked[..20].join("\n"));
    let native = format!("{page}{page}");
    let boundaries = vec![
        crate::types::PageBoundary {
            byte_start: 0,
            byte_end: page.len(),
            page_number: 1,
        },
        crate::types::PageBoundary {
            byte_start: page.len(),
            byte_end: native.len(),
            page_number: 2,
        },
    ];
    let stray = "two stray words only".to_string();
    let read = [(1, stray.clone()), (2, stray)].into_iter().collect();
    let accepted = accepted_ocr_page_replacements(&native, &boundaries, &read, &thresholds, |page| page == 1);
    assert_eq!(accepted.keys().copied().collect::<Vec<_>>(), vec![2]);
}

/// The premise of the route test: under the `full` build the default config has an effective
/// pipeline (the paddle fallback) that the user did not configure, so the gate reads `pipeline`. ~keep
#[cfg(all(paddle_ocr, feature = "ocr"))]
#[test]
fn the_full_build_makes_a_pipeline_the_user_did_not_configure() {
    let config = crate::core::config::OcrConfig::default();
    assert!(config.pipeline.is_none());
    assert!(
        config.effective_pipeline().is_some(),
        "the default backend gets a paddle fallback stage"
    );
}

/// The read's words a word box shows at a native word's own place, for `native_spells_read`.
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
fn placed(words: &[&str]) -> std::collections::HashSet<String> {
    words.iter().map(|word| (*word).to_owned()).collect()
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn native_spells_read_needs_distinct_alphabetic_words_above_the_floor_and_share_or_placed() {
    use super::super::document::{ReadWordsInNative, native_spells_read, read_words_in_native};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let native = "Committee members reviewed budget design archive reader source library plans 2024";
    let marked = "The commit\u{FFFD}tee met on Tuesd\u{FFFD}y to review the budget and design";
    let garbled_page = "The committee met on Tuesday to review the plan for the new library. \
         Members \u{FFFD}sked \u{FFFD}bout the schedule \u{FFFD}nd the budget for the parking \u{FFFD}re\u{FFFD}.";
    let garbled_read = "The committee met on Tuesdy to review tre pnfao the new | ibry. \
         Members sked bout the shedul endthebudet fatheprk ng re.";
    let filler = |count: usize| -> String {
        ('a'..='z')
            .take(count)
            .map(|letter| letter.to_string().repeat(5))
            .collect::<Vec<_>>()
            .join(" ")
    };
    let near_floor = format!("budget design archive {}", filler(6));
    let under_share = format!("budget design archive {}", filler(10));
    let noisy = format!("budget design archive {}", filler(26));
    let noisy_two = format!("budget design {}", filler(26));
    let three = ["budget", "design", "archive"];
    let none: [&str; 0] = [];
    let cases: [(&str, &str, &str, &[&str], bool); 20] = [
        ("empty read", native, "", &three, false),
        ("short words only", native, "the and for new met", &none, false),
        (
            "case is ignored",
            native,
            "COMMITTEE Members REVIEWED budget",
            &none,
            true,
        ),
        (
            "markers removed from native",
            marked,
            "committee tuesday review budget design",
            &none,
            true,
        ),
        (
            "repeated read words count once",
            native,
            "budget budget budget budget budget",
            &["budget"],
            false,
        ),
        ("one shared word of three", native, "budget wrong other", &none, false),
        (
            "two shared words are under the floor",
            native,
            "budget design alpha bravo",
            &none,
            false,
        ),
        (
            "three shared of nine is above the share",
            native,
            &near_floor,
            &none,
            true,
        ),
        (
            "three shared of thirteen is under the share",
            native,
            &under_share,
            &none,
            false,
        ),
        (
            "three shared of thirteen, all three placed",
            native,
            &under_share,
            &three,
            true,
        ),
        (
            "three shared beside 26 noise words, none placed",
            native,
            &noisy,
            &none,
            false,
        ),
        (
            "three shared beside 26 noise words, all placed",
            native,
            &noisy,
            &three,
            true,
        ),
        (
            "two of the three shared words placed are under the floor",
            native,
            &noisy,
            &["budget", "design"],
            false,
        ),
        (
            "placed words the layer does not spell do not count",
            native,
            &noisy,
            &["aaaaa", "bbbbb", "ccccc"],
            false,
        ),
        (
            "two shared words placed beside noise are under the floor",
            native,
            &noisy_two,
            &["budget", "design"],
            false,
        ),
        (
            "digits alone are not alphabetic",
            native,
            "2024 2025 2026",
            &none,
            false,
        ),
        (
            "shared digits and one word do not reach the floor",
            native,
            "2024 budget zzzz yyyy",
            &["2024", "budget"],
            false,
        ),
        (
            "a garbled read on a legitimate page",
            garbled_page,
            garbled_read,
            &none,
            true,
        ),
        (
            "a read that contradicts the layer",
            native,
            "quarterly revenue improved",
            &none,
            false,
        ),
        (
            "placed words of a read that contradicts the layer",
            native,
            "quarterly revenue improved",
            &["quarterly", "revenue", "improved"],
            false,
        ),
    ];
    for (name, native, read, placed_words, expected) in cases {
        let placed_words = placed(placed_words);
        let overlap = read_words_in_native(native, read, &placed_words, &thresholds);
        assert_eq!(
            native_spells_read(native, read, &placed_words, &thresholds),
            expected,
            "{name}: {overlap:?}"
        );
    }
    let counts = |shared, placed, distinct| ReadWordsInNative {
        shared,
        placed,
        distinct,
        alphabetic: true,
    };
    assert_eq!(
        read_words_in_native(native, &near_floor, &placed(&none), &thresholds),
        counts(3, 0, 9)
    );
    assert_eq!(
        read_words_in_native(native, &under_share, &placed(&none), &thresholds),
        counts(3, 0, 13)
    );
    assert_eq!(
        read_words_in_native(native, &noisy, &placed(&["budget", "aaaaa"]), &thresholds),
        counts(3, 1, 29)
    );
}

/// The extractor's two lost-glyph markers read the same: a marker inside a word of the native
/// layer is removed before the words and the bigrams are matched, whichever marker it is. ~keep
#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn the_symbol_marker_inside_a_native_word_is_removed_like_the_other_lost_glyph_marker() {
    use super::super::document::{read_bigrams_in_native, read_words_in_native};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let layer = |marker: char| format!("The commit{marker}tee met on Tuesd{marker}ay to review the budget and design");
    let read = "The committee met on Tuesday to review the budget and design";
    let placed_words = placed(&["committee", "tuesday"]);
    let words = read_words_in_native(&layer('\u{FFFD}'), read, &placed_words, &thresholds);
    assert_eq!(words.placed, 2, "the control shares both placed words: {words:?}");
    assert_eq!(
        read_words_in_native(&layer(LOST_SYMBOL_GLYPH_MARKER), read, &placed_words, &thresholds),
        words
    );
    let thai = |marker: char| format!("\u{0e2a}\u{0e27}{marker}\u{0e31}\u{0e2a}\u{0e14}\u{0e35}");
    let read = "\u{0e2a}\u{0e27}\u{0e31}\u{0e2a}\u{0e14}\u{0e35}";
    let bigrams = read_bigrams_in_native(&thai('\u{FFFD}'), read);
    assert!(bigrams.0 > 0, "the control shares bigrams: {bigrams:?}");
    assert_eq!(read_bigrams_in_native(&thai(LOST_SYMBOL_GLYPH_MARKER), read), bigrams);
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn native_spells_read_rejects_a_read_whose_shared_words_are_all_numbers() {
    use super::super::document::native_spells_read;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    assert!(!native_spells_read(
        "2024 2025 2026 2027",
        "2024 2025 2026 2027",
        &placed(&["2024", "2025", "2026", "2027"]),
        &thresholds
    ));
    assert!(native_spells_read(
        "2024 2025 2026 budget",
        "2024 2025 2026 budget",
        &placed(&[]),
        &thresholds
    ));
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn native_spells_read_never_accepts_a_single_shared_word_even_with_a_floor_of_one() {
    use super::super::document::native_spells_read;
    let thresholds = crate::core::config::OcrQualityThresholds {
        min_meaningful_words: 1,
        ..Default::default()
    };
    let native = "budget design archive reader";
    assert!(!native_spells_read(
        native,
        "budget wrong other",
        &placed(&["budget"]),
        &thresholds
    ));
    assert!(native_spells_read(
        native,
        "budget design wrong other",
        &placed(&[]),
        &thresholds
    ));
}

#[cfg(all(feature = "ocr", not(target_arch = "wasm32")))]
#[test]
fn native_spells_read_compares_unspaced_scripts_by_bigrams() {
    use super::super::document::native_spells_read;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let native = "我们的委员会审查了图书馆的计划和预算设计方案\u{FFFD}";
    let misread = "我们的委员会审查了图书馆的计划和预算设计万案";
    let none = placed(&[]);
    assert!(native_spells_read(native, misread, &none, &thresholds));
    assert!(native_spells_read(
        "한국어 문서의 위원회가 도서관 계획을 검토했다",
        "한국어 문서의 위원회가 도서관 계획을 검토했다",
        &none,
        &thresholds
    ));
    assert!(!native_spells_read(
        native,
        "季度收入有所增长，利润率保持稳定",
        &none,
        &thresholds
    ));
    assert!(!native_spells_read(native, "我们的委员", &none, &thresholds));
    // Seven shared characters beside a long unrelated run: the bigrams are under the share, and an
    // unspaced read has no placed alternative, so placing the run's word does not keep the layer.
    let diluted = "我们的委员会审查季度收入有所增长利润率保持稳定季节变化天气预报明天下雨";
    assert!(!native_spells_read(native, diluted, &none, &thresholds));
    assert!(!native_spells_read(native, diluted, &placed(&[diluted]), &thresholds));
}

/// An OCR row that adds a one-letter word to a native row is no misread of it: it prints beside
/// the native row, so the letter stays on the page. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn an_ocr_row_with_one_more_letter_than_the_native_row_stays() {
    let native = forty_rows();
    let mut read = native.clone();
    read[3] = format!("c {}", native[3]);
    let merged = merged_page(&native.join("\n"), &read.join("\n"), None);
    assert!(
        merged.lines().any(|line| line == format!("c {}", native[3])),
        "the OCR row with the extra letter stays: {merged:?}"
    );
}

/// Native row B comes before native row A. OCR row x misreads A and also passes for B; OCR row y
/// misreads only B. Each native row takes its best misread, so both x and y leave. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn each_native_row_takes_its_best_misread_not_the_first() {
    let base = forty_rows();
    let a = format!("{} 12 cm3", base[3]);
    let b = format!("{} 12 cm3 now", base[3]);
    let x = format!("{} 12 cm\u{2019}", base[3]);
    let y = format!("{} 12 cm\u{2019} now", base[3]);
    let mut native = base.clone();
    native.splice(3..4, [b.clone(), a.clone()]);
    let mut read = base.clone();
    read.splice(3..4, [x.clone(), y.clone()]);
    let merged = merged_page(&native.join("\n"), &read.join("\n"), None);
    assert!(
        merged.lines().any(|line| line == b) && merged.lines().any(|line| line == a),
        "{merged:?}"
    );
    assert!(
        !merged.lines().any(|line| line == y),
        "y is the misread of B and leaves with it: {merged:?}"
    );
    assert!(
        !merged.lines().any(|line| line == x),
        "x is the misread of A: {merged:?}"
    );
}

/// Two pages hold the same OCR row and page 2 misreads a native row with it: only the row of
/// page 2 leaves the structured document, even when the caller names no page. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_misread_row_leaves_only_the_page_it_was_matched_on() {
    use super::super::document::{PlainOcrRows, layer_lines_to_put_first};
    let misread = "total 12 cm\u{2019}";
    let mut doc = InternalDocument::new("pdf");
    for page in [1, 2] {
        let mut element = InternalElement::text(ElementKind::Paragraph, misread, 0);
        element.page = Some(page);
        doc.push_element(element);
    }
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let plain_rows = PlainOcrRows::of_page(Some(&doc), Some(2));
    let first = layer_lines_to_put_first("total 12 cm3", misread, true, &thresholds, None, plain_rows)
        .expect("the native row is put first");
    put_layer_first_in_document(&mut doc, None, &first);
    let rows_of = |page: u32| {
        doc.elements
            .iter()
            .filter(|element| element.page == Some(page) && element.text == misread)
            .count()
    };
    assert_eq!(
        rows_of(1),
        1,
        "the row of page 1 stays: the misread was matched on page 2"
    );
    assert_eq!(rows_of(2), 0, "the misread row of page 2 leaves");
}

/// The rows of a page, each with a tag word, two row words, a number and a unit. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn tagged_rows(count: usize, tag: &str, unit: &str) -> String {
    (0..count)
        .map(|n| {
            let (one, two) = (ROW_WORDS[n % 20], ROW_WORDS[(n * 7) % 20]);
            format!("{tag} row {n} {one} {two} total {} {unit}", n * 3)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The row similarity tests that putting the native rows first runs on a page. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn similarity_tests_of(native: &str, read: &str) -> (usize, String) {
    use super::super::document::{
        MISREAD_SIMILARITY_CALLS, PlainOcrRows, layer_lines_to_put_first, text_with_layer_first,
    };
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let before = MISREAD_SIMILARITY_CALLS.with(std::cell::Cell::get);
    let first = layer_lines_to_put_first(native, read, true, &thresholds, None, PlainOcrRows::every())
        .expect("the native rows are put first");
    let calls = MISREAD_SIMILARITY_CALLS.with(std::cell::Cell::get) - before;
    (calls, text_with_layer_first(read, &first))
}

/// A page whose OCR rows read no native row runs no similarity test: a cheap check of the words
/// rejects each pair first, so the work grows with the rows and not with their square. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn rows_that_share_no_words_run_no_similarity_test() {
    for count in [300, 600] {
        let (native, read) = (
            tagged_rows(count, "native", "cm3"),
            tagged_rows(count, "scanned", "cm3"),
        );
        let (calls, _) = similarity_tests_of(&native, &read);
        assert_eq!(calls, 0, "{count} rows ran {calls} similarity tests");
    }
}

/// A native row reads only the OCR rows whose length can reach the similarity: OCR rows far longer
/// than every native row are never read. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn ocr_rows_too_long_to_misread_a_native_row_are_not_read() {
    use super::super::document::MISREAD_CANDIDATES_READ;
    let native = tagged_rows(300, "native", "cm3");
    let read = tagged_rows(300, "scanned and a far longer tail of other words", "cm3");
    let before = MISREAD_CANDIDATES_READ.with(std::cell::Cell::get);
    let _ = similarity_tests_of(&native, &read);
    let rows = MISREAD_CANDIDATES_READ.with(std::cell::Cell::get) - before;
    assert_eq!(rows, 0, "the native rows read {rows} OCR rows");
}

/// A page whose every OCR row misreads one native row runs about one similarity test per row, and
/// every misread row leaves. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn misread_rows_run_about_one_similarity_test_each() {
    let count = 300;
    let (native, read) = (
        tagged_rows(count, "native", "cm3"),
        tagged_rows(count, "native", "cm\u{2019}"),
    );
    let (calls, merged) = similarity_tests_of(&native, &read);
    assert!(calls <= 2 * count, "{count} rows ran {calls} similarity tests");
    assert_eq!(
        merged, native,
        "each misread row leaves and each native row prints once"
    );
}

/// The OCR text holds a misread row twice, before and after the rows it shares with the native
/// text. The native row takes the nearer one in reading order, and the page text drops that line,
/// not the first line with the same text. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_misread_row_leaves_the_page_text_at_its_own_line() {
    use super::super::document::{PlainOcrRows, layer_lines_to_put_first, text_with_layer_first};
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let native = "alpha\nbeta\ngamma\ntotal 12 cm3";
    let read = "total 12 cm\u{2019}\nalpha\nbeta\ngamma\ntotal 12 cm\u{2019}";
    let first = layer_lines_to_put_first(native, read, true, &thresholds, None, PlainOcrRows::every())
        .expect("the native row is put first");
    assert_eq!(
        text_with_layer_first(read, &first),
        "total 12 cm3\n\ntotal 12 cm\u{2019}\nalpha\nbeta\ngamma",
        "the misread row after the shared rows leaves; the one before them stays"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn boxed_duplicate_misread_leaves_only_its_own_flat_and_structured_row() {
    use super::super::document::{PlainOcrRows, finish_mixed_layer_prepend, layer_lines_to_put_first};
    use crate::core::config::OcrQualityThresholds;

    let (native, mut read) = measure_rows();
    read.insert(0, read[3].clone());
    let positions: Vec<_> = std::iter::once(native.len() + 1).chain(0..native.len()).collect();
    let read = read.join("\n");
    let rows = super::lines_at_rows(&read, &positions);
    let native_refs: Vec<_> = native.iter().map(String::as_str).collect();
    let boxes = super::page_boxes(&native_refs, &rows);

    for (scenario, first_box, omit_matched) in [
        ("distinct", Some(rows[0].bbox), false),
        ("coincident", Some(rows[4].bbox), false),
        ("only unboxed duplicate remains", None, true),
    ] {
        let mut doc = InternalDocument::new("pdf");
        for (index, (text, row)) in read.lines().zip(&rows).enumerate() {
            if omit_matched && index == 4 {
                continue;
            }
            let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
            element.bbox = if index == 0 { first_box } else { Some(row.bbox) }.map(test_row_bbox);
            doc.push_element(element);
        }
        let first = layer_lines_to_put_first(
            &stored_layer(&native.join("\n")),
            &read,
            false,
            &OcrQualityThresholds::default(),
            Some(&boxes),
            PlainOcrRows::of_page(Some(&doc), None),
        )
        .expect("the native measure row is restored");
        assert_eq!(first.lines, native[3]);
        let mut expected = doc.elements.clone();
        let mut expected_flat: Vec<_> = read.lines().collect();
        if scenario == "distinct" {
            expected.remove(4);
            expected_flat.remove(4);
        }
        let mut flat = read.clone();
        finish_mixed_layer_prepend(&mut flat, Some(&mut doc), &first);
        assert_eq!(
            flat,
            format!("{}\n\n{}", native[3], expected_flat.join("\n")),
            "{scenario}"
        );
        assert_eq!(doc.elements[1..], expected, "{scenario}");
    }
}

/// The OCR text holds a boxed misread row twice and the structured page once, at the row's box: the
/// box still finds the row's own line, so the row leaves the text and the structured page there.
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_boxed_misread_row_the_ocr_text_holds_more_often_leaves_at_its_box() {
    use super::super::document::{PlainOcrRows, finish_mixed_layer_prepend, layer_lines_to_put_first};
    use crate::core::config::OcrQualityThresholds;

    let (native, mut read) = measure_rows();
    read.insert(0, read[3].clone());
    let positions: Vec<_> = std::iter::once(native.len() + 1).chain(0..native.len()).collect();
    let read = read.join("\n");
    let rows = super::lines_at_rows(&read, &positions);
    let native_refs: Vec<_> = native.iter().map(String::as_str).collect();
    let boxes = super::page_boxes(&native_refs, &rows);

    let mut doc = InternalDocument::new("pdf");
    for (text, row) in read.lines().zip(&rows).skip(1) {
        let mut element = InternalElement::text(ElementKind::Paragraph, text, 0);
        element.bbox = Some(test_row_bbox(row.bbox));
        doc.push_element(element);
    }
    let first = layer_lines_to_put_first(
        &stored_layer(&native.join("\n")),
        &read,
        false,
        &OcrQualityThresholds::default(),
        Some(&boxes),
        PlainOcrRows::of_page(Some(&doc), None),
    )
    .expect("the native measure row is restored");
    assert_eq!(first.lines, native[3]);
    assert!(first.misread_ocr_rows.iter().all(|row| row.bbox.is_some()));
    let mut expected = doc.elements.clone();
    expected.remove(3);
    let mut expected_flat: Vec<_> = read.lines().collect();
    expected_flat.remove(4);
    let mut flat = read.clone();
    finish_mixed_layer_prepend(&mut flat, Some(&mut doc), &first);
    assert_eq!(flat, format!("{}\n\n{}", native[3], expected_flat.join("\n")));
    assert_eq!(doc.elements[1..], expected);
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn test_row_bbox(bbox: super::super::document::LineBox) -> crate::types::BoundingBox {
    crate::types::BoundingBox {
        x0: f64::from(bbox.left),
        y0: f64::from(bbox.top),
        x1: f64::from(bbox.right),
        y1: f64::from(bbox.bottom),
    }
}

const DRAWN_LABELS: [&str; 6] = ["OAKLEAF", "MARLOW", "TERNWICK", "HOLLIS", "BRAMBLE", "SEDGE"];

/// A page of invented labels drawn one letter at a time: every label reads as one-letter words,
/// six labels to a row. Also the OCR rows that read the same labels as whole words. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn letter_by_letter_labels(count: usize) -> (String, Vec<&'static str>) {
    let labels: Vec<&'static str> = (0..count)
        .map(|n| DRAWN_LABELS[(n * 5 + n / 3) % DRAWN_LABELS.len()])
        .collect();
    let rows: Vec<String> = labels
        .chunks(6)
        .map(|row| {
            row.iter()
                .map(|label| label.chars().map(String::from).collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join(" ")
        })
        .collect();
    (rows.join("\n"), labels)
}

/// The OCR text that reads whole labels until it holds `share` of the page's letters and digits. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn ocr_that_keeps(labels: &[&str], share: f64) -> (String, f64) {
    let total: usize = labels.iter().map(|label| label.len()).sum();
    let mut kept = 0;
    let mut read = Vec::new();
    for label in labels {
        if kept as f64 >= share * total as f64 {
            break;
        }
        kept += label.len();
        read.push(*label);
    }
    (read.join(" "), kept as f64 / total as f64)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn accepted_for(native: &str, ocr: &str, judge_marked: bool) -> bool {
    use super::super::document::accepted_ocr_page_replacements;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let read = [(1, ocr.to_string())].into_iter().collect();
    accepted_ocr_page_replacements(native, &one_page(native), &read, &thresholds, move |_| judge_marked)
        .contains_key(&1)
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_page_of_letter_by_letter_labels_fails_the_check_on_one_clause_only() {
    use super::super::scoring::evaluate_native_text_for_ocr;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (native, _) = letter_by_letter_labels(300);
    let decision = evaluate_native_text_for_ocr(&native, Some(1), &thresholds);
    assert!(decision.fallback, "fixture: the page fails the native-text check");
    assert!(decision.stats.fragmented_word_ratio >= thresholds.critical_fragmented_word_ratio);
    let without = crate::core::config::OcrQualityThresholds {
        critical_fragmented_word_ratio: f64::INFINITY,
        ..thresholds
    };
    assert!(
        !evaluate_native_text_for_ocr(&native, Some(1), &without).fallback,
        "fixture: no other clause fails the page"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn the_half_line_decides_for_a_letter_by_letter_page() {
    let (native, labels) = letter_by_letter_labels(300);
    let (under, under_share) = ocr_that_keeps(&labels, 0.49);
    let (over, over_share) = ocr_that_keeps(&labels, 0.50);
    assert!(
        (0.49..0.5).contains(&under_share) && (0.5..0.51).contains(&over_share),
        "fixture: {under_share} and {over_share} straddle 0.5 within a hundredth"
    );
    assert!(!accepted_for(&native, &under, true), "under half: native text stays");
    assert!(
        accepted_for(&native, &over, true),
        "over half: OCR text replaces the page"
    );
}

/// The letter-by-letter labels plus whole words, so that one-letter words make `share` of the page's
/// words. Whole words never repeat in a row. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
fn labels_page_with_one_letter_share(share: f64) -> String {
    const WHOLE_WORDS: [&str; 7] = ["bridge", "garden", "lantern", "meadow", "harbor", "quarry", "willow"];
    let (labels_text, _) = letter_by_letter_labels(300);
    let letters = labels_text.split_whitespace().count();
    let whole = (letters as f64 * (1.0 - share) / share).round() as usize;
    let words: Vec<&str> = (0..whole).map(|n| WHOLE_WORDS[n % WHOLE_WORDS.len()]).collect();
    format!("{labels_text}\n{}", words.join(" "))
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn the_one_letter_share_limit_decides_when_a_page_fails_the_check() {
    use super::super::scoring::evaluate_native_text_for_ocr;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let below = labels_page_with_one_letter_share(0.78);
    let above = labels_page_with_one_letter_share(0.82);
    let below_decision = evaluate_native_text_for_ocr(&below, Some(1), &thresholds);
    let above_decision = evaluate_native_text_for_ocr(&above, Some(1), &thresholds);
    assert!(
        (0.77..0.79).contains(&below_decision.stats.fragmented_word_ratio)
            && (0.81..0.83).contains(&above_decision.stats.fragmented_word_ratio),
        "fixture: {} and {} straddle the limit",
        below_decision.stats.fragmented_word_ratio,
        above_decision.stats.fragmented_word_ratio
    );
    assert!(
        !below_decision.fallback,
        "a page just under the limit is readable text and stays native"
    );
    assert!(
        above_decision.fallback,
        "a page just over the limit fails the native-text check"
    );
    let without = crate::core::config::OcrQualityThresholds {
        critical_fragmented_word_ratio: f64::INFINITY,
        ..thresholds
    };
    assert!(
        !evaluate_native_text_for_ocr(&above, Some(1), &without).fallback,
        "fixture: the page over the limit fails on that clause only"
    );
}

#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_letter_by_letter_page_that_fails_another_clause_still_goes_to_ocr() {
    use super::super::scoring::evaluate_native_text_for_ocr;
    let thresholds = crate::core::config::OcrQualityThresholds::default();
    let (labels_text, labels) = letter_by_letter_labels(300);
    // Replacement characters count as garbage when the page is not judged on its readable text. ~keep
    let readable = labels_text.chars().filter(|c| !c.is_whitespace()).count();
    let native = format!("{labels_text}\n{}", "\u{FFFD}".repeat(readable / 3));
    let without = crate::core::config::OcrQualityThresholds {
        critical_fragmented_word_ratio: f64::INFINITY,
        ..thresholds.clone()
    };
    assert!(
        evaluate_native_text_for_ocr(&native, Some(1), &without).fallback,
        "fixture: the page fails the garbage clause as well"
    );
    let (ocr, share) = ocr_that_keeps(&labels, 0.2);
    assert!(share < 0.5, "fixture: OCR keeps a fifth: {share}");
    assert!(
        accepted_for(&native, &ocr, false),
        "a page with a second failing clause has a broken layer: OCR text replaces it"
    );
}

#[cfg(all(feature = "pdf", feature = "ocr", feature = "tokio-runtime"))]
#[path = "reopen_password_route_tests.rs"]
mod reopen_password_route_tests;

/// A marked table row whose clean code OCR reads as letters (`B12` as `Bl2`) is the OCR row's row:
/// restoring the native row with its marker stripped would replace the value with a broken one. ~keep
#[cfg(any(feature = "ocr", feature = "ocr-pipeline"))]
#[test]
fn a_marked_row_whose_clean_code_ocr_misreads_as_letters_keeps_the_ocr_read() {
    let mut native = forty_rows();
    native[0] = "filters B12 Willow \u{FFFD}12.50".to_string();
    let mut read = forty_rows();
    read[0] = "filters Bl2 Willow 612.50".to_string();
    let read_text = read.join("\n");
    for boxes in [None, Some(row_boxes(&native, &read))] {
        assert_eq!(merged_page(&native.join("\n"), &read_text, boxes.as_ref()), read_text);
    }
}
