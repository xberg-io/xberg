use super::{LayerFirst, MisreadOcrRow, finish_mixed_layer_prepend, flat_ocr_page_document};

fn layer(lines: &str) -> LayerFirst {
    LayerFirst {
        band_rule: false,
        lines: lines.into(),
        lost_glyphs: 0,
        source_layer: lines.into(),
        row_regions: Vec::new(),
        misread_ocr_rows: Vec::new(),
    }
}

fn misread(key: &str, native_key: &str) -> MisreadOcrRow {
    MisreadOcrRow {
        page: None,
        line: None,
        bbox: None,
        key: key.into(),
        native_key: native_key.into(),
    }
}

/// Run the restore on a flat page and on its structured page; both must agree.
fn restore(ocr: &str, first: &LayerFirst) -> (String, Vec<String>) {
    let mut flat = ocr.to_owned();
    let mut structured = flat_ocr_page_document(ocr);
    finish_mixed_layer_prepend(&mut flat, Some(&mut structured), first);
    let elements = structured
        .elements
        .iter()
        .map(|element| element.text.to_string())
        .collect();
    (flat, elements)
}

fn restore_flat(ocr: &str, first: &LayerFirst) -> String {
    let mut flat = ocr.to_owned();
    finish_mixed_layer_prepend(&mut flat, None, first);
    flat
}

fn count(text: &str, word: &str) -> usize {
    text.split_whitespace().filter(|token| *token == word).count()
}

const TABLE: &str = "Widget 12\nGadget 40";

#[test]
fn a_restored_row_whose_words_the_ocr_text_holds_writes_nothing() {
    let first = layer("Widget 12 Gadget 40");
    let (flat, elements) = restore(TABLE, &first);
    assert_eq!(flat, TABLE);
    assert_eq!(elements.join("\n"), TABLE);
    assert_eq!(restore_flat(TABLE, &first), TABLE);
    for word in ["Widget", "12", "Gadget", "40"] {
        assert_eq!(count(&flat, word), 1, "{word} in {flat:?}");
    }
}

#[test]
fn a_restored_row_with_one_uncovered_word_is_written_whole() {
    let first = layer("Widget 12 Gadget 40 Sprocket");
    let (flat, elements) = restore(TABLE, &first);
    assert_eq!(flat, "Widget 12 Gadget 40 Sprocket\n\nWidget 12\nGadget 40");
    assert_eq!(
        elements.first().map(String::as_str),
        Some("Widget 12 Gadget 40 Sprocket")
    );
    assert_eq!(elements.len(), 2, "{elements:?}");
    assert_eq!(restore_flat(TABLE, &first), flat);
}

#[test]
fn a_token_read_differently_in_one_run_is_written_whole() {
    let ocr = "ZK9Q.ab@\ntotal";
    let first = layer("ZK9Q.ab2 total");
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, "ZK9Q.ab2 total\n\nZK9Q.ab@\ntotal");
    assert_eq!(elements.first().map(String::as_str), Some("ZK9Q.ab2 total"));
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn a_native_row_with_another_sign_is_written_beside_the_ocr_row() {
    let first = layer("Total -100");
    let (flat, _) = restore("Total 100", &first);
    assert_eq!(flat, "Total -100\n\nTotal 100");
    assert_eq!((count(&flat, "-100"), count(&flat, "100")), (1, 1));
    assert_eq!(restore_flat("Total 100", &first), flat);
}

#[test]
fn a_native_row_is_written_beside_the_ocr_row_that_misreads_a_word_of_it() {
    let ocr = "The committeex met on Tuesday";
    let first = layer("The committee met on Tuesday");
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, "The committee met on Tuesday\n\nThe committeex met on Tuesday");
    assert_eq!(elements.len(), 2, "{elements:?}");
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn clause_punctuation_does_not_make_a_word_another_word() {
    let first = layer("Total, (100).");
    let (flat, _) = restore("Total 100", &first);
    assert_eq!(flat, "Total 100");
    assert_eq!(restore_flat("Total 100", &first), flat);
}

// The text layer is exact for case; OCR is not. An OCR copy that matches a layer row only when
// case is ignored misreads it: the row is written, and an OCR line the row fills leaves the page.
#[test]
fn an_ocr_line_that_differs_from_a_row_only_in_case_is_replaced_by_the_row() {
    let first = layer("TOTAL (100)");
    let (flat, elements) = restore("Total 100", &first);
    assert_eq!(flat, "TOTAL (100)");
    assert_eq!(elements, ["TOTAL (100)"]);
    assert_eq!(restore_flat("Total 100", &first), flat);
}

#[test]
fn an_ocr_line_with_other_words_stays_beside_a_row_it_misreads_in_case() {
    let ocr = "AKA AlSO KNOWN AS 30\nOther line";
    let first = layer("Also Known As");
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, format!("Also Known As\n\n{ocr}"));
    assert_eq!(elements.first().map(String::as_str), Some("Also Known As"));
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn a_copy_that_misreads_a_row_in_case_covers_one_row_only() {
    let first = layer("Also Known As\nAlso Known As");
    let (flat, _) = restore("ALSO KNOWN AS\nrest", &first);
    assert_eq!(count(&flat, "Also"), 2, "{flat:?}");
}

#[test]
fn a_copy_with_the_case_of_the_row_covers_it_beside_one_that_misreads_it() {
    let first = layer("Also Known As");
    let (flat, _) = restore("ALSO KNOWN AS\nAlso Known As", &first);
    assert_eq!(flat, "ALSO KNOWN AS\nAlso Known As");
}

#[test]
fn a_run_that_misreads_a_row_in_case_is_spent_for_every_later_row() {
    let first = layer("Also Known As\nAlso Known As");
    let ocr = "ALSO KNOWN AS\nalso known as\nrest";
    assert_eq!(restore_flat(ocr, &first), "Also Known As\nAlso Known As\n\nrest");
}

#[test]
fn lines_that_differ_only_in_case_leave_the_flat_text_and_the_page_together() {
    let first = layer("Also Known As\nAlso Known As");
    let ocr = "ALSO KNOWN AS\nalso known as\nrest";
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, "Also Known As\nAlso Known As\n\nrest");
    assert_eq!(elements.join("\n"), "Also Known As\nAlso Known As\nrest");
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn identical_ocr_lines_leave_one_for_each_row_they_misread() {
    let first = layer("TOTAL 100\nTOTAL 100");
    let (flat, elements) = restore("Total 100\nTotal 100", &first);
    assert_eq!(flat, "TOTAL 100\nTOTAL 100");
    assert_eq!(elements.join("\n"), "TOTAL 100\nTOTAL 100");

    let first = layer("TOTAL 100");
    let (flat, elements) = restore("Total 100\nTotal 100", &first);
    assert_eq!(flat, "TOTAL 100\n\nTotal 100");
    assert_eq!(elements.join("\n"), "TOTAL 100\nTotal 100");
}

#[test]
fn a_filled_line_the_page_does_not_hold_the_same_number_of_times_stays_in_both() {
    let first = layer("TOTAL 100");
    let ocr = "Total 100\nTotal 100";
    let mut flat = ocr.to_owned();
    let mut structured = flat_ocr_page_document("Total 100");
    finish_mixed_layer_prepend(&mut flat, Some(&mut structured), &first);
    assert_eq!(flat, "TOTAL 100\n\nTotal 100\nTotal 100");
    let elements: Vec<String> = structured
        .elements
        .iter()
        .map(|element| element.text.to_string())
        .collect();
    assert_eq!(elements, ["TOTAL 100", "Total 100"]);
}

#[test]
fn a_copy_that_a_row_not_restored_holds_does_not_cover_a_restored_word() {
    let mut first = layer("Total 100");
    first.source_layer = "Total 100\nTotal 100".into();
    let (flat, _) = restore("Total 100", &first);
    assert_eq!(flat, "Total 100\n\nTotal 100");
    assert_eq!(count(&flat, "100"), 2);
}

#[test]
fn a_row_that_repeats_a_word_the_ocr_text_holds_once_is_written_whole() {
    let first = layer("alpha beta alpha");
    let (flat, _) = restore("alpha beta", &first);
    assert_eq!(flat, "alpha beta alpha\n\nalpha beta");
    assert_eq!(count(&flat, "alpha"), 3);
    let (flat, _) = restore("gamma delta", &first);
    assert_eq!(flat, "alpha beta alpha\n\ngamma delta");
}

#[test]
fn a_page_with_no_ocr_copy_keeps_every_restored_row_byte_for_byte() {
    let first = layer("  Native  row\n  indented\n\n  Second paragraph  ");
    let ocr = "  OCR text\nwith spacing  \n";
    let (flat, _) = restore(ocr, &first);
    assert_eq!(
        flat.as_bytes(),
        b"  Native  row\n  indented\n\n  Second paragraph  \n\n  OCR text\nwith spacing  \n"
    );
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn a_row_of_short_tokens_is_written_whole() {
    let first = layer("A 1 B 2");
    let (flat, _) = restore("Widget 12", &first);
    assert_eq!(flat, "A 1 B 2\n\nWidget 12");
}

#[test]
fn a_misread_ocr_row_does_not_cover_the_native_row_that_replaces_it() {
    let ocr = "Revenue 125O\nOther line";
    let mut first = layer("Revenue 1250");
    first.misread_ocr_rows.push(misread("revenue 125o", "revenue 1250"));
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, "Revenue 1250\n\nOther line");
    assert_eq!(elements.join("\n"), "Revenue 1250\nOther line");
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn a_structured_page_keeps_a_misread_row_when_the_budget_leaves_nothing_to_write() {
    let ocr = "Revenue 125O\nRevenue 1250 total";
    let mut first = layer("Revenue 1250");
    first.misread_ocr_rows.push(misread("revenue 125o", "revenue 1250"));
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, ocr);
    assert_eq!(elements.join("\n"), ocr);
}

fn sorted_words<'a>(texts: impl IntoIterator<Item = &'a str>) -> Vec<&'a str> {
    let mut words: Vec<&str> = texts.into_iter().flat_map(str::split_whitespace).collect();
    words.sort_unstable();
    words
}

/// The flat text is `expected_flat`, and the structured document writes the same words as it. ~keep
fn assert_routes_agree(ocr: &str, first: &LayerFirst, expected_flat: &str) {
    let (flat, elements) = restore(ocr, first);
    assert_eq!(flat, expected_flat);
    assert_eq!(
        sorted_words(elements.iter().map(String::as_str)),
        sorted_words([flat.as_str()]),
        "document {elements:?} against flat text {flat:?}"
    );
    assert_eq!(restore_flat(ocr, first), flat);
}

#[test]
fn a_page_writes_the_same_rows_in_its_document_and_its_flat_text() {
    let first = layer("Widget 12\nSprocket 5");
    assert_routes_agree(TABLE, &first, "Sprocket 5\n\nWidget 12\nGadget 40");
}

#[test]
fn a_misread_ocr_row_leaves_both_routes_when_its_words_cover_the_native_row() {
    let mut first = layer("Total (12)");
    first.misread_ocr_rows.push(misread("total 12", "total (12)"));
    assert_routes_agree("Total 12\nOther line", &first, "Total (12)\n\nOther line");
}

#[test]
fn one_ocr_copy_of_a_row_covers_one_restored_row_only() {
    let first = layer("Widget 12\nWidget 12");
    assert_routes_agree(TABLE, &first, "Widget 12\n\nWidget 12\nGadget 40");
    assert_routes_agree("Widget 12\nWidget 12", &first, "Widget 12\nWidget 12");
}

#[test]
fn a_one_character_value_the_ocr_read_differently_is_written() {
    let first = layer("Total 5 3");
    assert_routes_agree("Total 6 3", &first, "Total 5 3\n\nTotal 6 3");
    let (flat, _) = restore("Total 6 3", &first);
    assert_eq!((count(&flat, "5"), count(&flat, "6")), (1, 1));
}

#[test]
fn one_character_tokens_the_ocr_text_holds_cover_the_row() {
    assert_routes_agree("A 1\nB 2", &layer("A 1 B 2"), "A 1\nB 2");
}

#[test]
fn a_token_with_no_letter_or_digit_is_not_a_word() {
    assert_routes_agree("Total", &layer("Total --"), "Total");
}

#[test]
fn blank_rows_left_by_a_dropped_row_do_not_stay() {
    let leading = layer("Widget 12\n\nGadget 40\n\nSprocket 5");
    assert_eq!(restore_flat(TABLE, &leading), "Sprocket 5\n\nWidget 12\nGadget 40");
    let trailing = layer("Sprocket 5\n\nWidget 12");
    assert_eq!(restore_flat(TABLE, &trailing), "Sprocket 5\n\nWidget 12\nGadget 40");
}

#[test]
fn a_row_whose_words_the_ocr_text_holds_in_other_places_is_written_whole() {
    let first = layer("a mass fraction of 10 % but not: 10 % (m/m)");
    let ocr = "mass of the sample\nit is 10 % or 10 % but\nnot: a fraction (m/m)";
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, format!("{}\n\n{ocr}", first.lines));
    assert_eq!(elements.first().map(String::as_str), Some(first.lines.as_str()));
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn a_row_the_ocr_text_holds_over_two_lines_is_dropped() {
    let first = layer("35 cm x 48 cm 1MHz to 10 MHz");
    assert_routes_agree("35 cm x 48 cm\n1MHz to 10 MHz", &first, "35 cm x 48 cm\n1MHz to 10 MHz");
}

#[test]
fn a_row_in_another_word_order_than_the_ocr_text_is_written_whole() {
    let first = layer("Gadget 40 Widget 12");
    assert_routes_agree(TABLE, &first, "Gadget 40 Widget 12\n\nWidget 12\nGadget 40");
}

fn element_texts(doc: &crate::types::internal::InternalDocument) -> Vec<String> {
    doc.elements.iter().map(|element| element.text.to_string()).collect()
}

#[test]
fn a_filled_line_inside_a_heading_stays_in_both_outputs() {
    use crate::types::internal::ElementKind;
    let first = layer("TOTAL 100");
    let ocr = "Total 100\nother";
    let mut flat = ocr.to_owned();
    let mut structured = flat_ocr_page_document(ocr);
    structured.elements[0].kind = ElementKind::Heading { level: 2 };
    finish_mixed_layer_prepend(&mut flat, Some(&mut structured), &first);
    assert_eq!(flat, "TOTAL 100\n\nTotal 100\nother");
    assert_eq!(element_texts(&structured), ["TOTAL 100", "Total 100\nother"]);
}

#[test]
fn a_run_that_fills_a_line_names_it_once() {
    let first = layer("TOTAL 100");
    let written = super::restored_row_budget::without_covered_words(&first, "Total 100", &ahash::AHashSet::new());
    assert_eq!(written.misread_ocr_rows.len(), 1, "{:?}", written.misread_ocr_rows);
}

#[test]
fn a_filled_line_pairs_with_the_structured_line_of_its_own_page() {
    let first = layer("TOTAL 100");
    let mut structured = flat_ocr_page_document("Total 100\n\nTotal 100");
    for (element, page) in structured.elements.iter_mut().zip([1, 2]) {
        element.page = Some(page);
    }
    let mut flat = "Total 100".to_owned();
    super::finish_layer_prepend_on_page(&mut flat, Some(&mut structured), Some(2), &first);
    assert_eq!(flat, "TOTAL 100");
    let left: Vec<(String, Option<u32>)> = structured
        .elements
        .iter()
        .map(|element| (element.text.to_string(), element.page))
        .collect();
    assert_eq!(
        left,
        [("TOTAL 100".to_string(), Some(2)), ("Total 100".to_string(), Some(1))]
    );
}

#[test]
fn spaces_at_the_edges_of_a_line_do_not_keep_a_filled_line() {
    let first = layer("TOTAL 100");
    let mut flat = "  Total 100  ".to_owned();
    let mut structured = flat_ocr_page_document("Total 100");
    finish_mixed_layer_prepend(&mut flat, Some(&mut structured), &first);
    assert_eq!(flat, "TOTAL 100");
    assert_eq!(element_texts(&structured), ["TOTAL 100"]);

    let mut flat = "Total 100".to_owned();
    let mut structured = flat_ocr_page_document("Total 100");
    structured.elements[0].text = "  Total 100  ".into();
    finish_mixed_layer_prepend(&mut flat, Some(&mut structured), &first);
    assert_eq!(flat, "TOTAL 100");
    assert_eq!(element_texts(&structured), ["TOTAL 100"]);
}

fn row_box(row: usize) -> super::LineBox {
    let top = row as f32 * 12.0;
    super::LineBox {
        left: 0.0,
        top,
        right: 500.0,
        bottom: top + 10.0,
    }
}

/// A page whose layer rows sit on rows 0.. in order and whose OCR rows sit on the rows given. ~keep
fn boxed_page(layer: &[&str], ocr: &[(&str, usize)]) -> super::PageLineBoxes {
    super::PageLineBoxes {
        layer: layer
            .iter()
            .enumerate()
            .map(|(row, line)| super::LineAt::new(line, row_box(row)))
            .collect(),
        ocr: ocr
            .iter()
            .map(|(line, row)| super::LineAt::new(line, row_box(*row)))
            .collect(),
    }
}

/// The text of a boxed page after its native rows are restored, from the layer rows and the OCR rows. ~keep
fn restored_on_boxed_page(layer: &[&str], ocr: &[(&str, usize)]) -> String {
    let ocr_text = ocr.iter().map(|(line, _)| *line).collect::<Vec<_>>().join("\n");
    let boxes = boxed_page(layer, ocr);
    let first = super::layer_lines_to_put_first(
        &layer.join("\n"),
        &ocr_text,
        false,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(&boxes),
        super::PlainOcrRows::every(),
    )
    .expect("the misread row is restored");
    let mut flat = ocr_text;
    finish_mixed_layer_prepend(&mut flat, None, &first);
    flat
}

const BOXED_LAYER: [&str; 5] = ["Unit 495", "Gamma 12", "Delta 60", "Epsilon 81", "Zeta 93"];

#[test]
fn a_copy_on_a_line_the_row_does_not_own_does_not_cover_a_restored_row() {
    let flat = restored_on_boxed_page(
        &BOXED_LAYER,
        &[
            ("Unlt 495x", 0),
            ("Gamma 12", 1),
            ("Delta 60", 2),
            ("Epsilon 81", 3),
            ("Zeta 93", 4),
            ("Unit 495", 9),
        ],
    );
    assert_eq!(count(&flat, "Unit"), 2, "{flat:?}");
    assert_eq!(count(&flat, "495"), 2, "{flat:?}");
}

#[test]
fn a_restored_row_is_covered_by_words_the_ocr_text_reads_without_a_line_box() {
    let layer = ["Unit 495", "Gamma 12", "Delta 60", "Epsilon 81", "Zeta 93"];
    let ocr_text = "Unlt 495x\nGamma 12\nDelta 60\nEpsilon 81\nZeta 93\n| Unit | 495 | extra |";
    let mut boxes = boxed_page(
        &layer,
        &[("Unlt 495x", 0), ("Gamma 12", 1), ("Delta 60", 2), ("Epsilon 81", 3)],
    );
    boxes.ocr.push(super::LineAt::new("Zeta 93", row_box(4)));
    let first = super::layer_lines_to_put_first(
        &layer.join("\n"),
        ocr_text,
        false,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(&boxes),
        super::PlainOcrRows::every(),
    )
    .expect("the row is restored: no OCR row holds it whole");
    let mut flat = ocr_text.to_owned();
    finish_mixed_layer_prepend(&mut flat, None, &first);
    assert_eq!(count(&flat, "Unit"), 1, "{flat:?}");
}

fn layer_in(lines: &str, regions: Vec<Option<Vec<usize>>>) -> LayerFirst {
    LayerFirst {
        row_regions: regions,
        ..layer(lines)
    }
}

const REGION_PAGE: &str = "Unlt 495x\nGamma 12\nUnit 495";

fn written_in(regions: Vec<Option<Vec<usize>>>) -> String {
    let first = layer_in("Unit 495", regions);
    super::restored_row_budget::without_covered_words(&first, REGION_PAGE, &ahash::AHashSet::new()).lines
}

#[test]
fn a_copy_on_a_line_of_the_region_covers_the_row() {
    assert_eq!(written_in(vec![Some(vec![2])]), "");
}

#[test]
fn a_copy_on_a_line_outside_the_region_does_not_cover_the_row() {
    assert_eq!(written_in(vec![Some(vec![0, 1])]), "Unit 495");
}

#[test]
fn an_empty_region_holds_no_copy() {
    assert_eq!(written_in(vec![Some(Vec::new())]), "Unit 495");
}

#[test]
fn a_row_without_a_region_is_covered_by_a_copy_on_any_line() {
    assert_eq!(written_in(vec![None]), "");
    assert_eq!(written_in(Vec::new()), "");
}

#[test]
fn each_row_reads_its_own_region() {
    let first = layer_in("Unit 495\nUnit 495", vec![Some(vec![2]), Some(vec![0])]);
    let written = super::restored_row_budget::without_covered_words(&first, REGION_PAGE, &ahash::AHashSet::new()).lines;
    assert_eq!(written, "Unit 495");
}

#[test]
fn a_run_may_not_cross_from_the_region_into_a_line_outside_it() {
    let first = layer_in("Gamma 12 Unit", vec![Some(vec![0])]);
    let written =
        super::restored_row_budget::without_covered_words(&first, "Gamma 12\nUnit 495", &ahash::AHashSet::new()).lines;
    assert_eq!(written, "Gamma 12 Unit");
}

#[test]
fn a_run_may_not_start_on_a_line_outside_the_region_and_end_inside_it() {
    let first = layer_in("Unit 495", vec![Some(vec![1])]);
    let written = super::restored_row_budget::without_covered_words(&first, "Unit\n495", &ahash::AHashSet::new()).lines;
    assert_eq!(written, "Unit 495");
}

#[test]
fn a_run_on_the_lines_of_the_region_covers_the_row() {
    let first = layer_in("Unit 495", vec![Some(vec![0, 1])]);
    let written = super::restored_row_budget::without_covered_words(&first, "Unit\n495", &ahash::AHashSet::new()).lines;
    assert_eq!(written, "");
}

/// The restore of a page whose layer rows and OCR rows have the boxes given, from the OCR text `ocr_text`. ~keep
fn first_on_boxes(layer: &[&str], ocr_text: &str, boxes: &super::PageLineBoxes) -> LayerFirst {
    super::layer_lines_to_put_first(
        &layer.join("\n"),
        ocr_text,
        false,
        &crate::core::config::OcrQualityThresholds::default(),
        Some(boxes),
        super::PlainOcrRows::every(),
    )
    .expect("a row is restored")
}

/// A page where the layer row "Unit 495" has no box of its own and the OCR text holds its two words on two
/// lines far from every other row. ~keep
fn page_with_an_unplaced_row() -> (String, super::PageLineBoxes) {
    let ocr_text = "Unlt 495x\nGamma 12\nDelta 60\nEpsilon 81\nZeta 93\nUnit\n495".to_owned();
    let mut boxes = boxed_page(
        &BOXED_LAYER,
        &[
            ("Unlt 495x", 0),
            ("Gamma 12", 1),
            ("Delta 60", 2),
            ("Epsilon 81", 3),
            ("Zeta 93", 4),
            ("Unit", 9),
            ("495", 10),
        ],
    );
    boxes.layer.remove(0);
    (ocr_text, boxes)
}

#[test]
fn a_row_the_geometry_cannot_place_has_no_region_after_the_unboxed_lines_join() {
    let (ocr_text, boxes) = page_with_an_unplaced_row();
    let first = first_on_boxes(&BOXED_LAYER, &ocr_text, &boxes);
    assert_eq!(first.lines, "Unit 495");
    assert_eq!(first.row_regions, vec![None]);
    let mut flat = ocr_text;
    finish_mixed_layer_prepend(&mut flat, None, &first);
    assert_eq!(count(&flat, "Unit"), 1, "{flat:?}");
}

#[test]
fn a_row_whose_owning_line_has_no_line_in_the_ocr_text_has_no_region() {
    // The OCR rows hold "Unlt 495x" twice but the OCR text once: no row names its line.
    let ocr_text = "Unlt 495x\nGamma 12\nDelta 60\nEpsilon 81\nZeta 93\nUnit\n495";
    let boxes = boxed_page(
        &BOXED_LAYER,
        &[
            ("Unlt 495x", 0),
            ("Gamma 12", 1),
            ("Delta 60", 2),
            ("Epsilon 81", 3),
            ("Zeta 93", 4),
            ("Unit", 9),
            ("495", 10),
            ("Unlt 495x", 12),
        ],
    );
    let first = first_on_boxes(&BOXED_LAYER, ocr_text, &boxes);
    assert_eq!(first.lines, "Unit 495");
    assert_eq!(first.row_regions, vec![None]);
    let mut flat = ocr_text.to_owned();
    finish_mixed_layer_prepend(&mut flat, None, &first);
    assert_eq!(count(&flat, "Unit"), 1, "{flat:?}");
}

#[test]
fn a_copy_in_the_band_of_the_row_that_the_row_does_not_own_is_not_in_its_region() {
    // The copy sits half a row lower: its centre is in the band of the layer row, but it shares less than
    // half of the height of the row.
    let layer = ["Unit 495", "Gamma 12", "Delta 60", "Epsilon 81", "Zeta 93"];
    let ocr_text = "Unlt 495x\nGamma 12\nDelta 60\nEpsilon 81\nZeta 93\nUnit 495";
    let mut boxes = boxed_page(
        &layer,
        &[
            ("Unlt 495x", 0),
            ("Gamma 12", 1),
            ("Delta 60", 2),
            ("Epsilon 81", 3),
            ("Zeta 93", 4),
        ],
    );
    let mut shifted = row_box(0);
    shifted.top += 6.0;
    shifted.bottom += 6.0;
    boxes.ocr.push(super::LineAt::new("Unit 495", shifted));
    let first = first_on_boxes(&layer, ocr_text, &boxes);
    assert_eq!(first.lines, "Unit 495");
    let mut flat = ocr_text.to_owned();
    finish_mixed_layer_prepend(&mut flat, None, &first);
    assert_eq!(count(&flat, "Unit"), 2, "{flat:?}");
}
