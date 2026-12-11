use super::{LayerFirst, MisreadOcrRow, finish_mixed_layer_prepend, flat_ocr_page_document};

fn layer(lines: &str) -> LayerFirst {
    LayerFirst {
        lines: lines.into(),
        lost_glyphs: 0,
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
fn a_restored_row_with_one_uncovered_word_writes_only_that_word() {
    let first = layer("Widget 12 Gadget 40 Sprocket");
    let (flat, elements) = restore(TABLE, &first);
    assert_eq!(flat, "Sprocket\n\nWidget 12\nGadget 40");
    assert_eq!(elements.first().map(String::as_str), Some("Sprocket"));
    assert_eq!(elements.len(), 2, "{elements:?}");
    assert_eq!(restore_flat(TABLE, &first), flat);
}

#[test]
fn a_token_read_differently_in_one_run_writes_only_the_uncovered_run() {
    let ocr = "ZK9Q.ab@\ntotal";
    let first = layer("ZK9Q.ab2 total");
    let (flat, elements) = restore(ocr, &first);
    assert_eq!(flat, "ab2\n\nZK9Q.ab@\ntotal");
    assert_eq!(elements.first().map(String::as_str), Some("ab2"));
    assert_eq!(restore_flat(ocr, &first), flat);
}

#[test]
fn a_word_the_layer_repeats_is_written_as_often_as_the_ocr_text_lacks_it() {
    let first = layer("alpha beta alpha");
    let (flat, _) = restore("alpha beta", &first);
    assert_eq!(flat, "alpha\n\nalpha beta");
    assert_eq!(count(&flat, "alpha"), 2);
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
