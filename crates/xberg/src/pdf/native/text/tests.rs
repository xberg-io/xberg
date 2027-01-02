use super::*;
use xberg_native_pdf::geometry::Rect;
use xberg_native_pdf::layout::TextSpan;

mod column_gutter_tests;

#[test]
fn scan_grade_uses_the_requested_threshold_even_when_force_ocr_shadows_it() {
    let mut config = ExtractionConfig::default();
    assert_eq!(
        scan_grade_min_confidence(Some(&config)),
        crate::core::config::DEFAULT_SCANNED_MIN_CONFIDENCE
    );
    assert_eq!(
        scan_grade_min_confidence(None),
        crate::core::config::DEFAULT_SCANNED_MIN_CONFIDENCE
    );
    config.set_ocr_switches(crate::core::config::extraction::OcrSwitches {
        force_ocr: true,
        #[allow(deprecated)]
        ocr_strategy: crate::core::config::OcrStrategy::ScannedPages { min_confidence: 0.9 },
        ..Default::default()
    });
    assert_eq!(scan_grade_min_confidence(Some(&config)), 0.9);
}

fn span(text: &str, x: f32, y: f32, height: f32, font_size: f32) -> TextSpan {
    span_with_width(text, x, y, font_size * 0.6, height, font_size)
}

fn slanted_scan_grid_spans() -> Vec<TextSpan> {
    [
        ["Upper", "Valve", "11.5", "21.5", "31.5", "41.5"],
        ["Middle", "Valve", "12.5", "22.5", "32.5", "42.5"],
        ["Lower", "Valve", "13.5", "23.5", "33.5", "43.5"],
    ]
    .into_iter()
    .enumerate()
    .flat_map(|(row, cells)| {
        cells
            .into_iter()
            .zip([50.0, 90.0, 200.0, 270.0, 340.0, 410.0])
            .map(move |(text, x)| {
                let y = 690.0 - row as f32 * 12.0 - (x - 50.0) * 0.045;
                span_with_width(text, x, y, 22.0, 10.0, 10.0)
            })
    })
    .collect()
}

#[test]
fn scan_word_rebuild_keeps_slanted_grid_headings_with_their_values() {
    let spans = slanted_scan_grid_spans();
    assert_eq!(
        scan_layer_text(&spans),
        "Upper Valve 11.5 21.5 31.5 41.5\nMiddle Valve 12.5 22.5 32.5 42.5\nLower Valve 13.5 23.5 33.5 43.5"
    );
}

fn tight_slanted_scan_grid_spans() -> Vec<TextSpan> {
    let mut spans = slanted_scan_grid_spans();
    for row in spans.as_chunks_mut::<6>().0 {
        // Leave a 1 pt gap, below the ordinary 1.5 pt number-fragment threshold.
        row[2].bbox.width = row[3].bbox.x - row[2].bbox.x - 1.0;
    }
    spans
}

#[test]
fn scan_word_rebuild_separates_tight_decimal_cells_in_a_proven_grid() {
    let spans = tight_slanted_scan_grid_spans();
    let mut in_x_order: Vec<_> = spans.iter().collect();
    in_x_order.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
    assert!(scan_grid_rows::repair_word_rows(&in_x_order).is_some());
    assert_eq!(
        scan_layer_text(&spans),
        "Upper Valve 11.5 21.5 31.5 41.5\nMiddle Valve 12.5 22.5 32.5 42.5\nLower Valve 13.5 23.5 33.5 43.5"
    );
}

#[test]
fn scan_word_rebuild_separates_tight_cells_with_whitespace_outside_the_decimal_seam() {
    let mut spans = tight_slanted_scan_grid_spans();
    spans[2].text.insert_str(0, "  ");
    spans[3].text.push_str("  ");
    assert_eq!(
        scan_layer_text(&spans),
        "Upper Valve  11.5 21.5  31.5 41.5\nMiddle Valve 12.5 22.5 32.5 42.5\nLower Valve 13.5 23.5 33.5 43.5"
    );
}

#[test]
fn scan_word_rebuild_preserves_existing_whitespace_at_the_decimal_seam() {
    let mut spans = tight_slanted_scan_grid_spans();
    spans[2].text.push(' ');
    spans[3].text.insert(0, ' ');
    assert_eq!(
        scan_layer_text(&spans),
        "Upper Valve 11.5  21.5 31.5 41.5\nMiddle Valve 12.5 22.5 32.5 42.5\nLower Valve 13.5 23.5 33.5 43.5"
    );
}

#[test]
fn scan_word_rebuild_separates_overlapping_stacked_decimals_with_outer_whitespace() {
    let left = span_with_width("  11.5", 72.0, 100.0, 24.0, 10.0, 10.0);
    let right = span_with_width("21.5  ", 95.0, 94.0, 24.0, 10.0, 10.0);
    let seam = Seam {
        gap: -1.0,
        line_space_threshold: 5.0,
        script_boundary: false,
        between_words: true,
        stacked_cells_apart: true,
    };
    let mut output = left.text.clone();
    push_rebuild_seam(&mut output, &left, &right, &seam);
    output.push_str(&right.text);
    assert_eq!(output, "  11.5 21.5  ");
}

#[test]
fn scan_word_rebuild_keeps_authored_whitespace_between_overlapping_stacked_decimals() {
    let left = span_with_width("11.5 ", 72.0, 100.0, 24.0, 10.0, 10.0);
    let right = span_with_width(" 21.5", 95.0, 94.0, 24.0, 10.0, 10.0);
    let seam = Seam {
        gap: -1.0,
        line_space_threshold: 5.0,
        script_boundary: false,
        between_words: true,
        stacked_cells_apart: true,
    };
    let mut output = left.text.clone();
    push_rebuild_seam(&mut output, &left, &right, &seam);
    output.push_str(&right.text);
    assert_eq!(output, "11.5  21.5");
}

#[test]
fn scan_grid_repair_requires_complete_rows_and_located_headings() {
    let repairs = |spans: &[TextSpan]| {
        let mut in_x_order: Vec<_> = spans.iter().collect();
        in_x_order.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
        scan_grid_rows::repair_word_rows(&in_x_order).is_some()
    };
    let full = slanted_scan_grid_spans();
    assert!(repairs(&full));

    let mut missing_cell = full.clone();
    let _ = missing_cell.pop();
    assert!(!repairs(&missing_cell));
    let mut between_rows = full.clone();
    between_rows[1].bbox.y -= 6.0;
    assert!(!repairs(&between_rows));
    let mut overlapping_headings = full;
    overlapping_headings[0].bbox.width = 42.0;
    assert!(!repairs(&overlapping_headings));
}

#[test]
fn scan_word_rebuild_separates_overlapping_decimals_on_distinct_baselines() {
    let cell = |text, x, y| span_with_width(text, x, y, 18.0, 10.0, 10.0);
    let cells = [
        cell("0.5", 70.0, 650.0),
        cell("1,0", 70.5, 662.0),
        cell("0,8", 71.0, 674.0),
        cell("1.02", 145.0, 646.0),
        cell("1,58", 145.5, 658.0),
        cell("1,58", 146.0, 670.0),
        cell("1.58", 220.0, 642.0),
        cell("3.37", 220.5, 654.0),
        cell("2.13", 221.0, 666.0),
    ];
    assert_eq!(scan_layer_text(&cells), "0.5 1,0 0,8 1.02 1,58 1,58 1.58 3.37 2.13");
}

#[test]
fn scan_word_rebuild_separates_stacked_cells_that_are_not_plain_decimals() {
    // Cells of one column of the NASA page of #6187, in page-x order.
    let cells = [
        span_with_width("3. 562", 192.0, 217.0, 12.0, 4.0, 4.0),
        span_with_width("3, 573", 192.0, 211.0, 12.0, 4.0, 4.0),
        span_with_width("3.583", 192.0, 205.0, 9.0, 4.0, 4.0),
        span_with_width("3.", 192.0, 200.0, 3.0, 4.0, 4.0),
    ];
    let joined = |stacked_cells_apart| {
        let mut output = cells[0].text.clone();
        for pair in cells.windows(2) {
            let seam = Seam {
                gap: pair[1].bbox.x - pair[0].bbox.right(),
                line_space_threshold: 2.0,
                script_boundary: false,
                between_words: true,
                stacked_cells_apart,
            };
            push_rebuild_seam(&mut output, &pair[0], &pair[1], &seam);
            output.push_str(&pair[1].text);
        }
        output
    };
    assert_eq!(joined(true), "3. 562 3, 573 3.583 3.");
    assert_eq!(joined(false), "3. 5623, 5733.5833.");
}

#[test]
fn scan_word_rebuild_keeps_intra_number_seams_on_one_baseline() {
    let pieces = [
        span_with_width("1.", 70.0, 650.0, 10.0, 10.0, 10.0),
        span_with_width("25", 80.0, 650.0, 10.0, 10.0, 10.0),
    ];
    assert_eq!(scan_layer_text(&pieces), "1.25");
}

#[test]
fn should_separate_two_numbers_that_are_set_a_narrow_gap_apart() {
    let bits = [
        span_with_width("63", 202.2, 356.58, 7.8, 7.0, 6.99),
        span_with_width("62", 210.78, 356.46, 7.8, 7.0, 6.99),
        span_with_width("61", 219.6, 356.64, 7.8, 7.0, 6.99),
    ];
    assert_eq!(assemble_page_text(&bits), "63 62 61");

    let pieces_of_one_number = [
        span_with_width("19", 100.0, 356.0, 7.8, 7.0, 6.99),
        span_with_width("84", 108.1, 356.0, 7.8, 7.0, 6.99),
    ];
    assert_eq!(assemble_page_text(&pieces_of_one_number), "1984");
}

fn span_with_width(text: &str, x: f32, y: f32, width: f32, height: f32, font_size: f32) -> TextSpan {
    TextSpan {
        text: text.to_string(),
        bbox: Rect { x, y, width, height },
        font_size,
        ..TextSpan::default()
    }
}

#[test]
fn producer_pairing_rejects_values_overlapping_another_visual_row() {
    let mut spans = Vec::new();
    for row in 1..=10 {
        let y = 750.0 - row as f32 * 24.0;
        spans.push(span_with_width(&format!("Item {row}"), 72.0, y, 36.0, 10.0, 10.0));
        if row == 3 {
            spans.push(span_with_width("wrap", 72.0, y - 12.0, 25.0, 10.0, 10.0));
        }
        spans.push(span_with_width(
            &format!("Value {}", row * 11),
            360.0,
            y,
            46.0,
            10.0,
            10.0,
        ));
    }
    for (sequence, span) in spans.iter_mut().enumerate() {
        span.sequence = sequence;
        span.mcid_scope = Some(McidScope::Page(0));
    }
    spans.sort_by(|a, b| a.bbox.x.total_cmp(&b.bbox.x));
    assert!(
        producer_paired_table_order(&spans, 0, 612.0).is_some(),
        "ordinary cells must pair"
    );

    let mut admitted = Vec::new();
    for (target, height) in [("Value 44", 16.0), ("Value 55", 25.0)] {
        let mut overlapping = spans.clone();
        let value = overlapping.iter_mut().find(|s| s.text == target).expect("target value");
        value.bbox.height = height;
        if producer_paired_table_order(&overlapping, 0, 612.0).is_some() {
            admitted.push(target);
        }
    }
    assert!(
        admitted.is_empty(),
        "right cells overlapping an earlier wrap or paired label were admitted: {admitted:?}"
    );
}

#[cfg(feature = "layout-detection")]
#[test]
fn layout_order_retains_source_adjacent_fragments_without_moving_spans() {
    let spans = [
        span_with_width("word", 72.0, 700.0, 20.0, 12.0, 12.0),
        span_with_width("!", 92.0, 706.5, 2.0, 6.0, 6.0),
        span_with_width("Other line", 72.0, 680.0, 44.0, 12.0, 12.0),
    ];
    assert_eq!(inline_fragment_anchors(&spans), [None, Some(0), None]);
    assert_eq!(layout_text(&spans, &[2, 0, 1]), "Other line\n\nword!");
    assert_eq!(layout_text(&spans, &[1, 0]), "!word");
    assert_eq!(layout_text(&spans, &[2, 1]), "Other line\n\n!");
}

#[cfg(feature = "layout-detection")]
#[test]
fn layout_order_respects_an_explicit_native_split_boundary() {
    let first = span_with_width("alpha", 72.0, 700.0, 24.0, 12.0, 12.0);
    let mut second = span_with_width("beta", 96.0, 700.0, 24.0, 12.0, 12.0);
    second.split_boundary_before = true;
    assert_eq!(layout_text(&[first, second], &[0, 1]), "alpha beta");
}

#[cfg(feature = "layout-detection")]
#[test]
fn layout_order_respects_a_split_on_the_base_of_a_reversed_fragment() {
    let mut base = span_with_width("word", 72.0, 700.0, 20.0, 12.0, 12.0);
    base.split_boundary_before = true;
    let fragment = span_with_width("!", 92.0, 706.5, 2.0, 6.0, 6.0);
    let spans = [base, fragment];

    assert_eq!(inline_fragment_anchors(&spans), [None, Some(0)]);
    assert_eq!(layout_text(&spans, &[0, 1]), "word!");
    assert_eq!(layout_text(&spans, &[1, 0]), "! word");
}

#[cfg(feature = "layout-detection")]
fn layout_text(spans: &[TextSpan], order: &[usize]) -> String {
    rewritten_layout_text(spans, order, None, |_, _| {})
}

#[cfg(feature = "layout-detection")]
fn observed_layout_text(
    spans: &[TextSpan],
    order: &[usize],
    math: Option<super::super::math_latex::IndexedRewrite>,
) -> (String, Vec<(usize, usize)>) {
    let mut ranges = Vec::new();
    let text = rewritten_layout_text(spans, order, math, |start, end| ranges.push((start, end)));
    (text, ranges)
}

/// The layout path wrote line-wrap hyphens the column-aware path rejoins, so plain text
/// depended on whether layout detection ran.
#[cfg(feature = "layout-detection")]
#[test]
fn layout_order_rejoins_line_wrap_hyphens_and_maps_span_ranges() {
    let spans = [
        span_with_width("the per-", 72.0, 700.0, 40.0, 12.0, 12.0),
        span_with_width("turbagens", 72.0, 686.0, 50.0, 12.0, 12.0),
    ];
    let (text, ranges) = observed_layout_text(&spans, &[0, 1], None);
    assert_eq!(text, "the perturbagens");
    let written: Vec<&str> = ranges.iter().map(|&(start, end)| &text[start..end]).collect();
    assert_eq!(written, ["the per", "turbagens"]);
}

/// The layout path wrote a formula's glyphs as scattered prose, where the column-aware
/// path writes LaTeX; a span the formula absorbs reports an empty range.
#[cfg(feature = "layout-detection")]
#[test]
fn layout_order_writes_math_as_latex_and_keeps_order_positions() {
    let math_span = |text: &str, font: &str, size: f32, x: f32, width: f32, baseline: f32| TextSpan {
        text: text.to_string(),
        bbox: Rect::new(x, baseline, width, size),
        font_name: font.into(),
        font_size: size,
        ..TextSpan::default()
    };
    let spans = [
        math_span("where", "CMR10", 10.0, 100.0, 25.0, 700.0),
        math_span("δ", "CMMI10", 10.0, 128.0, 5.0, 700.0),
        math_span("n,n", "CMMI7", 7.0, 133.0, 10.0, 698.5),
        math_span("represents the Kronecker delta.", "CMR10", 10.0, 146.0, 130.0, 700.0),
    ];
    let math = super::super::math_latex::rewrite_math_spans_indexed(&spans);
    assert_eq!(
        math.as_ref().map(|(_, index_map)| index_map.clone()),
        Some(vec![Some(0), Some(1), None, Some(2)])
    );
    let (text, ranges) = observed_layout_text(&spans, &[0, 1, 2, 3], math);
    let written: Vec<&str> = ranges.iter().map(|&(start, end)| &text[start..end]).collect();
    assert_eq!(
        written,
        ["where", "$\\delta_{n,n}$", "", "represents the Kronecker delta."]
    );
    assert_eq!(
        ranges[2].0, ranges[3].0,
        "an absorbed span sits at the next written span"
    );
}

/// The first page's column-aware text, or `None` when the fixture is absent; a missing
/// public-corpus fixture fails the test under `XBERG_REQUIRE_TEST_FIXTURES=1`.
fn extract_fixture_page(relative: &str) -> Option<String> {
    extract_fixture_page_at(relative, 0)
}

/// Page `page_index`'s column-aware text, or `None` when the fixture is absent.
fn extract_fixture_page_at(relative: &str, page_index: usize) -> Option<String> {
    // `.corpus-cache/` is the license-restricted benchmark reference corpus. The public
    // bucket refuses it and the fixture fetch cannot materialise it, so requiring it would
    // fail every CI run; the benchmarks workflow restores it and runs these tests with
    // `XBERG_REQUIRE_CORPUS_CACHE=1`. ~keep
    let bytes = if relative.starts_with(".corpus-cache/") {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../test_documents")
            .join(relative);
        match std::fs::read(&path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                assert!(
                    std::env::var_os("XBERG_REQUIRE_CORPUS_CACHE").is_none_or(|value| value != "1"),
                    "XBERG_REQUIRE_CORPUS_CACHE=1 but {} is missing",
                    path.display()
                );
                eprintln!(
                    "SKIP: {} is missing; run `scripts/benchmarks/restore-corpus-cache.sh`",
                    path.display()
                );
                return None;
            }
            Err(error) => panic!("fixture {} exists but cannot be read: {error}", path.display()),
        }
    } else {
        let Some(bytes) = crate::utils::read_test_fixture(relative) else {
            assert!(
                std::env::var_os("XBERG_REQUIRE_TEST_FIXTURES").is_none_or(|value| value != "1"),
                "XBERG_REQUIRE_TEST_FIXTURES=1 but {relative} is missing"
            );
            return None;
        };
        bytes
    };
    let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("PDF fixture must parse");
    Some(
        extract_page_text_column_aware(
            &document,
            page_index,
            &xberg_native_pdf::optional_content::ExcludedLayers::new(),
            NativePageTextOptions::default(),
        )
        .expect("PDF fixture must extract")
        .text,
    )
}

#[test]
fn arxiv_abstract_rejoins_its_line_wrap_hyphens() {
    let Some(text) = extract_fixture_page(".corpus-cache/pdf/2305.09790.pdf") else {
        return;
    };
    for (stem, rest) in [
        ("per", "turbagens"),
        ("ap", "proximately"),
        ("morpho", "logical"),
        ("im", "provement"),
    ] {
        assert!(
            !text.contains(&format!("{stem}-\n{rest}")),
            "{stem}-/{rest} left split in {text:?}"
        );
        assert!(
            text.contains(&format!("{stem}{rest}")),
            "missing {stem}{rest} in {text:?}"
        );
    }
}

#[test]
fn subscripts_between_same_font_runs_rejoin_their_formula() {
    let Some(text) = extract_fixture_page("pdf/embedded_images_tables.pdf") else {
        return;
    };
    assert!(
        text.contains("0.5 M H2SO4"),
        "formula split around its subscripts: {text:?}"
    );
}

#[test]
fn tagged_hebrew_page_uses_logical_structure_order() {
    let Some(text) = extract_fixture_page("pdf/rtl_hebrew_native.pdf") else {
        return;
    };
    let positions: Vec<_> = [
        "דוח בדיקת חילוץ בעברית",
        "מספר בקשה:",
        "REQ-2026-104",
        "OCR-v2.1",
        "שלבי הבדיקה",
        "מצב",
    ]
    .iter()
    .map(|anchor| {
        text.find(anchor)
            .unwrap_or_else(|| panic!("missing {anchor:?} in {text:?}"))
    })
    .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "wrong logical order: {text:?}"
    );
}

#[test]
fn tagged_arabic_page_uses_logical_structure_order() {
    let Some(text) = extract_fixture_page("pdf/rtl_arabic_native.pdf") else {
        return;
    };
    let positions: Vec<_> = ["تقرير", "رقم الطلب:", "REQ-2026-104", "OCR", "خطوات", "الحالة"]
        .iter()
        .map(|anchor| {
            text.find(anchor)
                .unwrap_or_else(|| panic!("missing {anchor:?} in {text:?}"))
        })
        .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "wrong logical order: {text:?}"
    );
}

#[test]
fn tagged_rtl_filtered_layer_path_uses_logical_structure_order() {
    let Some(bytes) = crate::utils::read_test_fixture("pdf/rtl_hebrew_native.pdf") else {
        return;
    };
    let document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("RTL PDF fixture must parse");
    let excluded = xberg_native_pdf::optional_content::ExcludedLayers::from(std::collections::HashSet::from([
        "absent-test-layer".to_string(),
    ]));
    let page = page_text_with_options_excluding_layers(&document, 0, &excluded)
        .expect("filtered RTL PDF fixture must extract");
    let text = assemble_page_text(&page.spans);
    let positions: Vec<_> = ["מספר בקשה:", "REQ-2026-104", "OCR-v2.1", "שלבי הבדיקה", "מצב"]
        .iter()
        .map(|anchor| {
            text.find(anchor)
                .unwrap_or_else(|| panic!("missing {anchor:?} in {text:?}"))
        })
        .collect();

    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
}

#[test]
fn structured_order_of_a_layer_filtered_page_reuses_the_column_aware_read() {
    let Some(bytes) = crate::utils::read_test_fixture("pdf/rtl_hebrew_native.pdf") else {
        return;
    };
    let excluded = xberg_native_pdf::optional_content::ExcludedLayers::from(std::collections::HashSet::from([
        "absent-test-layer".to_string(),
    ]));
    let margins = PageMarginFractions::default();

    let document = xberg_native_pdf::PdfDocument::from_bytes(bytes.clone()).expect("fixture must parse");
    let page = page_text_with_options_excluding_layers(&document, 0, &excluded).expect("filtered read");
    assert!(page.raw.is_some(), "a layer-filtered read keeps its raw spans");
    let reused = structured_path_page_spans(&document, 0, &excluded, margins, page.raw.as_ref());

    let reread_document = xberg_native_pdf::PdfDocument::from_bytes(bytes).expect("fixture must parse");
    let reread = structured_path_page_spans(&reread_document, 0, &excluded, margins, None);

    assert!(reused.is_some());
    assert_eq!(
        serde_json::to_value(&reused).unwrap(),
        serde_json::to_value(&reread).unwrap()
    );
}

#[test]
fn numeric_footnote_is_not_glued_to_prose() {
    let spans = vec![
        span_with_width("Il successivo comma 3", 121.1, 317.57, 135.52274, 12.96, 12.96),
        span_with_width("5", 256.73, 317.57, 4.26, 8.52, 8.52),
        span_with_width("5", 85.104, 148.10, 3.24, 6.48, 6.48),
        span_with_width("L’articolo 16", 91.464, 144.62, 52.917, 9.96, 9.96),
    ];
    assert!(assemble_page_text(&spans).starts_with("Il successivo comma 3 5\n"));
    assert!(rebuild_text_from_fragmented_spans(&spans).starts_with("Il successivo comma 3 5\n"));
}

#[test]
fn numeric_footnote_text_rise_gets_a_separator() {
    let body = span_with_width("comma 3", 10.0, 100.0, 40.0, 12.0, 12.0);
    let mut marker = span_with_width("5", 50.1, 100.0, 5.0, 12.0, 12.0);
    marker.text_rise = 0.3;
    let note = [
        span_with_width("5", 10.0, 20.0, 4.0, 6.0, 6.0),
        span_with_width("A supporting note", 15.0, 20.0, 60.0, 8.0, 8.0),
    ];
    assert!(assemble_page_text(&[body, marker, note[0].clone(), note[1].clone()]).starts_with("comma 3 5\n"));
}

#[test]
fn numeric_footnote_keeps_detached_marker_at_its_anchor() {
    let spans = vec![
        span_with_width("comma 3", 100.0, 100.0, 60.0, 12.0, 12.0),
        span_with_width("Next paragraph", 100.0, 70.0, 70.0, 12.0, 12.0),
        span_with_width("5", 160.1, 100.0, 4.0, 8.0, 8.0),
        span_with_width("5", 100.0, 20.0, 4.0, 6.0, 6.0),
        span_with_width("A supporting note", 105.0, 20.0, 60.0, 8.0, 8.0),
    ];
    assert!(assemble_page_text(&spans).starts_with("comma 3 5\n\nNext paragraph\n"));
}

/// Out-of-order short strings on a page of words: two far apart paragraphs, then four pairs of
/// marks with the right one drawn first and 2 pt higher.
fn page_of_words_with_marks(render_mode: u8) -> String {
    let mut content = format!("{render_mode} Tr\n");
    let mut show = |x: f32, y: f32, text: &str| {
        content.push_str(&format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n"));
    };
    show(72.0, 700.0, "Remove the front cover of the boiler housing");
    show(72.0, 640.0, "Measure the temperature inside the chamber");
    for mark in 0..4 {
        let y = 420.0 - mark as f32 * 30.0;
        show(300.0, y + 2.0, &format!("{}A", mark + 1));
        show(100.0, y, &format!("{}B", mark + 1));
    }
    text_of_content(&content, NativePageTextOptions::default())
}

/// The page text of one Helvetica page that holds `content`.
/// How many Tesseract reads the whole extraction of the page makes: none for a page that the OCR
/// gate reads natively. `key` sets the counter of this test apart.
#[cfg(all(feature = "ocr", feature = "tokio-runtime", feature = "bundle-tessdata-eng"))]
fn ocr_reads_of(pdf: Vec<u8>, key: usize, thresholds: Option<crate::core::config::OcrQualityThresholds>) -> usize {
    let limits = crate::security::SecurityLimits {
        max_archive_size: key,
        ..Default::default()
    };
    let config = crate::core::config::ExtractionConfig {
        use_cache: false,
        ocr: Some(crate::core::config::OcrConfig {
            security_limits: Some(limits.clone()),
            quality_thresholds: thresholds,
            ..Default::default()
        }),
        security_limits: Some(limits),
        ..Default::default()
    };
    let input = crate::ExtractInput::from_bytes(pdf, "application/pdf", None);
    let runtime = tokio::runtime::Runtime::new().expect("runtime");
    runtime
        .block_on(crate::extract(input, &config))
        .expect("extract the page");
    crate::ocr::tesseract_backend::read_counter::reads(key)
}

fn text_of_content(content: &str, options: NativePageTextOptions) -> String {
    text_of_pdf(pdf_of_content(content), options)
}

fn text_of_pdf(pdf: Vec<u8>, options: NativePageTextOptions) -> String {
    let document = xberg_native_pdf::PdfDocument::from_bytes(pdf).expect("PDF fixture must parse");
    let excluded = xberg_native_pdf::optional_content::ExcludedLayers::new();
    extract_page_text_column_aware(&document, 0, &excluded, options)
        .expect("page text")
        .text
}

fn pdf_of_content(content: &str) -> Vec<u8> {
    pdf_of_content_and_fields(content, &[])
}

/// One Helvetica page that holds `content`, with one filled text field for each value.
fn pdf_of_content_and_fields(content: &str, values: &[String]) -> Vec<u8> {
    let fields: String = (0..values.len()).map(|field| format!("{} 0 R ", field + 6)).collect();
    let (form, annotations) = if values.is_empty() {
        (String::new(), String::new())
    } else {
        (
            format!(" /AcroForm << /Fields [{fields}] >>"),
            format!(" /Annots [{fields}]"),
        )
    };
    let mut objects = vec![
        format!("<< /Type /Catalog /Pages 2 0 R{form} >>"),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_string(),
        format!(
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
                 /Resources << /Font << /F1 5 0 R >> >>{annotations} >>"
        ),
        format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len()),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (field, value) in values.iter().enumerate() {
        let (x, y) = (72 + (field % 6) * 75, 110_usize.saturating_sub((field / 6) * 16));
        objects.push(format!(
            "<< /Type /Annot /Subtype /Widget /FT /Tx /T (f{field}) /V ({value}) \
                 /Rect [{x} {y} {} {}] /P 3 0 R >>",
            x + 30,
            y + 12
        ));
    }
    let mut pdf = String::from("%PDF-1.4\n");
    let mut offsets = Vec::new();
    for (index, object) in objects.iter().enumerate() {
        offsets.push(pdf.len());
        pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
    }
    let xref = pdf.len();
    let count = objects.len() + 1;
    pdf.push_str(&format!("xref\n0 {count}\n0000000000 65535 f \n"));
    for offset in offsets {
        pdf.push_str(&format!("{offset:010} 00000 n \n"));
    }
    pdf.push_str(&format!(
        "trailer\n<< /Size {count} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF"
    ));
    pdf.into_bytes()
}

#[test]
fn form_fields_past_the_page_limit_are_reported_as_a_warning() {
    let read = |fields: usize| {
        let values: Vec<String> = (0..fields).map(|field| format!("v{field}")).collect();
        let pdf = pdf_of_content_and_fields("BT /F1 10 Tf 72 700 Td (Body) Tj ET", &values);
        let mut document = NativeDocument {
            doc: xberg_native_pdf::PdfDocument::from_bytes(pdf).expect("PDF fixture must parse"),
        };
        let (.., evidence) = extract_text_and_metadata(&mut document, None).expect("extraction");
        evidence
            .warnings
            .into_iter()
            .map(|warning| (warning.source.into_owned(), warning.message.into_owned()))
            .collect::<Vec<_>>()
    };

    assert_eq!(read(widget_values::MAX_WIDGETS_PER_PAGE), Vec::new());
    assert_eq!(
        read(widget_values::MAX_WIDGETS_PER_PAGE + 2),
        vec![(
            "pdf_forms".to_owned(),
            "page 1: 2 form field values past the limit of 10000 were left out of the page text".to_owned()
        )]
    );
}

/// Sixteen rows of words, one of each pair held by one string and the other drawn one glyph at
/// a time on uneven baselines, its second half first; then the marks that are read right first.
#[cfg(feature = "ocr-pipeline")]
fn half_spelled_page(pairs: &[(&str, &str)]) -> String {
    // Helvetica advance widths of the letters a to z, in thousandths of the size.
    const WIDTHS: [u16; 26] = [
        556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500,
        722, 500, 500, 500,
    ];
    let advance = |letter: u8| f32::from(WIDTHS[usize::from(letter - b'a')]) / 100.0;
    let mut content = String::new();
    let mut show = |x: f32, y: f32, text: &str| {
        content.push_str(&format!("BT /F1 10 Tf 1 0 0 1 {x:.2} {y:.2} Tm ({text}) Tj ET\n"));
    };
    for row in 0..16 {
        let (mut whole, mut spelled) = pairs[row % pairs.len()];
        let (y, mut x) = (720.0 - row as f32 * 18.0, 72.0_f32);
        for _ in 0..2 {
            show(x, y, whole);
            x += whole.bytes().map(advance).sum::<f32>() + 2.8;
            let places: Vec<(f32, char)> = spelled
                .bytes()
                .map(|letter| {
                    let at = x;
                    x += advance(letter);
                    (at, char::from(letter))
                })
                .collect();
            let half = places.len() / 2;
            for index in (half..places.len()).chain(0..half) {
                let (at, letter) = places[index];
                show(at, y + [0.0, 4.0, 8.0][index % 3], &letter.to_string());
            }
            x += 2.8;
            (whole, spelled) = (spelled, whole);
        }
    }
    for mark in 0..5 {
        let y = 380.0 - mark as f32 * 30.0;
        show(260.0 + mark as f32 * 47.0, y + 3.5, &format!("{}A", mark + 1));
        show(80.0 + mark as f32 * 33.0, y, &format!("{}B", mark + 1));
    }
    content
}

/// A drawn page with filled form fields, which the OCR gate reads natively: its text is what the
/// gate reads, so a drawn page keeps the read that it had.
#[test]
#[cfg(feature = "ocr-pipeline")]
fn a_page_with_filled_fields_keeps_its_route() {
    const PAIRS: [(&str, &str); 8] = [
        ("boiler", "handle"),
        ("chamber", "gasket"),
        ("filter", "nozzle"),
        ("piston", "washer"),
        ("sensor", "switch"),
        ("socket", "spring"),
        ("bracket", "fitting"),
        ("cylinder", "rotator"),
    ];
    const MORE: [&str; 8] = [
        "valve", "gauge", "motor", "lever", "flange", "bearing", "coupling", "manifold",
    ];
    for (case, (words, fields)) in [(14, 4), (15, 8), (16, 16), (18, 36)].into_iter().enumerate() {
        let mut content = half_spelled_page(&PAIRS);
        for word in 0..words {
            let (x, y) = (72 + (word % 6) * 75, 200 - (word / 6) * 18);
            content.push_str(&format!(
                "BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({}) Tj ET\n",
                MORE[word % MORE.len()]
            ));
        }
        let values: Vec<String> = "QXZJVK"
            .chars()
            .flat_map(|first| "QXZJVK".chars().map(move |second| format!("{first}{second}")))
            .take(fields)
            .collect();
        let text = text_of_pdf(
            pdf_of_content_and_fields(&content, &values),
            NativePageTextOptions::default(),
        );
        assert!(values.iter().all(|value| text.contains(value.as_str())), "{text:?}");
        #[cfg(all(feature = "ocr", feature = "tokio-runtime", feature = "bundle-tessdata-eng"))]
        assert_eq!(
            ocr_reads_of(
                pdf_of_content_and_fields(&content, &values),
                640 << 20 | (4 + case),
                None
            ),
            0,
            "the gate sent the page with {fields} fields to OCR"
        );
        #[cfg(not(all(feature = "ocr", feature = "tokio-runtime", feature = "bundle-tessdata-eng")))]
        let _ = case;
    }
}

/// A drawn page keeps the gap rule, so a number drawn in two strings that touch stays whole, also
/// with the second one 2 pt higher than the first.
#[test]
fn a_number_in_two_strings_of_a_drawn_page_stays_whole() {
    let mut content = String::new();
    let mut show = |x: f32, y: f32, text: &str| {
        content.push_str(&format!("BT /F1 10 Tf 1 0 0 1 {x} {y} Tm ({text}) Tj ET\n"));
    };
    for row in 0..10 {
        for column in [72.0, 172.0, 272.0] {
            show(column, 700.0 - row as f32 * 16.0, "main valve pump");
        }
    }
    // The Helvetica advance of "371." at 10 pt is 19.46 pt.
    show(130.0, 500.0, "371.");
    for mark in 0..5 {
        let y = 380.0 - mark as f32 * 30.0;
        show(122.0, y + 3.5, &format!("{}A", mark + 1));
        show(72.0, y, &format!("{}B", mark + 1));
    }
    show(149.46, 502.0, "80453");
    let text = text_of_content(&content, NativePageTextOptions::default());
    assert!(text.contains("371.80453"), "{text:?}");
}

#[test]
fn an_ocr_layer_of_words_is_rebuilt() {
    let text = page_of_words_with_marks(3);
    assert!(text.contains("boiler housing\nMeasure"), "{text:?}");
}

#[test]
fn raised_exponent_in_prose_keeps_its_existing_join() {
    let spans = vec![
        span_with_width("compute 2", 100.0, 100.0, 60.0, 12.0, 12.0),
        span_with_width("3", 160.1, 104.0, 4.0, 8.0, 8.0),
    ];
    assert_eq!(assemble_page_text(&spans), "compute 23");
}

#[test]
fn exponent_with_a_matching_note_number_keeps_its_join() {
    let spans = vec![
        span_with_width("The theorem says that 1", 100.0, 100.0, 120.0, 12.0, 12.0),
        span_with_width("2", 220.1, 100.0, 4.0, 8.0, 8.0),
        span_with_width(" + 1", 224.1, 100.0, 20.0, 12.0, 12.0),
        span_with_width("2", 100.0, 20.0, 4.0, 6.0, 6.0),
        span_with_width("An unrelated footnote", 105.0, 20.0, 60.0, 8.0, 8.0),
    ];
    assert!(assemble_page_text(&spans).starts_with("The theorem says that 12 + 1\n"));
    assert!(rebuild_text_from_fragmented_spans(&spans).starts_with("The theorem says that 12 + 1\n"));
}

#[test]
fn numeric_note_evidence_must_be_smaller_and_below_the_reference() {
    let body = span_with_width("comma 3", 100.0, 100.0, 60.0, 12.0, 12.0);
    let marker = span_with_width("5", 160.1, 100.0, 4.0, 8.0, 8.0);
    for (y, size) in [(200.0, 8.0), (20.0, 12.0)] {
        let definitions = [
            span_with_width("5", 100.0, y, 4.0, 6.0, 6.0),
            span_with_width("A numbered paragraph", 105.0, y, 60.0, size, size),
        ];
        let notes = numeric_notes(&definitions);
        assert!(!needs_numeric_script_boundary(&body, &marker, &notes, None));
    }
    let definitions = [
        span_with_width("5", 100.0, 20.0, 4.0, 6.0, 6.0),
        span_with_width("A supporting note", 105.0, 20.0, 60.0, 8.0, 8.0),
    ];
    let notes = numeric_notes(&definitions);
    let distant = span_with_width("5", 343.0, 100.0, 4.0, 8.0, 8.0);
    assert!(!needs_numeric_script_boundary(&body, &distant, &notes, None));
    let spaced_body = span_with_width("comma 3 ", 100.0, 100.0, 60.0, 12.0, 12.0);
    assert!(!needs_numeric_script_boundary(&spaced_body, &marker, &notes, None));
}

#[test]
fn numeric_footnote_controls_keep_existing_joins() {
    for (body, script, size, expected) in [
        ("3", "5", 12.0, "35"),
        ("x", "2", 8.0, "x2"),
        ("there are 2", "2", 8.0, "there are 22"),
        ("2", "32+1", 8.0, "232+1"),
    ] {
        let spans = vec![
            span_with_width(body, 10.0, 100.0, 40.0, 12.0, 12.0),
            span_with_width(script, 50.1, 100.0, 8.0, size, size),
        ];
        assert_eq!(assemble_page_text(&spans), expected);
        assert_eq!(rebuild_text_from_fragmented_spans(&spans), expected);
    }
}

/// Two small words 0.4 em apart in their own size, on a line that also holds a large label.
#[test]
fn fragmented_rebuild_measures_a_word_gap_in_the_right_span_size() {
    let spans = vec![
        span_with_width("alpha", 100.0, 500.0, 15.0, 6.0, 6.0),
        span_with_width("beta", 117.4, 500.0, 12.0, 6.0, 6.0),
        span_with_width("TOTAL", 300.0, 501.0, 60.0, 20.0, 20.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "alpha beta TOTAL");
}

/// A word that steps down in size on the same baseline is a new word, not a script.
#[test]
fn fragmented_rebuild_splits_a_smaller_word_on_the_same_baseline() {
    let spans = vec![
        span_with_width("Name", 100.0, 500.0, 30.0, 12.0, 12.0),
        span_with_width("first", 132.4, 500.0, 15.0, 8.0, 8.0),
        span_with_width("Second", 132.4, 470.0, 30.0, 12.0, 12.0),
        span_with_width("lower", 164.8, 467.0, 30.0, 12.0, 12.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "Name first\nSecond lower");
}

/// The fragmented-glyph branch wrote line-wrap hyphens every other plain branch rejoins.
#[test]
fn fragmented_page_text_rejoins_line_wrap_hyphens() {
    let spans = vec![
        span_with_width("the", 100.0, 500.0, 18.0, 12.0, 12.0),
        span_with_width("per-", 121.0, 500.0, 22.0, 12.0, 12.0),
        span_with_width("turbagens", 100.0, 470.0, 54.0, 12.0, 12.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "the per-\nturbagens");
    assert_eq!(fragmented_page_text(&spans), "the perturbagens");
}

#[test]
fn fragmented_rebuild_keeps_a_script_on_its_symbol() {
    let mut raised = span_with_width("3", 107.6, 500.0, 4.0, 8.0, 8.0);
    raised.text_rise = 0.33;
    for (index, expected) in [
        (span_with_width("B", 107.6, 497.0, 5.0, 8.0, 8.0), "cB"),
        (span_with_width("v", 107.6, 497.5, 4.0, 7.0, 7.0), "cv"),
        (raised, "c3"),
    ] {
        let spans = vec![span_with_width("c", 100.0, 500.0, 5.6, 12.0, 12.0), index];
        assert_eq!(rebuild_text_from_fragmented_spans(&spans), expected);
    }
}

/// An OCR layer can hold a punctuation mark as a string of its own, which stays on its word.
#[test]
fn fragmented_rebuild_keeps_punctuation_on_its_word() {
    let touching = |left: &str, right: &str| {
        let spans = vec![
            span_with_width(left, 100.0, 500.0, 10.0, 10.0, 10.0),
            span_with_width(right, 110.0, 500.0, 10.0, 10.0, 10.0),
        ];
        rebuild_lines(&spans, true)
    };
    for mark in [
        ",", ".", ";", ":", "!", "?", ")", "]", "}", "\u{201D}", "\u{2019}", "\u{BB}",
    ] {
        assert_eq!(touching("word", mark), format!("word{mark}"));
    }
    for mark in ["(", "[", "{", "\u{201C}", "\u{2018}", "\u{AB}"] {
        assert_eq!(touching(mark, "word"), format!("{mark}word"));
    }
    for mark in ["\"", "'", "-", "\u{2010}", "/"] {
        assert_eq!(touching("word", mark), format!("word{mark}"));
        assert_eq!(touching(mark, "word"), format!("{mark}word"));
    }
    let apart = vec![
        span_with_width("word", 100.0, 500.0, 10.0, 10.0, 10.0),
        span_with_width(".", 140.0, 500.0, 3.0, 10.0, 10.0),
    ];
    assert_eq!(rebuild_lines(&apart, true), "word .");
}

/// An OCR layer can hold one number as two strings, which stays whole unless the gap is wide. Two
/// numbers that touch, such as two cells of a row, stay two.
#[test]
fn fragmented_rebuild_keeps_a_number_whole() {
    let seam = |left: &str, right: &str, x: f32| {
        let spans = vec![
            span_with_width(left, 100.0, 500.0, 10.0, 10.0, 10.0),
            span_with_width(right, x, 500.0, 10.0, 10.0, 10.0),
        ];
        rebuild_lines(&spans, true)
    };
    for (left, right) in [
        ("9.", "99"),
        ("999", "9."),
        ("999", "9,"),
        ("999", "9%"),
        ("999", "9)"),
        ("999", "9km"),
        ("45.4", "6.5"),
        ("9,", "999"),
        ("371.", "80453"),
        ("4", "634"),
        ("9", ".5"),
    ] {
        assert_eq!(seam(left, right, 110.0), format!("{left}{right}"));
        assert_eq!(seam(left, right, 140.0), format!("{left} {right}"));
    }
    for (left, right) in [("46", "34"), ("12.50", "34.00"), ("word.", "2"), ("2", "words")] {
        assert_eq!(seam(left, right, 110.0), format!("{left} {right}"));
    }
}

/// Han and kana text marks no word with a gap: a gap beside such a character is layout.
#[test]
fn fragmented_rebuild_keeps_a_gap_beside_cjk_unspaced() {
    let spans = vec![
        span_with_width("第", 100.0, 500.0, 10.0, 10.0, 10.0),
        span_with_width("17", 112.0, 500.0, 10.0, 10.0, 10.0),
        span_with_width("回", 124.0, 500.0, 10.0, 10.0, 10.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "第17回");
}

/// Fullwidth forms and CJK punctuation mark no word with a gap either: a bracket, a fullwidth
/// digit or a corner bracket beside a 0.2 em gap stays joined, as at the base.
#[test]
fn fragmented_rebuild_keeps_a_gap_beside_fullwidth_forms_and_cjk_punctuation() {
    for (left, middle, right, expected) in [
        ("（", "１", "）", "（１）"),
        ("「", "AB", "」", "「AB」"),
        ("２", "０", "年", "２０年"),
    ] {
        let spans = vec![
            span_with_width(left, 100.0, 500.0, 10.0, 10.0, 10.0),
            span_with_width(middle, 112.0, 500.0, 10.0, 10.0, 10.0),
            span_with_width(right, 124.0, 500.0, 10.0, 10.0, 10.0),
        ];
        assert_eq!(rebuild_text_from_fragmented_spans(&spans), expected);
    }
}

/// #4944/#4945: short fragmented vertical CJK columns read right-to-left and are separate
/// word/block boundaries, not one unspaced Chinese line, so the rebuild puts the rightmost
/// column first and a space at the seam between them. ~keep
#[test]
fn fragmented_rebuild_separates_short_vertical_cjk_columns() {
    let mut left = span_with_width("第", 100.0, 500.0, 10.0, 20.0, 10.0);
    left.wmode = 1;
    let mut right = span_with_width("回", 102.0, 500.0, 10.0, 20.0, 10.0);
    right.wmode = 1;
    assert_eq!(rebuild_text_from_fragmented_spans(&[left, right]), "回 第");
}

/// A span that holds only a space glyph already marks the gap on both of its sides: the rebuild
/// adds no second space.
#[test]
fn fragmented_rebuild_adds_no_space_beside_a_space_glyph() {
    let spans = vec![
        span_with_width("A", 100.0, 500.0, 7.0, 12.0, 12.0),
        span_with_width(" ", 109.0, 500.0, 3.0, 12.0, 12.0),
        span_with_width("B", 114.0, 500.0, 7.0, 12.0, 12.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "A B");
}

/// The rebuild of two strings on a page whose strings are words: a long word on another line makes
/// it one.
fn rebuild_between_words(left: &str, right: &str, x: f32) -> String {
    let spans = vec![
        span_with_width(left, 100.0, 500.0, 10.0, 10.0, 10.0),
        span_with_width(right, x, 501.0, 14.0, 10.0, 10.0),
        span_with_width("elsewhere", 100.0, 400.0, 45.0, 10.0, 10.0),
    ];
    let text = rebuild_lines(&spans, true);
    text.strip_suffix("\nelsewhere")
        .expect("the long word keeps its line")
        .to_string()
}

/// Level letters far apart on one line count as disorder, but the rebuild cannot order the turned
/// labels of a map page that hold most of its characters (#5117).
#[test]
fn fragmentation_detection_leaves_a_mostly_turned_page_alone() {
    let mut spans = Vec::new();
    for y in [700.0, 600.0, 500.0] {
        spans.push(span_with_width("O", 602.0, y + 1.0, 4.0, 5.5, 5.5));
        spans.push(span_with_width("I60", 375.0, y, 18.0, 12.0, 12.0));
    }
    let label = |text: &str| {
        let mut span = span_with_width(text, 279.0, 548.0, 20.0, 12.0, 12.0);
        span.rotation_degrees = 61.0;
        span
    };
    assert!(is_fragmented_span_list(&spans));

    spans.extend(["C28", "U32", "U46", "I28"].map(label));
    assert!(
        is_fragmented_span_list(&spans),
        "as many turned characters as level ones"
    );

    spans.push(label("A"));
    assert!(!is_fragmented_span_list(&spans));

    let notice = "The map shows the main roads of the county and the route numbers.";
    spans.push(span_with_width(notice, 60.0, 100.0, 300.0, 10.0, 10.0));
    assert!(
        !is_fragmented_span_list(&spans),
        "a level text block is not made of pieces"
    );
}

/// arXiv 2403.01333 page 5: the turned axis titles of three figures beside two columns of prose.
#[test]
fn fragmentation_detection_ignores_the_axis_titles_of_figures() {
    let mut spans = Vec::new();
    for y in [700.0, 600.0, 500.0] {
        spans.push(span_with_width("O", 602.0, y + 1.0, 4.0, 5.5, 5.5));
        spans.push(span_with_width("I60", 375.0, y, 18.0, 12.0, 12.0));
        let mut title = span_with_width("Cutoff (rad/s)", 310.0, y, 60.0, 8.0, 8.0);
        title.rotation_degrees = 90.0;
        spans.push(title);
    }
    for line in 0..8 {
        let prose = "A line of the page that the span assembler joined into one string.";
        spans.push(span_with_width(
            prose,
            60.0,
            400.0 - line as f32 * 12.0,
            300.0,
            10.0,
            10.0,
        ));
    }
    assert!(is_fragmented_span_list(&spans));
}

/// One turned stamp in the margin does not make a page of level pieces and prose a map.
#[test]
fn fragmentation_detection_ignores_a_single_turned_stamp() {
    let mut spans = Vec::new();
    for y in [700.0, 600.0, 500.0] {
        spans.push(span_with_width("O", 602.0, y + 1.0, 4.0, 5.5, 5.5));
        spans.push(span_with_width("I60", 375.0, y, 18.0, 12.0, 12.0));
    }
    let prose = "A line of the page that the span assembler joined into one string.";
    spans.push(span_with_width(prose, 60.0, 100.0, 300.0, 10.0, 10.0));
    let mut stamp = span_with_width("arXiv:2301.00001v1 [cs.CL]", 20.0, 300.0, 200.0, 20.0, 20.0);
    stamp.rotation_degrees = 90.0;
    spans.push(stamp);
    assert!(is_fragmented_span_list(&spans));
}

#[test]
fn fragmented_rebuild_keeps_turned_labels_out_of_the_level_lines() {
    let turned = |text: &str, x: f32, y: f32| {
        let mut span = span_with_width(text, x, y, 10.0, 10.0, 10.0);
        span.rotation_degrees = 90.0;
        span
    };
    let spans = vec![
        turned("6", 300.0, 500.0),
        span_with_width("Main", 100.0, 500.0, 40.0, 10.0, 10.0),
        turned("U25", 300.0, 600.0),
        span_with_width("text", 345.0, 500.0, 40.0, 10.0, 10.0),
        turned("U4", 300.0, 490.0),
        turned("C28", 320.0, 500.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "Main text\nU46\nU25\nC28");
}

#[test]
fn only_a_line_with_a_stepped_word_is_levelled_and_scripts_follow_their_base() {
    let piece = |text: &str, x: f32, y: f32, size: f32| span_with_width(text, x, y, size * 0.6, size, size);
    let levelled = |last: &str| {
        let mut spans: Vec<_> = (0..40)
            .map(|index| piece("ab", 900.0 - index as f32 * 12.0, 600.0, 10.0))
            .collect();
        let first = spans.len();
        spans.extend([
            piece("z", 40.0, 500.0, 10.0),
            piece("2", 46.0, 503.6, 7.0),
            piece("c", 200.0, 497.5, 10.0),
            piece(last, 206.0, 498.5, 10.0),
            piece("a", 220.0, 497.5, 10.0),
            piece("2", 226.0, 501.1, 7.0),
        ]);
        assert!(is_fragmented_span_list(&spans));
        level_uneven_pieces(&mut spans);
        spans[first..].iter().map(|span| span.bbox.y).collect::<Vec<f32>>()
    };
    assert_eq!(levelled("+"), [500.0, 503.6, 497.5, 498.5, 497.5, 501.1]);
    assert_eq!(levelled("d"), [497.5, 501.1, 497.5, 497.5, 497.5, 501.1]);
}

#[test]
fn uneven_pieces_of_one_line_take_one_baseline() {
    let piece = |text: &str, x: f32, y: f32| span_with_width(text, x, y, 10.0, 9.0, 9.0);
    let mut spans = vec![
        piece("th", 80.0, 501.0),
        piece("po", 40.0, 501.8),
        piece("Cl", 0.0, 500.0),
        piece("os", 10.0, 499.4),
        span_with_width("2", 90.0, 498.0, 4.0, 6.0, 6.0),
        piece("se", 10.0, 485.0),
        piece("to", 0.0, 484.0),
    ];
    level_uneven_pieces(&mut spans);
    let baselines: Vec<f32> = spans.iter().map(|span| (span.bbox.y * 10.0).round() / 10.0).collect();
    assert_eq!(baselines, [501.8, 501.8, 501.8, 501.8, 498.8, 485.0, 485.0]);
}

#[test]
fn a_raised_piece_comes_down_to_the_line_and_its_scripts() {
    let piece = |text: &str, x: f32, y: f32| span_with_width(text, x, y, 10.0, 9.0, 9.0);
    // Out of x order, so that the list reads as fragmented and is levelled at all. ~keep
    let mut spans = vec![
        piece("th", 20.0, 500.0),
        piece("Cl", 0.0, 500.0),
        piece("po", 40.0, 500.0),
        piece("os", 10.0, 500.0),
        piece("n", 50.0, 504.0),
        span_with_width("2", 100.0, 498.0, 4.0, 6.0, 6.0),
        piece("se", 40.0, 485.0),
        piece("to", 0.0, 485.0),
    ];
    level_uneven_pieces(&mut spans);
    let baselines: Vec<f32> = spans.iter().map(|span| span.bbox.y).collect();
    assert_eq!(baselines, [500.0, 500.0, 500.0, 500.0, 500.0, 498.0, 485.0, 485.0]);
}

#[test]
fn fragmented_rebuild_joins_touching_pieces_of_a_word() {
    let spans = vec![
        span_with_width("Re", 100.0, 500.0, 10.0, 10.0, 10.0),
        span_with_width("ad", 110.0, 501.0, 10.0, 10.0, 10.0),
        span_with_width("it", 123.0, 500.0, 8.0, 10.0, 10.0),
    ];
    assert_eq!(rebuild_text_from_fragmented_spans(&spans), "Read it");
}

#[test]
fn fragmented_rebuild_writes_a_space_between_two_strings_that_touch_or_overlap() {
    for x in [110.0, 109.0, 106.0] {
        assert_eq!(rebuild_between_words("key", "word", x), "key word");
    }
}

/// A script without spaces on either side of a touching seam, and a combining mark of any script on
/// the right, keep the seam's own gap test.
#[test]
fn fragmented_rebuild_joins_a_spaceless_script_and_a_combining_mark() {
    for (left, right, expected) in [
        ("\u{E01}", "\u{E02}", "\u{E01}\u{E02}"),
        ("A", "\u{E02}", "A\u{E02}"),
        ("\u{E01}", "B", "\u{E01}B"),
        ("e", "\u{301}", "e\u{301}"),
        ("\u{5D0}", "\u{5B8}", "\u{5D0}\u{5B8}"),
    ] {
        assert_eq!(rebuild_between_words(left, right, 110.0), expected);
    }
}

#[test]
fn should_exclude_native_spans_by_configured_page_margins() {
    let mut spans = vec![
        span("header", 20.0, 950.0, 10.0, 10.0),
        span("top boundary", 20.0, 900.0, 10.0, 10.0),
        span("body", 20.0, 400.0, 10.0, 10.0),
        span("bottom boundary", 20.0, 100.0, 10.0, 10.0),
        span("footer", 20.0, 40.0, 10.0, 10.0),
    ];

    retain_spans_inside_page_margins(
        &mut spans,
        0.0,
        1000.0,
        PageMarginFractions {
            top: 0.10,
            bottom: 0.10,
        },
    );

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        ["top boundary", "body", "bottom boundary"]
    );
}

/// A 90-degree side stamp anchored in the footer band must survive: its
/// origin sits inside the band, but a rotated run advances along page-y, so
/// the stamp reaches far into the body. Testing only `bbox.y` deleted the
/// whole run (`rotated_text_repair.rs`'s side-stamp assertion). The second
/// span is the control: rotated too, but genuinely confined to the band, so
/// the filter must still drop it. ~keep
#[test]
fn should_keep_a_rotated_side_stamp_that_reaches_out_of_the_footer_band() {
    let mut stamp = span_with_width("side stamp", 60.0, 18.0, 112.0, 11.0, 9.0);
    stamp.rotation_degrees = 90.0;
    let mut confined = span_with_width("rotated footer", 300.0, 18.0, 12.0, 11.0, 9.0);
    confined.rotation_degrees = 90.0;

    let mut spans = vec![stamp, confined];
    // #1574: `PageMarginFractions::default()` is now 0.0/0.0 (opt-in filter), so this
    // geometry test -- which is about the rotated-run advance, not about defaults --
    // uses the pre-1574 default fractions explicitly. ~keep
    retain_spans_inside_page_margins(
        &mut spans,
        0.0,
        792.0,
        PageMarginFractions {
            top: 0.06,
            bottom: 0.05,
        },
    );

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        ["side stamp"],
        "a rotated run reaching into the body must survive while one confined to the band is dropped"
    );
}

/// #4908: an upright vertical-writing span's box starts at the lower end of its
/// column, so a column ending 3 pt past the page bottom or inside the bottom margin
/// must be tested at its interior midpoint; a column genuinely confined to the band
/// is still dropped. ~keep
#[test]
fn should_keep_a_vertical_column_that_reaches_out_of_the_bottom_band() {
    let mut past_bottom = span_with_width("past edge", 300.0, -3.0, 20.0, 200.0, 20.0);
    past_bottom.wmode = 1;
    let mut in_margin = span_with_width("vertical footer column", 300.0, 1.0, 20.0, 200.0, 20.0);
    in_margin.wmode = 1;
    let mut confined = span_with_width("footer column", 60.0, 10.0, 20.0, 30.0, 20.0);
    confined.wmode = 1;

    let mut spans = vec![past_bottom, in_margin, confined];
    retain_spans_inside_page_margins(&mut spans, 0.0, 792.0, PageMarginFractions { top: 0.0, bottom: 0.06 });

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        ["past edge", "vertical footer column"]
    );
}

/// #1574: default margins are 0.0, so `PageMarginFractions::default()` must not
/// remove anything -- the header and footer here would have been dropped by the
/// pre-fix 0.06/0.05 defaults. ~keep
#[test]
fn should_not_filter_by_default_margins() {
    let mut spans = vec![
        span("header", 20.0, 860.0, 10.0, 10.0),
        span("body", 20.0, 500.0, 10.0, 10.0),
        span("footer", 20.0, 130.0, 10.0, 10.0),
    ];

    retain_spans_inside_page_margins(&mut spans, 100.0, 900.0, PageMarginFractions::default());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        ["header", "body", "footer"]
    );
}

/// Same geometry as the removed default-margin case above, but with explicit
/// non-zero fractions -- keeps the non-zero-page-origin accounting under test now
/// that the defaults themselves resolve to 0.0.
#[test]
fn should_resolve_configured_margins_and_account_for_non_zero_page_origin() {
    let mut spans = vec![
        span("header", 20.0, 860.0, 10.0, 10.0),
        span("body", 20.0, 500.0, 10.0, 10.0),
        span("footer", 20.0, 130.0, 10.0, 10.0),
    ];

    retain_spans_inside_page_margins(
        &mut spans,
        100.0,
        900.0,
        PageMarginFractions {
            top: 0.06,
            bottom: 0.05,
        },
    );

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        ["body"]
    );
}

/// #1574: a default-config document (`pdf_options: None`, and `Some(PdfConfig::default())`
/// with both margin fields `None`) must resolve to no filtering at all -- through 1.1.0 this
/// resolved to 0.06/0.05 and silently dropped a top-of-page title on every default scan.
#[test]
fn should_resolve_no_margins_for_a_default_config() {
    let margins = PageMarginFractions::from_extraction_config(None);
    assert_eq!(margins.top, 0.0);
    assert_eq!(margins.bottom, 0.0);

    let margins = PageMarginFractions::from_extraction_config(Some(&ExtractionConfig::default()));
    assert_eq!(margins.top, 0.0);
    assert_eq!(margins.bottom, 0.0);

    let config = ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig::default()),
        ..ExtractionConfig::default()
    };
    let margins = PageMarginFractions::from_extraction_config(Some(&config));
    assert_eq!(margins.top, 0.0);
    assert_eq!(margins.bottom, 0.0);
}

#[test]
fn should_disable_respective_pdf_margin_when_content_filter_includes_furniture() {
    let mut config = ExtractionConfig {
        pdf_options: Some(crate::core::config::PdfConfig {
            top_margin_fraction: Some(0.25),
            bottom_margin_fraction: Some(0.20),
            ..crate::core::config::PdfConfig::default()
        }),
        ..ExtractionConfig::default()
    };
    config.content_filter = Some(crate::core::config::ContentFilterConfig {
        include_headers: true,
        ..crate::core::config::ContentFilterConfig::default()
    });

    let margins = PageMarginFractions::from_extraction_config(Some(&config));

    assert_eq!(margins.top, 0.0);
    assert_eq!(margins.bottom, 0.20);

    config.content_filter = Some(crate::core::config::ContentFilterConfig {
        include_footers: true,
        ..crate::core::config::ContentFilterConfig::default()
    });
    let margins = PageMarginFractions::from_extraction_config(Some(&config));

    assert_eq!(margins.top, 0.25);
    assert_eq!(margins.bottom, 0.0);
}

/// Build a list of N single-char spans that each trigger a same-line x-disorder
/// event. All at the same y (zero height fallback path), each span's x is
/// `prev.x - font_size - 1` so cur.x < prev.x - font_size is always true.
fn disorder_spans(count: usize) -> Vec<TextSpan> {
    let font_size = 12.0_f32;
    let mut spans = Vec::with_capacity(count + 1);
    let mut x = 300.0_f32;
    for _i in 0..=count {
        spans.push(span("A", x, 700.0, 0.0, font_size));
        x = x - font_size - 1.0;
    }
    spans
}

#[test]
fn fragmentation_detected_at_threshold() {
    let spans = disorder_spans(MIN_DISORDER_COUNT);
    assert!(
        is_fragmented_span_list(&spans),
        "should detect fragmentation at exactly MIN_DISORDER_COUNT ({MIN_DISORDER_COUNT}) events"
    );
}

#[test]
fn fragmentation_not_detected_below_threshold() {
    let spans = disorder_spans(MIN_DISORDER_COUNT - 1);
    assert!(
        !is_fragmented_span_list(&spans),
        "must NOT detect fragmentation with {} events (threshold is {MIN_DISORDER_COUNT})",
        MIN_DISORDER_COUNT - 1
    );
}

#[test]
fn long_spans_never_count_toward_disorder() {
    let font_size = 12.0_f32;
    let mut spans = Vec::new();
    let mut x = 500.0_f32;
    for _ in 0..20 {
        spans.push(span("word", x, 700.0, 0.0, font_size));
        x = x - font_size - 1.0;
    }
    assert!(
        !is_fragmented_span_list(&spans),
        "word-level spans (> 3 chars) must never trigger fragmentation detection"
    );
}

#[test]
fn large_y_gap_not_classified_as_same_line() {
    let spans = vec![span("A", 300.0, 700.0, 0.0, 12.0), span("B", 50.0, 686.0, 0.0, 12.0)];
    assert!(
        !is_fragmented_span_list(&spans),
        "14 pt y-gap must not be classified as same-line (MAX_GLYPH_JITTER_PT={MAX_GLYPH_JITTER_PT})"
    );
}

#[test]
fn empty_spans_returns_false() {
    assert!(!is_fragmented_span_list(&[]));
}

#[test]
fn single_span_returns_false() {
    assert!(!is_fragmented_span_list(&[span("A", 100.0, 700.0, 0.0, 12.0)]));
}

#[test]
fn detached_subscripts_are_reinserted_into_chemical_formula() {
    let spans = vec![
        span_with_width("H", 100.0, 100.0, 6.0, 10.0, 10.0),
        span_with_width("SO", 108.0, 100.0, 12.0, 10.0, 10.0),
        span_with_width("solution", 124.0, 100.0, 36.0, 10.0, 10.0),
        span_with_width("2", 106.0, 96.0, 2.0, 6.0, 6.0),
        span_with_width("4", 120.0, 96.0, 2.0, 6.0, 6.0),
    ];

    assert_eq!(assemble_page_text(&spans), "H2SO4 solution");
}

#[test]
fn line_wrap_hyphen_is_rejoined_in_assembled_page_text() {
    let spans = vec![
        span_with_width("small molecule per-", 100.0, 100.0, 90.0, 10.0, 10.0),
        span_with_width("turbagens. In this work", 100.0, 88.0, 110.0, 10.0, 10.0),
    ];

    assert_eq!(assemble_page_text(&spans), "small molecule perturbagens. In this work");
}

#[test]
fn detached_phone_suffix_is_reinserted_without_space() {
    let spans = vec![
        span_with_width("273.879.750", 100.0, 100.0, 60.0, 10.0, 10.0),
        span_with_width("Population", 100.0, 75.0, 45.0, 10.0, 10.0),
        span_with_width("1", 160.0, 103.0, 3.0, 6.0, 6.0),
    ];

    assert_eq!(assemble_page_text(&spans), "273.879.7501\n\nPopulation");
}

#[test]
fn detached_final_glyph_is_reinserted_into_word() {
    let spans = vec![
        span_with_width("eli", 100.0, 100.0, 15.0, 10.0, 10.0),
        span_with_width("Table", 40.0, 75.0, 25.0, 10.0, 10.0),
        span_with_width("t", 115.0, 100.0, 5.0, 10.0, 10.0),
    ];

    assert_eq!(assemble_page_text(&spans), "elit\n\nTable");
}

#[test]
fn far_left_reset_starts_new_row_even_when_vertical_bands_overlap() {
    let spans = vec![
        span_with_width("1.000", 500.0, 100.0, 30.0, 10.0, 10.0),
        span_with_width("002", 30.0, 99.0, 18.0, 10.0, 10.0),
    ];

    assert_eq!(assemble_page_text(&spans), "1.000\n002");
}

#[test]
fn far_left_reset_does_not_split_rtl_text() {
    let mut next = span_with_width("العالم", 430.0, 100.0, 35.0, 10.0, 10.0);
    next.split_boundary_before = true;
    let spans = vec![span_with_width("مرحبا", 500.0, 100.0, 30.0, 10.0, 10.0), next];

    assert_eq!(assemble_page_text(&spans), "مرحبا العالم");
}

#[test]
fn rtl_advance_separates_distinct_table_cells() {
    let spans = vec![
        span_with_width("الحالة", 500.0, 100.0, 40.0, 10.0, 10.0),
        span_with_width("الرمز", 300.0, 100.0, 40.0, 10.0, 10.0),
        span_with_width("العدد", 100.0, 100.0, 40.0, 10.0, 10.0),
    ];

    assert_eq!(assemble_page_text(&spans), "الحالة الرمز العدد");
}

#[test]
fn far_left_reset_respects_rtl_span_metadata_for_ascii_text() {
    let mut previous = span_with_width("first", 500.0, 100.0, 30.0, 10.0, 10.0);
    previous.rtl_draw_logical = true;
    let mut next = span_with_width("second", 430.0, 100.0, 35.0, 10.0, 10.0);
    next.rtl_draw_logical = true;
    next.split_boundary_before = true;

    assert_eq!(assemble_page_text(&[previous, next]), "first second");
}

#[test]
fn far_left_reset_does_not_split_ascii_numbers_on_rtl_page() {
    let mut number = span_with_width("123", 500.0, 100.0, 20.0, 10.0, 10.0);
    number.split_boundary_before = true;
    let mut next_number = span_with_width("456", 430.0, 100.0, 20.0, 10.0, 10.0);
    next_number.split_boundary_before = true;
    let spans = vec![
        span_with_width("مرحبا", 570.0, 100.0, 30.0, 10.0, 10.0),
        number,
        next_number,
    ];

    assert_eq!(assemble_page_text(&spans), "مرحبا 123 456");
}

#[test]
fn moderate_math_backtrack_does_not_start_new_row() {
    let mut denominator = span_with_width("denominator", 65.0, 96.0, 55.0, 10.0, 10.0);
    denominator.split_boundary_before = true;
    let spans = vec![
        span_with_width("numerator", 100.0, 104.0, 45.0, 10.0, 10.0),
        denominator,
    ];

    assert_eq!(assemble_page_text(&spans), "numerator denominator");
}

#[test]
fn far_left_reset_does_not_split_rotated_text() {
    let mut previous = span_with_width("first", 500.0, 100.0, 30.0, 10.0, 10.0);
    previous.rotation_degrees = 90.0;
    let mut next = span_with_width("second", 430.0, 100.0, 35.0, 10.0, 10.0);
    next.rotation_degrees = 90.0;
    next.split_boundary_before = true;

    assert_eq!(assemble_page_text(&[previous, next]), "first second");
}

/// A span painted with a rotated text matrix. `x`/`y` stay page-space (that
/// is what xberg_native_pdf reports); `width` is the glyph-advance run along the
/// rotated baseline and `height` the font extent across it.
fn rotated_span(text: &str, x: f32, y: f32, width: f32, height: f32, rotation_degrees: f32) -> TextSpan {
    let mut span = span_with_width(text, x, y, width, height, height);
    span.rotation_degrees = rotation_degrees;
    span
}

fn direct_rotation_repair(spans: &[TextSpan]) -> Option<String> {
    let rotation_spans = spans.iter().map(rotation_span).collect::<Vec<_>>();
    crate::pdf::rotation::repair_rotated_page_text(&rotation_spans)
}

#[test]
fn rotation_repair_leaves_a_page_without_rotated_spans_alone() {
    let upright = vec![
        span_with_width("First line", 72.0, 700.0, 50.0, 10.0, 10.0),
        span_with_width("Second line", 72.0, 680.0, 55.0, 10.0, 10.0),
    ];
    assert_eq!(direct_rotation_repair(&upright), None);
    assert_eq!(repair_rotated_spans(&upright), None);
    assert_eq!(repair_rotated_spans(&[]), None);

    // Inside the repair's own tolerance, outside the stricter span-geometry one. ~keep
    let nearly_upright = vec![rotated_span("Nearly upright", 72.0, 700.0, 70.0, 10.0, 0.0005)];
    assert_eq!(direct_rotation_repair(&nearly_upright), None);
    assert_eq!(repair_rotated_spans(&nearly_upright), None);
}

#[test]
fn rotation_repair_still_rewrites_a_page_with_one_rotated_span() {
    let spans = vec![
        span_with_width("7", 72.0, 700.0, 6.0, 10.0, 10.0),
        rotated_span("Sideways table header", 400.0, 100.0, 105.0, 10.0, 90.0),
    ];
    let repaired = repair_rotated_spans(&spans);
    assert!(repaired.is_some(), "a dominant rotated span must still be repaired");
    assert_eq!(repaired, direct_rotation_repair(&spans));

    let rotated_only = vec![
        rotated_span("Motorcraft", 400.0, 100.0, 50.0, 10.0, 90.0),
        rotated_span("Premium", 400.0, 155.0, 40.0, 10.0, 90.0),
    ];
    let repaired = repair_rotated_spans(&rotated_only);
    assert!(repaired.is_some(), "an all-rotated page must still be repaired");
    assert_eq!(repaired, direct_rotation_repair(&rotated_only));
}

/// #1358 / #294 — a detached fragment of a rotated word must rejoin its
/// parent instead of being stranded at the end of the run.
///
/// Revert check (expect RED): restore the `rotation_degrees.abs() <=
/// f32::EPSILON` term in `span_geometry::is_ltr_writing_mode`'s callers —
/// i.e. use `is_horizontal_ltr` again in `find_inline_fragment_anchor` — and
/// this asserts `"MotorcrafPremiumt"`.
#[test]
fn should_rejoin_detached_fragment_of_rotated_word_when_rotation_matches() {
    let spans = vec![
        rotated_span("Motorcraf", 400.0, 100.0, 45.0, 10.0, 90.0),
        rotated_span("Premium", 400.0, 155.0, 40.0, 10.0, 90.0),
        rotated_span("t", 400.0, 145.0, 5.0, 10.0, 90.0),
    ];

    assert_eq!(assemble_page_text(&spans), "Motorcraft Premium");
}

/// #1358 / #294 — the anchor must still refuse to bridge two different
/// rotations, so a rotated fragment never steals an upright parent.
#[test]
fn should_not_anchor_fragment_across_differing_rotations() {
    let spans = vec![
        span_with_width("Motorcraf", 400.0, 100.0, 45.0, 10.0, 10.0),
        rotated_span("t", 445.0, 100.0, 5.0, 10.0, 90.0),
    ];

    assert_eq!(find_inline_fragment_anchor(1, &spans, &[None, None]), None);
}

/// #1358 / #293 — a sideways table reads down its own rows, not across
/// them: words on one rotated line are space-joined and the next rotated
/// line starts a new line.
///
/// Revert check (expect RED): restore the page-axis `y_gap` / `bbox.x`
/// arithmetic in `append_span_separator` and this asserts
/// `"Enginecoolant\n\n18.6\n\nquarts"` — every word of a line glued, every
/// line boundary turned into a paragraph break.
#[test]
fn should_read_rotated_table_rows_along_their_own_axis() {
    let spans = vec![
        rotated_span("Engine", 400.0, 100.0, 30.0, 10.0, 90.0),
        rotated_span("coolant", 400.0, 132.0, 32.0, 10.0, 90.0),
        rotated_span("18.6", 388.0, 100.0, 22.0, 10.0, 90.0),
        rotated_span("quarts", 388.0, 124.0, 30.0, 10.0, 90.0),
    ];

    assert_eq!(assemble_page_text(&spans), "Engine coolant\n18.6 quarts");
}

/// #1358 / #293 — the mixed page. A whole-page rotation transform would fix
/// the rotated body and break the upright running footer; only a per-run
/// frame reads both correctly, with a hard block break between them.
///
/// Revert check (expect RED): with the page-axis arithmetic restored this
/// asserts `"Enginecoolant\n\n18.6\n\nquarts\n\nPage 264"`.
#[test]
fn should_read_rotated_body_and_upright_footer_on_same_page() {
    let spans = vec![
        rotated_span("Engine", 400.0, 100.0, 30.0, 10.0, 90.0),
        rotated_span("coolant", 400.0, 132.0, 32.0, 10.0, 90.0),
        rotated_span("18.6", 388.0, 100.0, 22.0, 10.0, 90.0),
        rotated_span("quarts", 388.0, 124.0, 30.0, 10.0, 90.0),
        span_with_width("Page", 60.0, 40.0, 25.0, 10.0, 10.0),
        span_with_width("264", 88.0, 40.0, 15.0, 10.0, 10.0),
    ];

    assert_eq!(assemble_page_text(&spans), "Engine coolant\n18.6 quarts\n\nPage 264");
}

/// #1358 — upright pages must be byte-identical after the change. Two
/// wrapped body lines plus a paragraph break, all rotation 0.
#[test]
fn should_not_change_upright_page_assembly() {
    let spans = vec![
        span_with_width("Engine", 60.0, 700.0, 30.0, 10.0, 10.0),
        span_with_width("coolant", 92.0, 700.0, 32.0, 10.0, 10.0),
        span_with_width("18.6", 60.0, 688.0, 22.0, 10.0, 10.0),
        span_with_width("quarts", 84.0, 688.0, 30.0, 10.0, 10.0),
        span_with_width("Next", 60.0, 640.0, 25.0, 10.0, 10.0),
    ];

    assert_eq!(assemble_page_text(&spans), "Engine coolant\n18.6 quarts\n\nNext");
}

#[test]
fn inline_fragment_anchor_rejects_non_ltr_geometry() {
    let mut anchor = span_with_width("word", 100.0, 100.0, 30.0, 10.0, 10.0);
    anchor.rtl_draw_logical = true;
    let mut fragment = span_with_width("2", 130.0, 100.0, 3.0, 6.0, 6.0);
    fragment.rtl_draw_logical = true;
    let spans = vec![anchor, fragment];

    assert_eq!(find_inline_fragment_anchor(1, &spans, &[None, None]), None);
}

#[test]
fn inline_fragment_anchor_search_is_local() {
    let mut spans = vec![span_with_width("anchor", 100.0, 100.0, 30.0, 10.0, 10.0)];
    spans.extend(
        (0..=MAX_INLINE_FRAGMENT_ANCHOR_LOOKBACK)
            .map(|index| span_with_width("filler", 300.0, index as f32, 30.0, 10.0, 10.0)),
    );
    spans.push(span_with_width("2", 130.0, 100.0, 3.0, 6.0, 6.0));
    let anchors = vec![None; spans.len()];

    assert_eq!(find_inline_fragment_anchor(spans.len() - 1, &spans, &anchors), None);
}

#[test]
fn split_boundary_before_forces_space_between_adjacent_spans() {
    let mut next = span_with_width("002", 130.0, 100.0, 18.0, 10.0, 10.0);
    next.split_boundary_before = true;
    let spans = vec![span_with_width("1.000", 100.0, 100.0, 30.0, 10.0, 10.0), next];

    assert_eq!(assemble_page_text(&spans), "1.000 002");
}

#[test]
fn line_local_repair_preserves_column_aware_order() {
    let spans = vec![
        span_with_width("left-top", 40.0, 100.0, 40.0, 10.0, 10.0),
        span_with_width("left-bottom", 40.0, 80.0, 50.0, 10.0, 10.0),
        span_with_width("right-top", 300.0, 100.0, 45.0, 10.0, 10.0),
        span_with_width("right-bottom", 300.0, 80.0, 55.0, 10.0, 10.0),
    ];

    assert_eq!(
        assemble_page_text(&spans),
        "left-top\n\nleft-bottom\nright-top\n\nright-bottom"
    );
}

#[test]
fn sparse_two_column_prose_reorders_by_column() {
    let mut spans = vec![
        span_with_width("The committee reviewed the annual", 60.0, 712.0, 175.0, 11.0, 11.0),
        span_with_width("approved the budget for the", 330.0, 712.0, 145.0, 11.0, 11.0),
        span_with_width("report and", 60.0, 698.0, 52.0, 11.0, 11.0),
        span_with_width("coming fiscal year.", 330.0, 698.0, 92.0, 11.0, 11.0),
    ];

    assert!(reorder_sparse_two_column_page(&mut spans, 612.0));

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        [
            "The committee reviewed the annual",
            "report and",
            "approved the budget for the",
            "coming fiscal year."
        ]
    );
}

#[test]
fn sparse_two_column_table_keeps_row_order() {
    let mut spans = vec![
        span_with_width(
            "Regional revenue for the northern market.",
            60.0,
            712.0,
            210.0,
            11.0,
            11.0,
        ),
        span_with_width("Annual total for the current period.", 330.0, 712.0, 190.0, 11.0, 11.0),
        span_with_width(
            "Operating expense for the northern market.",
            60.0,
            698.0,
            220.0,
            11.0,
            11.0,
        ),
        span_with_width(
            "Quarterly total for the current period.",
            330.0,
            698.0,
            200.0,
            11.0,
            11.0,
        ),
    ];
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();

    assert!(!reorder_sparse_two_column_page(&mut spans, 612.0));

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

#[test]
fn sparse_verbose_form_keeps_row_order() {
    let mut spans = vec![
        span_with_width(
            "Account holder full legal name appears here:",
            60.0,
            712.0,
            215.0,
            11.0,
            11.0,
        ),
        span_with_width(
            "Mailing address for all official correspondence:",
            330.0,
            712.0,
            225.0,
            11.0,
            11.0,
        ),
        span_with_width(
            "Emergency contact relationship and telephone number:",
            60.0,
            698.0,
            235.0,
            11.0,
            11.0,
        ),
        span_with_width(
            "Preferred delivery method for annual notices:",
            330.0,
            698.0,
            215.0,
            11.0,
            11.0,
        ),
    ];
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();

    assert!(!reorder_sparse_two_column_page(&mut spans, 612.0));
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

#[test]
fn sparse_lowercase_table_keeps_row_order() {
    let mut spans = vec![
        span_with_width(
            "regional revenue for the northern market",
            60.0,
            712.0,
            210.0,
            11.0,
            11.0,
        ),
        span_with_width("annual total for the current period", 330.0, 712.0, 190.0, 11.0, 11.0),
        span_with_width(
            "operating expense for the northern market",
            60.0,
            698.0,
            220.0,
            11.0,
            11.0,
        ),
        span_with_width(
            "quarterly total for the current period.",
            330.0,
            698.0,
            200.0,
            11.0,
            11.0,
        ),
    ];
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();

    assert!(!reorder_sparse_two_column_page(&mut spans, 612.0));
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

/// Build the interleaved (pre-fix) span order a dense two-column page
/// naturally arrives in: sorted by full-page-width Y, so left- and
/// right-column lines at the same height are adjacent. Each column is one
/// coherent paragraph behind a one-word heading, mirroring GH#1397
/// ("Funding" / "References" welded together at the same height).
fn dense_two_column_spans() -> Vec<TextSpan> {
    const LEFT_X: f32 = 60.0;
    const RIGHT_X: f32 = 320.0;
    let mut left_heading = span_with_width("Funding", LEFT_X, 830.0, 70.0, 11.0, 11.0);
    let mut right_heading = span_with_width("References", RIGHT_X, 830.0, 90.0, 11.0, 11.0);
    left_heading.font_weight = xberg_native_pdf::layout::FontWeight::Bold;
    right_heading.font_weight = xberg_native_pdf::layout::FontWeight::Bold;
    let left_body = [
        "The committee reviewed annual budget totals",
        "and approved new funding for the coming year",
        "after several rounds of careful review by",
        "senior staff members from every department",
        "who evaluated priorities across the whole",
        "organization before reaching a final decision",
        "that reflected both short and long term goals",
        "for sustainable growth across all programs",
    ];
    let right_body = [
        "Numerous studies have examined similar",
        "programs across comparable institutions",
        "using consistent methodology and controls",
        "for measuring outcomes over multiple years",
        "researchers found consistent positive trends",
        "supporting continued investment going forward",
        "additional citations appear in the appendix",
        "for readers seeking further detail here",
    ];

    let mut spans = vec![left_heading, right_heading];
    for (row, (left_line, right_line)) in left_body.iter().copied().zip(right_body.iter().copied()).enumerate() {
        let y = 816.0 - row as f32 * 14.0;
        spans.push(span_with_width(left_line, LEFT_X, y, 200.0, 11.0, 11.0));
        spans.push(span_with_width(right_line, RIGHT_X, y, 190.0, 11.0, 11.0));
    }
    spans
}

#[test]
fn dense_two_column_right_to_left_page_reads_the_right_column_first() {
    let mut spans = dense_two_column_spans();
    for (index, span) in spans.iter_mut().enumerate() {
        let side = if span.bbox.x < 200.0 {
            "השמאלי"
        } else {
            "הימני"
        };
        span.text = format!("שורה בטור {side} של המסמך הזה {index}");
    }

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let xs = spans.iter().map(|span| span.bbox.x).collect::<Vec<_>>();
    assert_eq!(xs, [[320.0_f32; 9], [60.0_f32; 9]].concat());
}

/// The interleaved left and right lines of `dense_two_column_spans`, as band indices.
fn dense_band_columns() -> (Vec<usize>, Vec<usize>) {
    ((0..18).step_by(2).collect(), (1..18).step_by(2).collect())
}

#[test]
fn left_to_right_columns_on_a_right_to_left_page_read_the_left_column_first() {
    let mut spans = dense_two_column_spans();
    let band: Vec<usize> = (0..spans.len()).collect();
    for row in 0..60 {
        let text = format!("שורה ברוחב מלא של המסמך הזה שנכתב כולו בעברית {row}");
        spans.push(span_with_width(&text, 60.0, 600.0 - row as f32 * 10.0, 450.0, 9.0, 9.0));
    }
    let (left, right) = dense_band_columns();

    assert_eq!(reorder_band_columns(&spans, &band, 290.0), Some([left, right].concat()));
}

#[test]
fn right_to_left_columns_on_a_left_to_right_page_read_the_right_column_first() {
    let mut spans = dense_two_column_spans();
    let band: Vec<usize> = (0..spans.len()).collect();
    for (index, span) in spans.iter_mut().enumerate() {
        // Each column must average over 20 letters a line to classify as prose. ~keep
        span.text = format!("שורה בטור הראשון של המסמך הזה {index}");
    }
    for row in 0..60 {
        let text = format!("a full width line of a page written left to right in English {row}");
        spans.push(span_with_width(&text, 60.0, 600.0 - row as f32 * 10.0, 450.0, 9.0, 9.0));
    }
    let (left, right) = dense_band_columns();

    assert_eq!(reorder_band_columns(&spans, &band, 290.0), Some([right, left].concat()));
}

#[test]
fn dense_two_column_prose_reorders_by_column() {
    let mut spans = dense_two_column_spans();

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let texts = spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Funding",
            "The committee reviewed annual budget totals",
            "and approved new funding for the coming year",
            "after several rounds of careful review by",
            "senior staff members from every department",
            "who evaluated priorities across the whole",
            "organization before reaching a final decision",
            "that reflected both short and long term goals",
            "for sustainable growth across all programs",
            "References",
            "Numerous studies have examined similar",
            "programs across comparable institutions",
            "using consistent methodology and controls",
            "for measuring outcomes over multiple years",
            "researchers found consistent positive trends",
            "supporting continued investment going forward",
            "additional citations appear in the appendix",
            "for readers seeking further detail here",
        ]
    );
}

/// 2303.08597: an IEEE Letter page keeps 11.96pt of its 0.17in column gap free of ink,
/// just under 2% of the page width, at the same x on every full line.
#[test]
fn ieee_letter_column_gap_is_a_dense_gutter() {
    let left_line = |row: usize| format!("Left column line {row} carries justified running prose");
    let right_line = |row: usize| format!("Right column line {row} carries justified running prose");
    let mut spans = Vec::new();
    for row in 0..8 {
        let y = 700.0 - row as f32 * 12.0;
        spans.push(span_with_width(&left_line(row), 48.96, y, 251.06, 10.0, 10.0));
        spans.push(span_with_width(&right_line(row), 311.98, y, 251.06, 10.0, 10.0));
    }

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let expected: Vec<String> = (0..8).map(left_line).chain((0..8).map(right_line)).collect();
    assert_eq!(spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>(), expected);
}

/// 2209.05611 page 1: a centred title block and a full-width abstract over two columns set on
/// baselines 2.7pt apart. No line holds both columns and the title closes the page-wide
/// corridor, so only the lower half of the page shows the gutter.
#[test]
fn offset_columns_under_a_centred_title_split_at_the_lower_half_gutter() {
    let mut spans = vec![
        span_with_width(
            "Unidirectional propagation of spin waves",
            190.0,
            730.0,
            232.0,
            14.0,
            14.0,
        ),
        span_with_width("P. I. Gerevenkov and N. E. Khokhlov", 220.0, 700.0, 172.0, 10.0, 10.0),
        span_with_width("(Dated: March 1, 2023)", 260.0, 688.0, 92.0, 10.0, 10.0),
    ];
    for row in 0..4 {
        spans.push(span_with_width(
            &format!("Abstract line {row} runs across the whole page width in one justified block"),
            77.0,
            660.0 - row as f32 * 10.5,
            458.0,
            9.0,
            9.0,
        ));
    }
    let left_line = |row: usize| format!("left column sentence {row} continues the introduction here");
    let right_line = |row: usize| format!("right column sentence {row} continues the discussion there");
    for row in 0..20 {
        let y = 600.0 - row as f32 * 11.45;
        spans.push(span_with_width(&left_line(row), 54.0, y, 245.08, 10.0, 10.0));
        spans.push(span_with_width(&right_line(row), 317.01, y + 2.7, 245.0, 10.0, 10.0));
    }
    let header: Vec<String> = spans[..7].iter().map(|span| span.text.clone()).collect();

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let expected: Vec<String> = header
        .into_iter()
        .chain((0..20).map(left_line))
        .chain((0..20).map(right_line))
        .collect();
    assert_eq!(spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>(), expected);
}

/// A single column page has no gutter in its lower half either.
#[test]
fn a_single_column_page_under_a_title_has_no_lower_half_gutter() {
    let mut spans = vec![span_with_width("A centred title", 250.0, 730.0, 112.0, 14.0, 14.0)];
    for row in 0..30 {
        spans.push(span_with_width(
            &format!("single column body line {row} of ordinary running prose"),
            72.0,
            700.0 - row as f32 * 12.0,
            468.0 - (row % 3) as f32 * 40.0,
            10.0,
            10.0,
        ));
    }
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    assert_eq!(sole_whitespace_gutter(&spans, &lines, 612.0), None);
}

/// The same narrow gaps vote only where they repeat edge for edge: staggered gaps of the
/// same width are word or cell spacing, not one gutter.
#[test]
fn staggered_narrow_gaps_are_not_a_dense_gutter() {
    let mut spans = Vec::new();
    for row in 0..8 {
        let y = 700.0 - row as f32 * 12.0;
        let left_width = 230.0 + row as f32 * 3.0;
        spans.push(span_with_width(
            "left text run of this line",
            48.96,
            y,
            left_width,
            10.0,
            10.0,
        ));
        spans.push(span_with_width(
            "right text run of this line",
            48.96 + left_width + 11.96,
            y,
            200.0,
            10.0,
            10.0,
        ));
    }
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    assert_eq!(detect_split_x(&spans, &lines, 612.0), None);
}

/// A narrow gap after a short run is a table's cell gap however well it repeats.
#[test]
fn a_narrow_gap_after_a_short_run_is_not_a_justified_gutter() {
    let spans = vec![
        span_with_width("label cell", 171.5, 700.0, 150.0, 9.0, 9.0),
        span_with_width("value", 333.5, 700.0, 40.0, 9.0, 9.0),
    ];
    let line: SpanLine = vec![0, 1];

    assert_eq!(narrow_justified_gutter(&spans, &line, 12.24, 612.0), None);
    let wide = vec![
        span_with_width("a justified column line", 48.96, 700.0, 251.06, 10.0, 10.0),
        span_with_width("its neighbour", 311.98, 700.0, 100.0, 10.0, 10.0),
    ];
    let gap = narrow_justified_gutter(&wide, &line, 12.24, 612.0).expect("a justified line's gutter");
    assert!(
        (gap.0 - 300.02).abs() < 0.01 && (gap.1 - 311.98).abs() < 0.01,
        "{gap:?}"
    );
}

/// 2305.09790 page 1: only the indented abstract shares lines with the right column, so its
/// votes put the split 2pt inside the introduction below it, and a centred title across the
/// gutter leaves no empty corridor to redirect to. The split moves along the abstract's gap to
/// where only the title crosses it, and the left column reads whole before the right.
#[test]
fn indented_abstract_votes_do_not_cut_the_column_below() {
    let mut spans = vec![
        span_with_width(
            "A Centred Title Set Across Both Columns",
            150.0,
            760.0,
            300.0,
            11.0,
            11.0,
        ),
        span_with_width("And Its Second Line Across The Gutter", 170.0, 744.0, 270.0, 11.0, 11.0),
        span_with_width(
            "First Author, Second Author and Third Author",
            180.0,
            728.0,
            250.0,
            11.0,
            11.0,
        ),
    ];
    let abstract_line = |row: usize| format!("Abstract line {row} sits indented inside the column");
    let intro_line = |row: usize| format!("Introduction line {row} runs to the column edge");
    let right_line = |row: usize| format!("Right column line {row} carries the running prose");
    for row in 0..16 {
        let y = 700.0 - row as f32 * 14.0;
        spans.push(span_with_width(&right_line(row), 307.0, y, 236.0, 11.0, 11.0));
        if row < 8 {
            spans.push(span_with_width(&abstract_line(row), 75.0, y, 196.0, 11.0, 11.0));
        } else if row < 15 {
            spans.push(span_with_width(&intro_line(row - 8), 55.0, y - 7.0, 236.0, 11.0, 11.0));
        }
    }

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let expected: Vec<String> = [
        "A Centred Title Set Across Both Columns",
        "And Its Second Line Across The Gutter",
        "First Author, Second Author and Third Author",
    ]
    .into_iter()
    .map(String::from)
    .chain((0..8).map(abstract_line))
    .chain((0..7).map(intro_line))
    .chain((0..16).map(right_line))
    .collect();
    assert_eq!(spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>(), expected);
}

/// 2209.05611 page 9: two-column text, an empty band across both columns, then two-column
/// references. Each story reads its left column, then its right, before the next story.
#[test]
fn dense_two_column_stories_read_one_after_the_other() {
    let mut spans = dense_two_column_spans();
    let top: Vec<String> = {
        let mut top = spans.clone();
        assert!(reorder_dense_two_column_page(&mut top, 612.0));
        top.into_iter().map(|span| span.text).collect()
    };
    let story_top = 816.0 - 7.0 * 14.0 - 5.0 * 11.0;
    let line = |column: &str, row: usize| format!("{column} reference entry {row} names its authors and journal");
    for row in 0..8 {
        let y = story_top - row as f32 * 14.0;
        spans.push(span_with_width(&line("Left", row), 60.0, y, 200.0, 11.0, 11.0));
        spans.push(span_with_width(&line("Right", row), 320.0, y, 190.0, 11.0, 11.0));
    }

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let expected: Vec<String> = top
        .into_iter()
        .chain((0..8).map(|row| line("Left", row)))
        .chain((0..8).map(|row| line("Right", row)))
        .collect();
    assert_eq!(spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>(), expected);
}

/// 2303.08597 page 1: the left column pauses over an empty band while the right column
/// beside it holds a figure, so no text stands on the right at the break. The columns keep
/// reading down the page as one band.
#[test]
fn a_gap_beside_a_figure_is_no_story_break() {
    let mut spans = dense_two_column_spans();
    let story_top = 816.0 - 7.0 * 14.0 - 5.0 * 11.0;
    for row in 0..8 {
        let y = story_top - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("Left abstract line {row} continues below the gap"),
            60.0,
            y,
            200.0,
            11.0,
            11.0,
        ));
        if row >= 2 {
            spans.push(span_with_width(
                &format!("Right body line {row} resumes under the figure"),
                320.0,
                y,
                190.0,
                11.0,
                11.0,
            ));
        }
    }
    spans.retain(|span| !(span.bbox.x > 300.0 && span.bbox.y < 816.0 - 4.0 * 14.0 && span.bbox.y > story_top));
    let lines = group_into_lines(&spans, &spans_sorted_top_to_bottom(&spans));

    let bands = build_bands(&spans, &lines, NO_WIDTH_FURNITURE, 300.0);

    assert!(matches!(bands.as_slice(), [Band::Content(indices)] if indices.len() == spans.len()));
}

/// A story break above a story too small to reorder alone keeps it in the band above.
#[test]
fn a_story_too_small_to_reorder_alone_joins_the_band_above() {
    let mut spans = dense_two_column_spans();
    let story_top = 816.0 - 7.0 * 14.0 - 5.0 * 11.0;
    spans.push(span_with_width("Left closing note", 60.0, story_top, 200.0, 11.0, 11.0));
    spans.push(span_with_width(
        "Right closing note",
        320.0,
        story_top,
        190.0,
        11.0,
        11.0,
    ));
    let lines = group_into_lines(&spans, &spans_sorted_top_to_bottom(&spans));

    let bands = build_bands(&spans, &lines, NO_WIDTH_FURNITURE, 300.0);

    assert!(matches!(bands.as_slice(), [Band::Content(indices)] if indices.len() == spans.len()));
}

/// Baselines of eight rows of two prose columns: seven lines at a 14pt step and one paragraph
/// gap of 24pt after the fourth, so the largest step inside either column is 24pt.
const COLUMN_ROW_YS: [f32; 8] = [700.0, 686.0, 672.0, 658.0, 634.0, 620.0, 606.0, 592.0];

fn column_line(side: &str, row: usize) -> String {
    format!("{side} column line {row} carries the running prose of the page")
}

fn two_prose_columns() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for (row, y) in COLUMN_ROW_YS.into_iter().enumerate() {
        spans.push(span_with_width(&column_line("Left", row), 60.0, y, 200.0, 11.0, 11.0));
        spans.push(span_with_width(&column_line("Right", row), 320.0, y, 190.0, 11.0, 11.0));
    }
    spans
}

fn read_in_page_order(mut spans: Vec<TextSpan>) -> Vec<String> {
    reorder_dense_two_column_page(&mut spans, 612.0);
    spans.into_iter().map(|span| span.text).collect()
}

fn both_columns() -> Vec<String> {
    (0..8)
        .map(|row| column_line("Left", row))
        .chain((0..8).map(|row| column_line("Right", row)))
        .collect()
}

fn with_tail(mut order: Vec<String>, at: usize, tail: &[&str]) -> Vec<String> {
    order.splice(at..at, tail.iter().map(|text| (*text).to_string()));
    order
}

/// A short line set under the left column belongs after the whole set, not between the halves.
#[test]
fn a_short_line_under_the_left_column_reads_after_both_columns() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Published by Example Town",
        60.0,
        592.0 - 36.0,
        120.0,
        11.0,
        11.0,
    ));

    assert_eq!(
        read_in_page_order(spans),
        with_tail(both_columns(), 16, &["Published by Example Town"])
    );
}

/// A line under the right column is already last in the page order. It still ends its own band.
#[test]
fn a_short_line_under_the_right_column_is_a_band_of_its_own() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Published by Example Town",
        320.0,
        592.0 - 36.0,
        120.0,
        11.0,
        11.0,
    ));
    let lines = group_into_lines(&spans, &spans_sorted_top_to_bottom(&spans));

    let bands = build_bands(&spans, &lines, NO_WIDTH_FURNITURE, 300.0);

    assert!(
        matches!(bands.as_slice(), [Band::Content(rows), Band::Boundary(tail)] if rows.len() == 16 && tail.len() == 1)
    );
    assert_eq!(
        read_in_page_order(spans),
        with_tail(both_columns(), 16, &["Published by Example Town"])
    );
}

/// A column that runs on past the other keeps its last line when that line follows at the
/// column's own line step.
#[test]
fn a_longer_left_column_keeps_its_last_line() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Left column runs on by one more line",
        60.0,
        592.0 - 14.0,
        200.0,
        11.0,
        11.0,
    ));

    assert_eq!(
        read_in_page_order(spans),
        with_tail(both_columns(), 8, &["Left column runs on by one more line"])
    );
}

/// A last paragraph that follows the column's own paragraph gap is part of the column.
#[test]
fn a_last_paragraph_at_the_columns_paragraph_gap_stays_in_its_column() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Left column ends with a short paragraph",
        60.0,
        592.0 - 24.0,
        200.0,
        11.0,
        11.0,
    ));

    assert_eq!(
        read_in_page_order(spans),
        with_tail(both_columns(), 8, &["Left column ends with a short paragraph"])
    );
}

/// A step 0.2 em over the column's largest step is still the column's own spacing.
#[test]
fn a_step_just_over_the_columns_largest_step_stays_in_its_column() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Left column ends with a short paragraph",
        60.0,
        592.0 - 26.2,
        200.0,
        11.0,
        11.0,
    ));

    assert_eq!(
        read_in_page_order(spans),
        with_tail(both_columns(), 8, &["Left column ends with a short paragraph"])
    );
}

/// A step 0.4 em over the column's largest step sets the line apart from the columns.
#[test]
fn a_step_clearly_over_the_columns_largest_step_leaves_the_column() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Published by Example Town",
        60.0,
        592.0 - 28.4,
        120.0,
        11.0,
        11.0,
    ));

    assert_eq!(
        read_in_page_order(spans),
        with_tail(both_columns(), 16, &["Published by Example Town"])
    );
}

/// A caption with text of the other column beside it is not below the columns.
#[test]
fn a_line_with_text_beside_it_stays_in_its_column() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Left caption of the figure",
        60.0,
        592.0 - 36.0,
        150.0,
        11.0,
        11.0,
    ));
    spans.push(span_with_width(
        "Right column continues beside it",
        320.0,
        592.0 - 36.0,
        190.0,
        11.0,
        11.0,
    ));

    let expected: Vec<String> = (0..8)
        .map(|row| column_line("Left", row))
        .chain(["Left caption of the figure".to_string()])
        .chain((0..8).map(|row| column_line("Right", row)))
        .chain(["Right column continues beside it".to_string()])
        .collect();
    assert_eq!(read_in_page_order(spans), expected);
}

/// A line that the other column's text follows ends no band, however far it is set apart.
#[test]
fn a_line_followed_by_column_text_stays_in_its_column() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width(
        "Left column text set far below",
        60.0,
        592.0 - 36.0,
        150.0,
        11.0,
        11.0,
    ));
    spans.push(span_with_width(
        "Right column resumes lower",
        320.0,
        592.0 - 50.0,
        190.0,
        11.0,
        11.0,
    ));
    spans.push(span_with_width(
        "Right column resumes lower still",
        320.0,
        592.0 - 64.0,
        190.0,
        11.0,
        11.0,
    ));

    let expected: Vec<String> = (0..8)
        .map(|row| column_line("Left", row))
        .chain(["Left column text set far below".to_string()])
        .chain((0..8).map(|row| column_line("Right", row)))
        .chain([
            "Right column resumes lower".to_string(),
            "Right column resumes lower still".to_string(),
        ])
        .collect();
    assert_eq!(read_in_page_order(spans), expected);
}

/// A title above both columns, in the left half, sits far above the first row. Its step is not a
/// step of the left column, so it does not hide the tail.
#[test]
fn a_title_above_both_columns_does_not_hide_the_tail_under_them() {
    let mut spans = two_prose_columns();
    spans.push(span_with_width("Town Newsletter", 60.0, 738.0, 100.0, 11.0, 11.0));
    spans.push(span_with_width(
        "Published by Example Town",
        60.0,
        592.0 - 36.0,
        120.0,
        11.0,
        11.0,
    ));

    let mut expected = with_tail(both_columns(), 16, &["Published by Example Town"]);
    expected.insert(0, "Town Newsletter".to_string());
    assert_eq!(read_in_page_order(spans), expected);
}

/// Five body lines vote for the gutter near 310 and a running head split around its page
/// number votes at 510, which made six. The far vote does not count toward the quorum, so
/// the page falls back to `sole_whitespace_gutter`, which finds no corridor at least
/// `min_gutter` wide (the sixth left line closes the gutter to 10pt) and declines.
#[test]
fn detect_split_x_does_not_count_a_far_running_head_vote_toward_the_quorum() {
    let mut spans = Vec::new();
    for (row, left_right) in [296.0, 298.0, 300.0, 302.0, 304.0].into_iter().enumerate() {
        let y = 816.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            "left column body text",
            60.0,
            y,
            left_right - 60.0,
            11.0,
            11.0,
        ));
        spans.push(span_with_width("right column body text", 320.0, y, 190.0, 11.0, 11.0));
    }
    spans.push(span_with_width(
        "a longer left column line",
        60.0,
        746.0,
        250.0,
        11.0,
        11.0,
    ));
    spans.push(span_with_width("Running head", 400.0, 900.0, 100.0, 10.0, 10.0));
    spans.push(span_with_width("13", 520.0, 900.0, 10.0, 10.0, 10.0));
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    assert_eq!(detect_split_x(&spans, &lines, 612.0), None);
}

const GH1484_PAGE_WIDTH: f32 = 595.0;
const GH1484_RIGHT_NUMBER_X: f32 = 304.87;

fn dense_two_column_hanging_number_spans() -> Vec<TextSpan> {
    const LEFT_NUMBER_X: f32 = 36.0;
    const LEFT_TEXT_X: f32 = 64.34;
    const LEFT_TEXT_WIDTH: f32 = 226.8;
    const RIGHT_TEXT_X: f32 = 333.19;
    const ROW_COUNT: usize = 12;

    let mut spans = Vec::new();
    for row in 0..ROW_COUNT {
        let y = 816.0 - row as f32 * 14.0;
        if row.is_multiple_of(2) {
            spans.push(span_with_width(
                &format!("15.{}", row / 2 + 1),
                LEFT_NUMBER_X,
                y,
                17.84,
                11.0,
                11.0,
            ));
        }
        spans.push(span_with_width(
            &format!("The left clause line {row} continues with ordinary agreement terms"),
            LEFT_TEXT_X,
            y,
            LEFT_TEXT_WIDTH,
            11.0,
            11.0,
        ));
        if row.is_multiple_of(2) {
            spans.push(span_with_width(
                &format!("16.{}", row / 2 + 5),
                GH1484_RIGHT_NUMBER_X,
                y,
                17.84,
                11.0,
                11.0,
            ));
        }
        spans.push(span_with_width(
            &format!("The right clause line {row} continues with ordinary agreement terms"),
            RIGHT_TEXT_X,
            y,
            220.0,
            11.0,
            11.0,
        ));
    }
    spans
}

/// GH#1484: alternating numbered and continuation lines yield two gutter-midpoint
/// populations. Their median lands just inside the right column's hanging-number
/// band, so every numbered line used to become a boundary and starve the content
/// bands below the dense-column population gate.
#[test]
fn dense_two_column_hanging_numbers_reorder_by_column() {
    let mut spans = dense_two_column_hanging_number_spans();
    let expected = spans
        .iter()
        .filter(|span| span.bbox.x < GH1484_RIGHT_NUMBER_X)
        .chain(spans.iter().filter(|span| span.bbox.x >= GH1484_RIGHT_NUMBER_X))
        .map(|span| span.text.clone())
        .collect::<Vec<_>>();

    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    let detected_split = detect_split_x(&spans, &lines, GH1484_PAGE_WIDTH).expect("numbered page has a gutter");
    assert!(detected_split > GH1484_RIGHT_NUMBER_X && detected_split < GH1484_RIGHT_NUMBER_X + 17.84);
    assert_eq!(
        snap_split_left_of_hanging_labels(&spans, &lines, GH1484_PAGE_WIDTH, detected_split),
        GH1484_RIGHT_NUMBER_X
    );

    assert!(reorder_dense_two_column_page(&mut spans, GH1484_PAGE_WIDTH));

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

#[test]
fn dense_two_column_unnumbered_control_keeps_detected_split() {
    const PAGE_WIDTH: f32 = 612.0;
    let spans = dense_two_column_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    let detected_split = detect_split_x(&spans, &lines, PAGE_WIDTH).expect("control has a gutter");

    assert_eq!(
        snap_split_left_of_hanging_labels(&spans, &lines, PAGE_WIDTH, detected_split),
        detected_split
    );
}

#[test]
fn dense_column_split_does_not_snap_to_furniture_or_one_off_label() {
    const PAGE_WIDTH: f32 = 595.0;
    const SPLIT_X: f32 = 300.0;
    let mut furniture = (0..MIN_DENSE_COLUMN_SPLIT_LINES)
        .map(|row| span_with_width("centred furniture", 250.0, 800.0 - row as f32 * 14.0, 100.0, 11.0, 11.0))
        .collect::<Vec<_>>();
    furniture.push(span_with_width("note", 295.0, 700.0, 20.0, 11.0, 11.0));
    let order = spans_sorted_top_to_bottom(&furniture);
    let lines = group_into_lines(&furniture, &order);

    assert_eq!(
        snap_split_left_of_hanging_labels(&furniture, &lines, PAGE_WIDTH, SPLIT_X),
        SPLIT_X
    );
}

#[test]
fn dense_column_split_repeats_when_first_snap_reveals_another_fragment() {
    const PAGE_WIDTH: f32 = 595.0;
    const INITIAL_SPLIT_X: f32 = 305.64;
    const FIRST_FRAGMENT_LEFT: f32 = 304.87;
    const SECOND_FRAGMENT_LEFT: f32 = 300.0;

    let mut spans = Vec::new();
    for row in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
        let y = 800.0 - row as f32 * 14.0;
        spans.push(span_with_width("prefix", SECOND_FRAGMENT_LEFT, y, 5.2, 11.0, 11.0));
        spans.push(span_with_width("number", FIRST_FRAGMENT_LEFT, y, 17.84, 11.0, 11.0));
    }
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    let max_snap_width = PAGE_WIDTH * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    let min_gutter = (PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);

    assert_eq!(
        aligned_hanging_label_left_edge(&spans, &lines, max_snap_width, min_gutter, INITIAL_SPLIT_X),
        Some(FIRST_FRAGMENT_LEFT)
    );
    assert_eq!(
        aligned_hanging_label_left_edge(&spans, &lines, max_snap_width, min_gutter, FIRST_FRAGMENT_LEFT),
        Some(SECOND_FRAGMENT_LEFT)
    );
    assert_eq!(
        snap_split_left_of_hanging_labels(&spans, &lines, PAGE_WIDTH, INITIAL_SPLIT_X),
        SECOND_FRAGMENT_LEFT
    );
}

#[test]
fn dense_two_column_prose_assembles_without_interleaving_or_heading_weld() {
    let mut spans = dense_two_column_spans();

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    assert_eq!(
        assemble_page_text(&spans),
        "Funding\n\
             The committee reviewed annual budget totals\n\
             and approved new funding for the coming year\n\
             after several rounds of careful review by\n\
             senior staff members from every department\n\
             who evaluated priorities across the whole\n\
             organization before reaching a final decision\n\
             that reflected both short and long term goals\n\
             for sustainable growth across all programs\n\n\
             References\n\
             Numerous studies have examined similar\n\
             programs across comparable institutions\n\
             using consistent methodology and controls\n\
             for measuring outcomes over multiple years\n\
             researchers found consistent positive trends\n\
             supporting continued investment going forward\n\
             additional citations appear in the appendix\n\
             for readers seeking further detail here"
    );
}

#[test]
fn dense_two_column_table_keeps_row_order() {
    const LEFT_X: f32 = 60.0;
    const RIGHT_X: f32 = 320.0;
    let left_body = [
        "The committee reviewed annual budget totals",
        "and approved new funding for the coming year",
        "after several rounds of careful review by",
        "senior staff members from every department",
        "who evaluated priorities across the whole",
        "organization before reaching a final decision",
        "that reflected both short and long term goals",
        "for sustainable growth across all programs",
    ];
    let right_cells = ["12.3", "45.6", "78.9", "10.1", "21.2", "33.4", "45.5", "67.8"];

    let mut spans = Vec::new();
    for (row, (left_line, right_cell)) in left_body.iter().copied().zip(right_cells.iter().copied()).enumerate() {
        let y = 816.0 - row as f32 * 14.0;
        spans.push(span_with_width(left_line, LEFT_X, y, 200.0, 11.0, 11.0));
        spans.push(span_with_width(right_cell, RIGHT_X, y, 30.0, 11.0, 11.0));
    }
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();

    assert!(!reorder_dense_two_column_page(&mut spans, 612.0));
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

/// GH#1397 follow-up: a running header and footer each cross the gutter
/// (width 497pt on a 612pt page = 81.2%, well past
/// `FULL_WIDTH_FURNITURE_FRACTION`'s 55% threshold), which used to close
/// the projection gap and suppress the whole-page repair. The header and
/// footer must now be excluded from the gutter search and the column
/// partition, and the repair must still fire: header first, then the
/// entire left column, then the entire right column, then the footer.
#[test]
fn dense_two_column_prose_reorders_around_header_and_footer() {
    let mut spans = vec![span_with_width(
        "Quarterly Report - Internal Distribution Only",
        60.0,
        850.0,
        497.0,
        11.0,
        11.0,
    )];
    spans.extend(dense_two_column_spans());
    spans.push(span_with_width("Page 1 of 12", 60.0, 700.0, 497.0, 11.0, 11.0));

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let texts = spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>();
    assert_eq!(
        texts,
        [
            "Quarterly Report - Internal Distribution Only",
            "Funding",
            "The committee reviewed annual budget totals",
            "and approved new funding for the coming year",
            "after several rounds of careful review by",
            "senior staff members from every department",
            "who evaluated priorities across the whole",
            "organization before reaching a final decision",
            "that reflected both short and long term goals",
            "for sustainable growth across all programs",
            "References",
            "Numerous studies have examined similar",
            "programs across comparable institutions",
            "using consistent methodology and controls",
            "for measuring outcomes over multiple years",
            "researchers found consistent positive trends",
            "supporting continued investment going forward",
            "additional citations appear in the appendix",
            "for readers seeking further detail here",
            "Page 1 of 12",
        ]
    );
}

/// GH#1397 follow-up: a full-width heading can sit well above the two
/// columns without being at the very top edge of the page ("mid-page"
/// furniture) — e.g. a document title printed a few lines above where
/// the two-column body starts. It must stay above BOTH columns in the
/// output, exactly like a page-top running header, since the rule is
/// purely relative to the columns' own vertical extent, not to any
/// absolute page position.
#[test]
fn dense_two_column_prose_keeps_midpage_heading_above_both_columns() {
    let mut spans = vec![span_with_width(
        "Annual Committee Findings",
        60.0,
        840.0,
        497.0,
        11.0,
        11.0,
    )];
    spans.extend(dense_two_column_spans());

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));

    let texts = spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>();
    assert_eq!(texts[0], "Annual Committee Findings");
    let heading_index = 0;
    let funding_index = texts.iter().position(|&text| text == "Funding").unwrap();
    let references_index = texts.iter().position(|&text| text == "References").unwrap();
    assert!(heading_index < funding_index && heading_index < references_index);
}

/// Build one `row_count`-row two-column band (left/right pair per row),
/// starting at `y_start` and stepping down a line-height (14pt) per row.
/// Text is long, ordinary prose so `classify_region` reads each side as
/// `Prose`, and `label` keys the sentence text so tests can assert exact
/// row identity and order.
fn two_column_band(row_count: usize, y_start: f32, label: &str) -> Vec<TextSpan> {
    const LEFT_X: f32 = 60.0;
    const RIGHT_X: f32 = 320.0;
    let mut spans = Vec::with_capacity(row_count * 2);
    for row in 0..row_count {
        let y = y_start - row as f32 * 14.0;
        let left_text = format!("The {label} left column continues with sentence number {row} of the report");
        let right_text = format!("The {label} right column continues with sentence number {row} of the report");
        spans.push(span_with_width(&left_text, LEFT_X, y, 200.0, 11.0, 11.0));
        spans.push(span_with_width(&right_text, RIGHT_X, y, 190.0, 11.0, 11.0));
    }
    spans
}

/// Assert a two-band-plus-furniture page reorders each band column-major
/// (left rows then right rows) with `furniture_text` landing strictly
/// between the two bands. Shared by the wide-banner and narrow-rule tests
/// below: both exercise the same band-splitting/per-band-reorder path,
/// differing only in how the furniture line is detected as a boundary.
fn assert_bands_reordered_around_furniture(spans: &mut [TextSpan], furniture_text: &str, rows_per_band: usize) {
    assert!(reorder_dense_two_column_page(spans, 612.0));

    let texts = spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>();
    let furniture_index = texts.iter().position(|&text| text == furniture_text).unwrap();
    assert_eq!(
        furniture_index,
        rows_per_band * 2,
        "furniture must land strictly after the whole band above it"
    );
    assert_eq!(texts.len(), rows_per_band * 4 + 1);
    for row in 0..rows_per_band {
        assert_eq!(
            texts[row],
            format!("The first left column continues with sentence number {row} of the report")
        );
        assert_eq!(
            texts[rows_per_band + row],
            format!("The first right column continues with sentence number {row} of the report")
        );
    }
    let below_start = furniture_index + 1;
    for row in 0..rows_per_band {
        assert_eq!(
            texts[below_start + row],
            format!("The second left column continues with sentence number {row} of the report")
        );
        assert_eq!(
            texts[below_start + rows_per_band + row],
            format!("The second right column continues with sentence number {row} of the report")
        );
    }
}

/// GH#1397 follow-up: a wide (0.66 of page width) centred banner sitting
/// strictly inside the two columns' vertical extent must not land at the
/// old global "after the whole left column, before the whole right
/// column" placeholder position. Per-band segmentation must instead treat
/// it as a boundary line splitting the page into a band above it and a
/// band below it, each independently reordered column-major, with the
/// banner emitted strictly between them — its true interleaved position.
#[test]
fn dense_two_column_prose_reorders_around_midpage_banner() {
    const ROWS_PER_BAND: usize = 7;
    const PAGE_WIDTH: f32 = 612.0;
    const BANNER_TEXT: &str = "Quarterly Report - Company Wide Distribution Banner";

    let band_above = two_column_band(ROWS_PER_BAND, 830.0, "first");
    let band_below = two_column_band(ROWS_PER_BAND, 830.0 - ROWS_PER_BAND as f32 * 14.0 - 20.0, "second");
    let banner_y = 830.0 - (ROWS_PER_BAND as f32 - 1.0) * 14.0 - 10.0;
    let banner_width = PAGE_WIDTH * 0.66;
    let banner_x = (PAGE_WIDTH - banner_width) / 2.0;

    let mut spans = band_above;
    spans.push(span_with_width(
        BANNER_TEXT,
        banner_x,
        banner_y,
        banner_width,
        11.0,
        11.0,
    ));
    spans.extend(band_below);

    assert_bands_reordered_around_furniture(&mut spans, BANNER_TEXT, ROWS_PER_BAND);
}

/// GH#1397 follow-up: furniture narrower than `FULL_WIDTH_FURNITURE_FRACTION`
/// (0.55) that still crosses the gutter used to close the single whole-page
/// gutter projection and suppress the repair entirely, exactly as if there
/// were no gutter at all. Per-line gutter detection must not let this one
/// line corrupt the *other* lines' evidence: the columns above and below
/// must still be repaired, and the rule must land at its true interleaved
/// position between them rather than nowhere.
#[test]
fn dense_two_column_prose_reorders_around_narrow_gutter_crossing_rule() {
    const ROWS_PER_BAND: usize = 7;
    const PAGE_WIDTH: f32 = 612.0;
    const RULE_TEXT: &str = "----------";

    let band_above = two_column_band(ROWS_PER_BAND, 830.0, "first");
    let band_below = two_column_band(ROWS_PER_BAND, 830.0 - ROWS_PER_BAND as f32 * 14.0 - 20.0, "second");
    let rule_y = 830.0 - (ROWS_PER_BAND as f32 - 1.0) * 14.0 - 10.0;
    // 0.30 of the page width: well under FULL_WIDTH_FURNITURE_FRACTION
    // (0.55), but wide enough, centred on the ~290pt gutter these columns
    // produce (left column right edge 260, right column left edge 320),
    // to straddle it on both sides.
    let rule_width = PAGE_WIDTH * 0.30;

    let mut spans = band_above;
    spans.push(span_with_width(RULE_TEXT, 200.0, rule_y, rule_width, 2.0, 2.0));
    spans.extend(band_below);

    assert_bands_reordered_around_furniture(&mut spans, RULE_TEXT, ROWS_PER_BAND);
}

/// Regression guard: a genuine single-column page with both wide
/// (near-furniture-width) and narrow lines must NOT be split. All lines
/// share the same left edge (there is only one column to begin with), so
/// excluding the wide lines as "furniture" from the gutter search must
/// not manufacture an artificial gap among the remaining narrow lines.
/// Splitting a genuinely single-column page scrambles correct output,
/// which is worse than leaving the (non-existent) repair unapplied.
#[test]
fn single_column_page_with_wide_and_narrow_lines_is_not_split() {
    const COLUMN_X: f32 = 60.0;
    let lines: [(&str, f32); 8] = [
        ("This is a long justified line of body text filling", 470.0),
        ("the page width almost completely from margin", 470.0),
        ("to margin, as ordinary single-column prose does", 470.0),
        ("Short line.", 90.0),
        ("Another full-width line of ordinary body text here", 470.0),
        ("Brief.", 90.0),
        ("A further wide line completing this single paragraph", 470.0),
        ("End.", 90.0),
    ];
    let mut spans = Vec::new();
    for (row, (text, width)) in lines.iter().enumerate() {
        let y = 800.0 - row as f32 * 14.0;
        spans.push(span_with_width(text, COLUMN_X, y, *width, 11.0, 11.0));
    }
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();

    assert!(!reorder_dense_two_column_page(&mut spans, 612.0));
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

/// 1602.03238 page 22: a fee column and three price columns, each price with its relative
/// error in parentheses, centred on a single column page.
fn centred_price_table() -> Vec<TextSpan> {
    let mut spans = vec![
        span_with_width("α", 175.4, 650.0, 5.9, 9.0, 9.0),
        span_with_width("MC", 225.1, 650.0, 14.6, 9.0, 9.0),
        span_with_width("ADI (M", 294.1, 650.0, 27.0, 9.0, 9.0),
        span_with_width(")", 333.0, 650.0, 3.6, 9.0, 9.0),
        span_with_width("GHQC (M", 371.4, 650.0, 34.0, 9.0, 9.0),
    ];
    for (row, fee) in ["0", "25", "50", "75", "100", "125", "150", "175", "200"]
        .into_iter()
        .enumerate()
    {
        let y = 636.0 - row as f32 * 14.25;
        spans.push(span_with_width(fee, 171.5, y, 13.7, 9.0, 9.0));
        spans.push(span_with_width("1.064589 (5.2E-4)", 197.3, y, 70.5, 9.0, 9.0));
        spans.push(span_with_width("1.06389 (6.6E-4)", 282.2, y, 66.1, 9.0, 9.0));
        spans.push(span_with_width("1.06434 (2.3E-4)", 365.0, y, 66.1, 9.0, 9.0));
    }
    spans
}

#[test]
fn a_split_before_a_tables_last_value_column_is_a_cell_gap() {
    let spans = centred_price_table();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    assert_eq!(numeric_table_cut_by_split(&spans, &lines, 357.8), Some(9));
}

#[test]
fn a_gutter_beside_a_table_in_one_column_is_not_a_cell_gap() {
    let mut spans = Vec::new();
    for row in 0..9 {
        let y = 700.0 - row as f32 * 12.0;
        spans.push(span_with_width("12.5", 48.0, y, 20.0, 9.0, 9.0));
        spans.push(span_with_width("(3.1E-4)", 220.0, y, 34.0, 9.0, 9.0));
        spans.push(span_with_width(
            &format!("right column prose line {row} reads on"),
            312.0,
            y,
            250.0,
            10.0,
            10.0,
        ));
    }
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    assert!(numeric_table_cut_by_split(&spans, &lines, 290.0).is_none());
}

/// NACA Report 1135 page 40: a wide table whose decimal points the scan reads as bullets, above a
/// list in two columns.
#[test]
fn columns_below_a_wide_table_are_ordered_by_their_own_gutter() {
    let mut spans = Vec::new();
    for row in 0..20 {
        let y = 700.0 - row as f32 * 10.0;
        for (column, x) in [(0, 60.0), (1, 200.0)] {
            spans.push(span_with_width(&format!("{row}{column}.5"), x, y, 100.0, 8.0, 8.0));
        }
        spans.push(span_with_width("\u{2022}", 380.0, y, 2.0, 8.0, 8.0));
        spans.push(span_with_width(&format!("{}", 1000 + row), 384.0, y, 150.0, 8.0, 8.0));
    }
    for (cell, x) in [("5. 9", 200.0), ("_._", 270.0), ("l167", 384.0)] {
        spans.push(span_with_width(cell, x, 500.0, 20.0, 8.0, 8.0));
    }
    // The text layer draws the end of the heading first, one point higher.
    spans.push(span_with_width("I", 372.0, 491.0, 4.0, 8.0, 8.0));
    for (word, x) in [("NOTED", 232.0), ("FOR", 282.0), ("TABLES", 332.0)] {
        spans.push(span_with_width(word, x, 490.0, 16.0, 8.0, 8.0));
    }
    for row in 0..8 {
        let y = 475.0 - row as f32 * 10.0;
        let left = format!("left column definition {row} reads on in prose");
        let right = format!("right column definition {row} reads on in prose");
        spans.push(span_with_width(&left, 60.0, y, 236.0, 8.0, 8.0));
        spans.push(span_with_width(&right, 316.0, y, 236.0, 8.0, 8.0));
    }
    let table: Vec<String> = spans[..83].iter().map(|span| span.text.clone()).collect();

    let mut with_prose = spans.clone();
    for cell in with_prose
        .iter_mut()
        .filter(|span| span.bbox.y > 505.0 && span.bbox.x == 200.0)
    {
        cell.text = "prose beside it".to_owned();
    }
    assert!(
        !reorder_dense_two_column_page(&mut with_prose, 612.0),
        "a page that does not start with its table"
    );

    assert!(reorder_dense_two_column_page(&mut spans, 612.0));
    let texts: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts[..83], table.iter().map(String::as_str).collect::<Vec<_>>());
    assert_eq!(texts[83..87], ["NOTED", "FOR", "TABLES", "I"]);
    assert!(texts[87..95].iter().all(|text| text.starts_with("left")), "{texts:?}");
    assert!(texts[95..].iter().all(|text| text.starts_with("right")), "{texts:?}");
}

#[test]
fn table_numbers_take_signs_exponents_and_parentheses_but_not_words() {
    for number in [
        "1.064589",
        "(5.2E-4)",
        "1.06434 (2.3E-4)",
        "−0.3",
        "20%",
        "1,250.00",
        "[12]",
    ] {
        assert!(is_table_number(number), "{number}");
    }
    for text in ["GHQC (M", "inf", "NaN", "1/g", "Table 5:", "", "E"] {
        assert!(!is_table_number(text), "{text}");
    }
}

#[test]
fn a_centred_price_table_keeps_its_rows_whole_on_a_single_column_page() {
    let Some(text) = extract_fixture_page_at(".corpus-cache/pdf/1602.03238.pdf", 21) else {
        return;
    };
    let text = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let positions: Vec<usize> = [
        "1.06389 (6.6E-4)",
        "1.06434 (2.3E-4)",
        "1.052354",
        "1.04526 (4.5E-4)",
        "1.04495",
    ]
    .into_iter()
    .map(|anchor| {
        text.find(anchor)
            .unwrap_or_else(|| panic!("missing {anchor:?} in {text:?}"))
    })
    .collect();
    assert!(
        positions.windows(2).all(|pair| pair[0] < pair[1]),
        "a price table was read column by column: {text:?}"
    );
}

/// GH#1545: a two-panel statistics table beside a prose column was emitted in
/// full-width Y order, splicing the prose apart mid-sentence and welding the
/// table's own panels together row by row.
///
/// Three gates declined in cascade, and the issue's own proposed fix (have
/// `detect_split_x` return the *set* of gutters) addressed none of them:
///
/// 1. `detect_split_x` returned 232.99 — inside the table. The table (8.05pt
///    leading) and the prose (10.45pt) are not baseline-aligned, so
///    `group_into_lines` never groups them into a shared line and per-line gutter
///    evidence only ever saw the table's internal gaps. A page-wide whitespace
///    corridor does see the real boundary; `page_whitespace_corridors` supplies it.
/// 2. Even forced to the ideal split the gate declined: the table side classifies
///    `Form`, and `reorder_band_columns` required *both* sides to be
///    `is_reorderable_column()`. That was the binding constraint.
///    `MAX_CROSS_GUTTER_ROW_PAIRING_FRACTION` now admits one non-prose side when
///    the two do not pair up row for row.
/// 3. With the repair declining, `apply_xy_cut_if_column_aware` also declined —
///    `select_reading_order` needs prose lines on both sides — so the page fell
///    through to plain top-to-bottom order, which is the reported defect.
///
/// Geometry is transcribed verbatim, one span per `<word>`, from `pdftotext
/// -bbox`'s output on page 1 of the GH#1545 repro PDF: `x = xMin`,
/// `width = xMax - xMin`, `height = yMax - yMin`. `pdftotext -bbox` is
/// top-left-origin/y-down; this crate's `Rect`/`TextSpan::bbox` is
/// bottom-left-origin/y-up (see `group_into_lines`'s descending-`y`
/// top-to-bottom sort, and every `y` in the `dense_two_column_*` fixtures
/// above decreasing top-to-bottom on the page), so `y = PAGE_HEIGHT - yMin`.
/// This transcription is the only surviving copy of that geometry. No position
/// is invented and no word's measured gap is pre-merged into a wider span — if
/// `xberg_native_pdf`'s own glyph-to-span coalescing fuses adjacent words in
/// production, that fusion happens upstream of this function's input.
#[test]
#[expect(
    clippy::too_many_lines,
    reason = "one span literal per pdftotext word, transcribed verbatim for fidelity"
)]
fn gh1545_table_beside_prose_emits_table_then_prose() {
    const PAGE_WIDTH: f32 = 595.0;
    // The table's rightmost measured value column ends at x=285.622; the
    // prose column starts at x=303.600. 295.0 is the midpoint of that
    // real gutter — the split a correct "table beside prose" reorder
    // would have to use, independent of whatever `detect_split_x` finds. ~keep
    const IDEAL_TABLE_PROSE_SPLIT_X: f32 = 295.0;
    // The measured edges either side of that gutter, and the left edge of the
    // table's second label/value panel. ~keep
    const TABLE_RIGHT_EDGE_X: f32 = 285.622;
    const PROSE_LEFT_EDGE_X: f32 = 303.600;
    const PANEL_B_LEFT_EDGE_X: f32 = 164.803;
    // The title row sits above every table row and runs across both panels. ~keep
    const TITLE_ROW_Y: f32 = 730.0;

    #[rustfmt::skip]
        let mut spans = vec![
            span_with_width("Table", 47.700, 735.026, 17.507, 6.475, 6.475),
            span_with_width("1", 67.153, 735.026, 3.892, 6.475, 6.475),
            span_with_width("Sample", 72.991, 735.026, 23.730, 6.475, 6.475),
            span_with_width("characteristics", 98.667, 735.026, 44.730, 6.475, 6.475),
            span_with_width("of", 145.343, 735.026, 5.838, 6.475, 6.475),
            span_with_width("the", 153.127, 735.026, 9.730, 6.475, 6.475),
            span_with_width("Northfield", 164.803, 735.026, 29.953, 6.475, 6.475),
            span_with_width("and", 196.702, 735.026, 11.676, 6.475, 6.475),
            span_with_width("Eastgate", 210.324, 735.026, 27.629, 6.475, 6.475),
            span_with_width("cohorts.", 239.899, 735.026, 24.899, 6.475, 6.475),
            span_with_width("Sex", 47.700, 718.926, 12.061, 6.475, 6.475),
            span_with_width("Female", 47.700, 710.876, 23.338, 6.475, 6.475),
            span_with_width("Male", 47.700, 702.826, 15.169, 6.475, 6.475),
            span_with_width("Age", 47.700, 694.776, 12.453, 6.475, 6.475),
            span_with_width("18-24", 62.099, 694.776, 17.899, 6.475, 6.475),
            span_with_width("25-34", 47.700, 686.726, 17.899, 6.475, 6.475),
            span_with_width("35-44", 47.700, 678.676, 17.899, 6.475, 6.475),
            span_with_width("45-54", 47.700, 670.626, 17.899, 6.475, 6.475),
            span_with_width("55-64", 47.700, 662.576, 17.899, 6.475, 6.475),
            span_with_width("Ethnicity", 47.700, 654.526, 26.453, 6.475, 6.475),
            span_with_width("Group", 47.700, 646.476, 19.453, 6.475, 6.475),
            span_with_width("one", 69.099, 646.476, 11.676, 6.475, 6.475),
            span_with_width("Group", 47.700, 638.426, 19.453, 6.475, 6.475),
            span_with_width("two", 69.099, 638.426, 10.892, 6.475, 6.475),
            span_with_width("Group", 47.700, 630.376, 19.453, 6.475, 6.475),
            span_with_width("three", 69.099, 630.376, 15.953, 6.475, 6.475),
            span_with_width("Group", 47.700, 622.326, 19.453, 6.475, 6.475),
            span_with_width("four", 69.099, 622.326, 12.061, 6.475, 6.475),
            span_with_width("Group", 47.700, 614.276, 19.453, 6.475, 6.475),
            span_with_width("five", 69.099, 614.276, 10.892, 6.475, 6.475),
            span_with_width("Living", 47.700, 606.226, 18.284, 6.475, 6.475),
            span_with_width("location", 67.930, 606.226, 24.122, 6.475, 6.475),
            span_with_width("City", 47.700, 598.176, 12.054, 6.475, 6.475),
            span_with_width("Suburb", 47.700, 590.126, 22.568, 6.475, 6.475),
            span_with_width("Town", 47.700, 582.076, 17.115, 6.475, 6.475),
            span_with_width("Rural", 47.700, 574.026, 16.723, 6.475, 6.475),
            span_with_width("Highest", 47.700, 565.976, 23.730, 6.475, 6.475),
            span_with_width("education", 73.376, 565.976, 30.352, 6.475, 6.475),
            span_with_width("No", 47.700, 557.926, 8.946, 6.475, 6.475),
            span_with_width("qualifications", 58.592, 557.926, 40.460, 6.475, 6.475),
            span_with_width("Secondary", 47.700, 549.876, 33.460, 6.475, 6.475),
            span_with_width("school", 83.106, 549.876, 20.230, 6.475, 6.475),
            span_with_width("Diploma", 47.700, 541.826, 25.669, 6.475, 6.475),
            span_with_width("Undergraduate", 47.700, 533.776, 46.690, 6.475, 6.475),
            span_with_width("degree", 96.336, 533.776, 21.791, 6.475, 6.475),
            span_with_width("Postgraduate", 47.700, 525.726, 41.636, 6.475, 6.475),
            span_with_width("degree", 91.282, 525.726, 21.791, 6.475, 6.475),
            span_with_width("Employment", 47.700, 517.676, 38.899, 6.475, 6.475),
            span_with_width("status", 88.545, 517.676, 18.676, 6.475, 6.475),
            span_with_width("Full-time", 47.700, 509.626, 26.831, 6.475, 6.475),
            span_with_width("employed", 76.477, 509.626, 30.345, 6.475, 6.475),
            span_with_width("Part-time", 47.700, 501.576, 28.392, 6.475, 6.475),
            span_with_width("employed", 78.038, 501.576, 30.345, 6.475, 6.475),
            span_with_width("Retired", 47.700, 493.526, 22.561, 6.475, 6.475),
            span_with_width("Not", 47.700, 485.476, 10.892, 6.475, 6.475),
            span_with_width("employed", 60.538, 485.476, 30.345, 6.475, 6.475),
            span_with_width("%", 148.100, 718.926, 6.223, 6.475, 6.475),
            span_with_width("Sex", 165.000, 718.926, 12.061, 6.475, 6.475),
            span_with_width("51.5", 148.100, 710.876, 13.622, 6.475, 6.475),
            span_with_width("Female", 165.000, 710.876, 23.338, 6.475, 6.475),
            span_with_width("48.2", 148.100, 702.826, 13.622, 6.475, 6.475),
            span_with_width("Male", 165.000, 702.826, 15.169, 6.475, 6.475),
            span_with_width("11.1", 148.100, 694.776, 13.622, 6.475, 6.475),
            span_with_width("Age", 165.000, 694.776, 12.453, 6.475, 6.475),
            span_with_width("18-24", 179.399, 694.776, 17.899, 6.475, 6.475),
            span_with_width("19.2", 148.100, 686.726, 13.622, 6.475, 6.475),
            span_with_width("25-34", 165.000, 686.726, 17.899, 6.475, 6.475),
            span_with_width("20.6", 148.100, 678.676, 13.622, 6.475, 6.475),
            span_with_width("35-44", 165.000, 678.676, 17.899, 6.475, 6.475),
            span_with_width("15.9", 148.100, 670.626, 13.622, 6.475, 6.475),
            span_with_width("45-54", 165.000, 670.626, 17.899, 6.475, 6.475),
            span_with_width("21.0", 148.100, 662.576, 13.622, 6.475, 6.475),
            span_with_width("55-64", 165.000, 662.576, 17.899, 6.475, 6.475),
            span_with_width("%", 272.000, 718.926, 6.223, 6.475, 6.475),
            span_with_width("51.7", 272.000, 710.876, 13.622, 6.475, 6.475),
            span_with_width("48.3", 272.000, 702.826, 13.622, 6.475, 6.475),
            span_with_width("12.1", 272.000, 694.776, 13.622, 6.475, 6.475),
            span_with_width("18.8", 272.000, 686.726, 13.622, 6.475, 6.475),
            span_with_width("17.4", 272.000, 678.676, 13.622, 6.475, 6.475),
            span_with_width("20.2", 272.000, 670.626, 13.622, 6.475, 6.475),
            span_with_width("17.2", 272.000, 662.576, 13.622, 6.475, 6.475),
            span_with_width("17.3", 148.100, 646.476, 13.622, 6.475, 6.475),
            span_with_width("Group", 165.000, 646.476, 19.453, 6.475, 6.475),
            span_with_width("one", 186.399, 646.476, 11.676, 6.475, 6.475),
            span_with_width("1.9", 148.100, 638.426, 9.730, 6.475, 6.475),
            span_with_width("Group", 165.000, 638.426, 19.453, 6.475, 6.475),
            span_with_width("two", 186.399, 638.426, 10.892, 6.475, 6.475),
            span_with_width("0.3", 148.100, 630.376, 9.730, 6.475, 6.475),
            span_with_width("Group", 165.000, 630.376, 19.453, 6.475, 6.475),
            span_with_width("three", 186.399, 630.376, 15.953, 6.475, 6.475),
            span_with_width("0.4", 148.100, 622.326, 9.730, 6.475, 6.475),
            span_with_width("Group", 165.000, 622.326, 19.453, 6.475, 6.475),
            span_with_width("four", 186.399, 622.326, 12.061, 6.475, 6.475),
            span_with_width("3.2", 148.100, 614.276, 9.730, 6.475, 6.475),
            span_with_width("Group", 165.000, 614.276, 19.453, 6.475, 6.475),
            span_with_width("five", 186.399, 614.276, 10.892, 6.475, 6.475),
            span_with_width("14.2", 272.000, 646.476, 13.622, 6.475, 6.475),
            span_with_width("2.4", 272.000, 638.426, 9.730, 6.475, 6.475),
            span_with_width("0.6", 272.000, 630.376, 9.730, 6.475, 6.475),
            span_with_width("1.1", 272.000, 622.326, 9.730, 6.475, 6.475),
            span_with_width("2.8", 272.000, 614.276, 9.730, 6.475, 6.475),
            span_with_width("24.5", 148.100, 598.176, 13.622, 6.475, 6.475),
            span_with_width("City", 165.000, 598.176, 12.054, 6.475, 6.475),
            span_with_width("18.1", 148.100, 590.126, 13.622, 6.475, 6.475),
            span_with_width("Suburb", 165.000, 590.126, 22.568, 6.475, 6.475),
            span_with_width("26.8", 148.100, 582.076, 13.622, 6.475, 6.475),
            span_with_width("Town", 165.000, 582.076, 17.115, 6.475, 6.475),
            span_with_width("28.8", 148.100, 574.026, 13.622, 6.475, 6.475),
            span_with_width("Rural", 165.000, 574.026, 16.723, 6.475, 6.475),
            span_with_width("26.1", 272.000, 598.176, 13.622, 6.475, 6.475),
            span_with_width("19.4", 272.000, 590.126, 13.622, 6.475, 6.475),
            span_with_width("24.9", 272.000, 582.076, 13.622, 6.475, 6.475),
            span_with_width("29.6", 272.000, 574.026, 13.622, 6.475, 6.475),
            span_with_width("1.2", 148.100, 557.926, 9.730, 6.475, 6.475),
            span_with_width("No", 165.000, 557.926, 8.946, 6.475, 6.475),
            span_with_width("qualifications", 175.892, 557.926, 40.460, 6.475, 6.475),
            span_with_width("6.4", 148.100, 549.876, 9.730, 6.475, 6.475),
            span_with_width("Secondary", 165.000, 549.876, 33.460, 6.475, 6.475),
            span_with_width("school", 200.406, 549.876, 20.230, 6.475, 6.475),
            span_with_width("22.5", 148.100, 541.826, 13.622, 6.475, 6.475),
            span_with_width("Diploma", 165.000, 541.826, 25.669, 6.475, 6.475),
            span_with_width("19.8", 148.100, 533.776, 13.622, 6.475, 6.475),
            span_with_width("Undergraduate", 165.000, 533.776, 46.690, 6.475, 6.475),
            span_with_width("degree", 213.636, 533.776, 21.791, 6.475, 6.475),
            span_with_width("27.9", 148.100, 525.726, 13.622, 6.475, 6.475),
            span_with_width("Postgraduate", 165.000, 525.726, 41.636, 6.475, 6.475),
            span_with_width("degree", 208.582, 525.726, 21.791, 6.475, 6.475),
            span_with_width("1.8", 272.000, 557.926, 9.730, 6.475, 6.475),
            span_with_width("7.1", 272.000, 549.876, 9.730, 6.475, 6.475),
            span_with_width("21.8", 272.000, 541.826, 13.622, 6.475, 6.475),
            span_with_width("20.4", 272.000, 533.776, 13.622, 6.475, 6.475),
            span_with_width("26.3", 272.000, 525.726, 13.622, 6.475, 6.475),
            span_with_width("43.3", 148.100, 509.626, 13.622, 6.475, 6.475),
            span_with_width("Full-time", 165.000, 509.626, 26.831, 6.475, 6.475),
            span_with_width("employed", 193.777, 509.626, 30.345, 6.475, 6.475),
            span_with_width("15.7", 148.100, 501.576, 13.622, 6.475, 6.475),
            span_with_width("Part-time", 165.000, 501.576, 28.392, 6.475, 6.475),
            span_with_width("employed", 195.338, 501.576, 30.345, 6.475, 6.475),
            span_with_width("15.0", 148.100, 493.526, 13.622, 6.475, 6.475),
            span_with_width("Retired", 165.000, 493.526, 22.561, 6.475, 6.475),
            span_with_width("8.4", 148.100, 485.476, 9.730, 6.475, 6.475),
            span_with_width("Not", 165.000, 485.476, 10.892, 6.475, 6.475),
            span_with_width("employed", 177.838, 485.476, 30.345, 6.475, 6.475),
            span_with_width("41.9", 272.000, 509.626, 13.622, 6.475, 6.475),
            span_with_width("16.4", 272.000, 501.576, 13.622, 6.475, 6.475),
            span_with_width("14.6", 272.000, 493.526, 13.622, 6.475, 6.475),
            span_with_width("9.2", 272.000, 485.476, 9.730, 6.475, 6.475),
            span_with_width("Participants", 303.600, 736.103, 44.404, 7.862, 7.862),
            span_with_width("in", 350.367, 736.103, 6.613, 7.862, 7.862),
            span_with_width("the", 359.343, 736.103, 11.815, 7.862, 7.862),
            span_with_width("Northfield", 373.521, 736.103, 36.371, 7.862, 7.862),
            span_with_width("cohort", 412.255, 736.103, 23.622, 7.862, 7.862),
            span_with_width("who", 438.240, 736.103, 15.589, 7.862, 7.862),
            span_with_width("reported", 456.192, 736.103, 31.654, 7.862, 7.862),
            span_with_width("low", 490.209, 736.103, 12.750, 7.862, 7.862),
            span_with_width("confidence", 303.600, 725.653, 41.106, 7.863, 7.863),
            span_with_width("in", 347.069, 725.653, 6.613, 7.863, 7.863),
            span_with_width("the", 356.045, 725.653, 11.815, 7.863, 7.863),
            span_with_width("programme", 370.223, 725.653, 43.452, 7.863, 7.863),
            span_with_width("were,", 416.038, 725.653, 20.782, 7.863, 7.863),
            span_with_width("compared", 439.183, 725.653, 37.791, 7.863, 7.863),
            span_with_width("with", 479.337, 725.653, 15.113, 7.863, 7.863),
            span_with_width("those", 496.813, 725.653, 20.791, 7.863, 7.863),
            span_with_width("who", 303.600, 715.203, 15.589, 7.863, 7.863),
            span_with_width("reported", 321.552, 715.203, 31.654, 7.863, 7.863),
            span_with_width("high", 355.569, 715.203, 16.065, 7.863, 7.863),
            span_with_width("confidence,", 373.997, 715.203, 43.469, 7.863, 7.863),
            span_with_width("more", 419.829, 715.203, 19.363, 7.863, 7.863),
            span_with_width("likely", 441.555, 715.203, 18.887, 7.863, 7.863),
            span_with_width("to", 462.805, 715.203, 7.089, 7.863, 7.863),
            span_with_width("be", 472.257, 715.203, 9.452, 7.863, 7.863),
            span_with_width("aged", 484.072, 715.203, 18.904, 7.863, 7.863),
            span_with_width("35", 505.339, 715.203, 9.452, 7.863, 7.863),
            span_with_width("to", 303.600, 704.753, 7.089, 7.862, 7.862),
            span_with_width("44", 313.052, 704.753, 9.452, 7.862, 7.862),
            span_with_width("years,", 324.867, 704.753, 23.145, 7.862, 7.862),
            span_with_width("to", 350.375, 704.753, 7.089, 7.862, 7.862),
            span_with_width("live", 359.827, 704.753, 12.750, 7.862, 7.862),
            span_with_width("in", 374.940, 704.753, 6.613, 7.862, 7.862),
            span_with_width("a", 383.916, 704.753, 4.726, 7.862, 7.862),
            span_with_width("city,", 391.005, 704.753, 15.113, 7.862, 7.862),
            span_with_width("to", 408.481, 704.753, 7.089, 7.862, 7.862),
            span_with_width("hold", 417.933, 704.753, 16.065, 7.862, 7.862),
            span_with_width("no", 436.361, 704.753, 9.452, 7.862, 7.862),
            span_with_width("post-school", 448.176, 704.753, 43.461, 7.862, 7.862),
            span_with_width("qualification,", 303.600, 694.303, 47.243, 7.863, 7.863),
            span_with_width("and", 353.206, 694.303, 14.178, 7.863, 7.863),
            span_with_width("to", 369.747, 694.303, 7.089, 7.863, 7.863),
            span_with_width("report", 379.199, 694.303, 22.202, 7.863, 7.863),
            span_with_width("that", 403.764, 694.303, 14.178, 7.863, 7.863),
            span_with_width("they", 420.305, 694.303, 16.065, 7.863, 7.863),
            span_with_width("had", 438.733, 694.303, 14.178, 7.863, 7.863),
            span_with_width("not", 455.274, 694.303, 11.815, 7.863, 7.863),
            span_with_width("voted", 469.452, 694.303, 20.791, 7.863, 7.863),
            span_with_width("at", 492.606, 694.303, 7.089, 7.863, 7.863),
            span_with_width("the", 303.600, 683.853, 11.815, 7.863, 7.863),
            span_with_width("most", 317.778, 683.853, 18.419, 7.863, 7.863),
            span_with_width("recent", 338.560, 683.853, 23.622, 7.863, 7.863),
            span_with_width("municipal", 364.545, 683.853, 35.895, 7.863, 7.863),
            span_with_width("election.", 402.803, 683.853, 31.654, 7.863, 7.863),
            span_with_width("The", 436.820, 683.853, 14.646, 7.863, 7.863),
            span_with_width("same", 453.829, 683.853, 20.782, 7.863, 7.863),
            span_with_width("pattern", 476.974, 683.853, 26.461, 7.863, 7.863),
            span_with_width("was", 505.798, 683.853, 15.113, 7.863, 7.863),
            span_with_width("not", 303.600, 673.403, 11.815, 7.862, 7.862),
            span_with_width("observed", 317.778, 673.403, 34.960, 7.862, 7.862),
            span_with_width("in", 355.101, 673.403, 6.613, 7.862, 7.862),
            span_with_width("the", 364.077, 673.403, 11.815, 7.862, 7.862),
            span_with_width("Eastgate", 378.255, 673.403, 33.550, 7.862, 7.862),
            span_with_width("cohort,", 414.168, 673.403, 25.984, 7.862, 7.862),
            span_with_width("where", 442.515, 673.403, 23.146, 7.862, 7.862),
            span_with_width("the", 468.024, 673.403, 11.815, 7.862, 7.862),
            span_with_width("strongest", 482.202, 673.403, 34.961, 7.862, 7.862),
            span_with_width("association", 303.600, 662.953, 42.517, 7.863, 7.863),
            span_with_width("was", 348.480, 662.953, 15.113, 7.863, 7.863),
            span_with_width("with", 365.956, 662.953, 15.113, 7.863, 7.863),
            span_with_width("employment", 383.432, 662.953, 46.291, 7.863, 7.863),
            span_with_width("status", 432.086, 662.953, 22.678, 7.863, 7.863),
            span_with_width("rather", 457.127, 662.953, 22.202, 7.863, 7.863),
            span_with_width("than", 481.692, 662.953, 16.541, 7.863, 7.863),
            span_with_width("with", 500.596, 662.953, 15.113, 7.863, 7.863),
            span_with_width("age", 303.600, 652.503, 14.178, 7.862, 7.862),
            span_with_width("or", 320.141, 652.503, 7.556, 7.862, 7.862),
            span_with_width("education.", 330.060, 652.503, 39.219, 7.862, 7.862),
            span_with_width("Full", 371.642, 652.503, 13.694, 7.862, 7.862),
            span_with_width("model", 387.699, 652.503, 23.145, 7.862, 7.862),
            span_with_width("output", 413.207, 652.503, 23.630, 7.862, 7.862),
            span_with_width("for", 439.200, 652.503, 9.920, 7.862, 7.862),
            span_with_width("both", 451.483, 652.503, 16.541, 7.862, 7.862),
            span_with_width("cohorts", 470.387, 652.503, 27.872, 7.862, 7.862),
            span_with_width("is", 500.622, 652.503, 6.137, 7.862, 7.862),
            span_with_width("given", 303.600, 642.053, 20.315, 7.863, 7.863),
            span_with_width("in", 326.278, 642.053, 6.613, 7.863, 7.863),
            span_with_width("Tables", 335.254, 642.053, 25.508, 7.863, 7.863),
            span_with_width("2", 363.125, 642.053, 4.726, 7.863, 7.863),
            span_with_width("and", 370.214, 642.053, 14.178, 7.863, 7.863),
            span_with_width("3.", 386.755, 642.053, 7.089, 7.863, 7.863),
            span_with_width("Percentages", 396.207, 642.053, 47.719, 7.863, 7.863),
            span_with_width("in", 446.289, 642.053, 6.613, 7.863, 7.863),
            span_with_width("Table", 455.265, 642.053, 21.259, 7.863, 7.863),
            span_with_width("1", 478.887, 642.053, 4.726, 7.863, 7.863),
            span_with_width("are", 485.976, 642.053, 12.283, 7.863, 7.863),
            span_with_width("column", 303.600, 631.603, 27.395, 7.863, 7.863),
            span_with_width("percentages", 333.358, 631.603, 46.776, 7.863, 7.863),
            span_with_width("and", 382.497, 631.603, 14.178, 7.863, 7.863),
            span_with_width("may", 399.038, 631.603, 16.056, 7.863, 7.863),
            span_with_width("not", 417.457, 631.603, 11.815, 7.863, 7.863),
            span_with_width("sum", 431.635, 631.603, 16.057, 7.863, 7.863),
            span_with_width("to", 450.055, 631.603, 7.089, 7.863, 7.863),
            span_with_width("one", 459.507, 631.603, 14.178, 7.863, 7.863),
            span_with_width("hundred", 476.048, 631.603, 31.187, 7.863, 7.863),
            span_with_width("where", 509.598, 631.603, 23.146, 7.863, 7.863),
            span_with_width("a", 303.600, 621.153, 4.726, 7.862, 7.862),
            span_with_width("category", 310.689, 621.153, 32.597, 7.862, 7.862),
            span_with_width("was", 345.649, 621.153, 15.113, 7.862, 7.862),
            span_with_width("left", 363.125, 621.153, 11.339, 7.862, 7.862),
            span_with_width("blank", 376.827, 621.153, 20.315, 7.862, 7.862),
            span_with_width("by", 399.505, 621.153, 8.976, 7.862, 7.862),
            span_with_width("the", 410.844, 621.153, 11.815, 7.862, 7.862),
            span_with_width("respondent.", 425.022, 621.153, 44.889, 7.862, 7.862),
            span_with_width("Weighting", 472.274, 621.153, 37.791, 7.862, 7.862),
            span_with_width("was", 303.600, 610.703, 15.113, 7.863, 7.863),
            span_with_width("applied", 321.076, 610.703, 27.404, 7.863, 7.863),
            span_with_width("to", 350.843, 610.703, 7.089, 7.863, 7.863),
            span_with_width("the", 360.295, 610.703, 11.815, 7.863, 7.863),
            span_with_width("age", 374.473, 610.703, 14.178, 7.863, 7.863),
            span_with_width("and", 391.014, 610.703, 14.178, 7.863, 7.863),
            span_with_width("sex", 407.555, 610.703, 13.226, 7.863, 7.863),
            span_with_width("margins", 423.144, 610.703, 30.226, 7.863, 7.863),
            span_with_width("of", 455.733, 610.703, 7.089, 7.863, 7.863),
            span_with_width("each", 465.185, 610.703, 18.428, 7.863, 7.863),
            span_with_width("cohort", 485.976, 610.703, 23.622, 7.863, 7.863),
            span_with_width("separately,", 303.600, 600.253, 41.573, 7.862, 7.862),
            span_with_width("using", 347.536, 600.253, 20.315, 7.862, 7.862),
            span_with_width("the", 370.214, 600.253, 11.815, 7.862, 7.862),
            span_with_width("published", 384.392, 600.253, 36.380, 7.862, 7.862),
            span_with_width("municipal", 423.135, 600.253, 35.896, 7.862, 7.862),
            span_with_width("register", 461.394, 600.253, 28.339, 7.862, 7.862),
            span_with_width("as", 492.096, 600.253, 8.976, 7.862, 7.862),
            span_with_width("the", 303.600, 589.803, 11.815, 7.863, 7.863),
            span_with_width("reference", 317.778, 589.803, 35.904, 7.863, 7.863),
            span_with_width("distribution", 356.045, 589.803, 41.097, 7.863, 7.863),
            span_with_width("for", 399.505, 589.803, 9.920, 7.863, 7.863),
            span_with_width("both.", 411.788, 589.803, 18.904, 7.863, 7.863),
            span_with_width("Respondents", 433.055, 589.803, 50.082, 7.863, 7.863),
            span_with_width("who", 485.500, 589.803, 15.589, 7.863, 7.863),
            span_with_width("completed", 303.600, 579.353, 39.210, 7.863, 7.863),
            span_with_width("fewer", 345.173, 579.353, 20.783, 7.863, 7.863),
            span_with_width("than", 368.319, 579.353, 16.541, 7.863, 7.863),
            span_with_width("half", 387.223, 579.353, 13.702, 7.863, 7.863),
            span_with_width("of", 403.288, 579.353, 7.089, 7.863, 7.863),
            span_with_width("the", 412.740, 579.353, 11.815, 7.863, 7.863),
            span_with_width("items", 426.918, 579.353, 20.306, 7.863, 7.863),
            span_with_width("were", 449.587, 579.353, 18.420, 7.863, 7.863),
            span_with_width("excluded", 470.370, 579.353, 34.017, 7.863, 7.863),
            span_with_width("before", 303.600, 568.903, 24.097, 7.863, 7.863),
            span_with_width("weighting,", 330.060, 568.903, 38.267, 7.863, 7.863),
            span_with_width("which", 370.690, 568.903, 21.726, 7.863, 7.863),
            span_with_width("removed", 394.779, 568.903, 33.065, 7.863, 7.863),
            span_with_width("a", 430.207, 568.903, 4.726, 7.863, 7.863),
            span_with_width("small", 437.296, 568.903, 19.831, 7.863, 7.863),
            span_with_width("number", 459.490, 568.903, 28.815, 7.863, 7.863),
            span_with_width("of", 490.668, 568.903, 7.089, 7.863, 7.863),
            span_with_width("cases", 500.120, 568.903, 22.202, 7.863, 7.863),
            span_with_width("from", 303.600, 558.453, 17.000, 7.862, 7.862),
            span_with_width("each", 322.963, 558.453, 18.428, 7.862, 7.862),
            span_with_width("cohort", 343.754, 558.453, 23.621, 7.862, 7.862),
            span_with_width("and", 369.738, 558.453, 14.178, 7.862, 7.862),
            span_with_width("did", 386.279, 558.453, 11.339, 7.862, 7.862),
            span_with_width("not", 399.981, 558.453, 11.815, 7.862, 7.862),
            span_with_width("change", 414.159, 558.453, 27.880, 7.862, 7.862),
            span_with_width("the", 444.402, 558.453, 11.815, 7.862, 7.862),
            span_with_width("direction", 458.580, 558.453, 32.122, 7.862, 7.862),
            span_with_width("of", 493.065, 558.453, 7.089, 7.862, 7.862),
            span_with_width("any", 502.517, 558.453, 13.702, 7.862, 7.862),
            span_with_width("reported", 303.600, 548.003, 31.654, 7.863, 7.863),
            span_with_width("association.", 337.617, 548.003, 44.880, 7.863, 7.863),
            span_with_width("The", 384.860, 548.003, 14.645, 7.863, 7.863),
            span_with_width("analysis", 401.868, 548.003, 30.702, 7.863, 7.863),
            span_with_width("was", 434.933, 548.003, 15.113, 7.863, 7.863),
            span_with_width("pre-registered.", 452.409, 548.003, 55.267, 7.863, 7.863),
        ];

    let prose_order_before: Vec<String> = spans
        .iter()
        .filter(|span| span.bbox.x >= IDEAL_TABLE_PROSE_SPLIT_X)
        .map(|span| span.text.clone())
        .collect();

    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    let detected = detect_split_x(&spans, &lines, PAGE_WIDTH).expect("a split is detectable");
    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, PAGE_WIDTH, detected);
    assert!(
        spans
            .iter()
            .any(|span| span.bbox.left() < snapped && span.bbox.right() > snapped),
        "the per-line median is expected to still cut a word here ({snapped}); if it no longer \
             does, this fixture has stopped exercising the redirect"
    );
    let split_x = redirect_split_out_of_content(&spans, &lines, PAGE_WIDTH, snapped);
    assert!(
        split_x > TABLE_RIGHT_EDGE_X && split_x < PROSE_LEFT_EDGE_X,
        "split must land in the real table/prose gutter, got {split_x}"
    );

    assert!(
        reorder_dense_two_column_page(&mut spans, PAGE_WIDTH),
        "a table beside a prose column must be reordered, not left in full-width Y order"
    );

    let table_spans = spans
        .iter()
        .filter(|span| span.bbox.x < IDEAL_TABLE_PROSE_SPLIT_X)
        .count();
    let first_prose = spans
        .iter()
        .position(|span| span.bbox.x >= IDEAL_TABLE_PROSE_SPLIT_X)
        .expect("the prose column survives the reorder");
    assert_eq!(
        first_prose, table_spans,
        "every table span must be emitted before every prose span"
    );

    let prose_order_after: Vec<&str> = spans
        .iter()
        .filter(|span| span.bbox.x >= IDEAL_TABLE_PROSE_SPLIT_X)
        .map(|span| span.text.as_str())
        .collect();
    assert_eq!(
        prose_order_after, prose_order_before,
        "the prose column's own reading order must be untouched"
    );

    let prose = prose_order_after.join(" ");
    assert!(
        prose.contains("more likely to be aged 35 to 44 years"),
        "the sentence must not be spliced by table rows, got: {prose}"
    );

    // Panel-major emission: panel A is the label/value pair rooted at x=47.700
    // and x=148.100, panel B the pair at x=164.803 and x=272.000. Every span of
    // the first must precede every span of the second, so a row no longer welds
    // "51.5" onto the next panel's "Female". The title is measured out: it runs
    // across both panels as ordinary prose and is emitted ahead of them as a
    // non-grid row, so it legitimately holds spans on both sides. ~keep
    let panel_of_row = |span: &xberg_native_pdf::layout::TextSpan| {
        (span.bbox.y < TITLE_ROW_Y && span.bbox.x < IDEAL_TABLE_PROSE_SPLIT_X)
            .then(|| usize::from(span.bbox.x >= PANEL_B_LEFT_EDGE_X))
    };
    let last_panel_a = spans.iter().rposition(|span| panel_of_row(span) == Some(0));
    let first_panel_b = spans.iter().position(|span| panel_of_row(span) == Some(1));
    let (Some(last_panel_a), Some(first_panel_b)) = (last_panel_a, first_panel_b) else {
        panic!("both table panels must survive the reorder");
    };
    assert!(
        last_panel_a < first_panel_b,
        "panel A must be emitted whole before panel B, but panel A's last span sits at \
             {last_panel_a} and panel B's first at {first_panel_b}"
    );
}

// GH#1603: on a two-column page with hanging clause numbers, a corridor formed
// by the number-to-text indent is present on EVERY line, while the true gutter
// between columns can be closed by a single justified line whose text pokes past
// it. `page_whitespace_corridors` then offers only the indent to `max_by`, and
// `redirect_split_out_of_content` relocates the split from the real gutter into
// the middle of a column -- separating every clause number from its own text.
const GH1603_PAGE_WIDTH: f32 = 595.32;
// The true gutter's per-line median, and the indent it must not be replaced by.
const GH1603_TRUE_GUTTER_SPLIT_X: f32 = 293.92;
const GH1603_LEFT_INDENT_MID_X: f32 = 63.84;

/// A4-width, two-column, hanging-clause-number page whose real gutter (~10pt,
/// between x=283.84/295.84 and x=304.0) is narrower than `min_gutter` (11.9pt),
/// while the number-to-text indent on each side (~20pt / ~15pt) comfortably
/// clears it. Row 3's left clause line is deliberately long enough (222pt) to
/// straddle the true gutter's per-line median, forcing `redirect_split_out_of_content`
/// to fire; every other row is a plain-width control so the true gutter still wins
/// `detect_split_x`'s per-line vote.
///
/// Left and right columns are baseline-offset by 1.32pt (rows 4-11) so their lines
/// never group across the gutter -- the same structure the issue's real PDF has --
/// except for rows 0-3, which stay aligned so their combined line's widest gap is
/// the true gutter itself, giving `detect_split_x` the votes it needs to find it.
fn gh1603_narrow_gutter_hanging_number_spans() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    // Rows 0-3: left and right columns aligned on the same baseline. Row 3 is the
    // outlier whose left text (73.84 + 222.0 = 295.84) pokes past the true gutter.
    for row in 0..4 {
        let y = 900.0 - row as f32 * 14.0;
        let left_text_width = if row == 3 { 222.0 } else { 210.0 };
        spans.push(span_with_width(&format!("{row}.1"), 36.0, y, 17.84, 11.0, 11.0));
        spans.push(span_with_width(
            &format!("The left clause line {row} continues with ordinary agreement terms"),
            73.84,
            y,
            left_text_width,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(&format!("{row}.2"), 304.0, y, 17.84, 11.0, 11.0));
        spans.push(span_with_width(
            &format!("The right clause line {row} continues with ordinary agreement terms"),
            336.84,
            y,
            220.0,
            11.0,
            11.0,
        ));
    }
    // Rows 4-7: left has its own hanging number; right is a plain continuation
    // line (no number) on an offset baseline.
    for row in 4..8 {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(&format!("{row}.1"), 36.0, y, 17.84, 11.0, 11.0));
        spans.push(span_with_width(
            &format!("The left clause line {row} continues with ordinary agreement terms"),
            73.84,
            y,
            210.0,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(
            &format!("The right continuation line {row} follows the previous clause"),
            336.84,
            y - 1.32,
            220.0,
            11.0,
            11.0,
        ));
    }
    // Rows 8-11: mirror image -- left is a plain continuation line, right has its
    // own hanging number.
    for row in 8..12 {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("The left continuation line {row} follows the previous clause"),
            73.84,
            y,
            210.0,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(&format!("{row}.2"), 304.0, y - 1.32, 17.84, 11.0, 11.0));
        spans.push(span_with_width(
            &format!("The right clause line {row} continues with ordinary agreement terms"),
            336.84,
            y - 1.32,
            220.0,
            11.0,
            11.0,
        ));
    }
    spans
}

/// GH#1603: `redirect_split_out_of_content` must not relocate the split into a
/// hanging-number indent. `detect_split_x` correctly finds the true (narrow)
/// gutter; only row 3's outlier line straddles it, which is enough to trigger the
/// redirect. Before the fix, `page_whitespace_corridors` offers only the left
/// number-to-text indent (the true gutter is closed by row 3 and falls below
/// `min_gutter`), and `max_by` hands it back -- moving the split 230pt into the
/// left margin, between every clause number and its own text.
#[test]
fn redirect_split_out_of_content_must_not_relocate_into_a_hanging_number_indent_gh1603() {
    let spans = gh1603_narrow_gutter_hanging_number_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected = detect_split_x(&spans, &lines, GH1603_PAGE_WIDTH).expect("hanging-number page has a gutter");
    assert!(
        (detected - GH1603_TRUE_GUTTER_SPLIT_X).abs() < 0.01,
        "detect_split_x must find the true gutter, got {detected}"
    );

    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, GH1603_PAGE_WIDTH, detected);
    assert_eq!(
        snapped, detected,
        "no narrow span straddles the true gutter, so the snap must leave it alone"
    );
    assert!(
        spans
            .iter()
            .any(|span| span.bbox.left() < snapped && span.bbox.right() > snapped),
        "row 3's outlier line is expected to still straddle the split ({snapped}); if it no \
             longer does, this fixture has stopped exercising the redirect"
    );

    let redirected = redirect_split_out_of_content(&spans, &lines, GH1603_PAGE_WIDTH, snapped);
    assert!(
        (redirected - GH1603_LEFT_INDENT_MID_X).abs() > 1.0,
        "redirect must not relocate the split into the hanging-number indent at \
             {GH1603_LEFT_INDENT_MID_X}, got {redirected}"
    );
    assert_eq!(
        redirected, snapped,
        "with both hanging-number indents excluded there is no legitimate replacement \
             corridor, so the split must fall back to the true gutter, got {redirected}"
    );
}

/// GH#1603 end-to-end: every clause number must stay immediately followed by its
/// own clause text after the reorder, never hoisted ahead of the whole column.
#[test]
fn dense_two_column_hanging_numbers_survive_narrow_gutter_redirect_gh1603() {
    let mut spans = gh1603_narrow_gutter_hanging_number_spans();
    assert!(
        reorder_dense_two_column_page(&mut spans, GH1603_PAGE_WIDTH),
        "a hanging-number two-column page must still be reordered"
    );

    let mut checked = 0;
    for (index, span) in spans.iter().enumerate() {
        let Some((row_str, side)) = span.text.split_once('.') else {
            continue;
        };
        if side != "1" && side != "2" {
            continue;
        }
        let Ok(row) = row_str.parse::<usize>() else {
            continue;
        };
        let expected_prefix = if side == "1" {
            format!("The left clause line {row}")
        } else {
            format!("The right clause line {row}")
        };
        let next = spans.get(index + 1).map(|s| s.text.as_str()).unwrap_or("");
        assert!(
            next.starts_with(&expected_prefix),
            "clause number {:?} at position {index} must be immediately followed by its own \
                 clause text, found {next:?} -- numbers must never be hoisted ahead of their clauses",
            span.text
        );
        checked += 1;
    }
    // Rows 0-3 each carry both a left and right number (8), rows 4-7 carry only a
    // left number (4), and rows 8-11 carry only a right number (4).
    assert_eq!(
        checked, 16,
        "all 16 clause numbers in the fixture must have been checked"
    );
}

const CORRIDOR_PAGE_WIDTH: f32 = 595.32;
// Geometry lifted from the reporter's carrier, page 1 (A4): hanging clause numbers at
// x=36.0 (left) and x=304.87 (right), body text at 64.34 and 333.19, the left
// column's longest lines ending at 292.51, so the true gutter is 292.51..304.87.
const CORRIDOR_TRUE_GUTTER_MID_X: f32 = (292.51 + 304.87) / 2.0;

/// Two clause-numbered columns whose baselines are offset by 1.32pt (above
/// `LINE_Y_TOLERANCE_PTS`), so almost no line carries spans from both columns and
/// the per-line votes are the two number indents; four coincidentally aligned rows
/// vote for the gutter with a midpoint 3.4pt *inside* the left column's longest
/// lines. A heading crosses each indent, and a centred footer crosses the gutter --
/// one line each, which closes all three as `page_whitespace_corridors` corridors.
fn corridor_closed_by_one_footer_line_spans(with_footer: bool) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    spans.push(span_with_width(
        "Article 1 Applicability",
        36.0,
        920.0,
        160.0,
        11.0,
        11.0,
    ));
    spans.push(span_with_width(
        "Article 3 Price and payment",
        304.87,
        920.0,
        130.0,
        11.0,
        11.0,
    ));
    for row in 0..15 {
        let y = 900.0 - row as f32 * 14.0;
        let cross = row % 4 == 1 && row < 16; // rows 1, 5, 9, 13 share a baseline
        let left_width = if cross { 208.96 } else { 228.17 }; // 273.3 vs 292.51
        spans.push(span_with_width(&format!("1.{}", row + 1), 36.0, y, 11.4, 11.0, 11.0));
        spans.push(span_with_width(
            &format!("left clause line {row} continues with ordinary agreement terms"),
            64.34,
            y,
            left_width,
            11.0,
            11.0,
        ));
        let right_y = if cross { y } else { y - 1.32 };
        spans.push(span_with_width(
            &format!("3.{}", row + 1),
            304.87,
            right_y,
            13.4,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(
            &format!("right clause line {row} continues with ordinary agreement terms"),
            333.19,
            right_y,
            220.0,
            11.0,
            11.0,
        ));
    }
    if with_footer {
        spans.push(span_with_width(
            "takes precedence.        \u{a9} 2020 NLdigital",
            222.89,
            60.0,
            149.57,
            9.0,
            9.0,
        ));
    }
    spans
}

fn corridor_fixture_lines(spans: &[TextSpan]) -> Vec<SpanLine> {
    let order = spans_sorted_top_to_bottom(spans);
    group_into_lines(spans, &order)
}

/// The per-line median lands 3.4pt inside the left column (the fixture reproduces
/// the carrier's vote population), the footer closes the gutter as a whitespace
/// corridor, and the split is then moved into the gutter through the
/// low-occupancy search rather than left inside the column.
#[test]
fn split_inside_a_column_is_moved_to_a_gutter_one_footer_line_crosses() {
    let spans = corridor_closed_by_one_footer_line_spans(true);
    let lines = corridor_fixture_lines(&spans);
    let furniture_width = CORRIDOR_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let min_gutter = (CORRIDOR_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);

    let detected = detect_split_x(&spans, &lines, CORRIDOR_PAGE_WIDTH).expect("a split is detected");
    assert!(
        detected < 292.51 && detected > 280.0,
        "the fixture must put the median inside the left column's longest lines, got {detected}"
    );
    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, CORRIDOR_PAGE_WIDTH, detected);
    assert_eq!(snapped, detected, "no narrow span straddles the median");
    assert!(
        lines_crossing(&spans, &lines, furniture_width, snapped) >= MIN_DENSE_COLUMN_SPLIT_LINES,
        "the long left lines must run through the split, or the fixture no longer exercises the search"
    );
    assert!(
        page_whitespace_corridors(&spans, &lines, furniture_width, min_gutter).is_empty(),
        "the footer and the two headings must close every whitespace corridor"
    );
    let low_occupancy = page_low_occupancy_corridors(&spans, &lines, furniture_width, min_gutter, 1);
    assert!(
        low_occupancy
            .iter()
            .any(|&(l, r)| (l - 292.51).abs() < 0.01 && (r - 304.87).abs() < 0.01),
        "the gutter must come back once one crossing line is tolerated, got {low_occupancy:?}"
    );
    let max_label_width = CORRIDOR_PAGE_WIDTH * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    let kept: Vec<(f32, f32)> = low_occupancy
        .iter()
        .copied()
        .filter(|&c| !corridor_is_hanging_label_indent(&spans, &lines, max_label_width, c))
        .collect();
    assert_eq!(
        kept.len(),
        1,
        "both number indents are label-walled and must be excluded, leaving the gutter: {kept:?}"
    );

    assert!(
        both_sides_are_columns(&spans, &lines, furniture_width, CORRIDOR_TRUE_GUTTER_MID_X),
        "two clause columns must read as columns on both sides of the gutter"
    );

    let redirected = redirect_split_out_of_content(&spans, &lines, CORRIDOR_PAGE_WIDTH, snapped);
    assert!(
        (redirected - CORRIDOR_TRUE_GUTTER_MID_X).abs() < 0.01,
        "the split must land mid-gutter at {CORRIDOR_TRUE_GUTTER_MID_X}, got {redirected}"
    );

    // End to end: every clause of Article 1 precedes every clause of Article 3.
    let mut reordered = spans.clone();
    assert!(reorder_dense_two_column_page(&mut reordered, CORRIDOR_PAGE_WIDTH));
    let last_left = reordered.iter().rposition(|s| s.text.starts_with("1.")).unwrap();
    let first_right = reordered.iter().position(|s| s.text.starts_with("3.")).unwrap();
    assert!(
        last_left < first_right,
        "the left column must be emitted before the right one; the last left clause \
             number sits at {last_left}, the first right one at {first_right}"
    );
}

/// Without the footer the gutter is an ordinary whitespace corridor and the
/// existing redirect already finds it; the widened search is never consulted and
/// the outcome is the same, which is what keeps the change out of every page that
/// is repaired today.
#[test]
fn split_inside_a_column_still_takes_the_whitespace_corridor_when_nothing_crosses_it() {
    let spans = corridor_closed_by_one_footer_line_spans(false);
    let lines = corridor_fixture_lines(&spans);
    let detected = detect_split_x(&spans, &lines, CORRIDOR_PAGE_WIDTH).expect("a split is detected");
    let redirected = redirect_split_out_of_content(&spans, &lines, CORRIDOR_PAGE_WIDTH, detected);
    assert!(
        (redirected - CORRIDOR_TRUE_GUTTER_MID_X).abs() < 0.01,
        "the whitespace corridor must still win on its own, got {redirected}"
    );
}

/// A split that a single heading runs through is the ordinary two-column page and
/// must be left exactly where the per-line evidence put it.
#[test]
fn split_crossed_by_one_heading_is_not_redirected() {
    let mut spans = Vec::new();
    spans.push(span_with_width(
        "A heading set across both columns",
        150.0,
        920.0,
        300.0,
        11.0,
        11.0,
    ));
    for row in 0..8 {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width("left body text of the row", 36.0, y, 240.0, 11.0, 11.0));
        spans.push(span_with_width(
            "right body text of the row",
            306.0,
            y,
            240.0,
            11.0,
            11.0,
        ));
    }
    let lines = corridor_fixture_lines(&spans);
    let furniture_width = CORRIDOR_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let detected = detect_split_x(&spans, &lines, CORRIDOR_PAGE_WIDTH).expect("a split is detected");
    assert_eq!(
        lines_crossing(&spans, &lines, furniture_width, detected),
        1,
        "only the heading crosses"
    );
    let redirected = redirect_split_out_of_content(&spans, &lines, CORRIDOR_PAGE_WIDTH, detected);
    assert_eq!(redirected, detected, "one crossing line is not grounds for a search");
}

/// A split inside a table's description column is crossed by every row, but the
/// gap to the value column is not a gutter: short cells do not read as a column,
/// so the widened search declines and the split stays where it was.
#[test]
fn split_inside_a_table_column_is_not_moved_to_the_cell_gap() {
    let mut spans = Vec::new();
    spans.push(span_with_width(
        "Product list valid for all regions and partners",
        36.0,
        920.0,
        380.0,
        11.0,
        11.0,
    ));
    for row in 0..12 {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(&format!("V-{row:03}"), 36.0, y, 40.0, 11.0, 11.0));
        spans.push(span_with_width(
            "software subscription licence per channel for the analytics platform",
            90.0,
            y,
            300.0,
            11.0,
            11.0,
        ));
        spans.push(span_with_width("$120", 420.0, y, 30.0, 11.0, 11.0));
        spans.push(span_with_width("$1,200", 480.0, y, 40.0, 11.0, 11.0));
    }
    let lines = corridor_fixture_lines(&spans);
    let furniture_width = CORRIDOR_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    // A split placed by hand inside the description column, as a bimodal median can.
    let split_x = 250.0;
    assert!(lines_crossing(&spans, &lines, furniture_width, split_x) >= MIN_DENSE_COLUMN_SPLIT_LINES);
    assert!(
        !both_sides_are_columns(&spans, &lines, furniture_width, 405.0),
        "the price cells must not read as a column"
    );
    let redirected = redirect_split_out_of_content(&spans, &lines, CORRIDOR_PAGE_WIDTH, split_x);
    assert_eq!(
        redirected, split_x,
        "the cell gap at ~405 is not a gutter; the split must stay"
    );
}

/// A band inside a table is crossed on every row, so tolerating one crossing line
/// opens nothing there.
#[test]
fn low_occupancy_corridors_open_nothing_inside_a_table() {
    let mut spans = Vec::new();
    for row in 0..8 {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width("cell one", 36.0, y, 100.0, 11.0, 11.0));
        spans.push(span_with_width(
            "cell two spanning the middle of the page",
            150.0,
            y,
            300.0,
            11.0,
            11.0,
        ));
        spans.push(span_with_width("cell three", 470.0, y, 80.0, 11.0, 11.0));
    }
    let lines = corridor_fixture_lines(&spans);
    let furniture_width = CORRIDOR_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let min_gutter = (CORRIDOR_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let strict = page_whitespace_corridors(&spans, &lines, furniture_width, min_gutter);
    let tolerant = page_low_occupancy_corridors(&spans, &lines, furniture_width, min_gutter, 1);
    assert_eq!(
        strict, tolerant,
        "the two cell gaps are corridors either way; nothing new opens"
    );
    assert_eq!(strict.len(), 2);
}

const GH1742_PAGE_WIDTH: f32 = 595.0;
const GH1742_LEFT_X: f32 = 38.0;
const GH1742_RIGHT_X: f32 = 307.0;
const GH1742_LEFT_WIDTH: f32 = 250.0;
const GH1742_RIGHT_WIDTH: f32 = 240.0;
const GH1742_TRUE_GUTTER_MID_X: f32 = (288.0 + 307.0) / 2.0;
const GH1742_TABLE_COLUMNS: [(f32, f32); 5] = [(38.0, 30.0), (84.0, 30.0), (130.0, 30.0), (176.0, 30.0), (222.0, 10.0)];
const GH1742_TABLE_ROWS: usize = 10;
const GH1742_TABLE_ROW_HEIGHT: f32 = 9.0;

/// GH#1742 (reproducer p1 shape): six paired prose rows carry the page's real
/// gutter evidence (left column ends at 288, right column starts at 307), then a
/// 5-column table -- own, denser leading, last column narrow -- fills the rest of
/// the left column, and a single centred page number sits in the gutter near the
/// foot of the page. Before the fix, the table's 10 rows each vote once for their
/// own widest *internal* cell gap (deep inside the table, nowhere near the real
/// gutter), outvoting the 6 genuine gutter lines and landing the median at 76.0 --
/// measured directly in `detect_split_x_ignores_table_grid_row_votes_gh1742` below.
fn gh1742_two_column_page_with_lower_table_and_page_number() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("left column body text for row {row}"),
            GH1742_LEFT_X,
            y,
            GH1742_LEFT_WIDTH,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    let table_top = 900.0 - MIN_DENSE_COLUMN_SPLIT_LINES as f32 * 14.0 - 6.0;
    for row in 0..GH1742_TABLE_ROWS {
        let y = table_top - row as f32 * GH1742_TABLE_ROW_HEIGHT;
        for (column, &(x, width)) in GH1742_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("c{column}"), x, y, width, 6.5, 6.5));
        }
    }
    let page_number_width = 4.5;
    let page_number_x = GH1742_TRUE_GUTTER_MID_X - page_number_width / 2.0;
    spans.push(span_with_width("6", page_number_x, 40.0, page_number_width, 8.0, 8.0));
    spans
}

/// GH#1742: `detect_split_x`'s median must survive a table's own internal-gap
/// votes and land in the true gutter. Measured on this fixture pre-fix: the
/// table's 10 rows each contribute one vote for their widest internal cell gap
/// (76.0, between the table's first two columns), outvoting the 6 real gutter
/// votes (297.5) and landing the median at 76.0 -- deep inside the left column.
#[test]
fn detect_split_x_ignores_table_grid_row_votes_gh1742() {
    let spans = gh1742_two_column_page_with_lower_table_and_page_number();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected =
        detect_split_x(&spans, &lines, GH1742_PAGE_WIDTH).expect("six paired prose rows meet the quorum on their own");
    assert!(
        (detected - GH1742_TRUE_GUTTER_MID_X).abs() < 0.5,
        "the table's grid rows must not pollute the vote; expected the true gutter \
             at {GH1742_TRUE_GUTTER_MID_X}, got {detected}"
    );
}

/// GH#1742 end to end (reproducer p1 shape): the page must reorder column-major --
/// the whole left column (prose then table, in their existing top-to-bottom order)
/// followed by the whole right column, with the page number left as its own
/// trailing boundary line. Before the fix, the polluted vote (76.0) lands inside
/// both the left prose spans and one of the table's own columns, every line
/// becomes a single-line boundary band, no band ever reorders, and the page is
/// left exactly as extracted -- interleaved left/right rows, exactly the reported
/// defect. Measured directly against unmodified code: `reorder_dense_two_column_page`
/// returns `false` and every span keeps its original (interleaved) position.
#[test]
fn dense_two_column_page_with_lower_table_and_page_number_reorders_by_column_gh1742() {
    let mut spans = gh1742_two_column_page_with_lower_table_and_page_number();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a two-column page with a table in the lower half of one column and a \
             page number in the gutter must still be reordered"
    );

    let mut expected: Vec<String> = (0..MIN_DENSE_COLUMN_SPLIT_LINES)
        .map(|row| format!("left column body text for row {row}"))
        .collect();
    for _row in 0..GH1742_TABLE_ROWS {
        expected.extend((0..GH1742_TABLE_COLUMNS.len()).map(|column| format!("c{column}")));
    }
    expected.extend((0..MIN_DENSE_COLUMN_SPLIT_LINES).map(|row| format!("right column body text for row {row}")));
    expected.push("6".to_string());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "left column (prose then table) must precede the right column, with the \
             page number trailing as its own boundary line"
    );
}

const GH1742_P6_TABLE_ROWS: usize = 8;
const GH1742_P6_TABLE_COLUMNS: [(f32, f32); 4] = [(38.0, 30.0), (84.0, 30.0), (130.0, 30.0), (176.0, 30.0)];
// The table's fifth column starts just inside the left column and straddles the
// gutter, matching the reporter's own measurement of a numeric column that begins
// in-column and runs past the true split. ~keep
const GH1742_P6_STRADDLE_COLUMN_X: f32 = 283.0;
const GH1742_P6_STRADDLE_COLUMN_WIDTH: f32 = 32.0;

/// GH#1742 (reproducer p6 shape): a full-width table sits above two ordinary prose
/// columns; the table's fifth column starts inside the left column and straddles
/// the true gutter. Before the fix, `aligned_hanging_label_left_edge` read that
/// numeric column as a stack of hanging clause numbers and snapped the split from
/// the true gutter into the table's own fourth-column gap; `detect_split_x` was
/// separately polluted by the table's own multi-column internal gaps. Fixing the
/// vote (`line_has_grid_row_gaps` in both `detect_split_x` and
/// `aligned_hanging_label_left_edge`) removes both failure paths at once: the table
/// rows never enter the vote, so the median comes only from the six real gutter
/// lines below, and the same exclusion removes the straddling column from the
/// snap's candidate pool. Every table row still straddles the (correct) split, so
/// each stays a single boundary line in its own top-to-bottom, left-to-right
/// order -- "table, then prose", matching the reporter's own expected output.
fn gh1742_full_width_table_above_two_column_prose() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..GH1742_P6_TABLE_ROWS {
        let y = 950.0 - row as f32 * 9.0;
        for (column, &(x, width)) in GH1742_P6_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("c{column}"), x, y, width, 6.5, 6.5));
        }
        spans.push(span_with_width(
            "269,533",
            GH1742_P6_STRADDLE_COLUMN_X,
            y,
            GH1742_P6_STRADDLE_COLUMN_WIDTH,
            6.5,
            6.5,
        ));
    }
    let prose_top = 950.0 - GH1742_P6_TABLE_ROWS as f32 * 9.0 - 20.0;
    for row in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
        let y = prose_top - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("left column body text for row {row}"),
            GH1742_LEFT_X,
            y,
            GH1742_LEFT_WIDTH,
            11.0,
            11.0,
        ));
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    spans
}

#[test]
fn detect_split_x_ignores_full_width_table_grid_row_votes_gh1742() {
    let spans = gh1742_full_width_table_above_two_column_prose();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected =
        detect_split_x(&spans, &lines, GH1742_PAGE_WIDTH).expect("six paired prose rows meet the quorum on their own");
    assert!(
        (detected - GH1742_TRUE_GUTTER_MID_X).abs() < 0.5,
        "the full-width table's grid rows must not pollute the vote; expected the \
             true gutter at {GH1742_TRUE_GUTTER_MID_X}, got {detected}"
    );

    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, GH1742_PAGE_WIDTH, detected);
    assert_eq!(
        snapped, detected,
        "the straddling numeric column must not be read as a hanging-label stack"
    );
}

#[test]
fn dense_two_column_page_with_full_width_table_above_reorders_table_then_prose_gh1742() {
    let mut spans = gh1742_full_width_table_above_two_column_prose();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a full-width table above a two-column prose body must still be reordered"
    );

    let mut expected = Vec::new();
    for _row in 0..GH1742_P6_TABLE_ROWS {
        expected.extend((0..GH1742_P6_TABLE_COLUMNS.len()).map(|column| format!("c{column}")));
        expected.push("269,533".to_string());
    }
    expected.extend((0..MIN_DENSE_COLUMN_SPLIT_LINES).map(|row| format!("left column body text for row {row}")));
    expected.extend((0..MIN_DENSE_COLUMN_SPLIT_LINES).map(|row| format!("right column body text for row {row}")));

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the table must stay in its own row order, followed by the reordered \
             left-then-right prose columns"
    );
}

const GH1742_P4_NORMAL_ROWS: usize = 10;
const GH1742_P4_COLLAPSED_ROWS: usize = 6;
// Three columns, wide last column -- only two internal gaps per row, below
// `MIN_GRID_ROW_GAP_COUNT`, so fix #1 alone does not remove these rows from the
// vote. Left column occupies the full page height; the right column is ordinary
// prose on its own (unrelated) leading, never sharing a baseline with the table.
// Positioned so the (wrong) per-row vote sits within `MAX_REDIRECT_DISTANCE_FRACTION`
// of the true gutter -- otherwise the pre-existing GH#1603 distance cap discards
// any candidate the widened search finds, independent of fix #3. ~keep
const GH1742_P4_TABLE_COLUMNS: [(f32, f32); 3] = [(38.0, 147.0), (200.0, 30.0), (245.0, 45.0)];
const GH1742_P4_TABLE_ROW_HEIGHT: f32 = 9.0;
// A deliberately offset leading (not a multiple of the table's or prose's own row
// height) so no table row ever lands on the same visual line as a prose row. ~keep
const GH1742_P4_TABLE_Y_OFFSET: f32 = 0.7;

/// GH#1742 (reproducer p4 shape): the entire left column, top to bottom, is a
/// 3-column table (wide last column, so only two internal gaps per row -- fix #1's
/// `MIN_GRID_ROW_GAP_COUNT` of four does not exclude these rows from the vote);
/// the right column is ordinary prose; a centred page number sits in the gutter.
///
/// Ten rows keep the plain 3-column shape and vote for their own internal gap
/// (deep inside the table); six rows collapse the second column into the third
/// (one wide cell starting right after the first), so they contribute no vote but
/// their wide cell occupies exactly the x-range the other ten rows vote for --
/// forcing that wrong median to both cut a span and cross
/// `MIN_DENSE_COLUMN_SPLIT_LINES` lines, which is what sends
/// `redirect_split_out_of_content` into the widened low-occupancy search rather
/// than leaving the (already-wrong) median untouched. `page_whitespace_corridors`
/// still finds nothing there (the page number closes the true gutter), and the
/// widened search's own candidate is refused by `both_sides_are_columns` unless
/// the left (table) side is allowed to be `Table`/`Mixed`/`Form` -- exactly the gap
/// fix #3 closes, mirroring what `reorder_band_columns` already accepts once a
/// split is actually handed to it.
fn gh1742_full_height_table_column_with_page_number() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for row in 0..GH1742_P4_NORMAL_ROWS {
        let y = 900.0 - row as f32 * GH1742_P4_TABLE_ROW_HEIGHT - GH1742_P4_TABLE_Y_OFFSET;
        for (column, &(x, width)) in GH1742_P4_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("t{column}"), x, y, width, 6.5, 6.5));
        }
    }
    for row in 0..GH1742_P4_COLLAPSED_ROWS {
        let y = 900.0 - (GH1742_P4_NORMAL_ROWS + row) as f32 * GH1742_P4_TABLE_ROW_HEIGHT - GH1742_P4_TABLE_Y_OFFSET;
        let (col0_x, col0_width) = GH1742_P4_TABLE_COLUMNS[0];
        let (col2_x, col2_width) = GH1742_P4_TABLE_COLUMNS[2];
        spans.push(span_with_width("t0", col0_x, y, col0_width, 6.5, 6.5));
        spans.push(span_with_width(
            "wide",
            col0_x + col0_width,
            y,
            col2_x + col2_width - (col0_x + col0_width),
            6.5,
            6.5,
        ));
    }
    for row in 0..(GH1742_P4_NORMAL_ROWS + GH1742_P4_COLLAPSED_ROWS) {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    let page_number_width = 4.5;
    let page_number_x = GH1742_TRUE_GUTTER_MID_X - page_number_width / 2.0;
    spans.push(span_with_width("6", page_number_x, 40.0, page_number_width, 8.0, 8.0));
    spans
}

#[test]
fn dense_two_column_page_with_full_height_table_column_reorders_table_then_prose_gh1742() {
    let mut spans = gh1742_full_height_table_column_with_page_number();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a full-height table column beside ordinary prose, with a page number in \
             the gutter, must still be reordered"
    );

    let mut expected = Vec::new();
    for _row in 0..GH1742_P4_NORMAL_ROWS {
        expected.extend((0..GH1742_P4_TABLE_COLUMNS.len()).map(|column| format!("t{column}")));
    }
    for _row in 0..GH1742_P4_COLLAPSED_ROWS {
        expected.push("t0".to_string());
        expected.push("wide".to_string());
    }
    expected.extend(
        (0..(GH1742_P4_NORMAL_ROWS + GH1742_P4_COLLAPSED_ROWS))
            .map(|row| format!("right column body text for row {row}")),
    );
    expected.push("6".to_string());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the table column must precede the prose column, with the page number \
             trailing as its own boundary line"
    );
}

const GH1742_P4B_INTRO_WIDTH: f32 = 200.0;

/// GH#1742 (reproducer p4, real mechanism, traced against `/1742.pdf` page 4 with a
/// temporary instrumented test -- 271 spans, 122 lines, `detect_split_x` = 186.392,
/// exactly one line crossing that split, 71 lines with an internal gap at it).
///
/// Unlike `gh1742_full_height_table_column_with_page_number` above, no span is
/// engineered to literally straddle the wrong split on more than one line: every
/// table row is a plain 3-column row (two internal gaps, below
/// `MIN_GRID_ROW_GAP_COUNT`, so fix #1 does not touch the vote), each row's own
/// gap is real whitespace, and the only span in the whole page that crosses
/// `detect_split_x`'s median is a single wide introductory line above the table
/// (the reporter's own carrier has exactly this shape: a paragraph before "Table
/// 2"). Before this fix, `redirect_split_out_of_content`'s `cuts_a_span` gate was
/// satisfied by that one intro line, but its own `lines_crossing` count then never
/// rose above 1 -- the ten table rows evidence the split is inside a column only
/// through their own internal gaps, never through a span crossing -- so the
/// widened corridor search never ran and the split stayed inside the table.
fn gh1742_full_height_table_column_no_crossing_spans() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    let (col0_x, _) = GH1742_P4_TABLE_COLUMNS[0];
    spans.push(span_with_width(
        "an introductory paragraph precedes the table on its own line",
        col0_x,
        910.0,
        GH1742_P4B_INTRO_WIDTH,
        8.0,
        8.0,
    ));
    for row in 0..GH1742_P4_NORMAL_ROWS {
        let y = 900.0 - row as f32 * GH1742_P4_TABLE_ROW_HEIGHT - GH1742_P4_TABLE_Y_OFFSET;
        for (column, &(x, width)) in GH1742_P4_TABLE_COLUMNS.iter().enumerate() {
            spans.push(span_with_width(&format!("t{column}"), x, y, width, 6.5, 6.5));
        }
    }
    for row in 0..GH1742_P4_NORMAL_ROWS {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            &format!("right column body text for row {row}"),
            GH1742_RIGHT_X,
            y,
            GH1742_RIGHT_WIDTH,
            11.0,
            11.0,
        ));
    }
    let page_number_width = 4.5;
    let page_number_x = GH1742_TRUE_GUTTER_MID_X - page_number_width / 2.0;
    spans.push(span_with_width("6", page_number_x, 40.0, page_number_width, 8.0, 8.0));
    spans
}

/// GH#1742 (reproducer p4, real mechanism): with no span crossing the wrong split
/// on more than one line, `redirect_split_out_of_content` must still be reached
/// through `lines_with_internal_gap_at`'s table-row evidence, and the page must
/// still reorder table-then-prose rather than emit top-to-bottom.
#[test]
fn dense_two_column_page_with_table_column_and_no_crossing_spans_reorders_table_then_prose_gh1742() {
    let spans = gh1742_full_height_table_column_no_crossing_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);

    let detected = detect_split_x(&spans, &lines, GH1742_PAGE_WIDTH).expect("table rows vote for a split");
    let snapped = snap_split_left_of_hanging_labels(&spans, &lines, GH1742_PAGE_WIDTH, detected);
    let furniture_width = GH1742_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    assert_eq!(
        lines_crossing(&spans, &lines, furniture_width, snapped),
        1,
        "only the intro line may cross the wrong split, or this fixture no longer \
             exercises the no-span-crossing mechanism"
    );

    let mut spans = spans;
    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_PAGE_WIDTH),
        "a table column beside ordinary prose, with the wrong split crossed by only \
             one line, must still be reordered"
    );

    let mut expected = vec!["an introductory paragraph precedes the table on its own line".to_string()];
    for _row in 0..GH1742_P4_NORMAL_ROWS {
        expected.extend((0..GH1742_P4_TABLE_COLUMNS.len()).map(|column| format!("t{column}")));
    }
    expected.extend((0..GH1742_P4_NORMAL_ROWS).map(|row| format!("right column body text for row {row}")));
    expected.push("6".to_string());

    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        expected.iter().map(String::as_str).collect::<Vec<_>>(),
        "the intro line and table column must precede the prose column, with the \
             page number trailing as its own boundary line"
    );
}

const GH1742_P1_PAGE_WIDTH: f32 = 595.28;

/// GH#1742 real reproducer, page 1, transcribed verbatim (one span per
/// `PdfDocument::extract_spans` entry, `x`/`y`/`width`/`height` unmodified) from
/// `/1742.pdf` -- not committed; see the issue's own geometry table. A five-column
/// table (`Pars`/`Ex anno`/`Valor` plus a narrow fifth column at `x=262`, right
/// edges up to `286.90`, matching the issue's `ignotum` stack) fills the lower half
/// of the left column; a centred page number (`"1"`, `x=295.42..299.87`) sits in
/// the gutter. Before fix #2, `corridor_is_hanging_label_indent` reads the fifth
/// column's narrow, left-aligned cells as a hanging-label stack (nothing
/// distinguishes them from a real clause number) and the widened corridor search
/// refuses the true gutter, leaving `detect_split_x`'s polluted median (inside the
/// table) as the final split.
fn gh1742_p1_real_reproducer_spans() -> Vec<TextSpan> {
    #[rustfmt::skip]
        let spans = vec![
            span_with_width("2.1. Lorem ipsum dolor sit amet", 38.00, 770.00, 133.05, 9.50, 9.50),
            span_with_width("incididunt ut labore et dolore magna aliqua enim ad minim veniam", 38.00, 759.55, 247.55, 8.50, 8.50),
            span_with_width("ut labore et dolore magna aliqua enim ad minim veniam quis", 38.00, 749.10, 227.23, 8.50, 8.50),
            span_with_width("labore et dolore magna aliqua enim ad minim veniam quis nostrud", 38.00, 738.65, 248.49, 8.50, 8.50),
            span_with_width("et dolore magna aliqua enim ad minim veniam quis nostrud", 38.00, 728.20, 222.50, 8.50, 8.50),
            span_with_width("dolore magna aliqua enim ad minim veniam quis nostrud", 38.00, 717.75, 213.05, 8.50, 8.50),
            span_with_width("magna aliqua enim ad minim veniam quis nostrud exercitation", 38.00, 707.30, 232.89, 8.50, 8.50),
            span_with_width("aliqua enim ad minim veniam quis nostrud exercitation ullamco", 38.00, 696.85, 236.19, 8.50, 8.50),
            span_with_width("enim ad minim veniam quis nostrud exercitation ullamco laboris", 38.00, 686.40, 238.54, 8.50, 8.50),
            span_with_width("ut labore et dolore magna aliqua enim ad minim veniam quis", 307.00, 686.40, 227.23, 8.50, 8.50),
            span_with_width("labore et dolore magna aliqua enim ad minim veniam quis nostrud", 307.00, 675.95, 248.49, 8.50, 8.50),
            span_with_width("2.2. Consectetur adipiscing elit", 38.00, 665.50, 129.36, 9.50, 9.50),
            span_with_width("velit esse cillum fugiat nulla pariatur excepteur sint occaecat", 38.00, 655.05, 225.81, 8.50, 8.50),
            span_with_width("esse cillum fugiat nulla pariatur excepteur sint occaecat cupidatat", 38.00, 644.60, 245.19, 8.50, 8.50),
            span_with_width("cillum fugiat nulla pariatur excepteur sint occaecat cupidatat non", 38.00, 634.15, 241.42, 8.50, 8.50),
            span_with_width("fugiat nulla pariatur excepteur sint occaecat cupidatat non proident", 38.00, 623.70, 250.41, 8.50, 8.50),
            span_with_width("nulla pariatur excepteur sint occaecat cupidatat non proident sunt", 38.00, 613.25, 245.68, 8.50, 8.50),
            span_with_width("pariatur excepteur sint occaecat cupidatat non proident sunt culpa", 38.00, 602.80, 248.05, 8.50, 8.50),
            span_with_width("minim veniam quis nostrud exercitation ullamco laboris nisi aliquip", 307.00, 602.80, 247.99, 8.50, 8.50),
            span_with_width("veniam quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 307.00, 592.35, 246.12, 8.50, 8.50),
            span_with_width("Table 1", 38.00, 581.90, 23.34, 7.00, 7.00),
            span_with_width("Lorem ipsum dolor sit amet in consectetur adipiscing elit.", 38.00, 573.85, 175.84, 7.00, 7.00),
            span_with_width("Pars", 92.00, 563.80, 14.39, 7.00, 7.00),
            span_with_width("Ex anno", 140.00, 563.80, 25.68, 7.00, 7.00),
            span_with_width("Valor", 185.00, 563.80, 16.34, 7.00, 7.00),
            span_with_width("Dolor", 44.00, 555.75, 16.72, 7.00, 7.00),
            span_with_width("91%", 92.00, 555.75, 14.01, 7.00, 7.00),
            span_with_width("Anno 1983", 140.00, 555.75, 33.86, 7.00, 7.00),
            span_with_width("Praedictum", 185.00, 555.75, 35.40, 7.00, 7.00),
            span_with_width("Sit amet", 44.00, 547.70, 25.68, 7.00, 7.00),
            span_with_width("80.5%", 92.00, 547.70, 19.85, 7.00, 7.00),
            span_with_width("Anno 2023", 140.00, 547.70, 33.86, 7.00, 7.00),
            span_with_width("Exclusio", 185.00, 547.70, 26.06, 7.00, 7.00),
            span_with_width("Lorem", 44.00, 539.65, 19.84, 7.00, 7.00),
            span_with_width("40-70%", 92.00, 539.65, 24.12, 7.00, 7.00),
            span_with_width("Anno 2016", 140.00, 539.65, 33.86, 7.00, 7.00),
            span_with_width("Conflictus", 185.00, 539.65, 30.73, 7.00, 7.00),
            span_with_width("Ipsum", 44.00, 531.60, 19.06, 7.00, 7.00),
            span_with_width("10-20%", 92.00, 531.60, 24.12, 7.00, 7.00),
            span_with_width("Nulla", 140.00, 531.60, 15.95, 7.00, 7.00),
            span_with_width("Nullum", 185.00, 531.60, 21.78, 7.00, 7.00),
            span_with_width("Magna", 44.00, 523.55, 21.40, 7.00, 7.00),
            span_with_width("10-15%", 92.00, 523.55, 24.12, 7.00, 7.00),
            span_with_width("Anno 2001", 140.00, 523.55, 33.86, 7.00, 7.00),
            span_with_width("Peior", 185.00, 523.55, 16.34, 7.00, 7.00),
            span_with_width("Aliqua", 44.00, 515.50, 19.45, 7.00, 7.00),
            span_with_width("50-79%", 92.00, 515.50, 24.12, 7.00, 7.00),
            span_with_width("Anno 2019", 140.00, 515.50, 33.86, 7.00, 7.00),
            span_with_width("Melior", 185.00, 515.50, 19.05, 7.00, 7.00),
            span_with_width("Veniam", 44.00, 507.45, 23.73, 7.00, 7.00),
            span_with_width("5-55%", 92.00, 507.45, 20.23, 7.00, 7.00),
            span_with_width("Anno 1983", 140.00, 507.45, 33.86, 7.00, 7.00),
            span_with_width("Praedictum", 185.00, 507.45, 35.40, 7.00, 7.00),
            span_with_width("Nostrud", 44.00, 499.40, 24.51, 7.00, 7.00),
            span_with_width("62%", 92.00, 499.40, 14.01, 7.00, 7.00),
            span_with_width("Anno 2023", 140.00, 499.40, 33.86, 7.00, 7.00),
            span_with_width("Exclusio", 185.00, 499.40, 26.06, 7.00, 7.00),
            span_with_width("Ullamco", 44.00, 491.35, 25.28, 7.00, 7.00),
            span_with_width("33%", 92.00, 491.35, 14.01, 7.00, 7.00),
            span_with_width("Anno 2016", 140.00, 491.35, 33.86, 7.00, 7.00),
            span_with_width("Conflictus", 185.00, 491.35, 30.73, 7.00, 7.00),
            span_with_width("Laboris", 44.00, 483.30, 22.95, 7.00, 7.00),
            span_with_width("17%", 92.00, 483.30, 14.01, 7.00, 7.00),
            span_with_width("Nulla", 140.00, 483.30, 15.95, 7.00, 7.00),
            span_with_width("Nullum", 185.00, 483.30, 21.78, 7.00, 7.00),
            span_with_width("Nisi", 44.00, 475.25, 11.66, 7.00, 7.00),
            span_with_width("91%", 92.00, 475.25, 14.01, 7.00, 7.00),
            span_with_width("Anno 2001", 140.00, 475.25, 33.86, 7.00, 7.00),
            span_with_width("Peior", 185.00, 475.25, 16.34, 7.00, 7.00),
            span_with_width("Aliquip", 44.00, 467.20, 21.01, 7.00, 7.00),
            span_with_width("80.5%", 92.00, 467.20, 19.85, 7.00, 7.00),
            span_with_width("Anno 2019", 140.00, 467.20, 33.86, 7.00, 7.00),
            span_with_width("Melior", 185.00, 467.20, 19.05, 7.00, 7.00),
            span_with_width("Commodo", 44.00, 459.15, 32.28, 7.00, 7.00),
            span_with_width("40-70%", 92.00, 459.15, 24.12, 7.00, 7.00),
            span_with_width("Anno 1983", 140.00, 459.15, 33.86, 7.00, 7.00),
            span_with_width("Praedictum", 185.00, 459.15, 35.40, 7.00, 7.00),
            span_with_width("Duis", 44.00, 451.10, 14.00, 7.00, 7.00),
            span_with_width("10-20%", 92.00, 451.10, 24.12, 7.00, 7.00),
            span_with_width("Anno 2023", 140.00, 451.10, 33.86, 7.00, 7.00),
            span_with_width("Exclusio", 185.00, 451.10, 26.06, 7.00, 7.00),
            span_with_width("Aute", 44.00, 443.05, 14.40, 7.00, 7.00),
            span_with_width("10-15%", 92.00, 443.05, 24.12, 7.00, 7.00),
            span_with_width("Anno 2016", 140.00, 443.05, 33.86, 7.00, 7.00),
            span_with_width("Conflictus", 185.00, 443.05, 30.73, 7.00, 7.00),
            span_with_width("Irure", 44.00, 435.00, 14.39, 7.00, 7.00),
            span_with_width("50-79%", 92.00, 435.00, 24.12, 7.00, 7.00),
            span_with_width("Nulla", 140.00, 435.00, 15.95, 7.00, 7.00),
            span_with_width("Nullum", 185.00, 435.00, 21.78, 7.00, 7.00),
            span_with_width("Velit", 44.00, 426.95, 13.62, 7.00, 7.00),
            span_with_width("5-55%", 92.00, 426.95, 20.23, 7.00, 7.00),
            span_with_width("Anno 2001", 140.00, 426.95, 33.86, 7.00, 7.00),
            span_with_width("Peior", 185.00, 426.95, 16.34, 7.00, 7.00),
            span_with_width("Esse", 44.00, 418.90, 15.56, 7.00, 7.00),
            span_with_width("62%", 92.00, 418.90, 14.01, 7.00, 7.00),
            span_with_width("Anno 2019", 140.00, 418.90, 33.86, 7.00, 7.00),
            span_with_width("Melior", 185.00, 418.90, 19.05, 7.00, 7.00),
            span_with_width("Cillum", 44.00, 410.85, 19.44, 7.00, 7.00),
            span_with_width("33%", 92.00, 410.85, 14.01, 7.00, 7.00),
            span_with_width("Anno 1983", 140.00, 410.85, 33.86, 7.00, 7.00),
            span_with_width("Praedictum", 185.00, 410.85, 35.40, 7.00, 7.00),
            span_with_width("Fugiat", 44.00, 402.80, 19.45, 7.00, 7.00),
            span_with_width("17%", 92.00, 402.80, 14.01, 7.00, 7.00),
            span_with_width("Anno 2023", 140.00, 402.80, 33.86, 7.00, 7.00),
            span_with_width("Exclusio", 185.00, 402.80, 26.06, 7.00, 7.00),
            span_with_width("Nulla", 44.00, 394.75, 15.95, 7.00, 7.00),
            span_with_width("91%", 92.00, 394.75, 14.01, 7.00, 7.00),
            span_with_width("Anno 2016", 140.00, 394.75, 33.86, 7.00, 7.00),
            span_with_width("Conflictus", 185.00, 394.75, 30.73, 7.00, 7.00),
            span_with_width("Sint", 44.00, 386.70, 12.06, 7.00, 7.00),
            span_with_width("80.5%", 92.00, 386.70, 19.85, 7.00, 7.00),
            span_with_width("Nulla", 140.00, 386.70, 15.95, 7.00, 7.00),
            span_with_width("Nullum", 185.00, 386.70, 21.78, 7.00, 7.00),
            span_with_width("Culpa", 44.00, 378.65, 18.28, 7.00, 7.00),
            span_with_width("40-70%", 92.00, 378.65, 24.12, 7.00, 7.00),
            span_with_width("Anno 2001", 140.00, 378.65, 33.86, 7.00, 7.00),
            span_with_width("Peior", 185.00, 378.65, 16.34, 7.00, 7.00),
            span_with_width("Officia", 44.00, 370.60, 19.84, 7.00, 7.00),
            span_with_width("10-20%", 92.00, 370.60, 24.12, 7.00, 7.00),
            span_with_width("Anno 2019", 140.00, 370.60, 33.86, 7.00, 7.00),
            span_with_width("Melior", 185.00, 370.60, 19.05, 7.00, 7.00),
            span_with_width("Mollit", 44.00, 362.55, 16.33, 7.00, 7.00),
            span_with_width("10-15%", 92.00, 362.55, 24.12, 7.00, 7.00),
            span_with_width("Anno 1983", 140.00, 362.55, 33.86, 7.00, 7.00),
            span_with_width("Praedictum", 185.00, 362.55, 35.40, 7.00, 7.00),
            span_with_width("Anim", 44.00, 354.50, 15.95, 7.00, 7.00),
            span_with_width("50-79%", 92.00, 354.50, 24.12, 7.00, 7.00),
            span_with_width("Anno 2023", 140.00, 354.50, 33.86, 7.00, 7.00),
            span_with_width("Exclusio", 185.00, 354.50, 26.06, 7.00, 7.00),
            span_with_width("2.3. Sed do eiusmod tempor", 307.00, 770.00, 119.34, 9.50, 9.50),
            span_with_width("adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore", 307.00, 759.55, 251.34, 8.50, 8.50),
            span_with_width("elit sed do eiusmod tempor incididunt ut labore et dolore magna", 307.00, 749.10, 239.53, 8.50, 8.50),
            span_with_width("sed do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 738.65, 251.34, 8.50, 8.50),
            span_with_width("do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 728.20, 235.28, 8.50, 8.50),
            span_with_width("eiusmod tempor incididunt ut labore et dolore magna aliqua enim", 307.00, 717.75, 244.25, 8.50, 8.50),
            span_with_width("tempor incididunt ut labore et dolore magna aliqua enim ad minim", 307.00, 707.30, 246.60, 8.50, 8.50),
            span_with_width("incididunt ut labore et dolore magna aliqua enim ad minim veniam", 307.00, 696.85, 247.55, 8.50, 8.50),
            span_with_width("et dolore magna aliqua enim ad minim veniam quis nostrud", 307.00, 665.50, 222.50, 8.50, 8.50),
            span_with_width("dolore magna aliqua enim ad minim veniam quis nostrud", 307.00, 655.05, 213.05, 8.50, 8.50),
            span_with_width("magna aliqua enim ad minim veniam quis nostrud exercitation", 307.00, 644.60, 232.89, 8.50, 8.50),
            span_with_width("aliqua enim ad minim veniam quis nostrud exercitation ullamco", 307.00, 634.15, 236.19, 8.50, 8.50),
            span_with_width("enim ad minim veniam quis nostrud exercitation ullamco laboris", 307.00, 623.70, 238.54, 8.50, 8.50),
            span_with_width("ad minim veniam quis nostrud exercitation ullamco laboris nisi", 307.00, 613.25, 232.87, 8.50, 8.50),
            span_with_width("quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 307.00, 581.90, 216.36, 8.50, 8.50),
            span_with_width("nostrud exercitation ullamco laboris nisi aliquip ex ea commodo", 307.00, 571.45, 238.08, 8.50, 8.50),
            span_with_width("Cura", 262.00, 563.80, 15.17, 7.00, 7.00),
            span_with_width("exercitation ullamco laboris nisi aliquip ex ea commodo consequat", 307.00, 561.00, 248.96, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 555.75, 24.90, 7.00, 7.00),
            span_with_width("ullamco laboris nisi aliquip ex ea commodo consequat duis aute", 307.00, 550.55, 239.99, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 547.70, 24.90, 7.00, 7.00),
            span_with_width("nullum", 262.00, 539.65, 20.62, 7.00, 7.00),
            span_with_width("laboris nisi aliquip ex ea commodo consequat duis aute irure in", 307.00, 540.10, 236.68, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 531.60, 24.90, 7.00, 7.00),
            span_with_width("nisi aliquip ex ea commodo consequat duis aute irure in", 307.00, 529.65, 209.29, 8.50, 8.50),
            span_with_width("peius", 262.00, 523.55, 16.73, 7.00, 7.00),
            span_with_width("aliquip ex ea commodo consequat duis aute irure in reprehenderit", 307.00, 519.20, 247.09, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 515.50, 24.90, 7.00, 7.00),
            span_with_width("ex ea commodo consequat duis aute irure in reprehenderit", 307.00, 508.75, 220.16, 8.50, 8.50),
            span_with_width("melius", 262.00, 507.45, 20.22, 7.00, 7.00),
            span_with_width("ignotum", 262.00, 499.40, 24.90, 7.00, 7.00),
            span_with_width("ea commodo consequat duis aute irure in reprehenderit voluptate", 307.00, 498.30, 245.68, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 491.35, 24.90, 7.00, 7.00),
            span_with_width("nullum", 262.00, 483.30, 20.62, 7.00, 7.00),
            span_with_width("2.4. Ut labore et dolore magna", 307.00, 477.40, 128.32, 9.50, 9.50),
            span_with_width("ignotum", 262.00, 475.25, 24.90, 7.00, 7.00),
            span_with_width("peius", 262.00, 467.20, 16.73, 7.00, 7.00),
            span_with_width("excepteur sint occaecat cupidatat non proident sunt culpa qui", 307.00, 466.95, 230.57, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 459.15, 24.90, 7.00, 7.00),
            span_with_width("sint occaecat cupidatat non proident sunt culpa qui officia deserunt", 307.00, 456.50, 250.89, 8.50, 8.50),
            span_with_width("melius", 262.00, 451.10, 20.22, 7.00, 7.00),
            span_with_width("occaecat cupidatat non proident sunt culpa qui officia deserunt", 307.00, 446.05, 235.30, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 443.05, 24.90, 7.00, 7.00),
            span_with_width("ignotum", 262.00, 435.00, 24.90, 7.00, 7.00),
            span_with_width("cupidatat non proident sunt culpa qui officia deserunt mollit anim id", 307.00, 435.60, 250.87, 8.50, 8.50),
            span_with_width("nullum", 262.00, 426.95, 20.62, 7.00, 7.00),
            span_with_width("non proident sunt culpa qui officia deserunt mollit anim id est", 307.00, 425.15, 227.72, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 418.90, 24.90, 7.00, 7.00),
            span_with_width("proident sunt culpa qui officia deserunt mollit anim id est laborum", 307.00, 414.70, 244.24, 8.50, 8.50),
            span_with_width("peius", 262.00, 410.85, 16.73, 7.00, 7.00),
            span_with_width("sunt culpa qui officia deserunt mollit anim id est laborum lorem", 307.00, 404.25, 234.78, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 402.80, 24.90, 7.00, 7.00),
            span_with_width("melius", 262.00, 394.75, 20.22, 7.00, 7.00),
            span_with_width("culpa qui officia deserunt mollit anim id est laborum lorem ipsum", 307.00, 393.80, 241.38, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 386.70, 24.90, 7.00, 7.00),
            span_with_width("qui officia deserunt mollit anim id est laborum lorem ipsum dolor sit", 307.00, 383.35, 250.83, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 378.65, 24.90, 7.00, 7.00),
            span_with_width("nullum", 262.00, 370.60, 20.62, 7.00, 7.00),
            span_with_width("officia deserunt mollit anim id est laborum lorem ipsum dolor sit", 307.00, 372.90, 237.12, 8.50, 8.50),
            span_with_width("ignotum", 262.00, 362.55, 24.90, 7.00, 7.00),
            span_with_width("deserunt mollit anim id est laborum lorem ipsum dolor sit amet", 307.00, 362.45, 233.82, 8.50, 8.50),
            span_with_width("peius", 262.00, 354.50, 16.73, 7.00, 7.00),
            span_with_width("mollit anim id est laborum lorem ipsum dolor sit amet consectetur", 307.00, 352.00, 244.68, 8.50, 8.50),
            span_with_width("anim id est laborum lorem ipsum dolor sit amet consectetur", 307.00, 341.55, 222.49, 8.50, 8.50),
            span_with_width("id est laborum lorem ipsum dolor sit amet consectetur adipiscing", 307.00, 331.10, 241.86, 8.50, 8.50),
            span_with_width("est laborum lorem ipsum dolor sit amet consectetur adipiscing elit", 307.00, 320.65, 246.11, 8.50, 8.50),
            span_with_width("laborum lorem ipsum dolor sit amet consectetur adipiscing elit sed", 307.00, 310.20, 248.47, 8.50, 8.50),
            span_with_width("lorem ipsum dolor sit amet consectetur adipiscing elit sed do", 307.00, 299.75, 227.22, 8.50, 8.50),
            span_with_width("ipsum dolor sit amet consectetur adipiscing elit sed do eiusmod", 307.00, 289.30, 238.09, 8.50, 8.50),
            span_with_width("dolor sit amet consectetur adipiscing elit sed do eiusmod tempor", 307.00, 278.85, 241.88, 8.50, 8.50),
            span_with_width("sit amet consectetur adipiscing elit sed do eiusmod tempor", 307.00, 268.40, 220.62, 8.50, 8.50),
            span_with_width("amet consectetur adipiscing elit sed do eiusmod tempor incididunt", 307.00, 257.95, 248.02, 8.50, 8.50),
            span_with_width("consectetur adipiscing elit sed do eiusmod tempor incididunt ut", 307.00, 247.50, 236.21, 8.50, 8.50),
            span_with_width("adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore", 307.00, 237.05, 251.34, 8.50, 8.50),
            span_with_width("elit sed do eiusmod tempor incididunt ut labore et dolore magna", 307.00, 226.60, 239.53, 8.50, 8.50),
            span_with_width("sed do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 216.15, 251.34, 8.50, 8.50),
            span_with_width("do eiusmod tempor incididunt ut labore et dolore magna aliqua", 307.00, 205.70, 235.28, 8.50, 8.50),
            span_with_width("eiusmod tempor incididunt ut labore et dolore magna aliqua enim", 307.00, 195.25, 244.25, 8.50, 8.50),
            span_with_width("tempor incididunt ut labore et dolore magna aliqua enim ad minim", 307.00, 184.80, 246.60, 8.50, 8.50),
            span_with_width("incididunt ut labore et dolore magna aliqua enim ad minim veniam", 307.00, 174.35, 247.55, 8.50, 8.50),
            span_with_width("1", 295.42, 30.00, 4.45, 8.00, 8.00),
        ];
    spans
}

/// GH#1742: the fifth table column's narrow cells (`x=262`, right edge `286.90`)
/// must not be read as a hanging-label stack -- nothing follows any of them on
/// their own line past the corridor, unlike a real clause number.
#[test]
fn corridor_is_hanging_label_indent_rejects_a_table_edge_column_gh1742() {
    let spans = gh1742_p1_real_reproducer_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    let page_width = GH1742_P1_PAGE_WIDTH;
    let max_label_width = page_width * MAX_DENSE_COLUMN_SPLIT_SNAP_SPAN_FRACTION;
    // The corridor the widened search actually finds on this page: the true
    // gutter, narrowed by the centred page number to a single crossing line. ~keep
    let corridor = (286.899, 307.0);

    assert!(
        !corridor_is_hanging_label_indent(&spans, &lines, max_label_width, corridor),
        "a table's edge column must not disqualify the page's real gutter as a \
             hanging-label indent"
    );
}

/// GH#1742 end to end (reproducer page 1, verbatim geometry): the page must
/// reorder column-major -- the whole left column (prose, then the five-column
/// table) followed by the whole right column, with the centred page number left
/// as its own trailing boundary line. Before fix #2,
/// `reorder_dense_two_column_page` leaves the median inside the table (`~240`),
/// every straddling prose line becomes a single-line boundary band, and the page
/// comes out with both columns interleaved -- the reported `2.1 … 2.3` weld.
#[test]
fn dense_two_column_page_reorders_by_column_on_real_reproducer_page_one_gh1742() {
    let mut spans = gh1742_p1_real_reproducer_spans();
    let original_order: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1742_P1_PAGE_WIDTH),
        "a two-column page with a five-column table in the lower half of one \
             column and a page number in the gutter must still be reordered"
    );

    let reordered: Vec<String> = spans.iter().map(|span| span.text.clone()).collect();
    assert_ne!(
        reordered, original_order,
        "the page must not be left in its original interleaved order"
    );

    // The left column's first heading must now be immediately followed by the
    // left column's own next paragraph, not by the right column's `2.3` heading
    // (the reported weld) or by any table cell.
    let heading_index = reordered
        .iter()
        .position(|text| text == "2.1. Lorem ipsum dolor sit amet")
        .expect("left column's first heading must survive the reorder");
    assert_eq!(
        reordered[heading_index + 1],
        "incididunt ut labore et dolore magna aliqua enim ad minim veniam",
        "the left column's heading must be followed by its own paragraph, not by \
             the right column's heading or a table cell"
    );

    // The whole left column (ending in the table's last row) must precede the
    // whole right column (starting with its own heading `2.3.`).
    let last_table_cell_index = reordered
        .iter()
        .position(|text| text == "Anim")
        .expect("the table's last row must survive the reorder");
    let right_heading_index = reordered
        .iter()
        .position(|text| text == "2.3. Sed do eiusmod tempor")
        .expect("the right column's heading must survive the reorder");
    assert!(
        last_table_cell_index < right_heading_index,
        "the left column, table included, must be emitted before the right column"
    );
}

const GH1756_PAGE_WIDTH: f32 = 595.3;
/// The reporter's own whitespace corridor between the two columns: the left
/// column's right edge and the right column's left edge, midpoint 298.8.
const GH1756_GUTTER_CORRIDOR: (f32, f32) = (291.0, 306.6);
/// The column grid the carrier's full table rows establish (issue #1756's own
/// measurement: 312.6 / 397.2 / 441.0 / 488.4 / 534.7), as `(left, width)`. Every
/// consecutive pair leaves a gap wider than `min_gutter` (11.9pt at this page
/// width), so a full row opens four internal gaps and `line_has_grid_row_gaps`
/// already excludes it from the vote on both builds.
const GH1756_GRID_ROW: [(f32, f32); 5] = [
    (312.6, 30.0),
    (397.2, 20.0),
    (441.0, 20.0),
    (488.4, 21.1),
    (534.7, 22.0),
];
/// One full row above the wrapped column header, then 26 below it -- the 27 grid
/// rows the issue counts, covering y 325.0..700.3, the extent all six sparse lines
/// fall inside.
const GH1756_TOP_GRID_ROW_Y: f32 = 700.3;
const GH1756_FIRST_BODY_GRID_ROW_Y: f32 = 675.0;
const GH1756_BODY_GRID_ROW_COUNT: usize = 26;
const GH1756_GRID_ROW_LEADING: f32 = 14.0;

/// The six sparse table lines of the reporter's page 1, as `(y, cells)` with each
/// cell `(left, width)`. Each reproduces the three facts the issue measures for
/// that line -- its internal gap count (one to three, always under
/// `MIN_GRID_ROW_GAP_COUNT`, so it keeps its vote), the midpoint of its widest gap,
/// and how many of its spans sit on the grid above -- rather than the carrier's
/// literal text:
///
/// | y | issue: gaps / midpoint / aligned | fixture: gaps / midpoint / aligned |
/// |---|---|---|
/// | 691.7 | 1 / 482.1 / 2 of 2 | 1 / 482.1 / 2 of 2 |
/// | 683.1 | 1 / 471.7 / 2 of 4 | 1 / 471.7 / 2 of 2 |
/// | 652.9 | 1 / 449.1 / 2 of 2 | 1 / 449.1 / 2 of 2 |
/// | 627.2 | 3 / 522.1 / 5 of 7 | 3 / 522.1 / 5 of 7 |
/// | 601.5 | 3 / 465.7 / 5 of 5 | 3 / 464.7 / 5 of 5 |
/// | 327.3 | 2 / 449.1 / 2 of 3 | 2 / 449.1 / 2 of 3 |
///
/// The y-601.5 midpoint is 464.7 rather than the issue's 465.7: that line's widest
/// gap runs between two zero-width empty-cell markers, which can only sit on the
/// grid's own column edges, so the midpoint is pinned to (441.0 + 488.4) / 2. The
/// 1.0pt difference does not move the median, which is the 449.1 six places in.
const GH1756_SPARSE_TABLE_LINES: [(f32, &[(f32, f32)]); 6] = [
    (691.7, &[(441.0, 34.8), (488.4, 34.0)]),
    (683.1, &[(441.0, 14.0), (488.4, 22.0)]),
    (652.9, &[(397.2, 12.6), (488.4, 20.0)]),
    (
        627.2,
        &[
            (312.6, 20.0),
            (334.0, 6.0),
            (341.0, 45.0),
            (397.2, 25.0),
            (441.0, 28.0),
            (488.4, 21.1),
            (534.7, 22.0),
        ],
    ),
    (
        601.5,
        &[(312.6, 77.4), (397.2, 0.0), (441.0, 0.0), (488.4, 0.0), (534.7, 22.0)],
    ),
    (327.3, &[(320.0, 30.0), (397.2, 12.6), (488.4, 20.0)]),
];
/// The reporter's page 3 removes the four sparse lines whose widest gap lies
/// furthest right (y 691.7, 683.1, 627.2, 601.5), leaving these two.
const GH1756_P3_SPARSE_TABLE_LINES: [usize; 2] = [2, 5];

/// The five ordinary prose lines that keep their vote on every build, contributing
/// the issue's measured midpoints 255.0, 276.0, 298.8, 304.8 and 365.0 in that
/// order. The first two sit inside the table's y extent and off its column grid, so
/// they are the fixture's own control that the grid exclusion discriminates by
/// alignment and not merely by y.
const GH1756_PROSE_VOTE_LINES: [(f32, &[(f32, f32)]); 5] = [
    (668.0, &[(37.6, 211.4), (261.0, 30.0)]),
    (640.0, &[(37.6, 232.4), (282.0, 9.0)]),
    (760.0, &[(37.6, 253.4), (306.6, 235.0)]),
    (746.0, &[(37.6, 253.4), (318.6, 223.0)]),
    (720.0, &[(306.6, 46.4), (377.0, 60.0)]),
];

/// The band below the table that makes the wrong split *act*: the issue's own
/// reordering band (its y 418.7..472.9, left 33 inked `Prose` spans, right 6
/// `Mixed`, row pairing 0.23). Interleaved left-only prose lines and right-only
/// cells, neither of which straddles the bad split at 449.1, so the whole run stays
/// one content band with six inked spans a side and no row pairing across it --
/// `reorder_band_columns` accepts it, `reorder_dense_two_column_page` returns
/// `true`, and the page is emitted in y order. None of these lines has an internal
/// gap of its own, so the band adds no vote on either build.
const GH1756_REORDERING_BAND_TOP_Y: f32 = 297.0;
const GH1756_REORDERING_BAND_LEADING: f32 = 7.0;
const GH1756_REORDERING_BAND_LINES: usize = 2 * MIN_DENSE_COLUMN_SPANS_PER_SIDE;
const GH1756_BAND_PROSE_TEXT: &str = "left column body text continuing past the table";
const GH1756_BAND_PROSE_X: f32 = 37.6;
const GH1756_BAND_PROSE_WIDTH: f32 = 200.0;
const GH1756_BAND_CELL_X: f32 = 488.4;
const GH1756_BAND_CELL_WIDTH: f32 = 60.0;

fn gh1756_push_line(spans: &mut Vec<TextSpan>, y: f32, cells: &[(f32, f32)]) {
    for &(x, width) in cells {
        // The carrier marks an empty table cell with a zero-width U+200B, which
        // `trim()` does not remove -- so it counts as ink and holds its column's
        // position, which is why the y-601.5 group row aligns 5 of 5. ~keep
        let text = if width == 0.0 { "\u{200b}" } else { "cell" };
        spans.push(span_with_width(text, x, y, width, 7.0, 7.0));
    }
}

fn gh1756_push_grid_rows(spans: &mut Vec<TextSpan>) {
    gh1756_push_line(spans, GH1756_TOP_GRID_ROW_Y, &GH1756_GRID_ROW);
    for row in 0..GH1756_BODY_GRID_ROW_COUNT {
        let y = GH1756_FIRST_BODY_GRID_ROW_Y - row as f32 * GH1756_GRID_ROW_LEADING;
        gh1756_push_line(spans, y, &GH1756_GRID_ROW);
    }
}

fn gh1756_push_reordering_band(spans: &mut Vec<TextSpan>) {
    for line in 0..GH1756_REORDERING_BAND_LINES {
        let y = GH1756_REORDERING_BAND_TOP_Y - line as f32 * GH1756_REORDERING_BAND_LEADING;
        if line.is_multiple_of(2) {
            spans.push(span_with_width(
                GH1756_BAND_PROSE_TEXT,
                GH1756_BAND_PROSE_X,
                y,
                GH1756_BAND_PROSE_WIDTH,
                8.5,
                8.5,
            ));
        } else {
            spans.push(span_with_width(
                "cell",
                GH1756_BAND_CELL_X,
                y,
                GH1756_BAND_CELL_WIDTH,
                7.0,
                7.0,
            ));
        }
    }
}

fn gh1756_page_with_sparse_lines(sparse_lines: &[usize]) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    gh1756_push_grid_rows(&mut spans);
    for &line in sparse_lines {
        let (y, cells) = GH1756_SPARSE_TABLE_LINES[line];
        gh1756_push_line(&mut spans, y, cells);
    }
    for &(y, cells) in &GH1756_PROSE_VOTE_LINES {
        gh1756_push_line(&mut spans, y, cells);
    }
    gh1756_push_reordering_band(&mut spans);
    spans
}

/// GH#1756 (the reporter's page 1): a journal table whose 27 full rows are already
/// excluded from `detect_split_x`'s vote, plus the six *sparse* table lines that
/// are not -- a wrapped column header's second and third line, an SD line under its
/// row, a row whose long label closes the gap to its first value, a group row with
/// empty cells, and a units line. Five ordinary prose lines are the only genuine
/// gutter evidence left. On v1.2.7 the six sparse lines outvote them six to five
/// and the median lands at 449.1, deep inside the right column and 150.3pt from the
/// true corridor -- 1.5pt past what `MAX_REDIRECT_DISTANCE_FRACTION` (148.8pt at
/// this page width) lets the redirect reach back.
fn gh1756_sparse_table_rows_page() -> Vec<TextSpan> {
    gh1756_page_with_sparse_lines(&[0, 1, 2, 3, 4, 5])
}

/// GH#1756 (the reporter's page 3): the same page with four of the six sparse lines
/// removed.
fn gh1756_two_sparse_table_rows_page() -> Vec<TextSpan> {
    gh1756_page_with_sparse_lines(&GH1756_P3_SPARSE_TABLE_LINES)
}

/// GH#1756's control page: the same 27-row table with no sparse lines at all, and
/// six genuine two-column prose lines interleaved with the table's own rows.
/// Excluding a table's sparse rows must not cost the page the gutter evidence that
/// merely sits beside the table.
fn gh1756_prose_beside_a_full_grid_table() -> Vec<TextSpan> {
    let mut spans = Vec::new();
    gh1756_push_grid_rows(&mut spans);
    for line in 0..MIN_DENSE_COLUMN_SPLIT_LINES {
        let y = 668.0 - line as f32 * GH1756_GRID_ROW_LEADING;
        gh1756_push_line(&mut spans, y, &[(37.6, 253.4), (306.6, 235.0)]);
    }
    spans
}

fn gh1756_detect_split_x(spans: &[TextSpan]) -> Option<f32> {
    let order = spans_sorted_top_to_bottom(spans);
    let lines = group_into_lines(spans, &order);
    detect_split_x(spans, &lines, GH1756_PAGE_WIDTH)
}

/// GH#1756: with the table's full rows already out of the vote, its six sparse
/// lines are the majority of what is left and carry the median to 449.1 -- inside
/// the right column, and further from the gutter than the redirect may reach. The
/// sparse lines sit on the very column grid the excluded full rows establish, so
/// excluding them too leaves the five prose votes, one short of the
/// `MIN_DENSE_COLUMN_SPLIT_LINES` quorum: the repair declines and the page falls to
/// the XY-cut, which reads it in column order (the reporter measures exactly that
/// on their page 2).
#[test]
fn detect_split_x_declines_when_sparse_table_rows_outvote_the_gutter_gh1756() {
    let spans = gh1756_sparse_table_rows_page();

    assert_eq!(
        gh1756_detect_split_x(&spans),
        None,
        "the table's sparse lines must not be gutter evidence: with only the five \
             genuine prose votes left the vote is below quorum and must decline rather \
             than place the split at 449.1, inside the right column"
    );
}

/// GH#1756 adversarial review: `apply_xy_cut_if_column_aware` (hierarchy.rs) feeds
/// the XY-cut's heading-run pre-pass a gutter from `detect_column_gutter`, a
/// detector with no table-grid exclusion (`vote_is_a_grid_cell_gap` is
/// `detect_split_x`-only). The failure this was suspected of reaching would be
/// `detect_column_gutter` returning a corridor INSIDE the table grid
/// (`GH1756_GRID_ROW` spans x 312.6..556.7) on the same sparse-table-row page
/// `detect_split_x` must decline on. Measured directly: it returns `None` on both
/// of #1756's fixtures, because `prose_two_column_gutter`'s own column-count
/// clustering step requires exactly 2 significant left-edge clusters and the
/// table's five-column grid produces 5, so every detector in the `or_else` chain
/// declines independently of any grid-gap exclusion. The finding's mechanism does
/// not reach this page. ~keep
#[test]
fn detect_column_gutter_also_declines_on_the_sparse_table_rows_pages_gh1756() {
    let sparse = gh1756_sparse_table_rows_page();
    let two_sparse = gh1756_two_sparse_table_rows_page();

    assert_eq!(
        xberg_native_pdf::pipeline::reading_order::detect_column_gutter(&sparse),
        None,
        "detect_column_gutter must not place a gutter inside the table's own grid"
    );
    assert_eq!(
        xberg_native_pdf::pipeline::reading_order::detect_column_gutter(&two_sparse),
        None,
        "detect_column_gutter must not place a gutter inside the table's own grid"
    );
}

/// GH#1756 (the reporter's page 3): two sparse lines instead of six. On v1.2.7 the
/// median lands at 304.8, inside the gutter corridor, by luck of where the two
/// survivors' gaps fall -- the page reads correctly but for the wrong reason. Both
/// survivors are still table lines on the grid, so the repair declines here too and
/// the page reaches the same correct column order through the XY-cut.
#[test]
fn detect_split_x_declines_on_two_sparse_table_rows_gh1756() {
    let spans = gh1756_two_sparse_table_rows_page();

    assert_eq!(
        gh1756_detect_split_x(&spans),
        None,
        "both surviving sparse lines sit on the table's own column grid, so the \
             five prose votes are all that is left and the vote is below quorum"
    );
}

fn gh1756_grid_columns(spans: &[TextSpan]) -> Vec<f32> {
    let order = spans_sorted_top_to_bottom(spans);
    let lines = group_into_lines(spans, &order);
    let min_gutter = (GH1756_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let furniture_width = GH1756_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;
    let grid_rows: Vec<SpanLine> = lines
        .iter()
        .filter(|&line| !line_has_width_furniture(spans, line, furniture_width))
        .filter(|&line| line.iter().any(|&index| span_has_ink(&spans[index])))
        .filter(|&line| line_has_grid_row_gaps(spans, line, min_gutter))
        .cloned()
        .collect();
    strong_column_edges(spans, &grid_rows)
}

fn gh1756_line_at(spans: &[TextSpan], y: f32) -> SpanLine {
    let order = spans_sorted_top_to_bottom(spans);
    group_into_lines(spans, &order)
        .into_iter()
        .find(|line| (spans[line[0]].bbox.y - y).abs() < LINE_Y_TOLERANCE_PTS)
        .expect("the fixture must carry a line on this baseline")
}

/// GH#1756: the predicate's two halves discriminate in opposite directions, so each
/// needs its own control. A sparse table line is on the grid *and* votes for a gap
/// between two of its columns. A prose line whose own gap happens to fall across
/// the table's columns is not on the grid, and keeps its vote. A prose line in the
/// real gutter is neither.
#[test]
fn only_a_grid_row_voting_for_its_own_cell_gap_is_excluded_gh1756() {
    let spans = gh1756_sparse_table_rows_page();
    let columns = gh1756_grid_columns(&spans);

    assert_eq!(
        columns,
        GH1756_GRID_ROW.iter().map(|&(x, _)| x).collect::<Vec<_>>(),
        "the full rows the gap-count filter already excluded must establish the \
             table's own column grid"
    );
    assert!(
        vote_is_a_grid_cell_gap(&spans, &gh1756_line_at(&spans, 652.9), &columns, 449.1),
        "the SD line under `Age, y` sits on the grid and votes for the gap between \
             the table's own second and fourth columns"
    );
    assert!(
        !vote_is_a_grid_cell_gap(&spans, &gh1756_line_at(&spans, 720.0), &columns, 365.0),
        "a prose line whose gap falls across the table's columns, but whose spans \
             start nowhere near their edges, must keep its vote"
    );
    assert!(
        !vote_is_a_grid_cell_gap(&spans, &gh1756_line_at(&spans, 760.0), &columns, 298.8),
        "a line voting for the page's real gutter, left of the table entirely, must \
             keep its vote"
    );
}

/// GH#1756's end-to-end control: six genuine two-column prose lines whose baselines
/// interleave a 27-row table's own rows keep their votes and carry the median to
/// the true gutter. Without this the exclusion could pass its own tests by
/// swallowing every line level with a table.
#[test]
fn detect_split_x_keeps_prose_votes_beside_a_table_gh1756() {
    let spans = gh1756_prose_beside_a_full_grid_table();

    let detected = gh1756_detect_split_x(&spans).expect("six paired prose lines meet the quorum on their own");
    assert!(
        detected > GH1756_GUTTER_CORRIDOR.0 && detected < GH1756_GUTTER_CORRIDOR.1,
        "prose beside a table must keep its gutter vote; expected a split inside \
             {GH1756_GUTTER_CORRIDOR:?}, got {detected}"
    );
}

/// GH#1756 end to end: with the vote below quorum `reorder_dense_two_column_page`
/// declines and leaves every span exactly where it was, handing the page to the
/// XY-cut fallback. On v1.2.7 it instead returns `true` on a split of 449.1 and the
/// page is emitted in y order -- the left column's `2.6.` heading welded to the
/// right column's `Table 4`, and prose from the two columns interleaved.
#[test]
fn dense_two_column_page_with_sparse_table_rows_declines_the_repair_gh1756() {
    let mut spans = gh1756_sparse_table_rows_page();
    let original: Vec<(String, f32, f32)> = spans
        .iter()
        .map(|span| (span.text.clone(), span.bbox.x, span.bbox.y))
        .collect();

    assert!(
        !reorder_dense_two_column_page(&mut spans, GH1756_PAGE_WIDTH),
        "a page whose only remaining gutter evidence is five prose lines must \
             decline the dense two-column repair rather than split inside a column"
    );

    let after: Vec<(String, f32, f32)> = spans
        .iter()
        .map(|span| (span.text.clone(), span.bbox.x, span.bbox.y))
        .collect();
    assert_eq!(after, original, "a declined repair must leave the page untouched");
}

const GH1762_PAGE_WIDTH: f32 = 595.28;
/// The page's real gutter: the left column's widest line ends at 288.16, the right
/// column starts at 307.0 -- the whitespace corridor pages 2 and 3 of the reporter's
/// own reproducer find, and redirect into, at 297.6.
const GH1762_GUTTER_CORRIDOR: (f32, f32) = (288.15894, 307.0);
/// The baseline of Table 2's last row: everything above this belongs to the
/// full-width table's own band.
const GH1762_TABLE_2_BOTTOM_Y: f32 = 644.15;

/// GH#1762, the reporter's reproducer page 1, transcribed from the attached PDF:
/// one `span_with_width` per span `PdfDocument::extract_spans` returns, x / y /
/// width / height / font size unmodified. The one edit is the left table's first
/// header cell, whose Latin the repository's spell check reads as a misspelled
/// English word; the replacement keeps the cell's advance width and its length.
///
/// A full-width `Table 2` occupies the top of the page, its third column running
/// x 205..~390 straight across the page's gutter. Below it the page is two columns:
/// the left is `Table 3`, four columns (a description at x 44 and three numeric
/// columns at 190 / 228 / 262) on its own 8.05pt leading; the right is prose on the
/// body's 10.45pt leading, opening with `4.1. Lorem ipsum dolor sit amet`.
///
/// Measured on this fixture before the fix, matching the issue's own trace:
/// `detect_split_x` returns 216.784 -- between Table 3's second and third numeric
/// columns, because the table's rows never share a line with the right column
/// (different leading) so every vote is one of the table's own cell gaps, and a
/// four-column row opens three internal gaps, one short of
/// `MIN_GRID_ROW_GAP_COUNT`. `redirect_split_out_of_content` then finds
/// `cuts_a_span`, 16 lines with the split inside their own cell gap, and *no*
/// corridor at all -- neither empty nor low-occupancy -- because every row of
/// Table 2 is written across the gutter. The split stays at 216.784 and the band
/// below Table 2 is reordered around it, welding the table's numbers to the right
/// column's prose.
fn gh1762_p1_real_reproducer_spans() -> Vec<TextSpan> {
    #[rustfmt::skip]
        let spans = vec![
            span_with_width("Table 2", 38.00, 795.00, 23.34, 7.00, 7.00),
            span_with_width("consectetur adipiscing elit sed do eiusmod tempor incididunt ut labore et dolore magna aliqua enim ad minim veniam quis nostrud exercitation ullamco laboris nisi", 38.00, 786.95, 499.92, 7.00, 7.00),
            span_with_width("Comparatio", 44.00, 776.90, 36.18, 7.00, 7.00),
            span_with_width("Numerus", 120.00, 776.90, 28.39, 7.00, 7.00),
            span_with_width("Summa superior", 205.00, 776.90, 51.35, 7.00, 7.00),
            span_with_width("Summa inferior", 400.00, 776.90, 47.45, 7.00, 7.00),
            span_with_width("Lorem vs. ipsum", 44.00, 768.85, 51.35, 7.00, 7.00),
            span_with_width("80", 120.00, 768.85, 7.78, 7.00, 7.00),
            span_with_width("lorem ipsum dolor sit amet consectetur adipiscing elit sed", 205.00, 768.85, 177.39, 7.00, 7.00),
            span_with_width("lorem ipsum dolor sit amet", 400.00, 768.85, 82.07, 7.00, 7.00),
            span_with_width("ipsum dolor sit amet consectetur adipiscing elit sed do", 205.00, 760.80, 167.68, 7.00, 7.00),
            span_with_width("ipsum dolor sit amet consectetur", 400.00, 760.80, 100.76, 7.00, 7.00),
            span_with_width("dolor sit amet consectetur adipiscing elit sed do eiusmod", 205.00, 752.75, 175.46, 7.00, 7.00),
            span_with_width("dolor sit amet consectetur", 400.00, 752.75, 80.14, 7.00, 7.00),
            span_with_width("Lorem vs. ipsum", 44.00, 741.70, 51.35, 7.00, 7.00),
            span_with_width("69", 120.00, 741.70, 7.78, 7.00, 7.00),
            span_with_width("elit sed do eiusmod tempor incididunt ut labore et dolore", 205.00, 741.70, 173.91, 7.00, 7.00),
            span_with_width("do eiusmod tempor incididunt ut", 400.00, 741.70, 99.21, 7.00, 7.00),
            span_with_width("sed do eiusmod tempor incididunt ut labore et dolore", 205.00, 733.65, 163.02, 7.00, 7.00),
            span_with_width("eiusmod tempor incididunt ut", 400.00, 733.65, 89.48, 7.00, 7.00),
            span_with_width("do eiusmod tempor incididunt ut labore et dolore magna", 205.00, 725.60, 173.14, 7.00, 7.00),
            span_with_width("tempor incididunt ut labore et", 400.00, 725.60, 90.26, 7.00, 7.00),
            span_with_width("Lorem vs. ipsum", 44.00, 714.55, 51.35, 7.00, 7.00),
            span_with_width("58", 120.00, 714.55, 7.78, 7.00, 7.00),
            span_with_width("labore et dolore magna aliqua enim ad minim veniam quis", 205.00, 714.55, 179.35, 7.00, 7.00),
            span_with_width("aliqua enim ad minim veniam quis", 400.00, 714.55, 105.42, 7.00, 7.00),
            span_with_width("et dolore magna aliqua enim ad minim veniam quis nostrud", 205.00, 706.50, 183.24, 7.00, 7.00),
            span_with_width("enim ad minim veniam quis", 400.00, 706.50, 84.80, 7.00, 7.00),
            span_with_width("dolore magna aliqua enim ad minim veniam quis nostrud", 205.00, 698.45, 175.45, 7.00, 7.00),
            span_with_width("ad minim veniam quis nostrud", 400.00, 698.45, 92.97, 7.00, 7.00),
            span_with_width("Lorem vs. ipsum", 44.00, 687.40, 51.35, 7.00, 7.00),
            span_with_width("47", 120.00, 687.40, 7.78, 7.00, 7.00),
            span_with_width("minim veniam quis nostrud exercitation ullamco laboris nisi", 205.00, 687.40, 182.05, 7.00, 7.00),
            span_with_width("laboris nisi aliquip ex ea commodo", 400.00, 687.40, 106.98, 7.00, 7.00),
            span_with_width("veniam quis nostrud exercitation ullamco laboris nisi aliquip", 205.00, 679.35, 183.62, 7.00, 7.00),
            span_with_width("nisi aliquip ex ea commodo", 400.00, 679.35, 84.42, 7.00, 7.00),
            span_with_width("quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 205.00, 671.30, 178.18, 7.00, 7.00),
            span_with_width("aliquip ex ea commodo consequat", 400.00, 671.30, 106.22, 7.00, 7.00),
            span_with_width("Lorem vs. ipsum", 44.00, 660.25, 51.35, 7.00, 7.00),
            span_with_width("36", 120.00, 660.25, 7.78, 7.00, 7.00),
            span_with_width("nisi aliquip ex ea commodo consequat duis aute irure in", 205.00, 660.25, 172.35, 7.00, 7.00),
            span_with_width("irure in reprehenderit voluptate velit", 400.00, 660.25, 109.71, 7.00, 7.00),
            span_with_width("aliquip ex ea commodo consequat duis aute irure in", 205.00, 652.20, 159.91, 7.00, 7.00),
            span_with_width("in reprehenderit voluptate velit", 400.00, 652.20, 93.76, 7.00, 7.00),
            span_with_width("ex ea commodo consequat duis aute irure in reprehenderit", 205.00, 644.15, 181.31, 7.00, 7.00),
            span_with_width("reprehenderit voluptate velit esse", 400.00, 644.15, 103.10, 7.00, 7.00),
            span_with_width("Table 3", 38.00, 613.25, 23.34, 7.00, 7.00),
            span_with_width("4.1. Lorem ipsum dolor sit amet", 307.00, 613.25, 133.05, 9.50, 9.50),
            span_with_width("ut labore et dolore magna aliqua enim ad minim veniam quis nostrud exercitation", 38.00, 605.20, 250.16, 7.00, 7.00),
            span_with_width("aliquip ex ea commodo consequat duis aute irure in reprehenderit voluptate velit", 38.00, 597.15, 248.23, 7.00, 7.00),
            span_with_width("veniam quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 307.00, 592.35, 246.12, 8.50, 8.50),
            span_with_width("Designatio", 44.00, 587.10, 31.12, 7.00, 7.00),
            span_with_width("Primus", 190.00, 587.10, 21.78, 7.00, 7.00),
            span_with_width("Secundus Tertius", 228.00, 587.10, 55.39, 7.00, 7.00),
            span_with_width("quis nostrud exercitation ullamco laboris nisi aliquip ex ea", 307.00, 581.90, 216.36, 8.50, 8.50),
            span_with_width("lorem ipsum dolor sit amet consectetur", 44.00, 579.05, 120.20, 7.00, 7.00),
            span_with_width("21.00", 190.00, 579.05, 17.51, 7.00, 7.00),
            span_with_width("20.48", 228.00, 579.05, 17.51, 7.00, 7.00),
            span_with_width("18.23", 262.00, 579.05, 17.51, 7.00, 7.00),
            span_with_width("nostrud exercitation ullamco laboris nisi aliquip ex ea commodo", 307.00, 571.45, 238.08, 8.50, 8.50),
            span_with_width("sit amet consectetur adipiscing elit sed do", 44.00, 571.00, 129.56, 7.00, 7.00),
            span_with_width("18.96", 190.00, 571.00, 17.51, 7.00, 7.00),
            span_with_width("18.32", 228.00, 571.00, 17.51, 7.00, 7.00),
            span_with_width("21.04", 262.00, 571.00, 17.51, 7.00, 7.00),
            span_with_width("adipiscing elit sed do eiusmod tempor", 44.00, 562.95, 117.10, 7.00, 7.00),
            span_with_width("20.85", 190.00, 562.95, 17.51, 7.00, 7.00),
            span_with_width("19.10", 228.00, 562.95, 17.51, 7.00, 7.00),
            span_with_width("6.10", 262.00, 562.95, 13.62, 7.00, 7.00),
            span_with_width("exercitation ullamco laboris nisi aliquip ex ea commodo consequat", 307.00, 561.00, 248.96, 8.50, 8.50),
            span_with_width("do eiusmod tempor incididunt ut labore et", 44.00, 554.90, 128.39, 7.00, 7.00),
            span_with_width("20.48", 190.00, 554.90, 17.51, 7.00, 7.00),
            span_with_width("18.23", 228.00, 554.90, 17.51, 7.00, 7.00),
            span_with_width("20.27", 262.00, 554.90, 17.51, 7.00, 7.00),
            span_with_width("ullamco laboris nisi aliquip ex ea commodo consequat duis aute", 307.00, 550.55, 239.99, 8.50, 8.50),
            span_with_width("incididunt ut labore et dolore magna aliqua", 44.00, 546.85, 131.90, 7.00, 7.00),
            span_with_width("18.32", 190.00, 546.85, 17.51, 7.00, 7.00),
            span_with_width("21.04", 228.00, 546.85, 17.51, 7.00, 7.00),
            span_with_width("19.61", 262.00, 546.85, 17.51, 7.00, 7.00),
            span_with_width("laboris nisi aliquip ex ea commodo consequat duis aute irure in", 307.00, 540.10, 236.68, 8.50, 8.50),
            span_with_width("et dolore magna aliqua enim ad minim", 44.00, 538.80, 118.66, 7.00, 7.00),
            span_with_width("19.10", 190.00, 538.80, 17.51, 7.00, 7.00),
            span_with_width("6.10", 228.00, 538.80, 13.62, 7.00, 7.00),
            span_with_width("19.24", 262.00, 538.80, 17.51, 7.00, 7.00),
            span_with_width("aliqua enim ad minim veniam quis nostrud", 44.00, 530.75, 130.71, 7.00, 7.00),
            span_with_width("18.23", 190.00, 530.75, 17.51, 7.00, 7.00),
            span_with_width("20.27", 228.00, 530.75, 17.51, 7.00, 7.00),
            span_with_width("16.63", 262.00, 530.75, 17.51, 7.00, 7.00),
            span_with_width("nisi aliquip ex ea commodo consequat duis aute irure in", 307.00, 529.65, 209.29, 8.50, 8.50),
            span_with_width("minim veniam quis nostrud exercitation", 44.00, 522.70, 120.98, 7.00, 7.00),
            span_with_width("21.04", 190.00, 522.70, 17.51, 7.00, 7.00),
            span_with_width("19.61", 228.00, 522.70, 17.51, 7.00, 7.00),
            span_with_width("21.42", 262.00, 522.70, 17.51, 7.00, 7.00),
            span_with_width("aliquip ex ea commodo consequat duis aute irure in reprehenderit", 307.00, 519.20, 247.09, 8.50, 8.50),
            span_with_width("nostrud exercitation ullamco laboris nisi", 44.00, 514.65, 122.15, 7.00, 7.00),
            span_with_width("6.10", 190.00, 514.65, 13.62, 7.00, 7.00),
            span_with_width("19.24", 228.00, 514.65, 17.51, 7.00, 7.00),
            span_with_width("5.81", 262.00, 514.65, 13.62, 7.00, 7.00),
            span_with_width("ex ea commodo consequat duis aute irure in reprehenderit", 307.00, 508.75, 220.16, 8.50, 8.50),
            span_with_width("laboris nisi aliquip ex ea commodo", 44.00, 506.60, 106.98, 7.00, 7.00),
            span_with_width("20.27", 190.00, 506.60, 17.51, 7.00, 7.00),
            span_with_width("16.63", 228.00, 506.60, 17.51, 7.00, 7.00),
            span_with_width("21.00", 262.00, 506.60, 17.51, 7.00, 7.00),
            span_with_width("ex ea commodo consequat duis aute irure", 44.00, 498.55, 130.34, 7.00, 7.00),
            span_with_width("19.61", 190.00, 498.55, 17.51, 7.00, 7.00),
            span_with_width("21.42", 228.00, 498.55, 17.51, 7.00, 7.00),
            span_with_width("18.96", 262.00, 498.55, 17.51, 7.00, 7.00),
            span_with_width("ea commodo consequat duis aute irure in reprehenderit voluptate", 307.00, 498.30, 245.68, 8.50, 8.50),
            span_with_width("consequat duis aute irure in reprehenderit", 44.00, 490.50, 129.56, 7.00, 7.00),
            span_with_width("19.24", 190.00, 490.50, 17.51, 7.00, 7.00),
            span_with_width("5.81", 228.00, 490.50, 13.62, 7.00, 7.00),
            span_with_width("20.85", 262.00, 490.50, 17.51, 7.00, 7.00),
            span_with_width("commodo consequat duis aute irure in reprehenderit voluptate velit", 307.00, 487.85, 251.34, 8.50, 8.50),
            span_with_width("irure in reprehenderit voluptate velit esse", 44.00, 482.45, 126.44, 7.00, 7.00),
            span_with_width("16.63", 190.00, 482.45, 17.51, 7.00, 7.00),
            span_with_width("21.00", 228.00, 482.45, 17.51, 7.00, 7.00),
            span_with_width("20.48", 262.00, 482.45, 17.51, 7.00, 7.00),
            span_with_width("consequat duis aute irure in reprehenderit voluptate velit esse", 307.00, 477.40, 231.97, 8.50, 8.50),
            span_with_width("voluptate velit esse cillum fugiat nulla", 44.00, 474.40, 115.16, 7.00, 7.00),
            span_with_width("21.42", 190.00, 474.40, 17.51, 7.00, 7.00),
            span_with_width("18.96", 228.00, 474.40, 17.51, 7.00, 7.00),
            span_with_width("18.32", 262.00, 474.40, 17.51, 7.00, 7.00),
            span_with_width("duis aute irure in reprehenderit voluptate velit esse cillum fugiat", 307.00, 466.95, 237.63, 8.50, 8.50),
            span_with_width("cillum fugiat nulla pariatur excepteur sint", 44.00, 466.35, 124.88, 7.00, 7.00),
            span_with_width("5.81", 190.00, 466.35, 13.62, 7.00, 7.00),
            span_with_width("20.85", 228.00, 466.35, 17.51, 7.00, 7.00),
            span_with_width("19.10", 262.00, 466.35, 17.51, 7.00, 7.00),
            span_with_width("aute irure in reprehenderit voluptate velit esse cillum fugiat nulla", 307.00, 456.50, 239.99, 8.50, 8.50),
            span_with_width("irure in reprehenderit voluptate velit esse cillum fugiat nulla pariatur", 307.00, 446.05, 252.26, 8.50, 8.50),
            span_with_width("in reprehenderit voluptate velit esse cillum fugiat nulla pariatur", 307.00, 435.60, 232.90, 8.50, 8.50),
            span_with_width("reprehenderit voluptate velit esse cillum fugiat nulla pariatur", 307.00, 425.15, 223.92, 8.50, 8.50),
            span_with_width("voluptate velit esse cillum fugiat nulla pariatur excepteur sint", 307.00, 414.70, 226.29, 8.50, 8.50),
            span_with_width("velit esse cillum fugiat nulla pariatur excepteur sint occaecat", 307.00, 404.25, 225.81, 8.50, 8.50),
            span_with_width("esse cillum fugiat nulla pariatur excepteur sint occaecat cupidatat", 307.00, 393.80, 245.19, 8.50, 8.50),
            span_with_width("cillum fugiat nulla pariatur excepteur sint occaecat cupidatat non", 307.00, 383.35, 241.42, 8.50, 8.50),
            span_with_width("fugiat nulla pariatur excepteur sint occaecat cupidatat non proident", 307.00, 372.90, 250.41, 8.50, 8.50),
        ];
    spans
}

/// GH#1762 adversarial review: `gh1762_p1_real_reproducer_spans` plus a second
/// full-width table ("Table 4") below Table 3, in the same column shape as
/// Table 2 -- a description cell at x 44, a short numeric cell at 120, and a wide
/// cell at x 205 (width ~177, right edge ~382) that straddles any plausible split
/// between the two columns exactly the way Table 2's own rows do. `line_is_boundary`
/// therefore marks every one of Table 4's rows a boundary line, the same way it
/// already marks Table 2's.
///
/// `band_lines_around_table_gap_split` pushes a boundary line into BOTH the band
/// above it and the band it opens (`text.rs` band-splitting loop). Before this
/// table the band under Table 2 was the page's LAST band, so it carried exactly
/// one boundary line (Table 2's own closing row) and `MAX_GUTTER_CROSSING_LINES`
/// (1) tolerated it. With Table 4 added, that band becomes a MIDDLE band bounded
/// by two boundary lines -- Table 2's closing row above and Table 4's first row
/// below -- both of which carry a cell covering the true gutter, so the per-band
/// corridor search now sees 2 gutter-crossing lines where it tolerates only 1. ~keep
fn gh1762_p1_with_second_table_below_spans() -> Vec<TextSpan> {
    let mut spans = gh1762_p1_real_reproducer_spans();
    const TABLE_4_ROWS: [(&str, &str, &str, &str); 6] = [
        (
            "Quartus vs. quintus",
            "25",
            "lorem ipsum dolor sit amet consectetur adipiscing elit sed",
            "lorem ipsum dolor sit amet",
        ),
        (
            "Quartus vs. quintus",
            "31",
            "ipsum dolor sit amet consectetur adipiscing elit sed do",
            "ipsum dolor sit amet consectetur",
        ),
        (
            "Quartus vs. quintus",
            "44",
            "dolor sit amet consectetur adipiscing elit sed do eiusmod",
            "dolor sit amet consectetur",
        ),
        (
            "Quartus vs. quintus",
            "52",
            "elit sed do eiusmod tempor incididunt ut labore et dolore",
            "do eiusmod tempor incididunt ut",
        ),
        (
            "Quartus vs. quintus",
            "67",
            "sed do eiusmod tempor incididunt ut labore et dolore",
            "eiusmod tempor incididunt ut",
        ),
        (
            "Quartus vs. quintus",
            "73",
            "do eiusmod tempor incididunt ut labore et dolore magna",
            "tempor incididunt ut labore et",
        ),
    ];
    spans.push(span_with_width("Table 4", 38.00, 345.00, 23.34, 7.00, 7.00));
    let mut y = 335.95;
    for (label, number, wide_cell, right_cell) in TABLE_4_ROWS {
        spans.push(span_with_width(label, 44.00, y, 51.35, 7.00, 7.00));
        spans.push(span_with_width(number, 120.00, y, 7.78, 7.00, 7.00));
        spans.push(span_with_width(wide_cell, 205.00, y, 177.39, 7.00, 7.00));
        spans.push(span_with_width(right_cell, 400.00, y, 82.07, 7.00, 7.00));
        y -= 8.05;
    }
    spans
}

/// GH#1762 adversarial review, primary claim (measured, not reproduced): a
/// second full-width table below Table 3 was suspected of turning the rescued
/// band's one gutter-crossing boundary line into two, pushing
/// `page_low_occupancy_corridors` (tolerance `MAX_GUTTER_CROSSING_LINES` = 1)
/// over its limit and silently restoring the pre-#1762 defect.
///
/// Measured directly: the band DOES pick up a second boundary line (Table 4's
/// opening row), but the pre-existing boundary above it is the SAME line the
/// original fixture's own doc comment already flags as surviving "by accident
/// of position" -- its one span ends at x=286.22998, the corridor's own left
/// edge, so it contributes ZERO crossings to the (286.22998, 307.0) interval
/// (`right > lo` is false at exact equality). Table 4's row is the only
/// GENUINE crossing there, so the interval's count is 1, not 2, and
/// `MAX_GUTTER_CROSSING_LINES` still has headroom. The redirect still finds
/// the true gutter (296.615, inside `GH1762_GUTTER_CORRIDOR`). A second table
/// positioned so BOTH its own boundary and the pre-existing one genuinely
/// cross the interval would still exceed the tolerance -- this fixture just
/// isn't that page, and the finding is not confirmed by it. ~keep
#[test]
fn redirect_survives_a_second_table_closing_the_band_from_below_gh1762() {
    let spans = gh1762_p1_with_second_table_below_spans();
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    // The same incoming split the original (single-table) fixture computes
    // (`the_page_wide_corridor_search_still_finds_nothing_gh1762` pins it to
    // 216.7825): fixed here rather than recomputed via `detect_split_x` on the
    // extended fixture, so this test isolates the band-scoping mechanism
    // `band_lines_around_table_gap_split` is responsible for from any unrelated
    // shift in the page's overall gutter vote that adding a second table's own
    // internal cell gaps might independently cause. ~keep
    let snapped = 216.7825_f32;
    let min_gutter = (GH1762_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let furniture_width = GH1762_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;

    let band = band_lines_around_table_gap_split(&spans, &lines, furniture_width, min_gutter, snapped)
        .expect("the band under Table 3's own internal boundary and above Table 4 still carries the quorum");
    let boundary_lines_in_band = band
        .iter()
        .filter(|line| line_is_boundary(&spans, line, furniture_width, snapped))
        .count();
    assert_eq!(
        boundary_lines_in_band, 2,
        "the band must now carry two boundary lines: the pre-existing one above \
             it and Table 4's opening row below it"
    );

    let corridors = page_low_occupancy_corridors(&spans, &band, furniture_width, min_gutter, MAX_GUTTER_CROSSING_LINES);
    assert_eq!(
        corridors,
        [(175.9, 190.0), (286.22998, 307.0)],
        "the true gutter corridor must still be found: the pre-existing boundary \
             line ends exactly at 286.22998 and contributes no crossing there, so \
             Table 4's one genuine crossing stays within MAX_GUTTER_CROSSING_LINES"
    );

    let redirected = redirect_split_out_of_content(&spans, &lines, GH1762_PAGE_WIDTH, snapped);
    assert!(
        redirected > GH1762_GUTTER_CORRIDOR.0 && redirected < GH1762_GUTTER_CORRIDOR.1,
        "a second full-width table below Table 3 must not regress the redirect: \
             expected a split inside {GH1762_GUTTER_CORRIDOR:?}, got {redirected}"
    );
}

fn gh1762_snapped_split(spans: &[TextSpan]) -> (Vec<SpanLine>, f32) {
    let order = spans_sorted_top_to_bottom(spans);
    let lines = group_into_lines(spans, &order);
    let detected = detect_split_x(spans, &lines, GH1762_PAGE_WIDTH)
        .expect("the left table's own cell gaps meet the quorum on their own");
    let snapped = snap_split_left_of_hanging_labels(spans, &lines, GH1762_PAGE_WIDTH, detected);
    (lines, snapped)
}

/// GH#1762: the corridor search is page-wide, but the split it rescues is applied
/// per band. `build_bands` has already set Table 2 apart -- every one of its rows
/// is a boundary line, because the split runs through it -- yet the same rows still
/// close the gutter for the band below, where nothing is written across it at all.
/// Asking the corridor question of that band alone finds the gutter, exactly as the
/// whole-page question finds it on the reporter's pages 2 and 3 once Table 2 is
/// gone or moved clear of it.
#[test]
fn redirect_escapes_a_table_when_another_bands_table_closes_the_gutter_gh1762() {
    let spans = gh1762_p1_real_reproducer_spans();
    let (lines, snapped) = gh1762_snapped_split(&spans);

    let redirected = redirect_split_out_of_content(&spans, &lines, GH1762_PAGE_WIDTH, snapped);
    assert!(
        redirected > GH1762_GUTTER_CORRIDOR.0 && redirected < GH1762_GUTTER_CORRIDOR.1,
        "a split sitting inside a table's own cell gap must be redirected to the \
             gutter of the band it will be applied to; expected a split inside \
             {GH1762_GUTTER_CORRIDOR:?}, got {redirected} (incoming {snapped})"
    );
}

/// GH#1762: the page-wide corridor search must still see nothing, so the fixture's
/// own failure mode is exactly the one the issue describes -- no corridor anywhere
/// on the page -- and the band-scoped search is demonstrably what finds the gutter,
/// not some incidental change to the page-wide one.
#[test]
fn the_page_wide_corridor_search_still_finds_nothing_gh1762() {
    let spans = gh1762_p1_real_reproducer_spans();
    let (lines, snapped) = gh1762_snapped_split(&spans);
    let min_gutter = (GH1762_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let furniture_width = GH1762_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;

    assert_eq!(
        snapped, 216.7825,
        "the four-column table's own cell gap still wins the vote"
    );
    assert!(
        page_whitespace_corridors(&spans, &lines, furniture_width, min_gutter).is_empty(),
        "Table 2's rows close every page-wide whitespace corridor"
    );
    assert!(
        page_low_occupancy_corridors(&spans, &lines, furniture_width, min_gutter, MAX_GUTTER_CROSSING_LINES).is_empty(),
        "Table 2 crosses the gutter on far more than MAX_GUTTER_CROSSING_LINES lines"
    );
}

/// GH#1762: the band the corridor question is asked of must be a proper part of the
/// page that leaves Table 2 out, and the gutter must be empty inside it. Without
/// this the redirect could reach the right answer by some unrelated route and the
/// scoping itself would never be shown to have done anything.
#[test]
fn the_corridor_search_is_scoped_to_the_band_under_the_full_width_table_gh1762() {
    let spans = gh1762_p1_real_reproducer_spans();
    let (lines, snapped) = gh1762_snapped_split(&spans);
    let min_gutter = (GH1762_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let furniture_width = GH1762_PAGE_WIDTH * FULL_WIDTH_FURNITURE_FRACTION;

    let band = band_lines_around_table_gap_split(&spans, &lines, furniture_width, min_gutter, snapped)
        .expect("one band carries every line the split sits inside the cell gap of");
    assert_eq!(
        band.len(),
        37,
        "the band is the 36 lines under Table 3's caption, plus the boundary line above them"
    );
    assert!(
        band.iter()
            .flatten()
            .all(|&index| spans[index].bbox.y < GH1762_TABLE_2_BOTTOM_Y),
        "Table 2's own rows must be out of scope: they are a band of their own, \
             separated from this one by boundary lines"
    );
    assert_eq!(
        page_whitespace_corridors(&spans, &band, furniture_width, min_gutter),
        [(286.22998, 307.0)],
        "inside that band the page's real gutter is the one and only empty corridor"
    );
}

/// GH#1762 end to end: the band below Table 2 must read column-major -- the whole of
/// Table 3 (its caption, its description lines, then its rows) before the right
/// column's `4.1.` heading and its body. Before the fix the band is reordered around
/// 216.784 instead: `Secundus`/`Tertius` and every value under them land on the
/// right of the split and are emitted after -- and interleaved with -- the right
/// column's prose.
#[test]
fn dense_two_column_page_reorders_below_a_full_width_table_gh1762() {
    let mut spans = gh1762_p1_real_reproducer_spans();

    assert!(
        reorder_dense_two_column_page(&mut spans, GH1762_PAGE_WIDTH),
        "a two-column band under a full-width table must still be reordered"
    );

    let order: Vec<&str> = spans.iter().map(|span| span.text.as_str()).collect();
    let position = |text: &str| {
        order
            .iter()
            .position(|&candidate| candidate == text)
            .unwrap_or_else(|| panic!("`{text}` must survive the reorder"))
    };

    let heading = position("4.1. Lorem ipsum dolor sit amet");
    assert!(
        position("Table 3") < heading,
        "Table 3's caption belongs to the left column and must precede the right \
             column's heading"
    );
    assert!(
        position("Secundus Tertius") < heading,
        "Table 3's own column labels must stay in the left column, not be pushed \
             past the right column's heading by a split inside the table"
    );
    assert!(
        position("5.81") < heading,
        "the last cell of Table 3's last row must precede the right column's heading"
    );
    assert_eq!(
        order[heading + 1],
        "veniam quis nostrud exercitation ullamco laboris nisi aliquip ex ea",
        "the right column's heading must be followed by its own first body line, \
             not by a table cell"
    );
}

const GH1655_PAGE_WIDTH: f32 = 595.28;
const GH1655_NUMBER_X: f32 = 45.22;
const GH1655_TITLE_X: f32 = 80.68;

struct Gh1655Row {
    number: &'static str,
    number_width: f32,
    gap_to_title: f32,
    title: &'static str,
    title_width: f32,
}

const GH1655_ROWS: [Gh1655Row; 5] = [
    Gh1655Row {
        number: "6",
        number_width: 6.6,
        gap_to_title: 25.2,
        title: "INBEDRIJFSTELLEN VAN HET TOESTEL",
        title_width: 200.0,
    },
    Gh1655Row {
        number: "6.1",
        number_width: 17.0,
        gap_to_title: 18.4,
        title: "Vullen en ontluchten van het cv-systeem",
        title_width: 210.0,
    },
    Gh1655Row {
        number: "6.1.1",
        number_width: 20.0,
        gap_to_title: 12.4,
        title: "CV-systeem",
        title_width: 70.0,
    },
    Gh1655Row {
        number: "6.1.2",
        number_width: 20.0,
        gap_to_title: 12.4,
        title: "Warmwatervoorziening",
        title_width: 140.0,
    },
    Gh1655Row {
        number: "6.1.3",
        number_width: 20.0,
        gap_to_title: 12.4,
        title: "Gastoevoer",
        title_width: 70.0,
    },
];

/// GH#1655: reproduces the reporter's carrier -- a single-column page of
/// hanging-number headings (`6.1.1` <tab> `CV-systeem`), where the producer emits
/// the number-to-title tab as its own space-only span (a font change, so it never
/// merges with a neighbour), plus two invisible empty-line spans elsewhere on the
/// page and a two-span footer. Coordinates match the reporter's own measurements:
/// numbers at x0=45.22, titles at x0=80.68, footer spans at 43.38..169.53 and
/// 543.59..553.62, page width 595.28; the five per-row gaps (25.2, 18.4, 12.4,
/// 12.4, 12.4) and the blank-line gap (329.6, midpoint 212.2) reproduce the
/// reporter's exact measurements.
///
/// `include_space_spans` selects the reporter's control page
/// (`gh1655_hanging_number_control_page_without_space_spans_is_not_reordered`),
/// which omits every space-only span -- the five tab spans and the two blank-line
/// spans -- and must behave identically. ~keep
fn gh1655_hanging_number_heading_spans(include_space_spans: bool) -> Vec<TextSpan> {
    let mut spans = Vec::new();
    for (row, entry) in GH1655_ROWS.iter().enumerate() {
        let y = 900.0 - row as f32 * 14.0;
        spans.push(span_with_width(
            entry.number,
            GH1655_NUMBER_X,
            y,
            entry.number_width,
            11.0,
            11.0,
        ));
        if include_space_spans {
            let space_left = GH1655_NUMBER_X + entry.number_width;
            let space_right = GH1655_TITLE_X - entry.gap_to_title;
            spans.push(span_with_width(
                " ",
                space_left,
                y,
                space_right - space_left,
                11.0,
                11.0,
            ));
        }
        spans.push(span_with_width(
            entry.title,
            GH1655_TITLE_X,
            y,
            entry.title_width,
            11.0,
            11.0,
        ));
    }
    if include_space_spans {
        spans.push(span_with_width(" ", 36.0, 830.0, 11.4, 11.0, 11.0));
        spans.push(span_with_width(" ", 377.0, 830.0, 20.0, 11.0, 11.0));
    }
    spans.push(span_with_width("Intergas Verwarming BV", 43.38, 60.0, 126.15, 9.0, 9.0));
    spans.push(span_with_width("30", 543.59, 60.0, 10.03, 9.0, 9.0));
    spans
}

/// GH#1655 defect page. Before the fix, all 7 lines (5 heading tabs, the blank
/// line, the footer) vote for a split -- meeting `MIN_DENSE_COLUMN_SPLIT_LINES` (6)
/// -- and the page is misread as two columns, tearing every number away from its
/// own title. After the fix, the blank line is excluded for carrying no ink and the
/// footer's 374pt gap is excluded by `MAX_DENSE_COLUMN_GUTTER_FRACTION`, leaving
/// only the 5 genuine heading lines -- below quorum -- so `detect_split_x` returns
/// `None` and the page is left alone. The `detect_split_x` assertion is the load-
/// bearing one: with a 5-heading band this small, `classify_region`'s existing
/// Table/row-pairing guards (unrelated to this fix, already covered elsewhere)
/// independently refuse the reorder regardless of quorum, so asserting only the
/// end-to-end result would pass even with this fix reverted. Asserting
/// `detect_split_x` directly proves the quorum fix itself fired. ~keep
#[test]
fn gh1655_hanging_number_headings_with_tab_spans_and_footer_are_not_reordered() {
    let spans = gh1655_hanging_number_heading_spans(true);
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    assert_eq!(
        lines.len(),
        7,
        "fixture must produce exactly the reporter's 7 voting lines"
    );
    assert_eq!(
        detect_split_x(&spans, &lines, GH1655_PAGE_WIDTH),
        None,
        "only 5 of the 7 lines are genuine gutter evidence, below the quorum of \
             MIN_DENSE_COLUMN_SPLIT_LINES -- if this is Some, the ink filter or the \
             max-gutter cap has regressed"
    );

    let mut spans = spans;
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();
    assert!(
        !reorder_dense_two_column_page(&mut spans, GH1655_PAGE_WIDTH),
        "a single-column page of hanging-number headings must not be read as two columns"
    );
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>(),
        "span order must be unchanged when the page is correctly left alone"
    );
}

/// GH#1655 control page: identical to the defect page but with every space-only
/// span omitted (the five tab spans and the two blank-line spans). Must behave the
/// same as the defect page -- not reordered. With the blank line gone entirely,
/// only `MAX_DENSE_COLUMN_GUTTER_FRACTION` is exercised here (there is no
/// whitespace-only line left for the ink filter to remove): pre-fix the footer's
/// gap alone is (wrongly) accepted, reaching the 6-line quorum with the 5 headings;
/// post-fix it is excluded, leaving 5 lines. ~keep
#[test]
fn gh1655_hanging_number_control_page_without_space_spans_is_not_reordered() {
    let spans = gh1655_hanging_number_heading_spans(false);
    let order = spans_sorted_top_to_bottom(&spans);
    let lines = group_into_lines(&spans, &order);
    assert_eq!(lines.len(), 6, "5 headings plus the footer, with no blank line");
    assert_eq!(
        detect_split_x(&spans, &lines, GH1655_PAGE_WIDTH),
        None,
        "the footer's gap must not count toward the quorum -- if this is Some, \
             MAX_DENSE_COLUMN_GUTTER_FRACTION has regressed"
    );

    let mut spans = spans;
    let original = spans.iter().map(|span| span.text.clone()).collect::<Vec<_>>();
    assert!(!reorder_dense_two_column_page(&mut spans, GH1655_PAGE_WIDTH));
    assert_eq!(
        spans.iter().map(|span| span.text.as_str()).collect::<Vec<_>>(),
        original.iter().map(String::as_str).collect::<Vec<_>>()
    );
}

#[test]
fn each_gap_filter_reads_its_own_spans_in_its_own_order() {
    let mut rotated = span_with_width("rotated", 200.0, 700.0, 10.0, 9.0, 9.0);
    rotated.rotation_degrees = 90.0;
    let spans = vec![
        span_with_width("right", 100.0, 700.0, 20.0, 9.0, 9.0),
        span_with_width(" ", 50.0, 700.0, 5.0, 9.0, 9.0),
        span_with_width("left", 10.0, 700.0, 20.0, 9.0, 9.0),
        rotated,
    ];
    let line: SpanLine = vec![0, 1, 2, 3];
    let turned = spans[3].page_bbox();

    assert_eq!(
        line_edges(&spans, &line, GapFilter::InkUnrotated),
        [(10.0, 30.0), (100.0, 120.0)]
    );
    assert_eq!(
        line_edges(&spans, &line, GapFilter::UnrotatedInLineOrder),
        [(100.0, 120.0), (50.0, 55.0), (10.0, 30.0)]
    );
    assert_eq!(
        line_edges(&spans, &line, GapFilter::Ink),
        [(10.0, 30.0), (100.0, 120.0), (turned.left(), turned.right())]
    );
}

#[test]
fn a_span_nested_in_an_earlier_one_does_not_start_a_gap() {
    let edges = [(0.0, 100.0), (10.0, 20.0), (130.0, 140.0)];

    assert_eq!(gaps(edges).collect::<Vec<_>>(), [(100.0, 10.0), (100.0, 130.0)]);
    assert_eq!(gaps([]).count(), 0);
}

/// GH#1655: `widest_gap_midpoint` must reject a gap that is implausibly wide to be
/// a real gutter. The footer gap reproduces the reporter's own measurement (374pt
/// on a 595.28pt page = 62.8%, far past `MAX_DENSE_COLUMN_GUTTER_FRACTION`'s 25%).
#[test]
fn widest_gap_midpoint_rejects_a_gap_wider_than_the_maximum_plausible_gutter() {
    let min_gutter = (GH1655_PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let max_gutter = GH1655_PAGE_WIDTH * MAX_DENSE_COLUMN_GUTTER_FRACTION;
    let footer_edges = [(43.38_f32, 169.53_f32), (543.59_f32, 553.62_f32)];

    assert_eq!(
        widest_gap_midpoint(footer_edges.into_iter(), min_gutter, max_gutter),
        None,
        "a 374pt gap on a 595.28pt page must not be accepted as a gutter"
    );
}

/// Companion negative control: an ordinary two-column gutter well inside the cap
/// (`dense_two_column_spans`'s own 60pt gutter on a 612pt page) must still be
/// accepted, proving the cap does not also reject real gutters.
#[test]
fn widest_gap_midpoint_accepts_an_ordinary_two_column_gutter() {
    const PAGE_WIDTH: f32 = 612.0;
    let min_gutter = (PAGE_WIDTH * MIN_DENSE_COLUMN_GUTTER_FRACTION).max(MIN_DENSE_COLUMN_GUTTER_PTS);
    let max_gutter = PAGE_WIDTH * MAX_DENSE_COLUMN_GUTTER_FRACTION;
    let edges = [(60.0_f32, 260.0_f32), (320.0_f32, 510.0_f32)];

    assert_eq!(
        widest_gap_midpoint(edges.into_iter(), min_gutter, max_gutter),
        Some(290.0),
        "a 60pt gutter on a 612pt page must still be accepted"
    );
}

/// GH#1655: `reorder_band_columns`'s density gate must count only inked spans, not
/// raw indices. The left side below has 5 real prose lines plus 2 whitespace-only
/// spans -- 7 raw indices, meeting `MIN_DENSE_COLUMN_SPANS_PER_SIDE` (6) by count
/// alone -- but only 5 carry ink, so the gate must still refuse the band even
/// though the right side is a clean, reorderable 6-line prose column.
#[test]
fn reorder_band_columns_ignores_whitespace_spans_toward_the_density_gate() {
    const SPLIT_X: f32 = 300.0;
    const LEFT_X: f32 = 60.0;
    const RIGHT_X: f32 = 320.0;
    let left_lines = [
        "The committee reviewed annual budget totals",
        "and approved new funding for the coming year",
        "after several rounds of careful review by",
        "senior staff members from every department",
        "who evaluated priorities across the whole",
    ];
    let right_lines = [
        "Numerous studies have examined similar",
        "programs across comparable institutions",
        "using consistent methodology and controls",
        "for measuring outcomes over multiple years",
        "researchers found consistent positive trends",
        "supporting continued investment going forward",
    ];

    let mut spans = Vec::new();
    for (row, text) in left_lines.iter().enumerate() {
        spans.push(span_with_width(
            text,
            LEFT_X,
            830.0 - row as f32 * 14.0,
            200.0,
            11.0,
            11.0,
        ));
    }
    spans.push(span_with_width(" ", LEFT_X, 830.0 - 5.0 * 14.0, 5.0, 11.0, 11.0));
    spans.push(span_with_width(" ", LEFT_X, 830.0 - 6.0 * 14.0, 5.0, 11.0, 11.0));
    for (row, text) in right_lines.iter().enumerate() {
        spans.push(span_with_width(
            text,
            RIGHT_X,
            830.0 - row as f32 * 14.0,
            200.0,
            11.0,
            11.0,
        ));
    }
    let band: Vec<usize> = (0..spans.len()).collect();

    let left_raw = band.iter().filter(|&&index| spans[index].bbox.x < SPLIT_X).count();
    assert_eq!(
        left_raw, 7,
        "fixture must meet the raw per-side quorum by index count alone"
    );

    assert!(
        reorder_band_columns(&spans, &band, SPLIT_X).is_none(),
        "only 5 of the left side's 7 spans carry ink; the density gate must still refuse the band"
    );
}

/// Build a `page_count`-page PDF where every page carries `rows` lines of Standard-14
/// text in four columns and opens with a token unique to that page (`PAGEMARK0007`).
///
/// The text is real content-stream operators, not an empty `/MediaBox`, so each page
/// costs real parsing, font-metric and span-assembly work, so the page-order test
/// exercises the same per-page path a real document does.
pub(super) fn build_paged_text_pdf(page_count: usize, rows: usize) -> Vec<u8> {
    let font_obj = 3 + 2 * page_count;
    let mut pdf = b"%PDF-1.4\n".to_vec();
    let mut offsets: Vec<usize> = Vec::new();

    offsets.push(pdf.len());
    pdf.extend_from_slice(b"1 0 obj\n<< /Type /Catalog /Pages 2 0 R >>\nendobj\n");

    offsets.push(pdf.len());
    let kids: String = (0..page_count).map(|i| format!("{} 0 R ", 3 + i)).collect();
    pdf.extend_from_slice(
        format!(
            "2 0 obj\n<< /Type /Pages /Kids [{}] /Count {} >>\nendobj\n",
            kids.trim_end(),
            page_count
        )
        .as_bytes(),
    );

    for page in 0..page_count {
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "{} 0 obj\n<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] \
                     /Contents {} 0 R /Resources << /Font << /F1 {} 0 R >> >> >>\nendobj\n",
                3 + page,
                3 + page_count + page,
                font_obj
            )
            .as_bytes(),
        );
    }

    const COLUMN_X: [f32; 4] = [40.0, 180.0, 320.0, 460.0];
    for page in 0..page_count {
        let mut stream = String::new();
        for row in 0..rows {
            let y = 760.0 - (row as f32) * 14.0;
            for (col, x) in COLUMN_X.iter().enumerate() {
                let text = if row == 0 && col == 0 {
                    format!("PAGEMARK{:04}", page + 1)
                } else {
                    format!("p{}r{}c{} lorem ipsum", page + 1, row, col)
                };
                stream.push_str(&format!("BT /F1 10 Tf {:.1} {:.1} Td ({}) Tj ET\n", x, y, text));
            }
        }
        offsets.push(pdf.len());
        pdf.extend_from_slice(
            format!(
                "{} 0 obj\n<< /Length {} >>\nstream\n{}\nendstream\nendobj\n",
                3 + page_count + page,
                stream.len(),
                stream
            )
            .as_bytes(),
        );
    }

    offsets.push(pdf.len());
    pdf.extend_from_slice(
        format!(
            "{} 0 obj\n<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica \
                 /Encoding /WinAnsiEncoding >>\nendobj\n",
            font_obj
        )
        .as_bytes(),
    );

    let xref_pos = pdf.len();
    let total_objs = offsets.len() + 1;
    pdf.extend_from_slice(format!("xref\n0 {}\n", total_objs).as_bytes());
    pdf.extend_from_slice(b"0000000000 65535 f\r\n");
    for &off in &offsets {
        pdf.extend_from_slice(format!("{off:010} 00000 n\r\n").as_bytes());
    }
    pdf.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{}\n%%EOF\n",
            total_objs, xref_pos
        )
        .as_bytes(),
    );
    pdf
}

/// The page number carried by every `PAGEMARK` token in `text`, in the order they appear.
fn pagemark_sequence(text: &str) -> Vec<usize> {
    text.match_indices("PAGEMARK")
        .filter_map(|(at, _)| text.get(at + "PAGEMARK".len()..at + "PAGEMARK".len() + 4))
        .filter_map(|digits| digits.parse::<usize>().ok())
        .collect()
}

/// #1723: both text paths must emit the pages in ascending order and unaltered. A test
/// that only counts pages passes on a shuffled document, so this pins the sequence and
/// the per-page bytes: the collected texts must equal a page-by-page run, the
/// concatenation must carry the page markers in ascending order, and each tracked page
/// boundary must slice out exactly its own page. Page order is what a reader of
/// `extract_all_page_texts` is most likely to trade away for speed, and the text it
/// feeds is the same text every downstream consumer indexes by offset.
#[test]
fn native_page_text_preserves_page_order_and_content() {
    let page_count = 24;
    let pdf = build_paged_text_pdf(page_count, 10);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let margins = PageMarginFractions::default();

    let excluded_layers = xberg_native_pdf::optional_content::compute_default_off_layers(&doc.doc);
    let options = NativePageTextOptions {
        margins,
        ..Default::default()
    };
    let sequential: Vec<String> = (0..page_count)
        .map(|page_idx| {
            extract_one_page_text(&doc.doc, page_idx, &excluded_layers, options)
                .expect("page must extract")
                .text
        })
        .collect();
    assert!(
        sequential.iter().all(|page| !page.trim().is_empty()),
        "fixture pages must carry text, otherwise this test proves nothing"
    );

    let (collected, _) = extract_all_page_texts(&doc.doc, options, None).expect("collecting every page must succeed");
    assert_eq!(
        collected, sequential,
        "the collected page texts must match a page-by-page run, page for page"
    );

    let (content, _, _, _) =
        extract_text_from_native_document(&mut doc, None, None, margins).expect("fast path must succeed");
    // The separator is spelled out rather than read from `PAGE_SEPARATOR`: an assertion
    // built from the same constant the code writes cannot fail when that constant
    // changes, which is the one thing every consumer's byte offsets depend on. ~keep
    assert_eq!(
        content,
        sequential.join("\n\n"),
        "fast path must concatenate pages in order, separated by one blank line"
    );
    assert_eq!(
        pagemark_sequence(&content),
        (1..=page_count).collect::<Vec<_>>(),
        "page markers must appear in ascending page order"
    );

    let page_config = PageConfig {
        extract_pages: true,
        ..PageConfig::default()
    };
    let (tracked, boundaries, pages, _) =
        extract_text_from_native_document(&mut doc, Some(&page_config), None, margins)
            .expect("tracking path must succeed");
    let boundaries = boundaries.expect("tracking path must report boundaries");
    let pages = pages.expect("tracking path must report page contents");
    assert_eq!(boundaries.len(), page_count);
    assert_eq!(pages.len(), page_count);

    for (page_idx, boundary) in boundaries.iter().enumerate() {
        assert_eq!(boundary.page_number, (page_idx + 1) as u32);
        let slice = &tracked[boundary.byte_start..boundary.byte_end];
        assert_eq!(
            slice,
            sequential[page_idx],
            "boundary {} must slice out its own page",
            page_idx + 1
        );
        assert_eq!(pages[page_idx].content, sequential[page_idx]);
        assert_eq!(pages[page_idx].page_number, (page_idx + 1) as u32);
    }
}

#[test]
fn native_page_text_stops_before_work_when_cancelled() {
    let pdf = build_paged_text_pdf(2, 10);
    let doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let token = crate::cancellation::CancellationToken::new();
    token.cancel();

    let error = extract_all_page_texts(&doc.doc, NativePageTextOptions::default(), Some(&token))
        .expect_err("a cancelled extraction must not read any page text");

    assert!(matches!(error, PdfError::Cancelled));
}

#[test]
fn native_page_text_returns_the_finished_pages_when_the_time_limit_stops_it() {
    let pdf = build_paged_text_pdf(4, 10);
    let doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let (all_pages, _) = extract_all_page_texts(&doc.doc, NativePageTextOptions::default(), None)
        .expect("an unlimited extraction must succeed");
    assert_eq!(all_pages.len(), 4);

    let token = crate::cancellation::CancellationToken::new();
    let (finished, _) =
        extract_page_texts_until(&doc.doc, NativePageTextOptions::default(), Some(&token), |page_idx| {
            page_idx >= 2
        })
        .expect("a stop is not an error");

    assert_eq!(
        finished.len(),
        all_pages.len(),
        "unread pages are padded to keep page order"
    );
    assert_eq!(
        finished[..2],
        all_pages[..2],
        "the pages read before the stop must be returned"
    );
    assert!(finished[2..].iter().all(String::is_empty));
    assert_eq!(token.first_unread_page(), Some(3));
    assert!(!token.page_loop_running(), "the loop's mark ends with the loop");
    assert!(!token.is_cancelled());
}

#[test]
fn tracked_text_of_a_stopped_extraction_keeps_every_page_boundary() {
    let pdf = build_paged_text_pdf(3, 10);
    let doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let token = crate::cancellation::CancellationToken::new();
    token.request_stop();
    let config = PageConfig {
        extract_pages: true,
        insert_page_markers: true,
        ..Default::default()
    };

    let (content, boundaries, pages, _) =
        extract_text_with_tracking(&doc, &config, NativePageTextOptions::default(), Some(&token))
            .expect("a stop is not an error");

    let boundaries = boundaries.expect("boundaries are always tracked");
    assert_eq!(boundaries.len(), 3);
    for (idx, boundary) in boundaries.iter().enumerate() {
        assert_eq!(boundary.page_number, (idx + 1) as u32);
        assert_eq!(boundary.byte_start, boundary.byte_end, "an unread page has no text");
    }
    let markers: Vec<String> = (1..=3)
        .map(|n| config.marker_format.replace("{page_num}", &n.to_string()))
        .collect();
    assert_eq!(
        content,
        markers.concat(),
        "every page keeps its marker and nothing else"
    );
    let pages = pages.expect("page contents were requested");
    assert_eq!(pages.len(), 3);
    for page in &pages {
        assert!(page.content.is_empty());
        assert_eq!(page.is_blank, None, "an unread page is not known to be blank");
    }
}

#[test]
fn tracked_text_of_an_unstopped_extraction_reports_blank_state() {
    let pdf = build_paged_text_pdf(2, 10);
    let doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let token = crate::cancellation::CancellationToken::new();
    let config = PageConfig {
        extract_pages: true,
        ..Default::default()
    };

    let (_, boundaries, pages, _) =
        extract_text_with_tracking(&doc, &config, NativePageTextOptions::default(), Some(&token))
            .expect("extraction succeeds");

    assert_eq!(boundaries.expect("boundaries").len(), 2);
    assert!(pages.expect("pages").iter().all(|page| page.is_blank == Some(false)));
}

#[test]
fn native_page_text_returns_nothing_unread_when_stopped_before_the_first_page() {
    let pdf = build_paged_text_pdf(2, 10);
    let doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let token = crate::cancellation::CancellationToken::new();
    token.request_stop();

    let (finished, _) = extract_all_page_texts(&doc.doc, NativePageTextOptions::default(), Some(&token))
        .expect("a stop is not an error");

    assert_eq!(finished.len(), 2);
    assert!(finished.iter().all(String::is_empty));
    assert_eq!(token.first_unread_page(), Some(1));
}

/// #3029: the scan grade re-reads every page of the document. A text loop the time limit cut
/// short must not pay for it, or the stage outlasts the grace and the pages read are lost.
#[test]
fn metadata_of_a_text_loop_cut_short_by_the_time_limit_skips_the_scan_grade() {
    let pdf = build_paged_text_pdf(3, 10);
    let config_with = |token: &crate::cancellation::CancellationToken| ExtractionConfig {
        runtime: crate::core::config::ExtractionRuntime::with_token(token.clone()),
        ..Default::default()
    };

    let finished = crate::cancellation::CancellationToken::new();
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let (_, _, _, graded, _) = extract_text_and_metadata(&mut doc, Some(&config_with(&finished)))
        .expect("an unlimited extraction must succeed");
    assert!(
        graded.pdf_specific.scanned_confidence.is_some(),
        "control: a finished text loop is graded"
    );

    let cut_short = crate::cancellation::CancellationToken::new();
    cut_short.request_stop();
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let (_, _, _, skipped, _) =
        extract_text_and_metadata(&mut doc, Some(&config_with(&cut_short))).expect("a stop is not an error");
    assert!(
        cut_short.cut_short_by_time_limit(),
        "the stop must have cut the loop short"
    );
    assert_eq!(skipped.pdf_specific.scanned_confidence, None);
    assert_eq!(skipped.pdf_specific.scanned_pages, None);
    assert_eq!(
        skipped.pdf_specific.page_count,
        Some(3),
        "the cheap metadata is still read"
    );
}

#[test]
fn scan_grade_is_kept_when_ocr_or_pdf_metadata_can_use_it() {
    let pdf = build_paged_text_pdf(2, 10);
    let mut expected_text = None;
    for (disable_ocr, ocr_enabled, extract_metadata, graded) in [
        (false, None, true, true),
        (false, None, false, cfg!(feature = "ocr-pipeline")),
        (true, None, true, true),
        (true, None, false, false),
        (false, Some(false), false, false),
    ] {
        let config = ExtractionConfig {
            ocr_mode: if disable_ocr {
                crate::OcrMode::Disabled
            } else {
                crate::OcrMode::Auto
            },
            ocr: ocr_enabled.map(|enabled| crate::core::config::OcrConfig {
                enabled,
                ..Default::default()
            }),
            pdf_options: Some(crate::core::config::PdfConfig {
                extract_metadata,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
        let (text, _, _, metadata, _) =
            extract_text_and_metadata(&mut doc, Some(&config)).expect("extraction must succeed");
        assert_eq!(metadata.pdf_specific.scanned_confidence.is_some(), graded);
        assert_eq!(metadata.pdf_specific.scanned_pages.is_some(), graded);
        assert_eq!(metadata.pdf_specific.page_count, Some(2));
        assert!(!text.trim().is_empty());
        assert_eq!(&text, expected_text.get_or_insert_with(|| text.clone()));
    }
}

/// #1744: the provenance pass in `pdf/scan_detect.rs` used to read every page's text a
/// second time to grade its fabricated-mapping ratio, after the main text pass had already
/// read the same raw spans once. `extract_text_and_metadata` must now carry those spans'
/// counts forward instead, so the whole-document separate read
/// (`scan_detect::fabricated_provenance_page_indices`) is never reached for a document with
/// no excluded optional-content layers — the common case.
///
/// [`FABRICATED_PROVENANCE_SECOND_PASS_CALLS`](crate::pdf::scan_detect::FABRICATED_PROVENANCE_SECOND_PASS_CALLS)
/// is incremented only inside that whole-document function, so a count of zero after this
/// call proves the second read did not happen, not just that the final numbers happen to
/// agree. The expected page list is computed independently, on its own document handle,
/// before the counter is reset, so computing it cannot mask a regression.
///
/// The counter is thread-local (issue #1752 review): a process-global counter was
/// incremented by ANY test in the binary reaching `fabricated_provenance_page_indices` via
/// the production path, not only `#[serial]`-marked siblings -- `#[serial]` excludes other
/// `#[serial]` tests, not the hundreds of ordinary ones. `extract_text_and_metadata` below
/// runs synchronously on this test's own thread, so its thread-local counter observes
/// exactly this call graph. ~keep
#[test]
#[serial_test::serial]
fn provenance_is_not_read_a_second_time_for_a_document_with_no_excluded_layers() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../test_documents/pdf/non_ascii_text.pdf");
    let bytes = std::fs::read(&path).expect("corpus document must read");
    let thresholds = crate::core::config::OcrQualityThresholds::default();

    let baseline_doc = NativeDocument::open_bytes(&bytes).expect("corpus document must open");
    let expected_fabricated: Vec<u32> = crate::pdf::scan_detect::fabricated_provenance_page_indices(
        &baseline_doc.doc,
        thresholds.min_provenance_fallback_ratio,
        thresholds.min_total_non_whitespace,
    )
    .into_iter()
    .map(|index| index as u32 + 1)
    .collect();
    assert!(
        !expected_fabricated.is_empty(),
        "fixture must fabricate at least one page for this test to mean anything"
    );

    crate::pdf::scan_detect::FABRICATED_PROVENANCE_SECOND_PASS_CALLS
        .with(|counter| counter.store(0, std::sync::atomic::Ordering::SeqCst));

    let mut doc = NativeDocument::open_bytes(&bytes).expect("corpus document must open a second time");
    let (_, _, _, metadata, _) = extract_text_and_metadata(&mut doc, None).expect("extraction must succeed");

    assert_eq!(
        crate::pdf::scan_detect::FABRICATED_PROVENANCE_SECOND_PASS_CALLS
            .with(|counter| counter.load(std::sync::atomic::Ordering::SeqCst)),
        0,
        "extract_text_and_metadata must not read every page's text a second time for provenance (issue #1744)"
    );
    assert_eq!(
        metadata.pdf_specific.fabricated_text_pages,
        Some(expected_fabricated),
        "fabricated_text_pages must match the pre-#1744 page-by-page computation exactly"
    );
}

/// GH#1801: the redirect is suppressed only when a real population of lines outside the
/// band agrees the split is already the gutter. Pins all three terms of that gate, because
/// each one alone admits a page the other two reject: the population floor (an empty
/// out-of-band set reports agreement it never measured), the absolute cap, and the rate.
#[test]
fn gh1801_out_of_band_agreement_needs_a_population_and_a_low_rate() {
    const SPLIT_X: f32 = 225.0;
    const MIN_GUTTER: f32 = 20.0;
    const FURNITURE_WIDTH: f32 = 400.0;

    let mut spans: Vec<TextSpan> = Vec::new();
    let mut lines: Vec<SpanLine> = Vec::new();
    let mut band: Vec<SpanLine> = Vec::new();

    // A full-width table: every row straddles the split, so every row disagrees with it.
    // These are the band, and the gate must ignore them -- they are the reason the corridor
    // search was scoped to a band in the first place (GH#1762).
    for row in 0..3 {
        let y = 700.0 - row as f32 * 10.0;
        let first = spans.len();
        spans.push(span_with_width("left cell", 50.0, y, 150.0, 7.0, 7.0));
        spans.push(span_with_width("right cell", 250.0, y, 150.0, 7.0, 7.0));
        let line = vec![first, first + 1];
        lines.push(line.clone());
        band.push(line);
    }

    // Two columns of prose below it. Each line lies wholly on one side of the split, so it
    // neither crosses it nor holds it inside one of its own gaps: it agrees.
    for row in 0..8 {
        let y = 600.0 - row as f32 * 10.0;
        for column_x in [50.0f32, 250.0] {
            let first = spans.len();
            spans.push(span_with_width("prose", column_x, y, 150.0, 7.0, 7.0));
            lines.push(vec![first]);
        }
    }

    let (outside, disagreeing) =
        out_of_band_split_agreement(&spans, &lines, &band, FURNITURE_WIDTH, MIN_GUTTER, SPLIT_X);
    assert_eq!(
        (outside, disagreeing),
        (16, 0),
        "the sixteen prose lines are outside the band and all agree; the three table rows are in it"
    );
    assert!(
        outside >= MIN_DENSE_COLUMN_SPLIT_LINES
            && disagreeing < MIN_DENSE_COLUMN_SPLIT_LINES
            && disagreeing as f32 <= outside as f32 * MAX_OUT_OF_BAND_SPLIT_DISAGREEMENT_FRACTION,
        "a page whose prose agrees must keep its split"
    );

    // The rate term is load-bearing on its own: three straddling lines are still under the
    // absolute cap of six, but 3 of 19 is 15.8% -- above the 8% a real gutter shows.
    let mut with_straddlers = lines.clone();
    for row in 0..3 {
        let first = spans.len();
        spans.push(span_with_width(
            "a full width caption",
            50.0,
            500.0 - row as f32 * 10.0,
            350.0,
            7.0,
            7.0,
        ));
        with_straddlers.push(vec![first]);
    }
    let (outside, disagreeing) =
        out_of_band_split_agreement(&spans, &with_straddlers, &band, FURNITURE_WIDTH, MIN_GUTTER, SPLIT_X);
    assert_eq!((outside, disagreeing), (19, 3), "the three captions cross the split");
    assert!(
        disagreeing < MIN_DENSE_COLUMN_SPLIT_LINES,
        "the absolute cap alone would still keep this split"
    );
    assert!(
        disagreeing as f32 > outside as f32 * MAX_OUT_OF_BAND_SPLIT_DISAGREEMENT_FRACTION,
        "the rate term is what redirects it"
    );

    // The documented trap: when the band is the whole page there is nothing outside it, and
    // a disagreement count of zero means nothing was examined rather than everyone agreeing.
    let (outside, disagreeing) =
        out_of_band_split_agreement(&spans, &lines, &lines, FURNITURE_WIDTH, MIN_GUTTER, SPLIT_X);
    assert_eq!(
        (outside, disagreeing),
        (0, 0),
        "no line is outside a band that is the page"
    );
    assert!(
        outside < MIN_DENSE_COLUMN_SPLIT_LINES,
        "the population floor must reject a vacuous agreement"
    );
}

/// GH#1752: `page_boundaries_required` must widen boundary tracking to the two per-page OCR
/// settings without changing behaviour for any caller that leaves them unset. This is the
/// load-bearing assertion for that: with both settings at their default `None`, boundary
/// tracking must stay off, because `None == Some(true)` is always false and the widened
/// predicate must reduce byte-for-byte to the pre-GH#1752 predicate (`force_ocr_pages`
/// non-empty or `ocr.is_some()`).
#[test]
fn page_boundaries_required_default_config_stays_on_the_fast_path() {
    let pdf = build_paged_text_pdf(2, 3);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let margins = PageMarginFractions::default();
    let config = ExtractionConfig::default();

    let (_, boundaries, _, _) =
        extract_text_from_native_document(&mut doc, None, Some(&config), margins).expect("extraction must succeed");

    assert!(
        boundaries.is_none(),
        "a default config must stay on the fast path with no boundaries -- this is what \
             proves the widening is byte-identical to the pre-GH#1752 predicate at defaults"
    );
}

#[cfg(feature = "ocr-pipeline")]
#[test]
fn page_boundaries_required_force_ocr_retains_offsets_without_page_contents() {
    let pdf = build_paged_text_pdf(2, 3);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let config = ExtractionConfig {
        ocr_mode: crate::OcrMode::Force,
        ..ExtractionConfig::default()
    };

    let (text, boundaries, pages, _) =
        extract_text_from_native_document(&mut doc, None, Some(&config), PageMarginFractions::default())
            .expect("extraction must succeed");

    assert!(pages.is_none());
    let boundaries = boundaries.expect("forced OCR needs native page offsets");
    assert_eq!(boundaries.len(), 2);
    for boundary in boundaries {
        assert!(!text[boundary.byte_start..boundary.byte_end].trim().is_empty());
    }
}

#[test]
fn page_boundaries_required_ocr_block_alone_enables_boundaries() {
    let pdf = build_paged_text_pdf(2, 3);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let margins = PageMarginFractions::default();
    let config = ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig::default()),
        ..ExtractionConfig::default()
    };

    let (_, boundaries, _, _) =
        extract_text_from_native_document(&mut doc, None, Some(&config), margins).expect("extraction must succeed");

    assert!(
        boundaries.is_some(),
        "an `ocr` block alone must enable boundary tracking"
    );
}

/// GH#1752: the actual regression this ticket fixes -- before the widening, this configuration
/// left `needs_boundaries` `false` because the old predicate only checked `config.ocr.is_some()`.
#[test]
fn page_boundaries_required_near_empty_fallback_alone_enables_boundaries() {
    let pdf = build_paged_text_pdf(2, 3);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let margins = PageMarginFractions::default();
    let config = ExtractionConfig {
        ocr_near_empty_fallback: Some(true),
        ..ExtractionConfig::default()
    };

    let (_, boundaries, _, _) =
        extract_text_from_native_document(&mut doc, None, Some(&config), margins).expect("extraction must succeed");

    assert!(
        boundaries.is_some(),
        "ocr_near_empty_fallback = Some(true) without an `ocr` block must still enable \
             boundary tracking (GH#1752)"
    );
}

/// GH#1752: same regression as above, for the sibling setting.
#[test]
fn page_boundaries_required_scanned_page_quality_gate_alone_enables_boundaries() {
    let pdf = build_paged_text_pdf(2, 3);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let margins = PageMarginFractions::default();
    let config = ExtractionConfig {
        ocr_scanned_page_quality_gate: Some(true),
        ..ExtractionConfig::default()
    };

    let (_, boundaries, _, _) =
        extract_text_from_native_document(&mut doc, None, Some(&config), margins).expect("extraction must succeed");

    assert!(
        boundaries.is_some(),
        "ocr_scanned_page_quality_gate = Some(true) without an `ocr` block must still \
             enable boundary tracking (GH#1752)"
    );
}

#[test]
fn page_boundaries_required_ocr_block_wins_even_with_settings_explicitly_off() {
    let pdf = build_paged_text_pdf(2, 3);
    let mut doc = NativeDocument::open_bytes(&pdf).expect("fixture must open");
    let margins = PageMarginFractions::default();
    let config = ExtractionConfig {
        ocr: Some(crate::core::config::OcrConfig::default()),
        ocr_near_empty_fallback: Some(false),
        ocr_scanned_page_quality_gate: Some(false),
        ..ExtractionConfig::default()
    };

    let (_, boundaries, _, _) =
        extract_text_from_native_document(&mut doc, None, Some(&config), margins).expect("extraction must succeed");

    assert!(
        boundaries.is_some(),
        "an `ocr` block alone is still sufficient; Some(false) on the sibling settings \
             does not take anything away"
    );
}
