//! The native band lines of a margin-only page that goes to OCR: they go first without a check that the
//! OCR text confirms them, and an OCR row that reads one of them again leaves the OCR text.

use super::{PlainOcrRows, band_layers, band_lines_to_put_first, layer_lines_absent_from_ocr, text_with_layer_first};

#[test]
fn a_confusable_identifier_leaves_only_its_spatially_owned_plain_row() {
    use super::{LineAt, LineBox, PageLineBoxes, band_lines_to_put_first_with_boxes};

    let rect = |top| LineBox {
        left: 10.0,
        top,
        right: 110.0,
        bottom: top + 10.0,
    };
    let native = "Footer form 11-B";
    let read = "Footer form 11-8\nBody text remains";
    let boxes = PageLineBoxes {
        layer: vec![LineAt::new(native, rect(80.0))],
        ocr: vec![
            LineAt::new("Footer form 11-8", rect(80.0)),
            LineAt::new("Body text remains", rect(20.0)),
        ],
    };
    let first =
        band_lines_to_put_first_with_boxes(native, read, PlainOcrRows::every(), &Default::default(), Some(&boxes))
            .expect("the native footer is restored");
    let text = text_with_layer_first(read, &first);
    assert_eq!(text.matches(native).count(), 1);
    assert!(!text.contains("11-8"));
    assert!(text.contains("Body text remains"));
}

#[test]
fn a_tall_second_owned_ocr_box_makes_the_match_ambiguous() {
    use super::{LineAt, LineBox, PageLineBoxes, band_lines_to_put_first_with_boxes};

    let rect = |top, bottom| LineBox {
        left: 10.0,
        top,
        right: 110.0,
        bottom,
    };
    let native = "Footer form 11-B";
    let read = "Footer form 11-8\nAnother line";
    let boxes = PageLineBoxes {
        layer: vec![LineAt::new(native, rect(80.0, 84.0))],
        ocr: vec![
            LineAt::new("Footer form 11-8", rect(80.0, 84.0)),
            LineAt::new("Another line", rect(68.0, 82.0)),
        ],
    };
    let first = band_lines_to_put_first_with_boxes(native, read, PlainOcrRows::every(), &Default::default(), Some(&boxes))
        .expect("the native footer remains");
    let text = text_with_layer_first(read, &first);
    assert_eq!(text.matches(native).count(), 1);
    assert!(text.contains("Footer form 11-8"), "ambiguous OCR stays");
    assert!(text.contains("Another line"));
}

#[test]
fn confusable_identifiers_at_other_places_and_different_numbers_stay() {
    use super::{LineAt, LineBox, PageLineBoxes, band_lines_to_put_first_with_boxes};

    let rect = |top| LineBox {
        left: 10.0,
        top,
        right: 110.0,
        bottom: top + 10.0,
    };
    for (native, read, read_top) in [
        ("Footer form 11-B", "Footer form 11-8", 20.0),
        ("Footer form 11-3", "Footer form 11-8", 80.0),
        ("Footer form 12-B", "Footer form 11-8", 80.0),
    ] {
        let boxes = PageLineBoxes {
            layer: vec![LineAt::new(native, rect(80.0))],
            ocr: vec![LineAt::new(read, rect(read_top))],
        };
        let first =
            band_lines_to_put_first_with_boxes(native, read, PlainOcrRows::every(), &Default::default(), Some(&boxes))
                .expect("the native row remains");
        let text = text_with_layer_first(read, &first);
        assert!(text.contains(native) && text.contains(read), "{text:?}");
    }
}

const HEADER: &str = "Quarterly Review 2025";
const BODY: &str = "The committee met on Tuesday to discuss the budget for the coming year.\n\
                    Members agreed that the library needs new shelving before the spring.";

fn page_text(layer: &str, read: &str) -> String {
    let first = band_lines_to_put_first(layer, read, PlainOcrRows::every(), &Default::default());
    first.map_or_else(|| read.to_string(), |first| text_with_layer_first(read, &first))
}

#[test]
fn a_band_line_the_ocr_text_lacks_goes_first_without_a_confirming_read() {
    let text = page_text(HEADER, BODY);
    assert!(text.starts_with(HEADER), "{text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[test]
fn a_band_line_the_ocr_text_holds_is_not_put_first_again() {
    let read = format!("{HEADER}\n{BODY}");
    assert!(band_lines_to_put_first(HEADER, &read, PlainOcrRows::every(), &Default::default()).is_none());
}

/// Pairs of a native row and an OCR row that differ as lines only in `*`, `_`, `#` and cell marks. A
/// mark of the native row is a character of the PDF; a mark of the OCR row is Markdown.
const TWINS: [(&str, &str); 5] = [
    ("**Quarterly Review 2025**", "Quarterly Review 2025"),
    ("* Quarterly Review 2025 *", "Quarterly Review 2025"),
    ("Quarterly Review 2025 **", "Quarterly Review 2025"),
    ("Quarterly Review 2025", "QUARTERLY REVIEW 2025 |||"),
    ("Quarterly Review __2025__", "# Quarterly Review 2025"),
];

#[test]
fn an_ocr_row_equal_to_a_band_line_but_for_formatting_markers_leaves_the_ocr_text() {
    let mut decided_by_the_words = 0;
    for (layer, twin) in TWINS {
        let read = format!("{twin}\n{BODY}");
        let Some(restore) = layer_lines_absent_from_ocr(layer, &read) else {
            continue;
        };
        let text = page_text(layer, &read);
        assert_eq!(
            text.to_lowercase().matches("quarterly").count(),
            1,
            "{layer:?} {twin:?}: {text:?}"
        );
        assert!(text.contains("committee met"), "{text:?}");
        if restore.misread.is_empty() {
            decided_by_the_words += 1;
        }
    }
    assert!(decided_by_the_words > 0, "no pair is left to the words rule alone");
}

#[test]
fn an_ocr_row_with_other_words_than_a_band_line_stays() {
    let (layer, other) = ("Quarterly Review 2025", "- Quarterly - Review - 2026 -");
    let read = format!("{other}\n{BODY}");
    let text = page_text(layer, &read);
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 2, "{text:?}");
}

#[test]
fn each_band_line_takes_one_ocr_row_and_a_row_is_taken_once() {
    let layer = "Page 7\nPage 7";
    let read = format!("Page: 7\n{BODY}");
    let text = page_text(layer, &read);
    assert_eq!(text.matches("Page").count(), 2, "{text:?}");
    assert!(!text.contains("Page: 7"), "the OCR twin left once: {text:?}");
}

#[test]
fn the_band_layer_of_a_page_is_its_trimmed_text_and_a_blank_page_has_none() {
    let text = "  Header one \n\n   \nHeader three";
    let boundary = |page_number, byte_start, byte_end| crate::types::PageBoundary {
        byte_start,
        byte_end,
        page_number,
    };
    let boundaries = [boundary(1, 0, 14), boundary(2, 14, 19), boundary(3, 19, text.len())];
    let layers = band_layers(text, &boundaries, &[1, 2]);
    assert_eq!(layers.get(&1).map(String::as_str), Some("Header one"));
    assert!(!layers.contains_key(&2), "a blank page has no layer");
    assert!(!layers.contains_key(&3), "a page that is not listed has no layer");
}

#[test]
fn two_band_lines_that_differ_as_lines_take_two_ocr_rows_and_not_one() {
    let layer = "Page 7\n**Page 7**";
    let read = format!("_Page 7_\n_Page 7_\n{BODY}");
    let text = page_text(layer, &read);
    assert_eq!(text.matches("Page").count(), 2, "{text:?}");
    assert!(!text.contains("_Page 7_"), "both OCR twins left: {text:?}");
}

#[test]
fn an_ocr_row_an_equal_band_line_took_is_not_taken_again_by_a_formatted_band_line() {
    use crate::types::internal::ElementKind;
    let layer = "Page 7\n**Page 7**";
    let read = format!("Page 7\n{BODY}");
    let plain = page_text(layer, &read);
    assert_eq!(plain.matches("Page 7").count(), 2, "plain: {plain:?}");
    let doc = structured_read(&[
        (ElementKind::Heading { level: 1 }, "Page 7"),
        (ElementKind::Paragraph, BODY),
    ]);
    let structured = page_text_of(layer, &read, &doc);
    assert_eq!(structured.matches("Page 7").count(), 2, "structured: {structured:?}");
}

#[test]
fn an_ocr_heading_that_differs_from_a_band_line_in_a_sign_punctuation_or_mark_stays_beside_it() {
    use crate::types::internal::ElementKind;
    for (layer, heading) in [
        ("Budget -500", "Budget +500"),
        ("Quarterly Review 2025", "Quarterly Review, 2025."),
        ("Cafe\u{301} 2025", "Cafe 2025"),
    ] {
        let read = format!("{heading}\n{BODY}");
        let doc = structured_read(&[
            (ElementKind::Heading { level: 1 }, heading),
            (ElementKind::Paragraph, BODY),
        ]);
        let text = page_text_of(layer, &read, &doc);
        assert!(text.contains(layer), "the native line stays: {text:?}");
        assert!(text.contains(heading), "the heading stays: {text:?}");
    }
}

#[test]
fn a_band_line_with_no_words_does_not_take_an_ocr_row_with_no_words() {
    let read = format!("***\n{BODY}");
    let text = page_text("---\nQuarterly Review 2025", &read);
    assert!(text.contains("***"), "the OCR rule line stays: {text:?}");
    assert!(text.contains("Quarterly Review 2025"), "{text:?}");
}

/// A structured read of `rows`, one element each, one page.
fn structured_read(rows: &[(crate::types::internal::ElementKind, &str)]) -> crate::types::internal::InternalDocument {
    use crate::types::internal::{InternalDocument, InternalElement};
    let mut doc = InternalDocument::new("pdf");
    for (kind, text) in rows {
        let mut element = InternalElement::text(*kind, *text, 0);
        element.page = Some(1);
        doc.push_element(element);
    }
    doc
}

fn page_text_of(layer: &str, read: &str, doc: &crate::types::internal::InternalDocument) -> String {
    let first = band_lines_to_put_first(
        layer,
        read,
        PlainOcrRows::of_page(Some(doc), Some(1)),
        &Default::default(),
    );
    first.map_or_else(|| read.to_string(), |first| text_with_layer_first(read, &first))
}

#[test]
fn an_ocr_heading_with_the_words_of_a_band_line_holds_them_and_the_band_prints_once() {
    use crate::types::internal::ElementKind;
    let twin = "**Quarterly Review 2025**";
    let read = format!("{twin}\n{BODY}");
    let doc = structured_read(&[
        (ElementKind::Heading { level: 1 }, twin),
        (ElementKind::Paragraph, BODY),
    ]);
    let text = page_text_of(HEADER, &read, &doc);
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 1, "{text:?}");
    assert!(text.contains(twin), "the heading keeps its row: {text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

#[cfg(feature = "pdf")]
#[test]
fn an_ocr_paragraph_with_the_words_of_a_band_line_still_leaves_for_the_native_line() {
    use crate::types::internal::ElementKind;
    let twin = "**Quarterly Review 2025**";
    let read = format!("{twin}\n{BODY}");
    let doc = structured_read(&[(ElementKind::Paragraph, twin), (ElementKind::Paragraph, BODY)]);
    let text = page_text_of(HEADER, &read, &doc);
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 1, "{text:?}");
    assert!(text.contains(HEADER) && !text.contains(twin), "{text:?}");
}

#[cfg(feature = "pdf")]
#[test]
fn a_band_line_whose_twin_is_a_heading_does_not_keep_a_second_band_line_from_its_own_twin() {
    use crate::types::internal::ElementKind;
    let layer = format!("{HEADER}\nFootnote words of the page");
    let (heading, note) = ("**Quarterly Review 2025**", "_Footnote words of the page_");
    let read = format!("{heading}\n{note}\n{BODY}");
    let doc = structured_read(&[
        (ElementKind::Heading { level: 1 }, heading),
        (ElementKind::Paragraph, note),
        (ElementKind::Paragraph, BODY),
    ]);
    let text = page_text_of(&layer, &read, &doc);
    assert_eq!(text.to_lowercase().matches("quarterly").count(), 1, "{text:?}");
    assert_eq!(text.to_lowercase().matches("footnote").count(), 1, "{text:?}");
    assert!(text.contains(heading), "{text:?}");
    assert!(
        !text.contains(note),
        "the paragraph twin left for the native line: {text:?}"
    );
}

#[cfg(feature = "pdf")]
#[test]
fn a_heading_that_lacks_literal_marks_of_a_band_line_stays_beside_it() {
    use crate::types::internal::ElementKind;
    let mut by_the_words = 0;
    for (layer, twin) in TWINS {
        let read = format!("{twin}\n{BODY}");
        let Some(restore) = layer_lines_absent_from_ocr(layer, &read) else {
            continue;
        };
        if !restore.misread.is_empty() {
            continue;
        }
        by_the_words += 1;
        let doc = structured_read(&[
            (ElementKind::Heading { level: 1 }, twin),
            (ElementKind::Paragraph, BODY),
        ]);
        let text = page_text_of(layer, &read, &doc);
        assert!(text.contains(layer), "the native line keeps its marks: {text:?}");
        assert!(text.contains(twin), "the heading keeps its row: {text:?}");
    }
    assert!(by_the_words > 0, "no pair is left to the words rule alone");
}

/// A framed header and a read that takes its asterisks for letters at both ends.
const FRAMED: &str = "************************* Running header of a sample page *************************";
const FRAMED_READ: &str = "AERIS IISA IOI IONO TE Running header ofa sample page FAIR IIIIOIIIIIO IOI IO IO ION";

fn framed_page(read_row: &str, redrawn: &[&str]) -> String {
    let read = format!("{read_row}\n{BODY}");
    let redrawn: ahash::AHashSet<String> = redrawn.iter().map(|row| super::line_key(row)).collect();
    let first = band_lines_to_put_first(FRAMED, &read, PlainOcrRows::every(), &redrawn);
    first.map_or_else(|| read.clone(), |first| text_with_layer_first(&read, &first))
}

#[test]
fn a_redrawn_read_that_holds_the_letters_of_a_band_line_leaves_the_ocr_text() {
    let text = framed_page(FRAMED_READ, &[FRAMED_READ]);
    assert!(text.starts_with(FRAMED), "{text:?}");
    assert_eq!(text.matches("sample page").count(), 1, "{text:?}");
    assert!(text.contains("committee met"), "{text:?}");
}

/// A read that is not of glyph ink alone may hold words that the layer did not draw: both rows print.
#[test]
fn a_read_that_is_not_redrawn_stays_beside_the_band_line() {
    let text = framed_page(FRAMED_READ, &[]);
    assert!(text.starts_with(FRAMED), "{text:?}");
    assert_eq!(text.matches("sample page").count(), 2, "{text:?}");
}

/// A layer whose characters are not those its glyphs draw: the redrawn read of the glyphs is the only true
/// text of the row, so it stays.
#[test]
fn a_redrawn_read_without_the_letters_of_the_band_line_stays() {
    let read = "AERIS IISA IOI Quarterly review of the budget FAIR IIIIOIIIIIO IOI";
    let text = framed_page(read, &[read]);
    assert!(text.starts_with(FRAMED), "{text:?}");
    assert!(text.contains("Quarterly review of the budget"), "{text:?}");
}

/// The letters and digits of the band line must be one run of the read, in any case and across any space or
/// mark; a line with no letter or digit is held by no read.
#[test]
fn a_read_holds_a_band_line_only_when_its_letters_are_one_run_of_the_read() {
    assert!(super::holds_native_run(FRAMED_READ, FRAMED));
    assert!(super::holds_native_run(
        "RUNNING-HEADER of asample page",
        "Running header of a sample page"
    ));
    assert!(!super::holds_native_run(
        "Running IOI header of a sample IOI page",
        FRAMED
    ));
    assert!(!super::holds_native_run("Running header", FRAMED));
    assert!(!super::holds_native_run(FRAMED_READ, "******** ********"));
}

/// A letter keeps every mark its lower case spells: the dotted capital I of the band line is not held by a
/// read of a plain i.
#[test]
fn a_read_without_the_dot_of_a_dotted_capital_i_does_not_hold_the_band_line() {
    assert!(super::holds_native_run("İstanbul", "İstanbul"));
    assert!(!super::holds_native_run("Istanbul", "İstanbul"));
}

/// A table row of the read is no plain row, so no pass that lets an OCR row leave takes it, the redrawn
/// pass included: the row stays beside the band line.
#[test]
fn a_redrawn_table_row_of_the_read_stays_beside_the_band_line() {
    use crate::types::internal::ElementKind;
    let table = format!("| {FRAMED_READ} |");
    let read = format!("{table}\n{BODY}");
    let redrawn: ahash::AHashSet<String> = [super::line_key(&table)].into();
    let doc = structured_read(&[(ElementKind::Paragraph, &table), (ElementKind::Paragraph, BODY)]);
    let first = band_lines_to_put_first(FRAMED, &read, PlainOcrRows::of_page(Some(&doc), Some(1)), &redrawn);
    let text = first.map_or_else(|| read.clone(), |first| text_with_layer_first(&read, &first));
    assert!(text.starts_with(FRAMED), "{text:?}");
    assert_eq!(text.matches("sample page").count(), 2, "{text:?}");
}

/// An OCR text with no escapes holds a pair of marks (`*HHA*`) as the words of the read do, and its text as
/// Markdown does not.
#[test]
fn a_redrawn_row_with_a_pair_of_unescaped_marks_leaves() {
    let redrawn = ahash::AHashSet::from_iter(["frr running header *hha*".to_string()]);
    let text = "FRR Running header *HHA*\nBody text of the page.";
    let first = band_lines_to_put_first("#### Running header ####", text, PlainOcrRows::every(), &redrawn)
        .expect("the layer row prints");
    let page = text_with_layer_first(text, &first);
    assert!(!page.contains("FRR"), "{page:?}");
    assert_eq!(page.matches("Running header").count(), 1, "{page:?}");
}

/// The OCR text escapes a mark that Markdown reads (`\#`), and the words of the read do not.
#[test]
fn a_redrawn_row_with_an_escaped_mark_leaves() {
    let redrawn = ahash::AHashSet::from_iter(["frr running header #hha".to_string()]);
    let text = "FRR Running header \\#HHA\nBody text of the page.";
    let first = band_lines_to_put_first("#### Running header ####", text, PlainOcrRows::every(), &redrawn)
        .expect("the layer row prints");
    let page = text_with_layer_first(text, &first);
    assert!(!page.contains("FRR"), "{page:?}");
    assert_eq!(page.matches("Running header").count(), 1, "{page:?}");
}
